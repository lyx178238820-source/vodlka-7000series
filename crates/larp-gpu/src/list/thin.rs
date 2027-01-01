//! List calls that only write down their arguments (`LARP_DEFER_LISTS=1`);
//! what they mean is worked out by threads of ours, beside the title's.
//!
//! Why: the title's render workers spend most of their time inside our
//! translation of its list calls. An xperf at a heavy spot (12/07,
//! larp-r4-720p): six recording threads about 55% busy each, 72% of their
//! time inside larp and the driver below it, 28% in the title's own code;
//! the title's submitting thread hands them a phase of work and waits for
//! all of them (66% of its time), so the frame is that loop, while the rest
//! of a 36-thread processor sits idle. On the console such a call writes a
//! few words into the list's memory and the card reads them when the list
//! runs. So it is here now: a call appends its arguments (and copies of what
//! they point at) to a stream of words; threads of ours run the stream, call
//! by call and in order, through the list methods there were before, on a
//! list of ours ([`Recording::back`]) the title never sees. They begin while
//! the title still records (every [`CHUNK`] words are handed over), many
//! lists at a time. A submission waits until its lists are translated
//! (`crate::queue` takes the lists of ours in their place).
//!
//! The design is ReVictory's thin lists (`victory_gpu::list::thin`), made
//! for larp's lists without its line of submissions: the title's submitting
//! thread waits at its submission, and translates the list itself if no
//! thread of ours has begun it.
//!
//! What may be looked at later than before, and why that is all right: all
//! that the console's card looks at when the list runs (descriptor heaps,
//! tables, constants, upload memory, indirect arguments) must stay as it is
//! until the list has run. What D3D12 reads at the call is copied at the
//! call: the arrays and structures passed, and the render target, depth and
//! clear views, whose slots may be written again right after. What the
//! title's thread told us just before the call (a table it filled,
//! `crate::tablefill::noted`; a root view's size, `crate::rootsize`) is
//! taken at the call. A rewrite of a global block's table, once a frame,
//! first waits until what was handed over before it is translated
//! ([`drain`]): the rewrite puts a null entry there for a moment.
//!
//! A method not written down here still works: its function reaches the
//! list through `with_state` / `host_list`, which wait until the stream so
//! far is translated and give it the list of ours ([`for_external`]).
//!
//! `LARP_DEFER_LISTS=auto`: lists are written down, and whether threads of
//! ours or the title's own translate them is tried and chosen while the
//! title runs ([`adapt`]).
//!
//! Translating threads: the logical processors less two, at most 8 (the
//! best of 4, 8, 16 and 32 at a heavy spot; more contend inside
//! translation).

/// How many title threads are blocked on list translators now.
/// Read by the DirectStorage workers' yield (`LARP_DSTORAGE_YIELD_MS`).
static WAITING_ON_TRANSLATORS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
/// How many threads are actively sleeping inside [`wait_while_translators_awaited`].
static TRANSLATOR_YIELD_SLEEPERS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static TRANSLATOR_YIELD_GATE: std::sync::Mutex<()> = std::sync::Mutex::new(());
static TRANSLATOR_YIELD_CV: std::sync::Condvar = std::sync::Condvar::new();

/// Whether a title thread is blocked on list translators now.
#[allow(dead_code)]
pub fn translators_awaited() -> bool {
    WAITING_ON_TRANSLATORS.load(std::sync::atomic::Ordering::Acquire) != 0
}

/// Waits until no title thread is blocked on list translators, or `cap` elapses.
/// Returns immediately without locking when idle or when `cap` is zero.
pub fn wait_while_translators_awaited(cap: std::time::Duration) {
    use std::sync::atomic::Ordering::{Acquire, Release, SeqCst};
    if cap.is_zero() || WAITING_ON_TRANSLATORS.load(Acquire) == 0 {
        return;
    }
    struct SleeperGuard;
    impl SleeperGuard {
        fn enter() -> Self {
            TRANSLATOR_YIELD_SLEEPERS.fetch_add(1, SeqCst);
            Self
        }
    }
    impl Drop for SleeperGuard {
        fn drop(&mut self) {
            TRANSLATOR_YIELD_SLEEPERS.fetch_sub(1, Release);
        }
    }
    let deadline = std::time::Instant::now().checked_add(cap);
    let mut guard = TRANSLATOR_YIELD_GATE.lock().unwrap_or_else(|e| e.into_inner());
    let _sleeper = SleeperGuard::enter();
    while WAITING_ON_TRANSLATORS.load(SeqCst) != 0 {
        if let Some(deadline) = deadline {
            let Some(rem) = deadline.checked_duration_since(std::time::Instant::now()) else {
                break;
            };
            if rem.is_zero() {
                break;
            }
            let (g, res) =
                TRANSLATOR_YIELD_CV.wait_timeout(guard, rem).unwrap_or_else(|e| e.into_inner());
            guard = g;
            if res.timed_out() {
                break;
            }
        } else {
            guard = TRANSLATOR_YIELD_CV.wait(guard).unwrap_or_else(|e| e.into_inner());
        }
    }
}

struct AwaitingTranslators;

impl AwaitingTranslators {
    fn begin() -> Self {
        WAITING_ON_TRANSLATORS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Self
    }
}

impl Drop for AwaitingTranslators {
    fn drop(&mut self) {
        use std::sync::atomic::Ordering::SeqCst;
        if WAITING_ON_TRANSLATORS.fetch_sub(1, SeqCst) == 1
            && TRANSLATOR_YIELD_SLEEPERS.load(SeqCst) != 0
        {
            drop(TRANSLATOR_YIELD_GATE.lock().unwrap_or_else(|e| e.into_inner()));
            TRANSLATOR_YIELD_CV.notify_all();
        }
    }
}

use super::*;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::*};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

use crate::draw::{IndexView, VertexView};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D12::D3D12_VIEWPORT;

/// Words after which a stream is handed to the translating threads (384:
/// the best of 128, 384, 1024 and 4096 at a heavy spot).
const CHUNK: usize = 384;

fn chunk() -> usize {
    CHUNK
}

/// Translating threads with a lock of their own of each table ([`LOCKS`]);
/// more share the last.
const MOST_THREADS: usize = 32;

/// Whether list calls are only written down (`LARP_DEFER_LISTS=1`, with a
/// host device).
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        // Default OFF (opt-in via LARP_DEFER_LISTS=1 or auto): on 8C/16T CPUs
        // (e.g. 7800X3D) with 8 subrender workers, 8 extra ABOVE_NORMAL `larp-list-*`
        // translator threads cause SMT contention and 6–12 ms `thin_wait_ms` hitches.
        // Direct inline translation + `LARP_SUBMIT_AHEAD=1` cuts in-world hitches by
        // ~71% (24 -> 4–7), drops worst P99 by ~20 ms, improves median FPS +5%, and
        // lowers VRAM usage by ~300–500 MB.
        let (enabled, auto) = parse_defer_lists(std::env::var("LARP_DEFER_LISTS").ok().as_deref());
        if !enabled {
            return false;
        }
        // Asked for but no host device yet: said, so a tester does not take a run without it
        // for one with it (jfm1894 on #3863; every caller today comes after the device).
        if crate::host::host().is_none() {
            tracing::warn!("LARP_DEFER_LISTS asked for before the host device was made: off for this run");
            return false;
        }
        let _ = AUTO.set(auto);
        start();
        true
    })
}

fn parse_defer_lists(raw: Option<&str>) -> (bool, bool) {
    match raw.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
        Some("1" | "on" | "true" | "yes") => (true, false),
        Some("auto") => (true, true),
        _ => (false, false),
    }
}

mod adapt;

/// `LARP_DEFER_LISTS=auto` ([`adapt`]).
static AUTO: OnceLock<bool> = OnceLock::new();
/// Whether threads of ours translate what is handed over now (always with
/// `LARP_DEFER_LISTS=1`; as [`adapt`] decides with `auto`).
static DEFERRING: AtomicBool = AtomicBool::new(true);
static ADAPT: Mutex<Option<adapt::Adapt>> = Mutex::new(None);

fn deferring() -> bool {
    DEFERRING.load(Relaxed)
}

/// A frame the title presented (`crate::host`'s meter): with
/// `LARP_DEFER_LISTS=auto`, tells [`adapt`], which may switch who translates.
pub(crate) fn frame(now: std::time::Instant) {
    if !AUTO.get().copied().unwrap_or(false) {
        return;
    }
    let mut adapt = held(&ADAPT);
    let adapt = adapt.get_or_insert_with(|| {
        tracing::info!("deferred lists (auto): trying threads of ours and the title's own in turn");
        adapt::Adapt::new(now)
    });
    let verdict = adapt.frame(now, crate::draw::drawn());
    DEFERRING.store(adapt.defer(), Relaxed);
    if let Some(v) = verdict {
        tracing::info!(
            ours = v.defer,
            pairs = v.pairs,
            ours_better_in = v.wins,
            score_ours_over_titles = format_args!("{:.3}", v.ratio),
            "deferred lists (auto): {} translate for the next {} s",
            if v.defer { "threads of ours" } else { "the title's threads" },
            adapt::HOLD.as_secs(),
        );
    }
}

fn held<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Calls COM `IUnknown::AddRef` (vtable slot 1) on a non-null object pointer.
///
/// # Safety
/// `ptr` must be null or point to a live COM `Object` whose vtable slot 1 is `AddRef`.
#[inline]
unsafe fn com_add_ref(ptr: This) {
    if ptr.is_null() {
        return;
    }
    // SAFETY: every console/host COM object starts with a vtable pointer whose
    // slot 1 is `extern "system" fn(This) -> u32` (`AddRef`).
    let vtable = unsafe { (*ptr).table() };
    let add_ref: extern "system" fn(This) -> u32 = unsafe { std::mem::transmute(*vtable.add(1)) };
    add_ref(ptr);
}

/// Calls COM `IUnknown::Release` (vtable slot 2) on a non-null object pointer.
///
/// # Safety
/// `ptr` must match a prior [`com_add_ref`] call on a live COM `Object`.
#[inline]
unsafe fn com_release(ptr: This) {
    if ptr.is_null() {
        return;
    }
    let vtable = unsafe { (*ptr).table() };
    let release: extern "system" fn(This) -> u32 = unsafe { std::mem::transmute(*vtable.add(2)) };
    release(ptr);
}

fn release_refs(refs: Vec<usize>) {
    for ptr in refs {
        // SAFETY: every entry came from `Front::retain`, which called `com_add_ref`.
        unsafe { com_release(ptr as This) };
    }
}

/// What a title list keeps: the recording being written and its words not
/// handed over yet.
#[derive(Default)]
pub(super) struct Front {
    recording: Option<Arc<Recording>>,
    words: Vec<u64>,
    /// COM objects (`Pipeline`, `Resource`, `Heap`, `Signature`, ...) referenced
    /// by `words` that have been `AddRef`d on the title thread and will move
    /// into [`Recording`]'s `inner.refs` at [`Self::hand_over`].
    refs: Vec<usize>,
    /// Last object retained for this recording (avoids redundant atomics on
    /// repeated binds of the same PSO/heap).
    last_ref: usize,
    closed: bool,
    submitted: bool,
    /// Blocks [`allocate_upload`] handed out while nothing was recorded (the
    /// list closed): kept until the next reset, as without the deferral.
    unrecorded: Vec<Vec<u8>>,
}

impl Drop for Front {
    fn drop(&mut self) {
        self.leave();
    }
}

impl Front {
    /// Pins a COM object pointer (`Pipeline`, `Resource`, `Heap`, `Signature`, ...)
    /// until this recording finishes translating or drops, preventing UAF on
    /// `larp-list-*` translator threads if the title frees the object early.
    #[inline]
    fn retain(&mut self, ptr: This) {
        if self.closed || self.recording.is_none() || ptr.is_null() {
            return;
        }
        let addr = ptr as usize;
        if addr == self.last_ref {
            return;
        }
        // SAFETY: title is actively passing this COM pointer into a list call.
        unsafe { com_add_ref(ptr) };
        self.refs.push(addr);
        self.last_ref = addr;
    }

    /// Lets go of the recording there is: one never submitted is not run
    /// any further (its calls are passed over).
    fn leave(&mut self) {
        if let Some(recording) = self.recording.take()
            && !self.submitted
        {
            recording.abandoned.store(true, Release);
        }
        drop_untranslated_stream(&self.words);
        self.words.clear();
        self.last_ref = 0;
        let refs = std::mem::take(&mut self.refs);
        if !refs.is_empty() {
            release_refs(refs);
        }
    }

    /// Begins a recording, with `pipeline` bound.
    pub(super) fn begin(&mut self, kind: u32, pipeline: This) {
        self.leave();
        let recording = Arc::new(Recording::new(kind));
        self.recording = Some(recording);
        self.unrecorded.clear();
        self.closed = false;
        self.submitted = false;
        self.retain(pipeline);
        self.put(RESET, &[pipeline as u64]);
    }

    #[inline]
    fn put(&mut self, op: u64, args: &[u64]) {
        if self.closed || self.recording.is_none() {
            return;
        }
        self.words.push(op | (args.len() as u64) << 16);
        self.words.extend_from_slice(args);
        if self.words.len() >= chunk() {
            self.hand_over();
        }
    }

    /// [`Self::put`] of some words and then the bytes of some things.
    fn put_with(&mut self, op: u64, args: &[u64], blobs: &[&[u8]]) {
        if self.closed || self.recording.is_none() {
            return;
        }
        let at = self.words.len();
        self.words.push(0);
        self.words.extend_from_slice(args);
        for blob in blobs {
            let from = self.words.len();
            self.words.resize(from + blob.len().div_ceil(8), 0);
            // SAFETY: the words just made hold the bytes; plain data.
            unsafe {
                std::ptr::copy_nonoverlapping(blob.as_ptr(), self.words.as_mut_ptr().add(from).cast(), blob.len())
            };
        }
        let len = (self.words.len() - at - 1) as u64;
        self.words[at] = op | len << 16;
        if self.words.len() >= chunk() {
            self.hand_over();
        }
    }

    fn hand_over(&mut self) {
        let Some(recording) = &self.recording else { return };
        if self.words.is_empty() {
            return;
        }
        let fresh = take_word_buf();
        let words = std::mem::replace(&mut self.words, fresh);
        let refs = std::mem::take(&mut self.refs);
        recording.handed.fetch_add(1, Release);
        let schedule = {
            let mut inner = held(&recording.inner);
            inner.chunks.push_back(words);
            if !refs.is_empty() {
                inner.refs.extend(refs);
            }
            !std::mem::replace(&mut inner.scheduled, true)
        };
        if !schedule {
            // A thread (of ours, or the title's) is on it and takes this
            // chunk too, in order.
            return;
        }
        // Not deferring: translated here, at once, as without the deferral
        // ([`adapt`]). Not while this thread rewrites a global table: the
        // translation would wait for the rewrite it is inside.
        if !deferring() && !REWRITING.get() {
            recording.clone().run_guarded();
            return;
        }
        held(&READY).push_back(recording.clone());
        WORK.notify_one();
    }

