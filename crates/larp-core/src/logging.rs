//! One tracing setup for every binary.
//!
//! Filter with `LARP_LOG` (falls back to `RUST_LOG`), e.g.
//! `LARP_LOG=larp_loader=trace,info`. A plain release build logs info
//! and above whatever the filter asks for; a build with the `diagnostics`
//! feature can log every level and by default logs the layer's own debug
//! lines too.
//!
//! # Levels
//!
//! - `error`: something failed and has consequences the layer cannot
//!   cover (the device is removed, a call with no fallback fails).
//! - `warn`: something went wrong or is not supported and the layer fell
//!   back in a way that may show (a feature refused, a file missing, a view
//!   left null). Once per kind, with a count if it repeats; never for an
//!   expected event.
//! - `info`, what a release build shows: what is running (build, console,
//!   title, device, the settings and switches in effect, the upscaler),
//!   milestones (the world is running, the title exited), and the periodic
//!   frame line with the presents' timing. A few dozen lines at the start,
//!   then a few lines each report.
//! - `debug`, what a diagnostics build shows: the periodic reports of
//!   counters, once-per-kind notes, the debugging switches' states, and
//!   events that come at most a few hundred times a run.
//! - `trace`: one line per object, call or frame beyond that; shown only
//!   when `LARP_LOG` asks for it.
//!
//! # Form
//!
//! - A message starts with its subject and a colon (`copy queue: ...`,
//!   `pipelines: ...`): the thing it is about, in plain words, not the
//!   module, which the target already names.
//! - Then what happened, in plain words. A report says what it counts and
//!   over what (`per frame`, `since the last line`).
//! - Every number has a label and a unit (`sent 12.3 MB/frame`,
//!   `waited 0.4 ms`); identifiers are fields (`hash=...`).
//! - No history and no commentary: no "as before", run names, or why the
//!   code is as it is. That is for comments.
//! - A count that shows a wrong premise when it is not 0 says `expected 0`.
//! - A long report continues on lines indented two spaces; no line much
//!   past 200 characters.

use std::io::{self, BufWriter, Write};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, SyncSender, TrySendError};

use tracing_subscriber::EnvFilter;
use tracing_subscriber::filter::LevelFilter;
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

/// The most verbose level this build can log.
const CAP: LevelFilter = if cfg!(feature = "diagnostics") {
    LevelFilter::TRACE
} else {
    LevelFilter::INFO
};

/// The filter without `LARP_LOG`: info, and in a diagnostics build the
/// debug lines of the layer's own crates (every target starting `larp`).
const DEFAULT: &str = if cfg!(feature = "diagnostics") {
    "info,larp=debug"
} else {
    "info"
};

/// Maximum queued log messages before the writer drops excess lines instead of
/// blocking frame presentation or worker threads on slow stderr / disk I/O.
const LOG_QUEUE_CAPACITY: usize = 4096;

enum LogMessage {
    Bytes(Vec<u8>),
    Flush(mpsc::SyncSender<()>),
}

struct AsyncSink {
    tx: SyncSender<LogMessage>,
    dropped: std::sync::Arc<AtomicU64>,
}

impl AsyncSink {
    fn spawn<W>(mut sink: W, capacity: usize) -> Self
    where
        W: Write + Send + 'static,
    {
        let (tx, rx) = mpsc::sync_channel::<LogMessage>(capacity.max(1));
        let dropped = std::sync::Arc::new(AtomicU64::new(0));
        let dropped_bg = dropped.clone();
        let _ = std::thread::Builder::new()
            .name("larp-log".to_owned())
            .spawn(move || {
                let mut out = BufWriter::with_capacity(64 * 1024, &mut sink);
                let report_dropped = |out: &mut BufWriter<&mut W>| {
                    let lost = dropped_bg.swap(0, Ordering::Relaxed);
                    if lost > 0 {
                        let _ = writeln!(
                            out,
                            "logging: dropped {lost} log message(s) while stderr was backed up"
                        );
                    }
                };
                while let Ok(first) = rx.recv() {
                    let mut flush_waiters = Vec::new();
                    match first {
                        LogMessage::Bytes(buf) => {
                            report_dropped(&mut out);
                            let _ = out.write_all(&buf);
                        }
                        LogMessage::Flush(ack) => {
                            report_dropped(&mut out);
                            flush_waiters.push(ack);
                        }
                    }
                    // Drain any burst that arrived while writing so one flush covers the batch.
                    while let Ok(next) = rx.try_recv() {
                        match next {
                            LogMessage::Bytes(buf) => {
                                report_dropped(&mut out);
                                let _ = out.write_all(&buf);
                            }
                            LogMessage::Flush(ack) => {
                                report_dropped(&mut out);
                                flush_waiters.push(ack);
                            }
                        }
                    }
                    let _ = out.flush();
                    for ack in flush_waiters {
                        let _ = ack.send(());
                    }
                }
                report_dropped(&mut out);
                let _ = out.flush();
            });
        Self { tx, dropped }
    }

