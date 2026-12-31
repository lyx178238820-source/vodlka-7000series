//! Wait for a value already signalled on a queue. The event is only a wakeup:
//! it does not prove that the GPU has finished using the caller's resources.
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows::Win32::Graphics::Direct3D12::{ID3D12Device, ID3D12Fence};
use windows::Win32::System::Threading::{INFINITE, WaitForSingleObject};

use super::cardwait::{self, Mode};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Step {
    Event(u32),
    Poll,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Stop {
    Removed,
    TimedOut(u64),
}

// A single deadline includes registration and all wakes. An unsuccessful
// registration must never be followed by a wait on the unarmed event.
fn follow(
    target: u64,
    armed: bool,
    mode: Mode,
    bound: Option<Duration>,
    mut elapsed: impl FnMut() -> Duration,
    mut completed: impl FnMut() -> u64,
    mut step: impl FnMut(Step) -> bool,
) -> Result<(), Stop> {
    let watchdog = mode == Mode::Watchdog;
    let limit = if watchdog { bound } else { None };
    // Probe immediately on failure. On success consume the wake first, even
    // when the signal was already complete at registration.
    let mut probe = !armed;
    let mut early_wake = false;
    loop {
        if probe {
            let value = completed();
            if value == u64::MAX {
                return Err(Stop::Removed);
            }
            if value >= target {
                return Ok(());
            }
            if limit.is_some_and(|budget| elapsed() >= budget) {
                return Err(Stop::TimedOut(value));
            }
        }
        if armed {
            let ms = if early_wake {
                1
            } else if watchdog {
                let left = limit.map_or(Duration::from_secs(1), |d| d.saturating_sub(elapsed()));
                // A zero length wait at the deadline still checks the fence below.
                left.as_nanos().div_ceil(1_000_000).min(1000) as u32
            } else if cfg!(feature = "diagnostics") && mode == Mode::Off {
                1000
            } else {
                INFINITE
            };
            // The registration is still valid after an old notification.
            // Consume the actual wake as well, or it can leak into the next wait.
            early_wake |= step(Step::Event(ms));
        } else {
            step(Step::Poll);
        }
        probe = true;
    }
}

/// Bounded micro-spin before registering a kernel event for a fence.
/// Returns `Some(Ok(()))` once `completed() >= target`, `Some(Err(Stop::Removed))`
/// if removal (`u64::MAX`) is observed, or `None` after `max_spins` polls.
fn fast_spin(target: u64, max_spins: u32, mut completed: impl FnMut() -> u64) -> Option<Result<(), Stop>> {
    for _ in 0..max_spins {
        let v = completed();
        if v == u64::MAX {
            return Some(Err(Stop::Removed));
        }
        if v >= target {
            return Some(Ok(()));
        }
        std::hint::spin_loop();
    }
    None
}

pub(super) fn after_signal(
    device: &ID3D12Device,
    fence: &ID3D12Fence,
    target: u64,
    event: HANDLE,
    queue: usize,
    what: &'static str,
) {
    let _noted = crate::stall::doing(crate::stall::Doing::CardWait, 0);
    let start = Instant::now();
    // Fast path: a short bounded micro-spin avoids kernel event registration
    // and thread wakeup latency when the fence is already complete or completes
    // within a few microseconds on the relay worker.
    if matches!(fast_spin(target, 128, || unsafe { fence.GetCompletedValue() }), Some(Ok(()))) {
        return;
    }
    let mode = cardwait::mode();
    // SAFETY: the caller keeps the fence and its dedicated event alive
    // and serializes its waits. Signal was successfully enqueued.
    let registration = unsafe { fence.SetEventOnCompletion(target, event) };
    // SAFETY: the live fence belongs to this device.
    let completed = || unsafe { fence.GetCompletedValue() };
    if let Err(e) = &registration {
        // Bound logging even when every submission needs the fallback.
        static FAILURES: AtomicU64 = AtomicU64::new(0);
        let count = FAILURES.fetch_add(1, Ordering::Relaxed) + 1;
        if count.is_power_of_two() {
            tracing::warn!(
                what,
                queue,
                target,
                completed = completed(),
                count,
                hr = format_args!("{:#010x}", e.code().0 as u32),
                "SetEventOnCompletion failed, polling submitted fence"
            );
        }
    }

    let mut next_check = Duration::from_secs(1);
    let mut reported = false;
    let status = follow(
        target,
        registration.is_ok(),
        mode,
        cardwait::bound(),
        || start.elapsed(),
        completed,
        |step| {
            let woke = match step {
                Step::Poll => {
                    std::thread::sleep(Duration::from_millis(1));
                    false
                }
                Step::Event(ms) => {
                    // SAFETY: this is the live event registered above.
                    match unsafe { WaitForSingleObject(event, ms) } {
                        WAIT_OBJECT_0 => true,
                        WAIT_TIMEOUT => false,
                        other => super::fail(format_args!(
                            "card wait for {what} failed ({:#x})",
                            other.0
                        )),
                    }
                }
            };
            let elapsed = start.elapsed();
            if elapsed >= next_check {
                next_check += Duration::from_secs(1);
                // SAFETY: a query on the device owning this fence.
                if unsafe { device.GetDeviceRemovedReason() }.is_err() {
                    super::fail(format_args!(
                        "device removed waiting for {what}, queue {queue}, target {target}"
                    ));
                }
                if !reported
                    && ((mode == Mode::Watchdog && elapsed >= Duration::from_secs(5))
                        || (mode == Mode::Off && elapsed >= Duration::from_secs(10)))
                {
                    reported = true;
                    let snapshot = super::deadlock_snapshot(queue, target, completed());
                    tracing::warn!(what, elapsed_s = elapsed.as_secs(), %snapshot, "card wait: stalled");
                    #[cfg(feature = "diagnostics")]
                    super::unfinished_flights();
                }
            }
            woke
        },
    );
    match status {
        Err(Stop::Removed) => super::fail(format_args!(
            "device removed waiting for {what}, queue {queue}, target {target}"
        )),
        Err(Stop::TimedOut(done)) => {
            let snapshot = super::deadlock_snapshot(queue, target, done);
            let context = format!(
                "card wait for {what} exceeded LARP_CARD_WAIT_BOUND_S after {} s, queue {queue}, target {target}, completed {done}, registration {:?}, submissions started {}, finished {}; {snapshot}",
                start.elapsed().as_secs(),
                registration.err().map(|e| e.code()),
                super::started(),
                super::finished()
            );
            crate::stall::say(&context);
            super::fail(format_args!("{context}"));
        }
        Ok(()) => {}
    }
    // Removal can wake every registered event. Do not read back the data
    // or recycle the allocator on a removed device.
    // SAFETY: a query on the device owning this fence.
    if unsafe { device.GetDeviceRemovedReason() }.is_err() {
        super::fail(format_args!(
            "device removed completing {what}, queue {queue}, target {target}"
        ));
    }
    if (mode != Mode::Off && start.elapsed() >= Duration::from_secs(1))
        || (cfg!(feature = "diagnostics")
            && mode == Mode::Off
            && start.elapsed() >= Duration::from_secs(10))
    {
        tracing::warn!(
            what,
            queue,
            target,
            ms = start.elapsed().as_millis() as u64,
            "card wait ended"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    const LIMIT: Duration = Duration::from_secs(30);

    #[test]
    fn registration_error_can_recover_without_a_second_submission() {
        let polls = Cell::new(0);
        let result = follow(
            9,
            false,
            Mode::Watchdog,
            Some(LIMIT),
            || Duration::from_millis(polls.get()),
            || 6 + polls.get(),
            |step| {
                assert_eq!(step, Step::Poll);
                polls.set(polls.get() + 1);
                false
            },
        );
        assert_eq!(result, Ok(()));
        assert_eq!(polls.get(), 3);
    }

    #[test]
    fn registration_error_cannot_bypass_or_restart_the_deadline() {
        for armed in [true, false] {
            let time = Cell::new(29);
            let result = follow(
                9,
                armed,
                Mode::Watchdog,
                Some(LIMIT),
                || Duration::from_secs(time.get()),
                || 8,
                |step| {
                    assert_eq!(step, if armed { Step::Event(1000) } else { Step::Poll });
                    assert_eq!(time.replace(30), 29);
                    false
                },
            );
            assert_eq!(result, Err(Stop::TimedOut(8)));
        }
    }

    #[test]
    fn an_old_wake_cannot_release_a_new_readback() {
        let steps = Cell::new(0);
        let result = follow(
            9,
            true,
            Mode::Watchdog,
            Some(LIMIT),
            || Duration::ZERO,
            || if steps.get() == 2 { 9 } else { 8 },
            |step| {
                let n = steps.get();
                assert_eq!(step, [Step::Event(1000), Step::Event(1)][n]);
                steps.set(n + 1);
                true
            },
        );
        assert_eq!(result, Ok(()));
        assert_eq!(steps.get(), 2);
    }

    #[test]
    fn one_stale_wake_cannot_force_polling_on_subsequent_targets() {
        for mode in [Mode::Watchdog, Mode::Report, Mode::Off] {
            let stale = Cell::new(true);
            let value = Cell::new(0);
            let waits = Cell::new(0);
            for target in 1..=8 {
                let result = follow(
                    target,
                    true,
                    mode,
                    Some(LIMIT),
                    || Duration::ZERO,
                    || value.get(),
                    |step| {
                        let n = waits.get();
                        waits.set(n + 1);
                        let Step::Event(ms) = step else {
                            panic!("lost a live registration")
                        };
                        if n == 1 {
                            assert_eq!(ms, 1);
                        } else {
                            assert!(ms >= 1000);
                        }
                        if !stale.replace(false) {
                            value.set(target);
                        }
                        true
                    },
                );
                assert_eq!(result, Ok(()));
                assert_eq!(value.get(), target);
            }
            assert_eq!(waits.get(), 9);
        }
    }

    #[test]
    fn fast_spin_handles_ready_progress_and_removal() {
        assert_eq!(fast_spin(9, 128, || 9), Some(Ok(())));
        assert_eq!(fast_spin(9, 128, || u64::MAX), Some(Err(Stop::Removed)));
        let mut calls = 0u32;
        let res = fast_spin(9, 128, || {
            calls += 1;
            if calls >= 5 { 9 } else { 8 }
        });
        assert_eq!(res, Some(Ok(())));
        assert_eq!(calls, 5);
        assert_eq!(fast_spin(9, 4, || 3), None);
    }

    #[test]
    fn removal_never_counts_as_completion() {
        for armed in [false, true] {
            let result = follow(
                9,
                armed,
                Mode::Watchdog,
                Some(LIMIT),
                || Duration::ZERO,
                || u64::MAX,
                |_| true,
            );
            assert_eq!(result, Err(Stop::Removed));
        }
    }

    #[test]
    fn completion_at_the_deadline_wins_even_if_the_wake_is_late() {
        let result = follow(
            9,
            true,
            Mode::Watchdog,
            Some(LIMIT),
            || LIMIT,
            || 9,
            |step| {
                assert_eq!(step, Step::Event(0));
                false
            },
        );
        assert_eq!(result, Ok(()));
    }

    #[test]
    fn unbounded_policies_do_not_gain_a_deadline() {
        for (mode, limit) in [
            (Mode::Off, Some(LIMIT)),
            (Mode::Report, Some(LIMIT)),
            (Mode::Watchdog, None),
        ] {
            let ready = Cell::new(false);
            let result = follow(
                9,
                false,
                mode,
                limit,
                || LIMIT * 2,
                || if ready.get() { 9 } else { 8 },
                |step| {
                    assert_eq!(step, Step::Poll);
                    assert!(!ready.replace(true));
                    false
                },
            );
            assert_eq!(result, Ok(()));
        }
    }

    #[test]
    fn deadlock_snapshot_formats_all_queues_and_locked_fallback() {
        let s = super::super::DeadlockSnapshot {
            queue: 0,
            target: 308275,
            done: 308274,
            gfx_sent: 308287,
            gfx_done: 308274,
            cmp_sent: 500,
            cmp_done: 500,
            waited: Some([500, 308270]),
            copy_sent: 9012,
            copy_done: 9011,
            copy_waited: None,
            tiles_sent: 420,
            tiles_done: 419,
            tiles_for_copy: 420,
            tiles_waited: 420,
            residency_counts: [100, 0, 2, 95],
            head_flight: Some("sub=295080 q=graphics fence=308275 kind=title lists=3 pipes=[]".into()),
        };
        let text = super::super::format_deadlock_snapshot(&s);
        assert!(text.contains("queues[q=0 target=308275 done=308274]"));
        assert!(text.contains("gfx=308274/308287"));
        assert!(text.contains("cmp=500/500"));
        assert!(text.contains("order_wait=[g=500,c=308270]"));
        assert!(text.contains("copy=9011/9012"));
        assert!(text.contains("copy_wait=[locked]"));
        assert!(text.contains("tiles=419/420(for_copy=420,wait=420)"));
        assert!(text.contains("residency_async=[100, 0, 2, 95]"));
        assert!(text.contains("head=sub=295080 q=graphics fence=308275 kind=title"));
    }
}