    fn close(&mut self) {
        if self.closed {
            return;
        }
        self.put(CLOSE, &[]);
        self.closed = true;
        self.hand_over();
    }
}

/// Streams' memory to use again.
static WORDS: Mutex<Pool> = Mutex::new(Pool::new());

/// The most bytes of streams [`WORDS`] keeps: a stream is usually made with
/// `chunk() + 256` words (5 KiB), so 1,024 of them are 5 MiB. Without a
/// ceiling in bytes, 1,024 streams grown to `16 * CHUNK` words would be kept
/// for good (48 MiB).
const POOL_BYTES: usize = 8 << 20;

/// Streams kept to use again, at most 1,024 and [`POOL_BYTES`].
struct Pool {
    streams: Vec<Vec<u64>>,
    bytes: usize,
}

impl Pool {
    const fn new() -> Self {
        Pool { streams: Vec::new(), bytes: 0 }
    }

    fn take(&mut self) -> Option<Vec<u64>> {
        let s = self.streams.pop()?;
        self.bytes -= s.capacity() * 8;
        Some(s)
    }

    /// Keeps `s` if it fits; else it is freed.
    fn keep(&mut self, mut s: Vec<u64>) {
        let bytes = s.capacity() * 8;
        if self.streams.len() < 1024 && s.capacity() <= 16 * CHUNK && self.bytes + bytes <= POOL_BYTES {
            s.clear();
            self.bytes += bytes;
            self.streams.push(s);
        }
    }
}

/// Thread-local word-buffer cache so recording & translator threads recycle
/// 384-word chunks without hitting the global `WORDS` mutex on every hand-over.
const TLS_WORDS_MAX: usize = 8;
const TLS_WORDS_BATCH: usize = 4;

thread_local! {
    static TLS_WORDS: std::cell::RefCell<Vec<Vec<u64>>> = const { std::cell::RefCell::new(Vec::new()) };
}

fn take_word_buf() -> Vec<u64> {
    if let Ok(Some(buf)) = TLS_WORDS.try_with(|c| c.borrow_mut().pop()) {
        return buf;
    }
    let mut pulled = [const { None }; TLS_WORDS_BATCH];
    let mut n = 0;
    {
        let mut pool = held(&WORDS);
        while n < TLS_WORDS_BATCH {
            if let Some(s) = pool.take() {
                pulled[n] = Some(s);
                n += 1;
            } else {
                break;
            }
        }
    }
    if n == 0 {
        return Vec::with_capacity(chunk() + 256);
    }
    let first = pulled[0].take().unwrap();
    if n > 1 {
        let _ = TLS_WORDS.try_with(|c| {
            let mut local = c.borrow_mut();
            for slot in &mut pulled[1..n] {
                if let Some(s) = slot.take() {
                    local.push(s);
                }
            }
        });
    }
    first
}

fn give_back(streams: Vec<Vec<u64>>) {
    if streams.is_empty() {
        return;
    }
    let mut spill = Vec::new();
    let kept_local = TLS_WORDS.try_with(|c| {
        let mut local = c.borrow_mut();
        for mut s in streams {
            if s.capacity() <= 16 * CHUNK && local.len() < TLS_WORDS_MAX {
                s.clear();
                local.push(s);
            } else {
                spill.push(s);
            }
        }
    });
    if kept_local.is_err() || !spill.is_empty() {
        let mut words = held(&WORDS);
        for s in spill {
            words.keep(s);
        }
    }
}

/// Recordings with words to translate, waiting for a thread.
static READY: Mutex<VecDeque<Arc<Recording>>> = Mutex::new(VecDeque::new());
static WORK: Condvar = Condvar::new();


/// Lists of ours no recording uses.
static BACKS: Mutex<Vec<usize>> = Mutex::new(Vec::new());

/// A title list's calls, handed over in chunks, and the list of ours they
/// are made on.
pub(crate) struct Recording {
    kind: u32,
    inner: Mutex<Inner>,
    /// Translated to its end.
    done: AtomicBool,
    /// Number of threads currently waiting on [`Self::moved`]; avoids calling
    /// `Condvar::notify_all()` on every chunk when no submitter is waiting.
    waiters: std::sync::atomic::AtomicU32,
    /// Mirror of `inner.back` for lock-free reads once created.
    back_ptr: std::sync::atomic::AtomicUsize,
    /// Told when chunks are translated and when it is done.
    moved: Condvar,
    abandoned: AtomicBool,
    /// Chunks handed over, and translated.
    handed: AtomicU64,
    translated: AtomicU64,
}

#[derive(Default)]
struct Inner {
    chunks: VecDeque<Vec<u64>>,
    /// Streams translated (commands may name places in them until the end).
    kept: Vec<Vec<u64>>,
    /// COM objects (`This`) pinned via `AddRef` for the duration of this
    /// recording; released after `CLOSE` finishes translating or on `Drop`.
    refs: Vec<usize>,
    /// It is among [`READY`] or being translated.
    scheduled: bool,
    /// The list of ours (0: none yet).
    back: usize,
    /// That list was closed by the stream.
    closed: bool,
}

impl Recording {
    fn new(kind: u32) -> Self {
        Recording {
            kind,
            inner: Mutex::default(),
            done: AtomicBool::new(false),
            waiters: std::sync::atomic::AtomicU32::new(0),
            back_ptr: std::sync::atomic::AtomicUsize::new(0),
            moved: Condvar::new(),
            abandoned: AtomicBool::new(false),
            handed: AtomicU64::new(0),
            translated: AtomicU64::new(0),
        }
    }

    fn done(&self) -> bool {
        self.done.load(Acquire)
    }

    /// The list of ours it went to (null: none yet).
    fn back(&self) -> This {
        let p = self.back_ptr.load(Acquire);
        if p != 0 {
            return p as This;
        }
        held(&self.inner).back as This
    }

    /// Takes it out of [`READY`] if no thread has taken it yet: the caller
    /// translates it ([`Self::run`]).
    fn claim(self: &Arc<Self>) -> bool {
        let mut ready = held(&READY);
        match ready.iter().position(|r| Arc::ptr_eq(r, self)) {
            Some(i) => {
                ready.remove(i);
                true
            }
            None => false,
        }
    }

    /// Waits until the chunks handed over so far are translated (and with
    /// `whole`, until it is done); translates it here if no thread of ours
    /// has taken it.
    fn wait(self: &Arc<Self>, whole: bool) {
        let target = self.handed.load(Acquire);
        let mut _awaiting: Option<AwaitingTranslators> = None;
        loop {
            let finished = if whole { self.done() } else { self.translated.load(Acquire) >= target };
            if finished {
                return;
            }
            if self.claim() {
                self.run_guarded();
                continue;
            }
            let inner = held(&self.inner);
            let finished = if whole { self.done() } else { self.translated.load(Acquire) >= target };
            if finished {
                return;
            }
            let _ = _awaiting.get_or_insert_with(AwaitingTranslators::begin);
            self.waiters.fetch_add(1, AcqRel);
            // (Timed: a chunk handed after the check is told too, but a
            // claim of ours races the thread that takes it.)
            let res = self.moved.wait_timeout(inner, std::time::Duration::from_millis(2));
            self.waiters.fetch_sub(1, Release);
            drop(res);
        }
    }

    fn run_guarded(self: &Arc<Self>) {
        if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.run())).is_err() {
            crate::host::fail(format_args!("a thread that translates lists panicked"));
        }
    }

    /// Translates what there is. Combines recording the previous chunk's
    /// completion with popping the next chunk under a single `self.inner` lock.
    fn run(self: &Arc<Self>) {
        let mut prev: Option<(Vec<u64>, bool)> = None;
        let mut back: This = std::ptr::null();
        loop {
            let (chunk, wake_done) = {
                let mut inner = held(&self.inner);
                if let Some((done_chunk, closed)) = prev.take() {
                    inner.kept.push(done_chunk);
                    self.translated.fetch_add(1, Release);
                    let wake = self.waiters.load(Acquire) != 0;
                    if closed {
                        inner.closed = true;
                        let kept = std::mem::take(&mut inner.kept);
                        let next_chunk = inner.chunks.pop_front();
                        let refs = if next_chunk.is_none() {
                            inner.scheduled = false;
                            std::mem::take(&mut inner.refs)
                        } else {
                            Vec::new()
                        };
                        self.done.store(true, Release);
                        drop(inner);
                        if wake {
                            self.moved.notify_all();
                        }
                        give_back(kept);
                        if !refs.is_empty() {
                            release_refs(refs);
                        }
                        let Some(next_chunk) = next_chunk else {
                            return;
                        };
                        prev = Some((next_chunk, false));
                        // Re-enter with `next_chunk` already popped below.
                        let (c, _) = prev.take().unwrap();
                        (c, false)
                    } else {
                        let next_chunk = inner.chunks.pop_front();
                        if next_chunk.is_none() {
                            inner.scheduled = false;
                            drop(inner);
                            if wake {
                                self.moved.notify_all();
                            }
                            return;
                        }
                        (next_chunk.unwrap(), wake)
                    }
                } else {
                    let Some(chunk) = inner.chunks.pop_front() else {
                        inner.scheduled = false;
                        let wake = self.waiters.load(Acquire) != 0;
                        drop(inner);
                        if wake {
                            self.moved.notify_all();
                        }
                        return;
                    };
                    if inner.back == 0 {
                        let b = back_list(self.kind) as usize;
                        inner.back = b;
                        self.back_ptr.store(b, Release);
                    }
                    back = inner.back as This;
                    (chunk, false)
                }
            };
            if wake_done {
                self.moved.notify_all();
            }
            // (A global table is read under [`reading`], at each draw.)
            let (_calls, closed) = translate(back, &chunk, &self.abandoned);
            prev = Some((chunk, closed));
        }
    }
}

impl Drop for Recording {
    fn drop(&mut self) {
        let inner = self.inner.get_mut().unwrap_or_else(|e| e.into_inner());
        for chunk in &inner.chunks {
            drop_untranslated_stream(chunk);
        }
        give_back(inner.chunks.drain(..).chain(std::mem::take(&mut inner.kept)).collect());
        if inner.back != 0 {
            if !inner.closed {
                // Left in the middle.
                super::close(inner.back as This);
            }
            const BACKS_MOST: usize = 256;
            let keep = {
                let mut backs = held(&BACKS);
                (backs.len() < BACKS_MOST).then(|| backs.push(inner.back)).is_some()
            };
            if !keep {
                // SAFETY: `back_list` made it with `Box::into_raw`; nobody uses it.
                unsafe { drop(Box::from_raw(inner.back as *mut List)) };
            }
        }
        let refs = std::mem::take(&mut inner.refs);
        if !refs.is_empty() {
            release_refs(refs);
        }
    }
}

/// A list of ours, closed (opened by its stream's first call, a reset).
/// One kept is taken only if its host list is of the type `kind`'s queue
/// takes ([`compute_for`]).
fn back_list(kind: u32) -> This {
    let compute = compute_for(kind);
    let kept = {
        let mut backs = held(&BACKS);
        let at = backs.iter().rposition(|&back| {
            // SAFETY: a list of ours nobody uses.
            let host = unsafe { &(*(back as *const List)).host };
            host.as_ref().is_some_and(|host| host.compute == compute)
        });
        at.map(|at| backs.swap_remove(at))
    };
    if let Some(back) = kept {
        // SAFETY: a list of ours nobody uses.
        unsafe { (*(back as *mut List)).kind = kind };
        return back as This;
    }
    Box::into_raw(super::back_list_boxed(kind)).cast_const().cast()
}

thread_local! {
    /// This thread is one of ours that translates.
    static TRANSLATOR: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn threads() -> usize {
    if let Ok(raw) = std::env::var("LARP_THIN_THREADS")
        && let Ok(n) = raw.trim().parse::<usize>()
        && n >= 1
    {
        return n.min(MOST_THREADS);
    }
    let cpus = std::thread::available_parallelism().map_or(8, |n| n.get());
    // Empirical 6C/12T A/B benchmark (Ryzen 6C/12T city pure-CPU): 6 translators
    // hit 43.00 median FPS (23.30 ms, cpu_med 6.00 ms) vs 40.80 FPS with 10
    // (+2.20 FPS / +5.4%) because 10 translators oversubscribe 6 physical cores
    // alongside the Xbox title threads. Half logical cores (6 on 12T, 8 on 16T+)
    // keeps both title and translator threads off each other's cores.
    (cpus / 2).clamp(2, 8)
}

fn start() {
    let n = threads();
    let boost_prio = !matches!(
        std::env::var("LARP_THIN_PRIORITY").ok().as_deref().map(str::trim),
        Some("0" | "normal" | "off" | "NORMAL" | "OFF")
    );
    let fast_cores = matches!(
        std::env::var("LARP_THIN_CORES").ok().as_deref().map(str::trim),
        Some("1" | "fast" | "pcores" | "FAST" | "PCORES")
    );
    for i in 0..n {
        let worker = move || {
            TRANSLATOR.set(true);
            SHARD.set(i.min(MOST_THREADS - 1));
            if fast_cores {
                crate::host::frame_thread();
            }
            if boost_prio {
                crate::host::disable_thread_power_throttling();
                // SAFETY: plain call on our own translator thread.
                unsafe {
                    use windows::Win32::System::Threading::{
                        GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL,
                    };
                    let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
                }
            }
            loop {
                let recording = {
                    let mut ready = held(&READY);
                    loop {
                        if let Some(r) = ready.pop_front() {
                            break r;
                        }
                        ready = WORK.wait(ready).unwrap_or_else(|e| e.into_inner());
                    }
                };
                recording.run_guarded();
            }
        };
        if let Err(e) = std::thread::Builder::new().name(format!("larp-list-{i}")).spawn(worker) {
            tracing::warn!(error = %e, "deferred lists: a thread less to translate them");
        }
    }
    tracing::info!(
        threads = n,
        priority = if boost_prio { "above_normal" } else { "normal" },
        cores = if fast_cores { "fast" } else { "all" },
        "deferred lists: list calls are written down and translated by threads of ours (LARP_DEFER_LISTS=1, or auto: as tried)"
    );
}

/// The front of a title list whose calls are written down.
fn front<'a>(this: This) -> &'a mut Front {
    // SAFETY: the title passes one of our lists; a list is recorded by one
    // thread at a time.
    unsafe { &mut (*this.cast_mut().cast::<List>()).thin }
}

/// Whether `this` is a title list whose calls are written down.
pub(crate) fn is_front(this: This) -> bool {
    if this.is_null() {
        return false;
    }
    // SAFETY: an object whose first field is its function table.
    let table = unsafe { this.cast::<*const ()>().read() };
    table == super::THIN_FUNCTIONS.0.as_ptr().cast() || table == super::NEWER_THIN_FUNCTIONS.0.as_ptr().cast()
}

/// The list of ours to use for `this` now, for a call made outside the
/// stream (a method not written down, an upscaler's or a ray tracing
/// build's recording): what was handed over before is translated first, so
/// the call takes its place in order. `this` itself if it is not a title
/// list written down; null if it has no recording.
pub(crate) fn for_external(this: This) -> This {
    if !is_front(this) {
        return this;
    }
    let front = front(this);
    front.hand_over();
    let Some(recording) = front.recording.clone() else {
        return std::ptr::null();
    };
    recording.wait(false);
    recording.back()
}

/// Whether `this` is an active, open thin front list that can accept a
/// deferred external operation via [`defer_external_with`].
pub(crate) fn can_defer_external(this: This) -> bool {
    if !is_front(this) {
        return false;
    }
    let f = front(this);
    !f.closed && f.recording.is_some()
}

/// Records an external operation (`call` with `payload`) into a thin list's
/// stream so the list's translator thread runs it in exact command order on
/// the host-backed list without blocking the title thread in [`for_external`].
/// Returns `Ok(())` if deferred; returns `Err(payload)` if `this` is not an
/// active, open thin front list.
pub(crate) fn defer_external_with<T: Send + 'static>(
    this: This,
    retain: &[This],
    payload: T,
    call: fn(This, T),
) -> Result<(), T> {
    if !is_front(this) {
        return Err(payload);
    }
    let f = front(this);
    if f.closed || f.recording.is_none() {
        return Err(payload);
    }
    for &ptr in retain {
        f.retain(ptr);
    }
    let boxed = Box::new(External(Box::new(move |list| call(list, payload))));
    f.put(EXTERNAL, &[Box::into_raw(boxed) as u64]);
    Ok(())
}