    fn enqueue(&self, buf: Vec<u8>) {
        if buf.is_empty() {
            return;
        }
        match self.tx.try_send(LogMessage::Bytes(buf)) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => {
                self.dropped.fetch_add(1, Ordering::Relaxed);
            }
            Err(TrySendError::Disconnected(_)) => {}
        }
    }

    fn flush(&self) {
        let (ack_tx, ack_rx) = mpsc::sync_channel(1);
        if self.tx.send(LogMessage::Flush(ack_tx)).is_ok() {
            let _ = ack_rx.recv();
        }
    }
}

#[derive(Clone, Copy)]
struct AsyncMakeWriter(&'static AsyncSink);

struct BufferedLineWriter<'a> {
    sink: &'a AsyncSink,
    buf: Vec<u8>,
}

impl Write for BufferedLineWriter<'_> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.buf.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for BufferedLineWriter<'_> {
    fn drop(&mut self) {
        if !self.buf.is_empty() {
            let buf = std::mem::take(&mut self.buf);
            self.sink.enqueue(buf);
        }
    }
}

impl<'a> MakeWriter<'a> for AsyncMakeWriter {
    type Writer = BufferedLineWriter<'a>;

    fn make_writer(&'a self) -> Self::Writer {
        BufferedLineWriter {
            sink: self.0,
            buf: Vec::with_capacity(256),
        }
    }
}

fn global_sink() -> &'static AsyncSink {
    static SINK: OnceLock<AsyncSink> = OnceLock::new();
    SINK.get_or_init(|| AsyncSink::spawn(io::stderr(), LOG_QUEUE_CAPACITY))
}

/// Flushes queued stderr log output synchronously (intended for clean shutdown
/// or crash reporting paths outside the frame-presentation loop).
pub fn flush() {
    global_sink().flush();
}

pub fn init() {
    let filter = std::env::var("LARP_LOG")
        .or_else(|_| std::env::var("RUST_LOG"))
        .ok()
        .and_then(|v| EnvFilter::try_new(v).ok())
        .unwrap_or_else(|| EnvFilter::new(DEFAULT));
    let _ = tracing_subscriber::registry()
        .with(CAP)
        .with(filter)
        .with(
            tracing_subscriber::fmt::layer()
                .with_target(true)
                .with_writer(AsyncMakeWriter(global_sink())),
        )
        .try_init();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Condvar, Mutex};

    #[derive(Clone, Default)]
    struct SharedBuf(Arc<Mutex<Vec<u8>>>);

    impl Write for SharedBuf {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    struct BlockingSink {
        gate: Arc<(Mutex<bool>, Condvar)>,
        entered: Arc<(Mutex<bool>, Condvar)>,
        out: Arc<Mutex<Vec<u8>>>,
    }

    impl Write for BlockingSink {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            {
                let (m, cv) = &*self.entered;
                *m.lock().unwrap() = true;
                cv.notify_all();
            }
            {
                let (m, cv) = &*self.gate;
                let mut open = m.lock().unwrap();
                while !*open {
                    open = cv.wait(open).unwrap();
                }
            }
            self.out.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn async_sink_preserves_order_and_flushes_cleanly() {
        let out = SharedBuf::default();
        let sink = AsyncSink::spawn(out.clone(), 64);
        for i in 0..32 {
            let mut w = BufferedLineWriter {
                sink: &sink,
                buf: Vec::new(),
            };
            writeln!(w, "line-{i}").unwrap();
        }
        sink.flush();
        let text = String::from_utf8(out.0.lock().unwrap().clone()).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 32);
        for (i, line) in lines.iter().enumerate() {
            assert_eq!(*line, format!("line-{i}"));
        }
        assert_eq!(sink.dropped.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn async_sink_never_blocks_caller_when_backend_stalls() {
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let entered = Arc::new((Mutex::new(false), Condvar::new()));
        let out = Arc::new(Mutex::new(Vec::new()));
        let sink = AsyncSink::spawn(
            BlockingSink {
                gate: gate.clone(),
                entered: entered.clone(),
                out: out.clone(),
            },
            2,
        );

        // First write enters BlockingSink and stalls on `gate` once `flush` triggers `BufWriter`
        // or the buffer fills; send a >64 KiB chunk so BufWriter calls underlying `write()`.
        sink.enqueue(vec![b'x'; 70 * 1024]);
        {
            let (m, cv) = &*entered;
            let mut started = m.lock().unwrap();
            while !*started {
                started = cv.wait(started).unwrap();
            }
        }

        // Now enqueue far more messages than `capacity = 2`; caller MUST NOT block.
        let t0 = std::time::Instant::now();
        for _ in 0..16 {
            sink.enqueue(b"burst\n".to_vec());
        }
        assert!(t0.elapsed() < std::time::Duration::from_millis(200));
        assert!(sink.dropped.load(Ordering::Relaxed) >= 12);

        // Release the blocked backend and verify flush drains + logs dropped count.
        {
            let (m, cv) = &*gate;
            *m.lock().unwrap() = true;
            cv.notify_all();
        }
        sink.flush();
        let text = String::from_utf8_lossy(&out.lock().unwrap()).into_owned();
        assert!(text.contains("logging: dropped "), "expected drop notice in: {text}");
    }
}