/// Records a prepared ray-tracing batch item onto an open thin list so
/// [`translate`] can coalesce consecutive `RT_RECORD` entries into one wave.
pub(crate) fn defer_rt_record(
    this: This,
    payload: Box<crate::rt::PreparedRecord>,
) -> Result<(), Box<crate::rt::PreparedRecord>> {
    if !is_front(this) {
        return Err(payload);
    }
    let f = front(this);
    if f.closed || f.recording.is_none() {
        return Err(payload);
    }
    let boxed = Box::new(RtRecord {
        record: Some(payload),
        #[cfg(test)]
        on_drop: None,
        #[cfg(test)]
        tag: 0,
    });
    f.put(RT_RECORD, &[Box::into_raw(boxed) as u64]);
    Ok(())
}

/// The list a submission of `this` will name in its place ([`submitted`]):
/// the list of ours of its recording so far (no wait), else `this`.
pub(crate) fn submitted_as(this: This) -> This {
    if !is_front(this) {
        return this;
    }
    match &front(this).recording {
        Some(recording) => recording.back(),
        None => this,
    }
}

/// The lists of ours for the title lists of a submission, in order, each
/// translated to its end (lists not written down as they are).
///
/// Batch-aware submission drain (VODKA Wave 8): closes and marks every front
/// list in the batch upfront, promotes still-queued recordings of this
/// blocking submission to the front of [`READY`] ahead of next-frame lists,
/// and lets the submitting thread steal & translate any queued recording in
/// the batch before ever sleeping on a condvar.
pub(crate) fn submitted(lists: &[This]) -> Vec<This> {
    let thin_t0 = std::time::Instant::now();
    let mut out = Vec::with_capacity(lists.len());
    let mut slots: Vec<Option<Arc<Recording>>> = Vec::with_capacity(lists.len());
    let mut pending: Vec<Arc<Recording>> = Vec::new();
    for &l in lists {
        if !is_front(l) {
            out.push(l);
            slots.push(None);
            continue;
        }
        let front = front(l);
        front.close();
        front.submitted = true;
        if let Some(recording) = front.recording.clone() {
            if !recording.done() {
                pending.push(recording.clone());
            }
            out.push(std::ptr::null());
            slots.push(Some(recording));
        }
    }
    if !pending.is_empty() {
        // Promote every queued recording in this blocking submission to the
        // front of `READY` (preserving batch order) and immediately claim one
        // for this thread if available.
        let mut first_claimed: Option<Arc<Recording>> = None;
        {
            let mut ready = held(&READY);
            if !ready.is_empty() {
                let mut promoted: Vec<Arc<Recording>> = Vec::new();
                for rec in &pending {
                    if !rec.done()
                        && let Some(pos) = ready.iter().position(|r| Arc::ptr_eq(r, rec))
                        && let Some(r) = ready.remove(pos)
                    {
                        promoted.push(r);
                    }
                }
                if let Some((first, rest)) = promoted.split_first() {
                    first_claimed = Some(first.clone());
                    for r in rest.iter().rev() {
                        ready.push_front(r.clone());
                    }
                }
            }
        }
        if let Some(rec) = first_claimed {
            rec.run_guarded();
        }
        // Drain all remaining incomplete recordings: prefer stealing any
        // queued item in this batch over sleeping on an in-flight item.
        loop {
            pending.retain(|r| !r.done());
            if pending.is_empty() {
                break;
            }
            let claimed = {
                let mut ready = held(&READY);
                let mut found = None;
                for rec in &pending {
                    if let Some(pos) = ready.iter().position(|r| Arc::ptr_eq(r, rec)) {
                        found = ready.remove(pos);
                        break;
                    }
                }
                found
            };
            if let Some(rec) = claimed {
                rec.run_guarded();
                continue;
            }
            // Bounded spin before sleeping on the Condvar: micro-recordings
            // finishing within a few microseconds avoid a 50–500 µs kernel wakeup.
            let target = &pending[0];
            for _ in 0..256 {
                if target.done() {
                    break;
                }
                std::hint::spin_loop();
            }
            // All remaining recordings are actively running on `larp-list-*`
            // threads; wait briefly on the first one.
            if !target.done() {
                let inner = held(&target.inner);
                if !target.done() {
                    target.waiters.fetch_add(1, AcqRel);
                    let res = target.moved.wait_timeout(inner, std::time::Duration::from_millis(1));
                    target.waiters.fetch_sub(1, Release);
                    drop(res);
                }
            }
        }
    }
    let mut final_out = Vec::with_capacity(out.len());
    for (i, slot) in slots.into_iter().enumerate() {
        match slot {
            None => final_out.push(out[i]),
            Some(recording) => {
                let back = recording.back();
                if !back.is_null() {
                    final_out.push(back);
                }
            }
        }
    }
    crate::host::note_hitch_us(crate::host::HITCH_THIN_WAIT, thin_t0.elapsed().as_micros() as u64);
    final_out
}

/// Before the title rewrites a global block's table (once a frame): while the
/// returned guard lives, each persistent table this thread writes is kept from
/// the draws being translated, from its first write on ([`table_writing`]).
/// The caller lets one rewrite run at a time (the front end's lock): a rewrite
/// takes tables' locks in the order it writes them. (Waiting first for
/// everything handed over to be translated cost the title's threads ~119 ms a
/// frame at a heavy spot.)
pub(crate) fn drain() -> Option<Rewriting> {
    on().then(Rewriting::begin)
}

/// The title's persistent tables: 62 global blocks, two frame halves each. A
/// set of them is a `u128`; more tables would share locks.
const TABLES: usize = 128;

/// Per persistent table, a lock per translating thread (and one for the
/// others), each on its own cache line: a draw being translated reads a table
/// under its thread's ([`reading`]); a rewrite takes them all. With one lock
/// for all tables every draw stayed out of any rewrite: in a trace of a heavy
/// spot, seven or eight of eight translating threads stood at it a quarter of
/// the time a submission waited for them. A draw holds one table's lock at a
/// time and waits for no other, so a rewrite may take them in any order.
#[repr(align(64))]
struct Shard(std::sync::RwLock<()>);
const SHARDS: usize = MOST_THREADS + 1;
static LOCKS: [[Shard; SHARDS]; TABLES] = [const { [const { Shard(std::sync::RwLock::new(())) }; SHARDS] }; TABLES];

/// The locks a table has in use: one for each translating thread and one for
/// the others.
fn lanes() -> usize {
    static LANES: OnceLock<usize> = OnceLock::new();
    *LANES.get_or_init(|| threads().min(MOST_THREADS) + 1)
}

thread_local! {
    /// This thread's lock of each table.
    static SHARD: std::cell::Cell<usize> = const { std::cell::Cell::new(MOST_THREADS) };
    /// A rewrite is under way on this thread (what it hands over then goes to
    /// threads of ours, whatever [`adapt`] says), the tables it has locked,
    /// and their locks.
    static REWRITING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static LOCKED: std::cell::Cell<u128> = const { std::cell::Cell::new(0) };
    static HELD: std::cell::RefCell<Vec<std::sync::RwLockWriteGuard<'static, ()>>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// A rewrite of a global table under way on this thread (not `Send`: the locks
/// it takes are the thread's).
pub(crate) struct Rewriting(std::marker::PhantomData<*const ()>);

impl Rewriting {
    fn begin() -> Self {
        REWRITING.set(true);
        Rewriting(std::marker::PhantomData)
    }
}

impl Drop for Rewriting {
    fn drop(&mut self) {
        REWRITING.set(false);
        LOCKED.set(0);
        HELD.with_borrow_mut(Vec::clear);
    }
}

/// Whether this thread is rewriting a global table.
pub(crate) fn rewriting() -> bool {
    REWRITING.get()
}

/// Persistent table `i` is about to be written on this thread: in a rewrite,
/// no draw reads it until the rewrite ends.
pub(crate) fn table_writing(i: u32) {
    if i as usize >= TABLES {
        // Tables past the locks' count share them (more waiting, no lock missed): said once.
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| tracing::info!(table = i, locks = TABLES, "deferred lists: a table past the lock count; it shares a lock"));
    }
    let table = i as usize % TABLES;
    if !REWRITING.get() || LOCKED.get() >> table & 1 != 0 {
        return;
    }
    HELD.with_borrow_mut(|held| {
        held.extend(LOCKS[table][..lanes()].iter().map(|s| s.0.write().unwrap_or_else(|e| e.into_inner())));
    });
    LOCKED.set(LOCKED.get() | 1 << table);
}

/// Around a draw's reading of persistent table `i` (`crate::draw`), with
/// calls written down: not while it is rewritten.
pub(crate) fn reading(i: u32) -> Option<std::sync::RwLockReadGuard<'static, ()>> {
    if !on() {
        return None;
    }
    let lane = SHARD.get().min(lanes() - 1);
    Some(LOCKS[i as usize % TABLES][lane].0.read().unwrap_or_else(|e| e.into_inner()))
}

// ---------------------------------------------------------------------------
// The words of a call.

/// An argument as a word.
trait Word: Copy {
    fn word(self) -> u64;
    fn unword(w: u64) -> Self;
    /// Retain any COM object pointer carried by this argument.
    #[inline]
    fn retain(self, _front: &mut Front) {}
}
macro_rules! words {
    ($($t:ty),*) => { $(impl Word for $t {
        #[inline]
        fn word(self) -> u64 { self as u64 }
        #[inline]
        fn unword(w: u64) -> Self { w as $t }
    })* };
}
words!(u8, u32, i32, u64);
impl Word for This {
    #[inline]
    fn word(self) -> u64 {
        self as u64
    }
    #[inline]
    fn unword(w: u64) -> Self {
        w as This
    }
    #[inline]
    fn retain(self, front: &mut Front) {
        front.retain(self);
    }
}
impl Word for f32 {
    #[inline]
    fn word(self) -> u64 {
        u64::from(self.to_bits())
    }
    #[inline]
    fn unword(w: u64) -> Self {
        f32::from_bits(w as u32)
    }
}

/// The methods whose arguments are all plain values: the one the title
/// calls, and the call made of it later.
macro_rules! plain {
    ($($op:ident $name:ident = $was:path, ($($a:ident: $t:ty),*);)*) => {
        #[allow(clippy::upper_case_acronyms, non_camel_case_types)]
        #[repr(u64)]
        enum Plain { $($op),* , END }
        $(extern "system" fn $name(this: This $(, $a: $t)*) {
            let f = front(this);
            $(Word::retain($a, f);)*
            f.put(Plain::$op as u64, &[$(Word::word($a)),*]);
        })*
        /// Whether `op` was one of them; made on `list`.
        #[inline]
        fn run_plain(op: u64, list: This, w: &[u64]) -> bool {
            match op {
                $(n if n == Plain::$op as u64 => {
                    let mut words = w.iter();
                    $(let $a: $t = Word::unword(words.next().copied().unwrap_or(0));)*
                    let _ = words;
                    let _ = $was(list $(, $a)*);
                })*
                _ => return false,
            }
            true
        }
    };
}

plain! {
    TOPOLOGY topology = state::topology, (v: u32);
    STENCIL_REF stencil_ref = state::stencil_ref, (v: u32);
    DEPTH_BOUNDS depth_bounds = state::depth_bounds, (min: f32, max: f32);
    QUAD_MASK quad_mask = state::quad_mask, (mask: u64);
    COMPUTE_CONSTANT compute_constant = state::compute_constant, (slot: u32, value: u32, offset: u32);
    GRAPHICS_CONSTANT graphics_constant = state::graphics_constant, (slot: u32, value: u32, offset: u32);
    COMPUTE_VIEW compute_view = state::compute_view, (slot: u32, address: u64);
    GRAPHICS_VIEW graphics_view = state::graphics_view, (slot: u32, address: u64);
    SET_PIPELINE set_pipeline = super::set_pipeline, (pipeline: This);
    DRAW draw = state::draw, (vertices: u32, instances: u32, first: u32, first_instance: u32);
    DRAW_INDEXED draw_indexed = state::draw_indexed, (indices: u32, instances: u32, first: u32, base: i32, first_instance: u32);
    DISPATCH dispatch = state::dispatch, (x: u32, y: u32, z: u32);
    DISPATCH_X dispatch_x = super::dispatch_x, (x: u32, y: u32, z: u32, flags: u32);
    DISPATCH_MESH dispatch_mesh = state::dispatch_mesh, (x: u32, y: u32, z: u32);
    DISPATCH_MESH_X dispatch_mesh_x = state::dispatch_mesh_x, (x: u32, flags: u64, indirect: u64, payload: u64);
    COPY_BUFFER copy_buffer_region = super::copy_buffer_region, (dst: This, dst_offset: u64, src: This, src_offset: u64, len: u64);
    COPY_RESOURCE copy_resource = super::copy_resource, (dst: This, src: This);
    COPY_RESOURCE_X copy_resource_x = super::copy_resource_x, (dst: This, src: This, flags: u32);
    COPY_MEMORY copy_memory = super::copy_memory, (dst: u64, src: u64, len: u64, flags: u32);
    RESOLVE resolve = super::resolve, (dst: This, dst_sub: u32, src: This, src_sub: u32, format: u32);
    BEGIN_QUERY begin_query = super::begin_query, (heap: This, kind: u32, index: u32);
    END_QUERY end_query = super::end_query, (heap: This, kind: u32, index: u32);
    RESOLVE_QUERIES resolve_queries = super::resolve_queries, (heap: This, kind: u32, first: u32, count: u32, buffer: This, offset: u64);
    EXECUTE_INDIRECT execute_indirect = super::execute_indirect, (signature: This, max: u32, arguments: This, offset: u64, count: This, count_offset: u64);
    WRITE32 write32 = super::write32, (address: u64, value: u32, flush: u32, flags: u32);
    WRITE64 write64 = super::write64, (address: u64, value: u64, flush: u32, flags: u32);
    WAIT_VALUE wait_value = super::wait_value, (address: u64, comparison: u32, reference: u32, mask: u32, flags: u32);
    WAIT_VALUE64 wait_value64 = super::wait_value64, (address: u64, comparison: u32, reference: u64, flags: u32);
    SYNC_CACHE sync_cache = super::sync_cache, (flags: u32, control: u32, address: u64, size: u64);
    SYNC_WAIT sync_wait = super::sync_wait, (flags: u32, control: u32, address: u64, size: u64);
}

const fn after(n: u64) -> u64 {
    Plain::END as u64 + n
}
const RESET: u64 = after(0);
const CLOSE: u64 = after(1);
const UPLOAD: u64 = after(2);
const BARRIER: u64 = after(3);
const BARRIER_GROUPS: u64 = after(4);
const VIEWPORTS: u64 = after(5);
const SCISSORS: u64 = after(6);
const BLEND_FACTOR: u64 = after(7);
const HEAPS: u64 = after(8);
const COMPUTE_CONSTANTS: u64 = after(9);
const GRAPHICS_CONSTANTS: u64 = after(10);
const INDEX_BUFFER: u64 = after(11);
const VERTEX_BUFFERS: u64 = after(12);
const TARGETS: u64 = after(13);
const CLEAR_RTV: u64 = after(14);
const CLEAR_DSV: u64 = after(15);
const COPY_TEXTURE: u64 = after(16);
const TABLE: u64 = after(17);
const ROOT_VIEW: u64 = after(18);
// after(19) .. after(21): UAV clears and discards, recorded where the list has them (not in this line:
// its list table leaves those methods unimplemented, so they are not written down).
const EXTERNAL: u64 = after(22);
const RT_RECORD: u64 = after(23);
const SHADING_RATE: u64 = after(24);

/// An external operation queued onto a thin stream by [`defer_external_with`].
struct External(Box<dyn FnOnce(This) + Send>);

/// A prepared ray-tracing build record queued onto a thin stream by [`defer_rt_record`].
struct RtRecord {
    record: Option<Box<crate::rt::PreparedRecord>>,
    #[cfg(test)]
    on_drop: Option<std::sync::Arc<AtomicBool>>,
    #[cfg(test)]
    tag: u32,
}

#[cfg(test)]
impl Drop for RtRecord {
    fn drop(&mut self) {
        if let Some(flag) = &self.on_drop {
            flag.store(true, Release);
        }
    }
}

fn drop_untranslated_stream(stream: &[u64]) {
    let mut i = 0;
    while i < stream.len() {
        let (op, len) = (stream[i] & 0xffff, (stream[i] >> 16) as usize);
        let w = &stream[i + 1..(i + 1 + len).min(stream.len())];
        i += 1 + len;
        if op == UPLOAD && !w.is_empty() {
            // SAFETY: made by `allocate_upload`, named once, never translated.
            unsafe { drop(Box::from_raw(w[0] as *mut Upload)) };
        } else if op == EXTERNAL && !w.is_empty() {
            // SAFETY: made by `defer_external_with`, named once, never translated.
            unsafe { drop(Box::from_raw(w[0] as *mut External)) };
        } else if op == RT_RECORD && !w.is_empty() {
            // SAFETY: made by `defer_rt_record`, named once, never translated.
            unsafe { drop(Box::from_raw(w[0] as *mut RtRecord)) };
        }
    }
}

/// The bytes of `count` things at `items` (none if null).
fn bytes_of<'a, T>(items: *const T, count: usize) -> &'a [u8] {
    if items.is_null() || count == 0 {
        return &[];
    }
    // SAFETY: the title passes `count` items.
    unsafe { std::slice::from_raw_parts(items.cast(), count * size_of::<T>()) }
}

/// Where the things are in a stream (null for none).
fn at<T>(w: &[u64], from: usize, count: usize) -> *const T {
    if count == 0 || from >= w.len() { std::ptr::null() } else { w[from..].as_ptr().cast() }
}

/// [`at`] where an empty array is not null.
fn at_or<T>(w: &[u64], from: usize) -> *const T {
    // SAFETY: at most one past the end.
    unsafe { w.as_ptr().add(from.min(w.len())).cast() }
}

/// A render target or depth view's record: as large as `RtvRecord` (the
/// title's view slots are 128 bytes apart).
const RECORD: usize = size_of::<crate::descriptor::RtvRecord>().div_ceil(8);
fn record(handle: u64) -> [u64; RECORD] {
    let mut words = [0u64; RECORD];
    if handle != 0 {
        // SAFETY: a view slot the title passes (larger than a record).
        unsafe {
            std::ptr::copy_nonoverlapping(
                handle as *const u8,
                words.as_mut_ptr().cast(),
                size_of::<crate::descriptor::RtvRecord>(),
            )
        };
    }
    words
}

// ---------------------------------------------------------------------------
// The methods that write their calls down.

extern "system" fn list_close(this: This) -> HRESULT {
    front(this).close();
    S_OK
}
extern "system" fn list_reset(this: This, allocator: This, pipeline: This) -> HRESULT {
    if allocator.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: the title passes one of our lists.
    let kind = unsafe { (*this.cast::<List>()).kind };
    front(this).begin(kind, pipeline);
    S_OK
}
extern "system" fn list_reset_x(this: This, allocator: This, pipeline: This, _flags: u32) -> HRESULT {
    list_reset(this, allocator, pipeline)
}

/// A block handed out by [`allocate_upload`]: ours until the list of ours
/// takes it (its stream's `UPLOAD`).
struct Upload(Vec<u8>, u64, u64);

/// As [`super::allocate_upload`]: the block is made now (the title writes
/// it at once); the list of ours keeps it and its state is told its range
/// in order.
extern "system" fn allocate_upload(this: This, size: u32, alignment: u32) -> *mut u8 {
    let (size, align) = (u64::from(size), (alignment as usize).max(16));
    let Some(len) = usize::try_from(size).ok().and_then(|s| s.checked_add(align)) else {
        return std::ptr::null_mut();
    };
    if this.is_null() || !align.is_power_of_two() {
        return std::ptr::null_mut();
    }
    let f = front(this);
    let mut block = vec![0u8; len];
    let start = block.as_mut_ptr();
    // SAFETY: the offset is below `align`, so `size` bytes fit after it.
    let place = unsafe { start.add(start.align_offset(align)) };
    if f.closed || f.recording.is_none() {
        // Not null: without the deferral a block is handed out whatever the
        // list's state, and the title reads through what it is given.
        f.unrecorded.push(block);
        return place;
    }
    // (Moving the vector keeps its heap block where it is.)
    let upload = Box::new(Upload(block, place as u64, size));
    f.put(UPLOAD, &[Box::into_raw(upload) as u64]);
    place
}

extern "system" fn barrier(this: This, count: u32, barriers: *const Barrier) -> u32 {
    if !barriers.is_null() {
        let f = front(this);
        // SAFETY: the title passes `count` barriers.
        let slice = unsafe { std::slice::from_raw_parts(barriers, count as usize) };
        for b in slice {
            f.retain(b.first);
            if b.kind == 1 {
                f.retain(b.second as This);
            }
        }
        f.put_with(BARRIER, &[u64::from(count)], &[bytes_of(barriers, count as usize)]);
    }
    0
}

/// `D3D12_BARRIER_GROUP` as the title builds it (`crate::barriers`): its
/// records' size by kind (global, texture, buffer).
#[repr(C)]
#[derive(Clone, Copy)]
struct Group {
    kind: u32,
    count: u32,
    records: *const u8,
}
const _: () = assert!(size_of::<Group>() == 16);
fn group_record_size(kind: u32) -> Option<usize> {
    match kind {
        0 => Some(16),
        1 => Some(64),
        2 => Some(40),
        _ => None,
    }
}
/// The most groups and records a call has (as `crate::barriers` reads them).
const MOST_GROUPS: u32 = 256;
const MOST_RECORDS: u32 = 1024;

/// The groups and their records copied: `(count, carried)`, then per group
/// its kind and count, then the records. Not carried (a group of a kind
/// unknown, too many): null groups, which `crate::barriers` takes as a full
/// barrier.
extern "system" fn barrier_groups(this: This, count: u32, groups: *const u8) {
    let carried = !groups.is_null() && count > 0 && count <= MOST_GROUPS && {
        // SAFETY: the title passes `count` groups.
        let gs = unsafe { std::slice::from_raw_parts(groups.cast::<Group>(), count as usize) };
        gs.iter().all(|g| {
            group_record_size(g.kind).is_some() && (g.count == 0 || (!g.records.is_null() && g.count <= MOST_RECORDS))
        })
    };
    if !carried {
        front(this).put(BARRIER_GROUPS, &[u64::from(count), 0]);
        return;
    }
    // SAFETY: as above.
    let gs = unsafe { std::slice::from_raw_parts(groups.cast::<Group>(), count as usize) };
    let f = front(this);
    let mut heads: Vec<u64> = Vec::with_capacity(gs.len());
    let mut blobs: Vec<&[u8]> = Vec::with_capacity(gs.len());
    for g in gs {
        heads.push(u64::from(g.kind) | u64::from(g.count) << 32);
        let size = group_record_size(g.kind).unwrap_or(0);
        let bytes = bytes_of(g.records, size * g.count as usize);
        // Retain every `ID3D12Resource*` referenced by texture (offset 24, stride 64)
        // or buffer (offset 16, stride 40) barrier records.
        let res_off = match g.kind {
            1 => Some(24usize),
            2 => Some(16usize),
            _ => None,
        };
        if let Some(off) = res_off
            && size >= off + size_of::<usize>()
        {
            for rec in bytes.chunks_exact(size) {
                let raw = usize::from_ne_bytes(rec[off..off + size_of::<usize>()].try_into().unwrap());
                f.retain(raw as This);
            }
        }
        blobs.push(bytes);
    }
    let mut args = vec![u64::from(count), 1];
    args.extend_from_slice(&heads);
    f.put_with(BARRIER_GROUPS, &args, &blobs);
}

extern "system" fn viewports(this: This, count: u32, items: *const D3D12_VIEWPORT) {
    let count = if items.is_null() { 0 } else { count };
    front(this).put_with(VIEWPORTS, &[u64::from(count)], &[bytes_of(items, count as usize)]);
}
extern "system" fn scissors(this: This, count: u32, items: *const RECT) {
    let count = if items.is_null() { 0 } else { count };
    front(this).put_with(SCISSORS, &[u64::from(count)], &[bytes_of(items, count as usize)]);
}
extern "system" fn blend_factor(this: This, factor: *const [f32; 4]) {
    let given = !factor.is_null();
    front(this).put_with(BLEND_FACTOR, &[u64::from(given)], &[bytes_of(factor, usize::from(given))]);
}
extern "system" fn shading_rate(this: This, base_rate: u32, combiners: *const [u32; 2]) {
    if !crate::host::vrs_enabled() {
        return;
    }
    let comb = super::decode_shading_rate_combiners(base_rate, combiners);
    let (has, c0, c1) = match comb {
        Some([a, b]) => (1u64, u64::from(a), u64::from(b)),
        None => (0u64, 0u64, 0u64),
    };
    front(this).put(SHADING_RATE, &[u64::from(base_rate), has, c0, c1]);
}
extern "system" fn heaps(this: This, count: u32, items: *const This) {
    let count = if items.is_null() { 0 } else { count };
    let f = front(this);
    if count > 0 {
        // SAFETY: the title passes `count` descriptor heap pointers.
        for &heap in unsafe { std::slice::from_raw_parts(items, count as usize) } {
            f.retain(heap);
        }
    }
    f.put_with(HEAPS, &[u64::from(count)], &[bytes_of(items, count as usize)]);
}
fn constants(this: This, op: u64, slot: u32, count: u32, values: *const u32, offset: u32) {
    let count = if values.is_null() { 0 } else { count };
    front(this).put_with(
        op,
        &[u64::from(slot) | u64::from(offset) << 32, u64::from(count)],
        &[bytes_of(values, count as usize)],
    );
}
extern "system" fn compute_constants(this: This, slot: u32, count: u32, values: *const u32, offset: u32) {
    constants(this, COMPUTE_CONSTANTS, slot, count, values, offset);
}
extern "system" fn graphics_constants(this: This, slot: u32, count: u32, values: *const u32, offset: u32) {
    constants(this, GRAPHICS_CONSTANTS, slot, count, values, offset);
}

/// A table bound: with the layout of the fill this thread made just before
/// (`crate::tablefill::noted`, taken now: it is this thread's).
fn bind_table(this: This, compute: bool, slot: u32, handle: u64) {
    let noted = crate::tablefill::noted(handle);
    front(this).put(
        TABLE,
        &[u64::from(compute) | u64::from(noted.is_some()) << 1 | u64::from(slot) << 32, handle, noted.unwrap_or(0)],
    );
}
extern "system" fn compute_table(this: This, slot: u32, handle: u64) {
    bind_table(this, true, slot, handle);
}
extern "system" fn graphics_table(this: This, slot: u32, handle: u64) {
    bind_table(this, false, slot, handle);
}

/// A root shader resource or unordered access view: with the size the
/// engine's setter stored on this thread (`crate::rootsize`, taken now).
fn root_view(this: This, compute: bool, uav: bool, slot: u32, address: u64) {
    let size = state::root_size(compute, uav, slot, address);
    front(this).put(ROOT_VIEW, &[u64::from(compute) | u64::from(slot) << 32, address, size]);
}
extern "system" fn compute_srv(this: This, slot: u32, address: u64) {
    root_view(this, true, false, slot, address);
}
extern "system" fn graphics_srv(this: This, slot: u32, address: u64) {
    root_view(this, false, false, slot, address);
}
extern "system" fn compute_uav(this: This, slot: u32, address: u64) {
    root_view(this, true, true, slot, address);
}
extern "system" fn graphics_uav(this: This, slot: u32, address: u64) {
    root_view(this, false, true, slot, address);
}

extern "system" fn index_buffer(this: This, view: *const IndexView) {
    let given = !view.is_null();
    front(this).put_with(INDEX_BUFFER, &[u64::from(given)], &[bytes_of(view, usize::from(given))]);
}
extern "system" fn vertex_buffers(this: This, start: u32, count: u32, views: *const VertexView) {
    let given = !views.is_null();
    front(this).put_with(
        VERTEX_BUFFERS,
        &[u64::from(start) | u64::from(count) << 32, u64::from(given)],
        &[bytes_of(views, if given { count as usize } else { 0 })],
    );
}
extern "system" fn targets(this: This, count: u32, handles: *const u64, one_range: i32, depth: *const u64) {
    let count = if handles.is_null() { 0 } else { (count as usize).min(8) };
    // SAFETY: the title passes a handle or null.
    let depth = unsafe { depth.as_ref() }.copied().unwrap_or(0);
    let mut records = [0u64; RECORD * 9];
    let mut present = 0u64;
    for i in 0..count {
        // SAFETY: the title passes `count` handles, or the first of a range
        // of views 128 bytes apart.
        let handle = unsafe { if one_range != 0 { *handles + 128 * i as u64 } else { *handles.add(i) } };
        present |= u64::from(handle != 0) << i;
        records[i * RECORD..(i + 1) * RECORD].copy_from_slice(&record(handle));
    }
    records[count * RECORD..(count + 1) * RECORD].copy_from_slice(&record(depth));
    let records = &records[..(count + 1) * RECORD];
    front(this).put_with(
        TARGETS,
        &[count as u64, present, u64::from(depth != 0)],
        &[bytes_of(records.as_ptr(), records.len())],
    );
}
extern "system" fn clear_rtv(this: This, handle: u64, color: *const [f32; 4], count: u32, rects: *const Rect) {
    if handle == 0 || color.is_null() {
        return;
    }
    let count = if rects.is_null() { 0 } else { count };
    let view = record(handle);
    front(this).put_with(
        CLEAR_RTV,
        &[u64::from(count)],
        &[bytes_of(view.as_ptr(), RECORD), bytes_of(color, 1), bytes_of(rects, count as usize)],
    );
}
extern "system" fn clear_dsv(
    this: This,
    handle: u64,
    flags: u32,
    depth: f32,
    stencil: u8,
    count: u32,
    rects: *const Rect,
) {
    if handle == 0 {
        return;
    }
    let count = if rects.is_null() { 0 } else { count };
    let view = record(handle);
    front(this).put_with(
        CLEAR_DSV,
        &[u64::from(count), u64::from(flags) | u64::from(stencil) << 32, Word::word(depth)],
        &[bytes_of(view.as_ptr(), RECORD), bytes_of(rects, count as usize)],
    );
}
extern "system" fn copy_texture_region(
    this: This,
    dst: *const CopyLocation,
    x: u32,
    y: u32,
    z: u32,
    src: *const CopyLocation,
    source_box: *const [u32; 6],
) {
    if dst.is_null() || src.is_null() {
        return;
    }
    let f = front(this);
    // SAFETY: checked non-null; the title passes copy locations.
    unsafe {
        f.retain((*dst).resource);
        f.retain((*src).resource);
    }
    let boxed = !source_box.is_null();
    f.put_with(
        COPY_TEXTURE,
        &[u64::from(x) | u64::from(y) << 32, u64::from(z) | u64::from(boxed) << 32],
        &[bytes_of(dst, 1), bytes_of(src, 1), bytes_of(source_box, usize::from(boxed))],
    );
}
#[allow(clippy::too_many_arguments)] // the method's own arguments
extern "system" fn copy_texture_region_x(
    this: This,
    dst: *const CopyLocation,
    x: u32,
    y: u32,
    z: u32,
    src: *const CopyLocation,
    source_box: *const [u32; 6],
    _flags: u32,
) {
    copy_texture_region(this, dst, x, y, z, src, source_box);
}

// ---------------------------------------------------------------------------
// The calls made of the words.

/// Makes the calls of a stream on `list`: how many, and whether the last
/// one closed it. A recording let go of passes its calls over (all but
/// its reset and close, and the upload blocks it took).
fn emit_barrier_op(list: This, op: u64, w: &[u64]) {
    let n = w.first().map_or(0, |&n| n as usize);
    if op == BARRIER {
        super::barrier(list, n as u32, at_or(w, 1));
    } else if op == BARRIER_GROUPS {
        let carried = w.get(1) == Some(&1);
        if !carried {
            super::barrier_groups(list, n as u32, std::ptr::null());
            return;
        }
        let mut groups: Vec<Group> = Vec::with_capacity(n);
        let mut from = 2 + n;
        for k in 0..n {
            let head = w[2 + k];
            let (kind, count) = (head as u32, (head >> 32) as u32);
            let bytes = group_record_size(kind).unwrap_or(0) * count as usize;
            groups.push(Group { kind, count, records: at(w, from, bytes) });
            from += bytes.div_ceil(8);
        }
        super::barrier_groups(list, n as u32, groups.as_ptr().cast());
    }
}

/// Checks whether a barrier op between consecutive `RT_RECORD`s only carries
/// non-texture, non-split barriers (global/buffer enhanced barriers or legacy
/// UAV barriers) that can be hoisted around a coalesced RT build wave.
/// Returns `Some((need_before, need_after))` when bridgeable.
fn can_bridge_rt_barrier(op: u64, w: &[u64]) -> Option<(bool, bool)> {
    const SYNC_BUILD_RTAS: u32 = 0x80_0000;
    const SYNC_SPLIT: u32 = 0x8000_0000;
    if op == BARRIER_GROUPS {
        if w.len() < 2 || w[1] != 1 {
            return None;
        }
        let n = w[0] as usize;
        if n == 0 || w.len() < 2 + n {
            return None;
        }
        let mut need_before = false;
        let mut need_after = false;
        let mut from = 2 + n;
        for k in 0..n {
            let head = w[2 + k];
            let (kind, count) = (head as u32, (head >> 32) as u32);
            if count == 0 || count > MOST_RECORDS {
                return None;
            }
            // Only buffer barrier groups match non-FULL handling in `barriers::read`;
            // global (kind 0) and unknown groups are upgraded to FULL there.
            let rec_size = match kind {
                2 => 40usize, // buffer
                _ => return None,
            };
            let bytes = rec_size.checked_mul(count as usize)?;
            let words = bytes.div_ceil(8);
            if from.checked_add(words)? > w.len() {
                return None;
            }
            // SAFETY: `from + words <= w.len()` and `bytes <= words * 8`.
            let raw = unsafe {
                std::slice::from_raw_parts(w[from..from + words].as_ptr().cast::<u8>(), bytes)
            };
            for rec in raw.chunks_exact(rec_size) {
                let sync_before = u32::from_ne_bytes(rec[0..4].try_into().ok()?);
                let sync_after = u32::from_ne_bytes(rec[4..8].try_into().ok()?);
                if (sync_before | sync_after) & SYNC_SPLIT != 0 {
                    return None;
                }
                need_before |= (sync_before & !SYNC_BUILD_RTAS) != 0;
                need_after |= (sync_after & !SYNC_BUILD_RTAS) != 0;
            }
            from += words;
        }
        Some((need_before, need_after))
    } else if op == BARRIER {
        let n = w.first().copied().unwrap_or(0) as usize;
        if n == 0 {
            return Some((false, false));
        }
        let bytes = n.checked_mul(size_of::<Barrier>())?;
        if w.len() < 1 + bytes.div_ceil(8) {
            return None;
        }
        // SAFETY: `w` holds at least `n` `Barrier` records starting at word 1.
        let slice = unsafe { std::slice::from_raw_parts(at_or::<Barrier>(w, 1), n) };
        if slice.iter().all(|b| b.kind == 2) {
            Some((true, true))
        } else {
            None
        }
    } else {
        None
    }
}

/// Returns unique `(op, words)` bridged barrier slices in order for either the
/// pre-batch (`after = false`) or post-batch (`after = true`) emission pass.
fn dedup_bridged_barriers<'a>(bridged: &[(u64, &'a [u64], bool, bool)], after: bool) -> Vec<(u64, &'a [u64])> {
    let mut emitted: Vec<(u64, &'a [u64])> = Vec::new();
    for &(bop, bw, nb, na) in bridged {
        let needed = if after { na } else { nb };
        if needed && !emitted.iter().any(|&(op0, w0)| op0 == bop && w0 == bw) {
            emitted.push((bop, bw));
        }
    }
    emitted
}

fn translate(list: This, stream: &[u64], abandoned: &AtomicBool) -> (u64, bool) {
    translate_with(list, stream, abandoned, emit_barrier_op, |list, records| {
        let mut batch = Vec::with_capacity(records.len());
        for mut rec in records {
            if let Some(r) = rec.record.take() {
                batch.push(*r);
            }
        }
        if !batch.is_empty()
            && crate::list::with_recording(list, |l, state| {
                crate::rt::record_prepared_batch_on(l, state, batch, true);
            })
            .is_none()
        {
            crate::rt::note_no_list();
        }
    })
}

/// 翻译热循环中懒持有的 `(HostList, MutexGuard<State>)`。
type HeldState<'a> = (&'a crate::host::HostList, std::sync::MutexGuard<'a, crate::draw::State>);

/// 懒加载状态守卫：仅当 `list` 是带 host 列表的原生 back 指针时加锁。
#[inline]
fn acquire_state<'a>(held: &mut Option<HeldState<'a>>, list: This) {
    if held.is_some() || list.is_null() {
        return;
    }
    // SAFETY: `list` 是翻译线程持有的原生 back 列表指针，整段翻译期间保持存活。
    let back: &'a List = unsafe { &*list.cast::<List>() };
    if let Some(host) = back.host.as_ref() {
        let state = back.state.lock().unwrap_or_else(|e| e.into_inner());
        *held = Some((host, state));
    }
}

/// 在已持有（或懒获取）的状态守卫上执行 `f`；无 host 列表时与原 `with_state` 一样跳过。
#[inline]
fn with_held_state<'a, R>(
    held: &mut Option<HeldState<'a>>,
    list: This,
    f: impl FnOnce(&crate::host::HostList, &mut crate::draw::State) -> R,
) -> Option<R> {
    acquire_state(held, list);
    let (host, state) = held.as_mut()?;
    #[cfg(feature = "diagnostics")]
    let started = std::time::Instant::now();
    let out = f(*host, &mut **state);
    #[cfg(feature = "diagnostics")]
    crate::copystat::recorded(started);
    Some(out)
}

#[inline]
fn word_u32(w: &[u64], i: usize) -> u32 {
    w.get(i).copied().unwrap_or(0) as u32
}
#[inline]
fn word_u64(w: &[u64], i: usize) -> u64 {
    w.get(i).copied().unwrap_or(0)
}
#[inline]
fn word_i32(w: &[u64], i: usize) -> i32 {
    w.get(i).copied().unwrap_or(0) as i32
}
#[inline]
fn word_f32(w: &[u64], i: usize) -> f32 {
    f32::from_bits(w.get(i).copied().unwrap_or(0) as u32)
}

/// 从词流指针切出 `count` 个元素；空指针或 0 个返回空切片。
fn items<'a, T>(ptr: *const T, count: usize) -> &'a [T] {
    if ptr.is_null() || count == 0 {
        &[]
    } else {
        // SAFETY: 标题传入 `count` 个元素，指针指向词流中连续的对应字节。
        unsafe { std::slice::from_raw_parts(ptr, count) }
    }
}

/// 高频 `Plain` 状态/绘制指令：直接复用 `held_state`，零重复加锁、零 ABI 跳板。
/// 返回 `false` 表示该 op 不在白名单内。
fn run_plain_fast<'a>(op: u64, list: This, w: &[u64], held: &mut Option<HeldState<'a>>) -> bool {
    match op {
        n if n == Plain::TOPOLOGY as u64 => {
            let v = word_u32(w, 0);
            with_held_state(held, list, |host, s| s.set_topology(host, v));
        }
        n if n == Plain::STENCIL_REF as u64 => {
            let v = word_u32(w, 0);
            with_held_state(held, list, |host, s| s.set_stencil_ref(host, v));
        }
        n if n == Plain::DEPTH_BOUNDS as u64 => {
            let (min, max) = (word_f32(w, 0), word_f32(w, 1));
            with_held_state(held, list, |host, s| s.set_depth_bounds(host, min, max));
        }
        n if n == Plain::QUAD_MASK as u64 => {
            let mask = word_u64(w, 0);
            with_held_state(held, list, |_, s| s.set_quad_mask(mask));
        }
        n if n == Plain::COMPUTE_CONSTANT as u64 => {
            let (slot, value, offset) = (word_u32(w, 0), word_u32(w, 1), word_u32(w, 2));
            with_held_state(held, list, |_, s| s.set_constants(true, slot, &[value], offset));
        }
        n if n == Plain::GRAPHICS_CONSTANT as u64 => {
            let (slot, value, offset) = (word_u32(w, 0), word_u32(w, 1), word_u32(w, 2));
            with_held_state(held, list, |_, s| s.set_constants(false, slot, &[value], offset));
        }
        n if n == Plain::COMPUTE_VIEW as u64 => {
            let _zone = larp_tracy::zone_fine!("list: root view");
            let (slot, address) = (word_u32(w, 0), word_u64(w, 1));
            #[cfg(feature = "diagnostics")]
            crate::writers::view(true, slot, address, false);
            with_held_state(held, list, |_, s| s.set_view(true, slot, address, 0));
        }
        n if n == Plain::GRAPHICS_VIEW as u64 => {
            let _zone = larp_tracy::zone_fine!("list: root view");
            let (slot, address) = (word_u32(w, 0), word_u64(w, 1));
            #[cfg(feature = "diagnostics")]
            crate::writers::view(false, slot, address, false);
            with_held_state(held, list, |_, s| s.set_view(false, slot, address, 0));
        }
        n if n == Plain::DRAW as u64 => {
            let _zone = larp_tracy::zone_fine!("list: draw");
            super::count_draw();
            let (vertices, instances, first, first_instance) =
                (word_u32(w, 0), word_u32(w, 1), word_u32(w, 2), word_u32(w, 3));
            with_held_state(held, list, |host, s| {
                s.draw(host, vertices, instances, first, first_instance)
            });
        }
        n if n == Plain::DRAW_INDEXED as u64 => {
            let _zone = larp_tracy::zone_fine!("list: draw");
            super::count_draw();
            let (indices, instances, first, base, first_instance) = (
                word_u32(w, 0),
                word_u32(w, 1),
                word_u32(w, 2),
                word_i32(w, 3),
                word_u32(w, 4),
            );
            with_held_state(held, list, |host, s| {
                s.draw_indexed(host, indices, instances, first, base, first_instance)
            });
        }
        n if n == Plain::DISPATCH as u64 => {
            let _zone = larp_tracy::zone_fine!("list: dispatch");
            super::count_dispatch();
            let (x, y, z) = (word_u32(w, 0), word_u32(w, 1), word_u32(w, 2));
            with_held_state(held, list, |host, s| s.dispatch(host, x, y, z, false));
        }
        n if n == Plain::DISPATCH_MESH as u64 => {
            let _zone = larp_tracy::zone_fine!("list: mesh dispatch");
            super::count_draw();
            let (x, y, z) = (word_u32(w, 0), word_u32(w, 1), word_u32(w, 2));
            if y * z != 1 {
                static ONCE: std::sync::Once = std::sync::Once::new();
                ONCE.call_once(|| {
                    tracing::warn!(x, y, z, "mesh dispatches: one with y or z groups; only x is run (said once)")
                });
            }
            with_held_state(held, list, |host, s| s.dispatch_mesh(host, x));
        }
        n if n == Plain::DISPATCH_MESH_X as u64 => {
            let _zone = larp_tracy::zone_fine!("list: mesh dispatch");
            super::count_draw();
            let (x, _flags, indirect, _payload) =
                (word_u32(w, 0), word_u64(w, 1), word_u64(w, 2), word_u64(w, 3));
            if indirect != 0 {
                static ONCE: std::sync::Once = std::sync::Once::new();
                ONCE.call_once(|| tracing::warn!("mesh dispatches: an indirect one dropped (said once)"));
                return true;
            }
            with_held_state(held, list, |host, s| s.dispatch_mesh(host, x));
        }
        _ => return false,
    }
    true
}

fn translate_with(
    list: This,
    stream: &[u64],
    abandoned: &AtomicBool,
    mut on_barrier: impl FnMut(This, u64, &[u64]),
    mut on_rt_batch: impl FnMut(This, Vec<Box<RtRecord>>),
) -> (u64, bool) {
    let (mut i, mut calls, mut closed) = (0, 0, false);
    let mut skip = abandoned.load(Acquire);
    let mut saw_rt = false;
    let mut last_non_rt_op = 0u64;
    let mut held_state: Option<(&crate::host::HostList, std::sync::MutexGuard<'_, crate::draw::State>)> = None;
    while i < stream.len() {
        let (op, len) = (stream[i] & 0xffff, (stream[i] >> 16) as usize);
        let w = &stream[i + 1..(i + 1 + len).min(stream.len())];
        i += 1 + len;
        calls += 1;
        if calls % 64 == 0 {
            skip = abandoned.load(Acquire);
        }
        if op == UPLOAD {
            held_state = None;
            // SAFETY: made by `allocate_upload`, named once.
            let Upload(block, place, size) = *unsafe { Box::from_raw(w[0] as *mut Upload) };
            // SAFETY: a list of ours, which this thread translates.
            let back = unsafe { &mut *list.cast_mut().cast::<List>() };
            back.uploads.lock().unwrap_or_else(|e| e.into_inner()).push(block);
            if back.host.is_some() && !skip {
                back.state.lock().unwrap_or_else(|e| e.into_inner()).upload_block(place, size);
            }
            if saw_rt {
                last_non_rt_op = op;
            }
            continue;
        }
        if op == EXTERNAL {
            held_state = None;
            if !w.is_empty() {
                // SAFETY: made by `defer_external_with`, named once.
                let External(call) = *unsafe { Box::from_raw(w[0] as *mut External) };
                if !skip {
                    call(list);
                }
            }
            if saw_rt {
                last_non_rt_op = op;
            }
            continue;
        }
        if op == RT_RECORD {
            held_state = None;
            if w.is_empty() {
                continue;
            }
            // SAFETY: made by `defer_rt_record`, named once.
            let first = unsafe { Box::from_raw(w[0] as *mut RtRecord) };
            if skip {
                drop(first);
                continue;
            }
            if saw_rt {
                crate::rt::note_rt_gap_op(last_non_rt_op);
            }
            saw_rt = true;
            let mut batch = vec![first];
            let mut probe = i;
            let mut pending: Vec<(u64, &[u64], bool, bool)> = Vec::new();
            let mut bridged: Vec<(u64, &[u64], bool, bool)> = Vec::new();
            let mut pending_calls = 0u64;
            while probe < stream.len() {
                let (next_op, next_len) = (stream[probe] & 0xffff, (stream[probe] >> 16) as usize);
                let nw = &stream[probe + 1..(probe + 1 + next_len).min(stream.len())];
                if next_op == RT_RECORD {
                    bridged.append(&mut pending);
                    probe += 1 + next_len;
                    i = probe;
                    calls += pending_calls + 1;
                    pending_calls = 0;
                    if !nw.is_empty() {
                        // SAFETY: made by `defer_rt_record`, named once.
                        let next = unsafe { Box::from_raw(nw[0] as *mut RtRecord) };
                        batch.push(next);
                    }
                } else if let Some((nb, na)) = can_bridge_rt_barrier(next_op, nw) {
                    pending.push((next_op, nw, nb, na));
                    pending_calls += 1;
                    probe += 1 + next_len;
                } else {
                    break;
                }
            }
            if !bridged.is_empty() {
                crate::rt::note_rt_bridged_barriers(bridged.len() as u64);
            }
            for (bop, bw) in dedup_bridged_barriers(&bridged, false) {
                on_barrier(list, bop, bw);
            }
            on_rt_batch(list, batch);
            for (bop, bw) in dedup_bridged_barriers(&bridged, true) {
                on_barrier(list, bop, bw);
            }
            continue;
        }
        if saw_rt {
            last_non_rt_op = op;
        }
        if skip && op != CLOSE && op != RESET {
            held_state = None;
            continue;
        }
        // 高频 Plain 指令：白名单内直接复用持有的 state 守卫。
        if op < Plain::END as u64 {
            if run_plain_fast(op, list, w, &mut held_state) {
                continue;
            }
            // 非白名单 Plain 指令（super::*）：先释放守卫再调用。
            held_state = None;
            if run_plain(op, list, w) {
                continue;
            }
        }
        let n = w.first().map_or(0, |&n| n as usize);
        // 显式白名单指令：直接复用持有的 state 守卫（零重复加锁、零 ABI 跳板）。
        match op {
            VIEWPORTS => {
                let ptr = at::<D3D12_VIEWPORT>(w, 1, n);
                with_held_state(&mut held_state, list, |host, s| s.set_viewports(host, items(ptr, n)));
                continue;
            }
            SCISSORS => {
                let ptr = at::<RECT>(w, 1, n);
                with_held_state(&mut held_state, list, |host, s| s.set_scissors(host, items(ptr, n)));
                continue;
            }
            BLEND_FACTOR => {
                let ptr = at::<[f32; 4]>(w, 1, n);
                let factor = unsafe { ptr.as_ref() };
                with_held_state(&mut held_state, list, |host, s| s.set_blend_factor(host, factor));
                continue;
            }
            SHADING_RATE if w.len() >= 4 => {
                let base_rate = w[0] as u32;
                let combiners = if w[1] != 0 { Some([w[2] as u32, w[3] as u32]) } else { None };
                with_held_state(&mut held_state, list, |host, s| s.set_shading_rate(host, base_rate, combiners));
                continue;
            }
            HEAPS => {
                let ptr = at::<This>(w, 1, n);
                let heaps = items::<This>(ptr, n);
                with_held_state(&mut held_state, list, |_, s| s.set_heaps(heaps));
                continue;
            }
            COMPUTE_CONSTANTS => {
                let slot = w[0] as u32;
                let count = w[1] as u32;
                let offset = (w[0] >> 32) as u32;
                let ptr = at::<u32>(w, 2, count as usize);
                let _zone = larp_tracy::zone_fine!("list: constants");
                with_held_state(&mut held_state, list, |_, s| {
                    s.set_constants(true, slot, items(ptr, count as usize), offset)
                });
                continue;
            }
            GRAPHICS_CONSTANTS => {
                let slot = w[0] as u32;
                let count = w[1] as u32;
                let offset = (w[0] >> 32) as u32;
                let ptr = at::<u32>(w, 2, count as usize);
                let _zone = larp_tracy::zone_fine!("list: constants");
                with_held_state(&mut held_state, list, |_, s| {
                    s.set_constants(false, slot, items(ptr, count as usize), offset)
                });
                continue;
            }
            TABLE => {
                let (compute, noted, slot) = (w[0] & 1 != 0, w[0] & 2 != 0, (w[0] >> 32) as u32);
                let (handle, layout) = (w[1], noted.then_some(w[2]));
                with_held_state(&mut held_state, list, |_, s| s.set_table_noted(compute, slot, handle, layout));
                continue;
            }
            ROOT_VIEW => {
                let (compute, slot) = (w[0] & 1 != 0, (w[0] >> 32) as u32);
                let (address, size) = (w[1], w[2]);
                with_held_state(&mut held_state, list, |_, s| s.set_view(compute, slot, address, size));
                continue;
            }
            INDEX_BUFFER => {
                let _zone = larp_tracy::zone_fine!("list: index buffer");
                let view = at::<IndexView>(w, 1, n);
                let view = unsafe { view.as_ref() };
                with_held_state(&mut held_state, list, |_, s| s.set_index_buffer(view));
                continue;
            }
            VERTEX_BUFFERS => {
                let _zone = larp_tracy::zone_fine!("list: vertex buffers");
                let views: *const VertexView = if w[1] != 0 { at_or(w, 2) } else { std::ptr::null() };
                let start = w[0] as u32;
                let count = (w[0] >> 32) as u32;
                with_held_state(&mut held_state, list, |_, s| {
                    if views.is_null() {
                        s.clear_vertex_buffers(start, count);
                    } else {
                        s.set_vertex_buffers(start, items(views, count as usize));
                    }
                });
                continue;
            }
            TARGETS => {
                let _zone = larp_tracy::zone_fine!("list: targets");
                let mut handles = [0u64; 8];
                let place = |k: usize| w[3 + k * RECORD..].as_ptr() as u64;
                for (k, h) in handles.iter_mut().enumerate().take(n) {
                    if w[1] >> k & 1 != 0 {
                        *h = place(k);
                    }
                }
                let depth = if w[2] != 0 { place(n) } else { 0 };
                with_held_state(&mut held_state, list, |host, s| s.set_targets(host, &handles[..n], depth));
                continue;
            }
            _ => {}
        }
        // 所有非白名单指令（UPLOAD/EXTERNAL/RT_RECORD/RESET/CLOSE/BARRIER* 及
        // 其他 super::* 命令）前必须先释放守卫，杜绝自死锁。
        held_state = None;
        match op {
            RESET => {
                // (Only whether there is an allocator is looked at.)
                let allocator: This = std::ptr::NonNull::<u64>::dangling().as_ptr().cast_const().cast();
                super::reset(list, allocator, w[0] as This);
            }
            CLOSE => {
                super::close(list);
                closed = true;
            }
            BARRIER | BARRIER_GROUPS => {
                on_barrier(list, op, w);
            }
            CLEAR_RTV => {
                super::clear_rtv(list, w[1..].as_ptr() as u64, at_or(w, 1 + RECORD), n as u32, at(w, 1 + RECORD + 2, n));
            }
            CLEAR_DSV => {
                super::clear_dsv(
                    list,
                    w[3..].as_ptr() as u64,
                    w[1] as u32,
                    Word::unword(w[2]),
                    (w[1] >> 32) as u8,
                    n as u32,
                    at(w, 3 + RECORD, n),
                );
            }
            COPY_TEXTURE => {
                let step = size_of::<CopyLocation>().div_ceil(8);
                let boxed = (w[1] >> 32) as usize;
                super::copy_texture_region(
                    list,
                    at_or(w, 2),
                    w[0] as u32,
                    (w[0] >> 32) as u32,
                    w[1] as u32,
                    at_or(w, 2 + step),
                    at(w, 2 + 2 * step, boxed),
                );
            }
            _ => {}
        }
    }
    (calls, closed)
}

/// The table of a list whose calls are written down: that of the others
/// with the methods that record replaced (slots as in [`super::METHODS`]).
pub(super) const fn table(newer: bool) -> [*const (); 160] {
    let mut f = super::list_table(newer);
    let mut i = 0;
    while i < MINE.len() {
        let (slot, method) = MINE[i];
        f[if newer { newer_slot(slot) } else { slot }] = method;
        i += 1;
    }
    if newer {
        f[142] = quad_mask as *const ();
        f[146] = barrier_groups as *const ();
        f[148] = allocate_upload as *const ();
    }
    f
}

const MINE: [(usize, *const ()); 56] = [
    (9, list_close as *const ()),
    (10, list_reset as *const ()),
    (12, draw as *const ()),
    (13, draw_indexed as *const ()),
    (14, dispatch as *const ()),
    (15, copy_buffer_region as *const ()),
    (16, copy_texture_region as *const ()),
    (17, copy_resource as *const ()),
    (19, resolve as *const ()),
    (20, topology as *const ()),
    (21, viewports as *const ()),
    (22, scissors as *const ()),
    (23, blend_factor as *const ()),
    (24, stencil_ref as *const ()),
    (25, set_pipeline as *const ()),
    (26, barrier as *const ()),
    (28, begin_query as *const ()),
    (29, end_query as *const ()),
    (30, resolve_queries as *const ()),
    (32, heaps as *const ()),
    (35, compute_table as *const ()),
    (36, graphics_table as *const ()),
    (37, compute_constant as *const ()),
    (38, graphics_constant as *const ()),
    (39, compute_constants as *const ()),
    (40, graphics_constants as *const ()),
    (41, compute_view as *const ()),
    (42, graphics_view as *const ()),
    (43, compute_srv as *const ()),
    (44, graphics_srv as *const ()),
    (45, compute_uav as *const ()),
    (46, graphics_uav as *const ()),
    (47, index_buffer as *const ()),
    (48, vertex_buffers as *const ()),
    (50, targets as *const ()),
    (51, clear_dsv as *const ()),
    (52, clear_rtv as *const ()),
    (59, execute_indirect as *const ()),
    (60, copy_memory as *const ()),
    (68, depth_bounds as *const ()),
    (69, write32 as *const ()),
    (70, write64 as *const ()),
    (71, wait_value as *const ()),
    (72, wait_value64 as *const ()),
    (78, dispatch_x as *const ()),
    (83, copy_texture_region_x as *const ()),
    (84, copy_resource_x as *const ()),
    (98, dispatch_mesh_x as *const ()),
    (127, dispatch_mesh as *const ()),
    (129, sync_cache as *const ()),
    (130, sync_wait as *const ()),
    (137, list_reset_x as *const ()),
    // (Kept as they are, written here so the table says so: they do not
    // touch the list.)
    (33, super::ignored_state as *const ()),
    (34, super::ignored_state as *const ()),
    (73, super::ignored_state as *const ()),
    (124, shading_rate as *const ()),
];

#[cfg(test)]
mod pool_tests {
    use super::*;

    #[test]
    fn the_pool_keeps_at_most_its_bytes() {
        let mut pool = Pool::new();
        // 1,024 streams grown to the most a stream may be kept at: 48 MiB
        // without the ceiling.
        for _ in 0..1024 {
            pool.keep(Vec::with_capacity(16 * CHUNK));
        }
        assert!(pool.bytes <= POOL_BYTES, "{} bytes kept", pool.bytes);
        assert_eq!(pool.bytes, pool.streams.iter().map(|s| s.capacity() * 8).sum::<usize>());
        // Bigger than a stream is kept at: freed.
        let before = pool.streams.len();
        let mut pool2 = Pool::new();
        pool2.keep(Vec::with_capacity(16 * CHUNK + 1));
        assert!(pool2.streams.is_empty() && pool2.bytes == 0);
        // Taking gives the bytes back, and room for another.
        let s = pool.take().expect("a stream kept");
        assert!(s.is_empty());
        assert_eq!(pool.streams.len(), before - 1);
        assert_eq!(pool.bytes, pool.streams.iter().map(|s| s.capacity() * 8).sum::<usize>());
        pool.keep(s);
        assert_eq!(pool.streams.len(), before);
        assert!(pool.bytes <= POOL_BYTES);
    }

    #[test]
    fn streams_of_the_usual_size_are_kept_as_before() {
        let mut pool = Pool::new();
        for _ in 0..2000 {
            pool.keep(Vec::with_capacity(chunk() + 256));
        }
        // The count, not the bytes, is what stops them (5 MiB < 8 MiB).
        assert_eq!(pool.streams.len(), 1024);
        assert!(pool.bytes <= POOL_BYTES);
        while pool.take().is_some() {}
        assert_eq!(pool.bytes, 0);
    }
}

#[cfg(test)]
mod table_tests {
    use super::*;

    /// Methods of the list table that a list written down may keep as they
    /// are: they do not touch the list's host side, or only for PIX (a
    /// front list has no host list, so its markers are logged only).
    fn kept_as_is() -> [*const (); 6] {
        [
            super::super::list_query as *const (),
            super::super::list_release as *const (),
            object::parent_device as *const (),
            super::super::list_type as *const (),
            super::super::ignored_state as *const (),
            super::super::driver_hint as *const (),
        ]
    }

    /// Every method the list table implements is written down by a list
    /// whose calls are written down, or is one of [`kept_as_is`]: a method
    /// added to the table later and not written down would reach the front
    /// list, which has no host list, and its call would be lost.
    #[test]
    fn every_implemented_list_method_is_written_down_or_kept_on_purpose() {
        let missing = object::d3d12_object(object::missing_table::<LIST, 160>());
        let kept = kept_as_is();
        for newer in [false, true] {
            let plain = super::super::list_table(newer);
            let thin = table(newer);
            for slot in 0..160 {
                if plain[slot] == missing[slot] {
                    assert_eq!(thin[slot], missing[slot], "slot {slot} (newer {newer}) is new in the thin table only");
                    continue;
                }
                if kept.contains(&plain[slot]) {
                    continue;
                }
                assert_ne!(
                    thin[slot], plain[slot],
                    "slot {slot} (newer {newer}): implemented by the list table but not written down (thin::MINE)"
                );
            }
        }
    }
}

#[cfg(test)]
mod table_lock_tests {
    use super::*;

    /// No lock of table `i` is held for writing.
    fn free(i: usize) -> bool {
        LOCKS[i][..lanes()].iter().all(|s| s.0.try_read().is_ok())
    }

    #[test]
    fn a_rewrite_keeps_draws_from_the_tables_it_writes_and_no_others() {
        // Outside a rewrite nothing is taken.
        table_writing(6);
        assert!(free(6));
        let rewrite = Rewriting::begin();
        assert!(free(6) && free(9));
        table_writing(6);
        table_writing(6);
        assert!(!free(6) && free(9));
        // A second table of the same rewrite (a block's setter binding another).
        table_writing(9);
        assert!(!free(6) && !free(9));
        drop(rewrite);
        assert!(free(6) && free(9) && !rewriting());
    }
}

#[cfg(test)]
mod upload_tests {
    use super::super::*;

    fn closed_list() -> Box<List> {
        let mut list = Box::new(List {
            object: Object::new(&NEWER_LIST_FUNCTIONS),
            kind: 0,
            put: [0; 5],
            reserved: [0; 64],
            graphics_root_headers: [0; 128],
            compute_root_headers: [0; 128],
            pipeline_shadow: [0; 8],
            newer: [0; 256],
            uploads: Default::default(),
            host: None,
            state: Default::default(),
            earlier: Vec::new(),
            gate: Vec::new(),
            taken: std::sync::atomic::AtomicBool::new(false),
            worked: std::sync::atomic::AtomicBool::new(false),
            syncs: std::sync::atomic::AtomicU32::new(0),
            fresh_state: std::sync::atomic::AtomicBool::new(false),
            thin: thin::Front::default(),
        });
        list.thin.closed = true;
        list
    }

    /// A list closed (or never recorded) still gets a block, aligned and
    /// kept until its next reset, as without the deferral: the title reads
    /// through the pointer it is given.
    #[test]
    fn a_closed_list_still_gets_an_upload_block() {
        let list = closed_list();
        let this: This = (&*list as *const List).cast();
        let place = super::allocate_upload(this, 100, 256);
        assert!(!place.is_null());
        assert_eq!(place as usize % 256, 0);
        // SAFETY: 100 bytes were handed out.
        unsafe { std::ptr::write_bytes(place, 0xab, 100) };
        assert_eq!(list.thin.unrecorded.len(), 1);
        assert!(list.thin.words.is_empty(), "nothing is written down on a closed list");
    }

    #[test]
    fn deferred_recording_pins_com_objects_until_drop() {
        use std::sync::atomic::{AtomicBool, Ordering};
        #[repr(C)]
        struct Dummy {
            object: Object,
            dropped: *const AtomicBool,
        }
        impl Drop for Dummy {
            fn drop(&mut self) {
                unsafe { (*self.dropped).store(true, Ordering::SeqCst) };
            }
        }
        extern "system" fn dummy_release(this: This) -> u32 {
            object::release_boxed::<Dummy>(this)
        }
        static DUMMY_TABLE: Table<8> = {
            let mut f = object::missing_table::<{ object::PIPELINE }, 8>();
            f[2] = dummy_release as *const ();
            Table(f)
        };

        let dropped = AtomicBool::new(false);
        let dummy = Box::into_raw(Box::new(Dummy {
            object: Object::new(&DUMMY_TABLE),
            dropped: &dropped,
        }))
        .cast_const()
        .cast::<Object>();
        object::add_ref(dummy); // title's initial ref = 1

        let mut list = closed_list();
        let this: This = (&*list as *const List).cast();
        // Closed list must not retain.
        list.thin.retain(dummy);
        assert!(list.thin.refs.is_empty());

        // Begin a recording and bind `dummy` as pipeline.
        list.thin.begin(0, dummy);
        // Repeated consecutive bind is deduplicated (still 1 retained ref).
        super::set_pipeline(this, dummy);
        assert_eq!(list.thin.refs.len(), 1);

        // Simulate title releasing its own reference while the deferred recording is still live!
        assert_eq!(dummy_release(dummy), 1);
        assert!(!dropped.load(Ordering::SeqCst), "recording must keep COM object alive");

        // Leaving/dropping the recording must release the pinned ref and free `Dummy`.
        list.thin.leave();
        assert!(dropped.load(Ordering::SeqCst), "pinned COM object must be released when recording ends");
    }
}

#[cfg(test)]
mod defer_tests {
    use super::*;

    #[test]
    fn external_op_executes_in_order_and_drops_when_skipped() {
        struct DropFlag(Arc<AtomicBool>);
        impl Drop for DropFlag {
            fn drop(&mut self) {
                self.0.store(true, Release);
            }
        }

        let ran_active = Arc::new(AtomicBool::new(false));
        let dropped_active = Arc::new(AtomicBool::new(false));
        let seen_list = Arc::new(AtomicU64::new(0));
        let fake_list = 0x1234usize as This;
        {
            let ran = ran_active.clone();
            let flag = DropFlag(dropped_active.clone());
            let seen = seen_list.clone();
            let ext = Box::new(External(Box::new(move |list| {
                let _keep = flag;
                seen.store(list as usize as u64, Release);
                ran.store(true, Release);
            })));
            let stream = [EXTERNAL | (1u64 << 16), Box::into_raw(ext) as u64];
            let abandoned = AtomicBool::new(false);
            let (calls, closed) = translate(fake_list, &stream, &abandoned);
            assert_eq!(calls, 1);
            assert!(!closed);
        }
        assert!(ran_active.load(Acquire));
        assert!(dropped_active.load(Acquire));
        assert_eq!(seen_list.load(Acquire), 0x1234);

        let ran_skipped = Arc::new(AtomicBool::new(false));
        let dropped_skipped = Arc::new(AtomicBool::new(false));
        {
            let ran = ran_skipped.clone();
            let flag = DropFlag(dropped_skipped.clone());
            let ext = Box::new(External(Box::new(move |_| {
                let _keep = flag;
                ran.store(true, Release);
            })));
            let stream = [EXTERNAL | (1u64 << 16), Box::into_raw(ext) as u64];
            let abandoned = AtomicBool::new(true);
            let (calls, closed) = translate(fake_list, &stream, &abandoned);
            assert_eq!(calls, 1);
            assert!(!closed);
        }
        assert!(!ran_skipped.load(Acquire));
        assert!(dropped_skipped.load(Acquire));
    }

    #[test]
    fn drop_untranslated_stream_frees_external_without_running() {
        struct DropFlag(Arc<AtomicBool>);
        impl Drop for DropFlag {
            fn drop(&mut self) {
                self.0.store(true, Release);
            }
        }

        let ran = Arc::new(AtomicBool::new(false));
        let dropped = Arc::new(AtomicBool::new(false));
        let ext = {
            let ran_c = ran.clone();
            let flag = DropFlag(dropped.clone());
            Box::new(External(Box::new(move |_| {
                let _keep = flag;
                ran_c.store(true, Release);
            })))
        };
        let stream = [EXTERNAL | (1u64 << 16), Box::into_raw(ext) as u64];
        drop_untranslated_stream(&stream);
        assert!(!ran.load(Acquire));
        assert!(dropped.load(Acquire));
    }

    #[test]
    fn rt_record_drops_without_leak_on_abandoned_and_untranslated_streams() {
        let dropped_abandoned = Arc::new(AtomicBool::new(false));
        let rec_abandoned = Box::new(RtRecord {
            record: None,
            on_drop: Some(dropped_abandoned.clone()),
            tag: 0,
        });
        let stream_abandoned = [RT_RECORD | (1u64 << 16), Box::into_raw(rec_abandoned) as u64];
        let abandoned = AtomicBool::new(true);
        let fake_list = 0x1234usize as This;
        let (calls, closed) = translate(fake_list, &stream_abandoned, &abandoned);
        assert_eq!(calls, 1);
        assert!(!closed);
        assert!(dropped_abandoned.load(Acquire));

        let dropped_untranslated = Arc::new(AtomicBool::new(false));
        let rec_untranslated = Box::new(RtRecord {
            record: None,
            on_drop: Some(dropped_untranslated.clone()),
            tag: 0,
        });
        let stream_untranslated = [RT_RECORD | (1u64 << 16), Box::into_raw(rec_untranslated) as u64];
        drop_untranslated_stream(&stream_untranslated);
        assert!(dropped_untranslated.load(Acquire));
    }

    #[test]
    fn can_bridge_rt_barrier_accepts_non_texture_non_split_barriers_only() {
        const SYNC_ALL: u32 = 0x1;
        const SYNC_COMPUTE: u32 = 0x80;
        const SYNC_BUILD_RTAS: u32 = 0x80_0000;
        const SYNC_SPLIT: u32 = 0x8000_0000;
        let group_words = |kind: u32, sync_before: u32, sync_after: u32| -> Vec<u64> {
            let rec_size = group_record_size(kind).unwrap();
            let mut bytes = vec![0u8; rec_size];
            bytes[0..4].copy_from_slice(&sync_before.to_ne_bytes());
            bytes[4..8].copy_from_slice(&sync_after.to_ne_bytes());
            let mut w = vec![1u64, 1u64, u64::from(kind) | (1u64 << 32)];
            for chunk in bytes.chunks(8) {
                let mut word = [0u8; 8];
                word[..chunk.len()].copy_from_slice(chunk);
                w.push(u64::from_ne_bytes(word));
            }
            w
        };
        assert_eq!(
            can_bridge_rt_barrier(BARRIER_GROUPS, &group_words(0, SYNC_BUILD_RTAS, SYNC_BUILD_RTAS)),
            None
        );
        assert_eq!(
            can_bridge_rt_barrier(BARRIER_GROUPS, &group_words(2, SYNC_BUILD_RTAS, SYNC_BUILD_RTAS)),
            Some((false, false))
        );
        assert_eq!(
            can_bridge_rt_barrier(BARRIER_GROUPS, &group_words(2, SYNC_COMPUTE, SYNC_BUILD_RTAS)),
            Some((true, false))
        );
        assert_eq!(
            can_bridge_rt_barrier(BARRIER_GROUPS, &group_words(2, SYNC_BUILD_RTAS, SYNC_ALL)),
            Some((false, true))
        );
        assert_eq!(
            can_bridge_rt_barrier(BARRIER_GROUPS, &group_words(1, SYNC_BUILD_RTAS, SYNC_BUILD_RTAS)),
            None
        );
        assert_eq!(
            can_bridge_rt_barrier(BARRIER_GROUPS, &group_words(2, SYNC_BUILD_RTAS | SYNC_SPLIT, SYNC_ALL)),
            None
        );
        assert_eq!(can_bridge_rt_barrier(BARRIER_GROUPS, &[1u64, 0u64]), None);

        let barrier_words = |kinds: &[u32]| -> Vec<u64> {
            let mut w = vec![kinds.len() as u64];
            for &kind in kinds {
                let b = Barrier {
                    kind,
                    flags: 0,
                    first: std::ptr::null(),
                    second: 0,
                    last: 0,
                };
                // SAFETY: `Barrier` is `#[repr(C)]` plain data of 32 bytes.
                let bytes = unsafe {
                    std::slice::from_raw_parts(std::ptr::from_ref(&b).cast::<u8>(), size_of::<Barrier>())
                };
                for chunk in bytes.chunks_exact(8) {
                    w.push(u64::from_ne_bytes(chunk.try_into().unwrap()));
                }
            }
            w
        };
        assert_eq!(can_bridge_rt_barrier(BARRIER, &barrier_words(&[2, 2])), Some((true, true)));
        assert_eq!(can_bridge_rt_barrier(BARRIER, &barrier_words(&[2, 0])), None);

        let global_group = [1u64, 1u64, (1u64 << 32), 0x0080_0001u64, 0u64];
        assert_eq!(can_bridge_rt_barrier(BARRIER_GROUPS, &global_group), None);
        let zero_count = [1u64, 1u64, 2u64];
        assert_eq!(can_bridge_rt_barrier(BARRIER_GROUPS, &zero_count), None);
        let too_many = [1u64, 1u64, 2u64 | (u64::from(MOST_RECORDS + 1) << 32)];
        assert_eq!(can_bridge_rt_barrier(BARRIER_GROUPS, &too_many), None);
        let buf_group = [
            1u64,
            1u64,
            2u64 | (1u64 << 32),
            0x0080_0001u64 | (0x0080_0001u64 << 32),
            0u64,
            0u64,
            0u64,
            0u64,
        ];
        assert_eq!(can_bridge_rt_barrier(BARRIER_GROUPS, &buf_group), Some((true, true)));
    }

    #[test]
    fn dedup_bridged_barriers_emits_each_unique_slice_once_per_side() {
        let a = [1u64, 1u64, 0u64, 0x0080_0001u64];
        let b = [1u64, 1u64, 2u64, 0x0080_0080u64];
        let c = [1u64, 1u64, 0u64, 0x0000_0001u64];
        let bridged = [
            (BARRIER_GROUPS, &a[..], true, true),
            (BARRIER_GROUPS, &a[..], true, true),
            (BARRIER_GROUPS, &b[..], true, false),
            (BARRIER_GROUPS, &b[..], true, false),
            (BARRIER_GROUPS, &c[..], false, true),
            (BARRIER_GROUPS, &a[..], true, true),
        ];
        assert_eq!(
            dedup_bridged_barriers(&bridged, false),
            vec![(BARRIER_GROUPS, &a[..]), (BARRIER_GROUPS, &b[..])]
        );
        assert_eq!(
            dedup_bridged_barriers(&bridged, true),
            vec![(BARRIER_GROUPS, &a[..]), (BARRIER_GROUPS, &c[..])]
        );
    }

    fn push_op(stream: &mut Vec<u64>, op: u64, words: &[u64]) {
        stream.push(op | ((words.len() as u64) << 16));
        stream.extend_from_slice(words);
    }

    fn make_group_words(kind: u32, sync_before: u32, sync_after: u32) -> Vec<u64> {
        let rec_size = group_record_size(kind).unwrap();
        let mut bytes = vec![0u8; rec_size];
        bytes[0..4].copy_from_slice(&sync_before.to_ne_bytes());
        bytes[4..8].copy_from_slice(&sync_after.to_ne_bytes());
        let mut w = vec![1u64, 1u64, u64::from(kind) | (1u64 << 32)];
        for chunk in bytes.chunks(8) {
            let mut word = [0u8; 8];
            word[..chunk.len()].copy_from_slice(chunk);
            w.push(u64::from_ne_bytes(word));
        }
        w
    }

    fn make_barrier_words(kind: u32) -> Vec<u64> {
        let mut w = vec![1u64];
        let b = Barrier {
            kind,
            flags: 0,
            first: std::ptr::null(),
            second: 0,
            last: 0,
        };
        // SAFETY: `Barrier` is `#[repr(C)]` plain data of 32 bytes.
        let bytes = unsafe {
            std::slice::from_raw_parts(std::ptr::from_ref(&b).cast::<u8>(), size_of::<Barrier>())
        };
        for chunk in bytes.chunks_exact(8) {
            w.push(u64::from_ne_bytes(chunk.try_into().unwrap()));
        }
        w
    }

    fn make_tagged_rt_record(tag: u32, dropped: &mut Vec<Arc<AtomicBool>>) -> u64 {
        let flag = Arc::new(AtomicBool::new(false));
        dropped.push(flag.clone());
        Box::into_raw(Box::new(RtRecord {
            record: None,
            on_drop: Some(flag),
            tag,
        })) as u64
    }

    #[test]
    fn translate_coalesces_rt_records_across_bridged_barriers() {
        const SYNC_ALL: u32 = 0x1;
        const SYNC_COMPUTE: u32 = 0x80;
        const SYNC_BUILD_RTAS: u32 = 0x80_0000;

        #[derive(Debug, PartialEq, Eq)]
        enum Ev {
            Barrier(u64, Vec<u64>),
            RtWave(Vec<u32>),
        }

        let b_build_only = make_group_words(2, SYNC_BUILD_RTAS, SYNC_BUILD_RTAS);
        let b_comp_build = make_group_words(2, SYNC_COMPUTE, SYNC_BUILD_RTAS);
        let b_build_all = make_group_words(2, SYNC_BUILD_RTAS, SYNC_ALL);
        let b_uav = make_barrier_words(2);

        let mut dropped = Vec::new();
        let mut stream = Vec::new();
        push_op(&mut stream, RT_RECORD, &[make_tagged_rt_record(1, &mut dropped)]);
        push_op(&mut stream, BARRIER_GROUPS, &b_build_only);
        push_op(&mut stream, RT_RECORD, &[make_tagged_rt_record(2, &mut dropped)]);
        push_op(&mut stream, BARRIER_GROUPS, &b_comp_build);
        push_op(&mut stream, BARRIER_GROUPS, &b_comp_build);
        push_op(&mut stream, RT_RECORD, &[make_tagged_rt_record(3, &mut dropped)]);
        push_op(&mut stream, BARRIER_GROUPS, &b_build_all);
        push_op(&mut stream, RT_RECORD, &[make_tagged_rt_record(4, &mut dropped)]);
        push_op(&mut stream, BARRIER, &b_uav);
        push_op(&mut stream, RT_RECORD, &[make_tagged_rt_record(5, &mut dropped)]);
        push_op(&mut stream, BARRIER, &b_uav);

        let events = std::cell::RefCell::new(Vec::new());
        let abandoned = AtomicBool::new(false);
        let fake_list = 0x1234usize as This;
        let (calls, closed) = translate_with(
            fake_list,
            &stream,
            &abandoned,
            |_, op, w| events.borrow_mut().push(Ev::Barrier(op, w.to_vec())),
            |_, recs| events.borrow_mut().push(Ev::RtWave(recs.iter().map(|r| r.tag).collect())),
        );
        assert_eq!(calls, 11);
        assert!(!closed);
        assert_eq!(
            events.into_inner(),
            vec![
                Ev::Barrier(BARRIER_GROUPS, b_comp_build),
                Ev::Barrier(BARRIER, b_uav.clone()),
                Ev::RtWave(vec![1, 2, 3, 4, 5]),
                Ev::Barrier(BARRIER_GROUPS, b_build_all),
                Ev::Barrier(BARRIER, b_uav.clone()),
                Ev::Barrier(BARRIER, b_uav),
            ]
        );
        assert!(dropped.iter().all(|f| f.load(Acquire)));
    }

    #[test]
    fn translate_splits_rt_wave_on_non_bridgeable_barrier_and_ignores_empty_rt_record() {
        const SYNC_BUILD_RTAS: u32 = 0x80_0000;

        #[derive(Debug, PartialEq, Eq)]
        enum Ev {
            Barrier(u64, Vec<u64>),
            RtWave(Vec<u32>),
        }

        let b_global = make_group_words(0, SYNC_BUILD_RTAS, SYNC_BUILD_RTAS);
        let b_tex = make_group_words(1, SYNC_BUILD_RTAS, SYNC_BUILD_RTAS);
        let b_transition = make_barrier_words(0);

        let mut dropped = Vec::new();
        let mut stream = Vec::new();
        // Leading empty malformed RT_RECORD must not panic.
        push_op(&mut stream, RT_RECORD, &[]);
        push_op(&mut stream, RT_RECORD, &[make_tagged_rt_record(1, &mut dropped)]);
        push_op(&mut stream, BARRIER_GROUPS, &b_global);
        push_op(&mut stream, RT_RECORD, &[make_tagged_rt_record(2, &mut dropped)]);
        push_op(&mut stream, BARRIER_GROUPS, &b_tex);
        push_op(&mut stream, RT_RECORD, &[make_tagged_rt_record(3, &mut dropped)]);
        push_op(&mut stream, BARRIER, &b_transition);
        push_op(&mut stream, RT_RECORD, &[make_tagged_rt_record(4, &mut dropped)]);

        let events = std::cell::RefCell::new(Vec::new());
        let abandoned = AtomicBool::new(false);
        let fake_list = 0x1234usize as This;
        let (calls, closed) = translate_with(
            fake_list,
            &stream,
            &abandoned,
            |_, op, w| events.borrow_mut().push(Ev::Barrier(op, w.to_vec())),
            |_, recs| events.borrow_mut().push(Ev::RtWave(recs.iter().map(|r| r.tag).collect())),
        );
        assert_eq!(calls, 8);
        assert!(!closed);
        assert_eq!(
            events.into_inner(),
            vec![
                Ev::RtWave(vec![1]),
                Ev::Barrier(BARRIER_GROUPS, b_global),
                Ev::RtWave(vec![2]),
                Ev::Barrier(BARRIER_GROUPS, b_tex),
                Ev::RtWave(vec![3]),
                Ev::Barrier(BARRIER, b_transition),
                Ev::RtWave(vec![4]),
            ]
        );
        assert!(dropped.iter().all(|f| f.load(Acquire)));
    }
}

#[cfg(test)]
mod fast_path_tests {
    use super::*;

    fn test_list() -> Box<List> {
        Box::new(List {
            object: Object::new(&NEWER_LIST_FUNCTIONS),
            kind: 0,
            put: [0; 5],
            reserved: [0; 64],
            graphics_root_headers: [0; 128],
            compute_root_headers: [0; 128],
            pipeline_shadow: [0; 8],
            newer: [0; 256],
            uploads: Default::default(),
            host: None,
            state: Default::default(),
            earlier: Vec::new(),
            gate: Vec::new(),
            taken: std::sync::atomic::AtomicBool::new(false),
            worked: std::sync::atomic::AtomicBool::new(false),
            syncs: std::sync::atomic::AtomicU32::new(0),
            fresh_state: std::sync::atomic::AtomicBool::new(false),
            thin: thin::Front::default(),
        })
    }

    fn push_op(stream: &mut Vec<u64>, op: u64, words: &[u64]) {
        stream.push(op | ((words.len() as u64) << 16));
        stream.extend_from_slice(words);
    }

    #[test]
    fn translate_fast_path_reuses_state_guard_and_releases_before_slow_ops() {
        let list = test_list();
        let this: This = (&*list as *const List).cast();
        let (d0, p0) = super::super::take_counts();
        let mut stream = Vec::new();
        push_op(&mut stream, Plain::TOPOLOGY as u64, &[4]);
        push_op(&mut stream, Plain::DRAW as u64, &[3, 1, 0, 0]);
        push_op(&mut stream, Plain::DISPATCH as u64, &[1, 1, 1]);
        push_op(&mut stream, Plain::DRAW_INDEXED as u64, &[6, 1, 0, 0, 0]);
        // 显式白名单指令（VIEWPORTS）之后紧接非白名单指令（BARRIER、SET_PIPELINE、EXTERNAL）。
        push_op(&mut stream, VIEWPORTS, &[0]);
        push_op(&mut stream, BARRIER, &[0]);
        push_op(&mut stream, Plain::SET_PIPELINE as u64, &[0]);
        let unlocked = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let unlocked_ext = unlocked.clone();
        let ext = Box::new(External(Box::new(move |list| {
            // SAFETY: test list alive for the duration of translate.
            let list = unsafe { &*list.cast::<List>() };
            unlocked_ext.store(list.state.try_lock().is_ok(), Release);
        })));
        push_op(&mut stream, EXTERNAL, &[Box::into_raw(ext) as u64]);
        let barrier_free = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let barrier_free_c = barrier_free.clone();
        let abandoned = AtomicBool::new(false);
        let (calls, closed) = translate_with(
            this,
            &stream,
            &abandoned,
            |list, _op, _w| {
                // SAFETY: test list alive for the duration of translate.
                let list = unsafe { &*list.cast::<List>() };
                barrier_free_c.store(list.state.try_lock().is_ok(), Release);
            },
            |_, _| {},
        );
        assert_eq!(calls, 8);
        assert!(!closed);
        assert!(barrier_free.load(Acquire), "state guard must be released before BARRIER");
        assert!(unlocked.load(Acquire), "state guard must be released before EXTERNAL");
        let (d1, p1) = super::super::take_counts();
        assert!(d1 - d0 >= 2, "draw and draw_indexed counted");
        assert!(p1 - p0 >= 1, "dispatch counted");
    }
}

#[cfg(test)]
mod await_yield_tests {
    use super::*;
    use std::sync::Arc;

    static AWAIT_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn wait_while_translators_awaited_returns_immediately_when_idle() {
        let _lock = AWAIT_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!translators_awaited());
        let start = std::time::Instant::now();
        wait_while_translators_awaited(std::time::Duration::from_millis(500));
        assert!(start.elapsed() < std::time::Duration::from_millis(50));
    }

    #[test]
    fn wait_while_translators_awaited_wakes_immediately_when_last_guard_drops() {
        let _lock = AWAIT_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let guard = AwaitingTranslators::begin();
        assert!(translators_awaited());
        let releaser = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(10));
            drop(guard);
        });
        let start = std::time::Instant::now();
        wait_while_translators_awaited(std::time::Duration::from_millis(500));
        let elapsed = start.elapsed();
        releaser.join().unwrap();
        assert!(!translators_awaited());
        assert!(elapsed < std::time::Duration::from_millis(150), "elapsed={elapsed:?}");
    }

    #[test]
    fn wait_while_translators_awaited_respects_multiple_guards_and_cap() {
        let _lock = AWAIT_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let g1 = AwaitingTranslators::begin();
        let g2 = AwaitingTranslators::begin();
        let releaser = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(10));
            drop(g1);
            std::thread::sleep(std::time::Duration::from_millis(300));
            drop(g2);
        });
        let start = std::time::Instant::now();
        wait_while_translators_awaited(std::time::Duration::from_millis(50));
        let elapsed = start.elapsed();
        assert!(translators_awaited(), "second guard must still be held after cap");
        assert!(elapsed >= std::time::Duration::from_millis(35), "elapsed={elapsed:?}");
        assert!(elapsed < std::time::Duration::from_millis(250), "elapsed={elapsed:?}");
        releaser.join().unwrap();
        assert!(!translators_awaited());
    }

    #[test]
    fn wait_while_translators_awaited_zero_cap_returns_immediately_when_awaited() {
        let _lock = AWAIT_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _g = AwaitingTranslators::begin();
        assert!(translators_awaited());
        let start = std::time::Instant::now();
        wait_while_translators_awaited(std::time::Duration::ZERO);
        assert!(start.elapsed() < std::time::Duration::from_millis(50));
        assert!(translators_awaited());
    }

    #[test]
    fn wait_while_translators_awaited_max_duration_does_not_panic_and_wakes() {
        let _lock = AWAIT_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let g = AwaitingTranslators::begin();
        let releaser = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(10));
            drop(g);
        });
        let start = std::time::Instant::now();
        wait_while_translators_awaited(std::time::Duration::MAX);
        assert!(start.elapsed() < std::time::Duration::from_millis(500));
        releaser.join().unwrap();
        assert!(!translators_awaited());
    }

    #[test]
    fn wait_while_translators_awaited_multi_sleeper_concurrent_wakeup() {
        let _lock = AWAIT_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        for _ in 0..8 {
            let g = AwaitingTranslators::begin();
            let barrier = Arc::new(std::sync::Barrier::new(5));
            let handles: Vec<_> = (0..4)
                .map(|_| {
                    let b = barrier.clone();
                    std::thread::spawn(move || {
                        b.wait();
                        wait_while_translators_awaited(std::time::Duration::from_secs(2));
                    })
                })
                .collect();
            barrier.wait();
            std::thread::sleep(std::time::Duration::from_millis(5));
            drop(g);
            for h in handles {
                h.join().unwrap();
            }
            assert!(!translators_awaited());
        }
    }

    #[test]
    fn defer_lists_is_default_off_and_accepts_explicit_on_or_auto() {
        assert_eq!(super::parse_defer_lists(None), (false, false));
        assert_eq!(super::parse_defer_lists(Some("")), (false, false));
        assert_eq!(super::parse_defer_lists(Some("0")), (false, false));
        assert_eq!(super::parse_defer_lists(Some("off")), (false, false));
        assert_eq!(super::parse_defer_lists(Some("1")), (true, false));
        assert_eq!(super::parse_defer_lists(Some(" ON ")), (true, false));
        assert_eq!(super::parse_defer_lists(Some("auto")), (true, true));
    }
}
