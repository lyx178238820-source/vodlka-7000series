//! `LARP_OBJECT_DIRECT=1` (opt-in, default off; LarpCity #5707, after Nipeno's
//! `RicerBoy/DropItLikeItsHot#289` design): a buffer object's copy in card
//! memory the CPU maps (`Shadow::uploaded_copy`), written in place at first use
//! and at a write lock's close / open-use submission where that is as safe as
//! the queued upload it replaces. First use adapted from ka1qux/clancy-larp
//! b7352bf0, retaining the cut and copy guards here.
//!
//! **Slice C1 — 4 KiB Striped Dirty Tracking (`LARP_OBJECT_STRIPED`, default on):**
//! Large ring/pool buffer objects (such as the two multi-MiB rings kept locked
//! across the render frame) are partitioned into [`STRIPE`] (4 KiB) stripes,
//! each with its own `[last_queued_sub, first_sub_seeing_direct]` marks and a
//! 128-bit non-cryptographic content fingerprint of the bytes last sent to the
//! GPU. At a close or open-use upload:
//! - Stripes whose title bytes match the last sent fingerprint are skipped
//!   (0 PCIe WC writes, 0 staging bytes, 0 GPU `CopyBufferRegion` copies).
//! - Changed stripes whose own marks are free are written directly in place
//!   into the mapped `GPU_UPLOAD` buffer (coalesced into contiguous WC copies).
//! - Only changed stripes whose own marks are busy (or any dirty stripe during
//!   `post_cut`) fall back to sub-range queued `OwnedSend` uploads (`at`, `len`)
//!   cut from a single contiguous staging piece.
//!
//! Write-mark invariant (same as `LARP_HEAP_DIRECT` in `heapfeed/direct.rs`):
//! per-stripe marks order new in-place writes against older host-queued copies
//! (`marks[s][0]`) and against the first host submission that saw the previous
//! in-place write (`marks[s][1]`, plus `post_cut`). For bytes that stayed
//! unchanged across prior submissions and are later rewritten by the title,
//! GPU-read safety relies on the title's own GPU fences / ring-buffer lifetime
//! discipline not overwriting bytes still read by an in-flight GPU command list.
//!
//! Lock order is strictly `OWNED_SENDS` -> `Direct::state` (never inverted),
//! identical to the whole-object path.
//!
//! PCIe safety: the copy's mapping is write-combined card memory. It is only
//! ever written (title memory is read into a cached thread-local buffer for
//! hashing and copying; never read from the card back, not even by diagnostics:
//! [`check`] excludes direct objects from every read-back path). The
//! write-combining drain after the bytes land is an `SFENCE` on x86-64
//! (cheaper than a full `SeqCst` fence); other architectures keep the `SeqCst`
//! fence.

use std::cell::RefCell;
use std::ops::Range;
use std::sync::atomic::{AtomicU64, Ordering::{Relaxed, Release}};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use super::{OWNED_SENDS, OWNED_WAITING, OwnedSend, Shadow};

/// Page-sized stripe granularity for per-subrange marks and dirty-hash tracking (4 KiB).
pub(super) const STRIPE: usize = 4096;

/// A stripe's mark while a queued upload covering it waits for a take.
const PENDING: u64 = u64::MAX;

/// Max retained capacity of the thread-local title snapshot buffer (4 MiB).
const SNAPSHOT_KEEP: usize = 4 << 20;

thread_local! {
    /// Reusable cached-RAM buffer for reading and hashing title bytes before
    /// copying dirty stripes to write-combined `GPU_UPLOAD` or staging memory.
    static SNAPSHOT: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

pub(super) fn with_snapshot<R>(len: usize, f: impl FnOnce(&mut [u8]) -> R) -> R {
    SNAPSHOT.with(|cell| match cell.try_borrow_mut() {
        Ok(mut buf) => {
            if buf.len() < len {
                buf.resize(len, 0);
            }
            let out = f(&mut buf[..len]);
            if buf.capacity() > SNAPSHOT_KEEP {
                buf.truncate(SNAPSHOT_KEEP);
                buf.shrink_to(SNAPSHOT_KEEP);
            }
            out
        }
        Err(_) => {
            let mut buf = vec![0u8; len];
            f(&mut buf)
        }
    })
}

/// 极速 128-bit 非密码学内容指纹：4 路独立 `u64` 累加器每次吞吐 32 字节，
/// 处理剩余 8 字节块与尾部字节，混入长度后经两轮 SplitMix64 终结混合。
#[inline]
pub(super) fn hash_stripe(bytes: &[u8]) -> [u64; 2] {
    const M0: u64 = 0x9e37_79b9_7f4a_7c15;
    const M1: u64 = 0xc2b2_ae3d_27d4_eb4f;
    const M2: u64 = 0x1656_67b1_9e37_79f9;
    const M3: u64 = 0x85eb_ca77_c2b2_ae63;

    let mut a = 0x243f_6a88_85a3_08d3u64;
    let mut b = 0x1319_8a2e_0370_7344u64;
    let mut c = 0xa409_3822_299f_31d0u64;
    let mut d = 0x082e_fa98_ec4e_6c89u64;

    let mut chunks = bytes.chunks_exact(32);
    for chunk in &mut chunks {
        let x0 = u64::from_le_bytes(chunk[0..8].try_into().unwrap());
        let x1 = u64::from_le_bytes(chunk[8..16].try_into().unwrap());
        let x2 = u64::from_le_bytes(chunk[16..24].try_into().unwrap());
        let x3 = u64::from_le_bytes(chunk[24..32].try_into().unwrap());
        a = (a ^ x0).wrapping_mul(M0).rotate_left(31);
        b = (b ^ x1).wrapping_mul(M1).rotate_left(29);
        c = (c ^ x2).wrapping_mul(M2).rotate_left(37);
        d = (d ^ x3).wrapping_mul(M3).rotate_left(23);
    }

    let mut rest = chunks.remainder();
    let mut lane = 0usize;
    while rest.len() >= 8 {
        let (word, tail) = rest.split_at(8);
        let x = u64::from_le_bytes(word.try_into().unwrap());
        match lane & 3 {
            0 => a = (a ^ x).wrapping_mul(M0).rotate_left(31),
            1 => b = (b ^ x).wrapping_mul(M1).rotate_left(29),
            2 => c = (c ^ x).wrapping_mul(M2).rotate_left(37),
            _ => d = (d ^ x).wrapping_mul(M3).rotate_left(23),
        }
        lane += 1;
        rest = tail;
    }
    let mut tail = 0u64;
    for (i, &byte) in rest.iter().enumerate() {
        tail |= u64::from(byte) << (i * 8);
    }

    let len = bytes.len() as u64;
    let x = a ^ b.rotate_left(13) ^ c.rotate_left(29) ^ d.rotate_left(47)
        ^ len ^ tail.rotate_left(11);
    let y = a.rotate_left(17) ^ b.rotate_left(41) ^ c.rotate_left(7) ^ d.rotate_left(53)
        ^ len.wrapping_mul(M0) ^ tail;
    [splitmix64(splitmix64(x)), splitmix64(splitmix64(y))]
}

#[inline]
fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut z = x;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

fn parse_striped(value: Option<&str>) -> bool {
    !matches!(value.map(str::trim), Some("0" | "off" | "false" | "no" | "OFF" | "FALSE" | "NO"))
}

pub(super) fn striped_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = parse_striped(std::env::var("LARP_OBJECT_STRIPED").ok().as_deref());
        if !on {
            tracing::info!("buffer objects: striped dirty-tracking disabled (LARP_OBJECT_STRIPED=0)");
        }
        on
    })
}

/// Per-object writer serialization and last-sent stripe content fingerprints.
pub(super) struct DirectState {
    hashes: Box<[Option<[u64; 2]>]>,
    /// 每次写入 `hashes` 后自增，用于两阶段关闭检测并发版本漂移。
    version: u64,
}

impl DirectState {
    /// Updates every stripe's hash from a full-object snapshot (`bytes.len() == len`).
    pub(super) fn record_full(&mut self, bytes: &[u8]) {
        for (s, slot) in self.hashes.iter_mut().enumerate() {
            let start = s * STRIPE;
            if start >= bytes.len() {
                *slot = None;
                break;
            }
            let end = (start + STRIPE).min(bytes.len());
            *slot = Some(hash_stripe(&bytes[start..end]));
        }
        self.version = self.version.wrapping_add(1);
    }
}

/// What a buffer object's copy in card memory the CPU maps has.
pub(super) struct Direct {
    /// Where the CPU maps the copy's buffer (`len` bytes at least).
    map: usize,
    /// Object length in bytes.
    len: usize,
    /// Per-4KiB-stripe marks: `[last_queued_sub (or PENDING), first_sub_seeing_direct]`.
    marks: Box<[[AtomicU64; 2]]>,
    /// Held while bytes are written in place (and by the check), so two
    /// closes write in turn. Taken with `OWNED_SENDS` held, in that order only.
    state: Mutex<DirectState>,
}

impl Direct {
    pub(super) fn new(map: *mut u8, len: usize) -> Direct {
        let stripes = len.max(1).div_ceil(STRIPE);
        let marks: Vec<[AtomicU64; 2]> = (0..stripes).map(|_| [AtomicU64::new(0), AtomicU64::new(0)]).collect();
        let hashes = vec![None; stripes].into_boxed_slice();
        Direct {
            map: map as usize,
            len,
            marks: marks.into_boxed_slice(),
            state: Mutex::new(DirectState { hashes, version: 0 }),
        }
    }

    #[inline]
    fn stripe_range(&self, at: u64, len: u64) -> Range<usize> {
        let n = self.marks.len();
        if n == 0 || len == 0 {
            return 0..0;
        }
        let start = ((at as usize) / STRIPE).min(n);
        let end = (at.saturating_add(len) as usize).div_ceil(STRIPE).min(n);
        start..end.max(start)
    }

    /// Called under OWNED_SENDS. A queued fallback must also take this
    /// lock before reading, so it cannot pass an unfinished first write.
    pub(super) fn lock(&self) -> MutexGuard<'_, DirectState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Whole-object reservation (used on first use and when `LARP_OBJECT_STRIPED=0`).
    fn reserve_all(&self, finished: u64, cut: u64, post_cut: bool) -> Option<MutexGuard<'_, DirectState>> {
        if post_cut {
            return None;
        }
        for m in &self.marks {
            if !crate::heapfeed::direct_may_write(m[0].load(Relaxed), m[1].load(Relaxed), finished, cut) {
                return None;
            }
        }
        for m in &self.marks {
            m[1].fetch_max(cut + 1, Relaxed);
        }
        Some(self.lock())
    }
}

/// `LARP_OBJECT_DIRECT`: since the last line:
/// - `[0..2]`: closes/bytes written directly in place
/// - `[2..4]`: closes/bytes queued via staging + GPU `CopyBufferRegion`
/// - `[4..6]`: closes fully skipped / unchanged bytes skipped by striped hashing
static COUNTS: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];

/// An upload of `shadow` covering `[at, at + len)` was queued (under
/// `OWNED_SENDS`): those stripes are pending until a take.
pub(super) fn queued(shadow: &Shadow, at: u64, len: u64) {
    if let Some(d) = &shadow.object_direct {
        for s in d.stripe_range(at, len) {
            d.marks[s][0].store(PENDING, Relaxed);
        }
    }
}

/// Submission `number` took the queued upload of `shadow` covering
/// `[at, at + len)` (under `OWNED_SENDS`; a take empties the list).
pub(super) fn taken(shadow: &Shadow, at: u64, len: u64, number: u64) {
    if let Some(d) = &shadow.object_direct {
        for s in d.stripe_range(at, len) {
            d.marks[s][0].store(number, Relaxed);
        }
    }
}

/// RAII guard for a single write entered via `direct_write_enter(1)`: guarantees
/// `SFENCE` + `direct_write_done` runs even on unwind so `wait_written` never deadlocks.
struct WriteEpoch(u64);

impl WriteEpoch {
    fn enter() -> Self {
        Self(crate::heapfeed::direct_write_enter(1))
    }
}

impl Drop for WriteEpoch {
    fn drop(&mut self) {
        // Drain write-combined stores before letting the next writer or cut proceed.
        crate::heapfeed::direct_write_done(self.0, 1);
    }
}

/// A whole-object write reserved before the table publishes a new copy, or at
/// close when `LARP_OBJECT_STRIPED=0`. A cut cannot pass the reservation until
/// the mapped stores have drained.
pub(super) struct Write<'a> {
    shadow: &'a Arc<Shadow>,
    object: &'a crate::bufobj::Object,
    direct: &'a Direct,
    why: crate::bufobj::Sent,
    // Drop `_epoch` before `writing` (`DirectState` lock) so WC stores drain
    // before the next writer enters.
    _epoch: WriteEpoch,
    writing: MutexGuard<'a, DirectState>,
}

/// Decide under OWNED_SENDS so a cut cannot miss the shared write epoch.
pub(super) fn begin(shadow: &Arc<Shadow>, why: crate::bufobj::Sent) -> Option<Write<'_>> {
    let direct = shadow.object_direct.as_deref()?;
    let object = shadow.uploaded.as_deref()?;
    let _sends = OWNED_SENDS.lock().unwrap_or_else(|e| e.into_inner());
    let (finished, cut) = (crate::host::finished(), crate::heapfeed::direct_cut());
    let Some(writing) = direct.reserve_all(finished, cut, crate::heapfeed::post_cut()) else {
        if matches!(why, crate::bufobj::Sent::Close) {
            COUNTS[2].fetch_add(1, Relaxed);
            COUNTS[3].fetch_add(shadow.len, Relaxed);
        }
        return None;
    };
    let _epoch = WriteEpoch::enter();
    Some(Write { shadow, object, direct, why, _epoch, writing })
}

impl Write<'_> {
    /// No table or send lock is held over the title read.
    pub(super) fn finish(mut self) {
        #[cfg(feature = "diagnostics")]
        check::written(self.shadow);
        let len = self.shadow.len as usize;
        if striped_enabled() {
            with_snapshot(len, |snap| {
                if !crate::host::read_title(self.object.start as *const u8, snap) {
                    snap.fill(0);
                }
                // SAFETY: the copy is mapped whole and held alive by shadow.
                // The per-copy lock excludes any overlapping writes.
                unsafe {
                    std::ptr::copy_nonoverlapping(snap.as_ptr(), self.direct.map as *mut u8, len);
                }
                self.writing.record_full(snap);
                crate::bufobj::sent(self.object, self.why, snap);
            });
        } else {
            // SAFETY: the copy is mapped whole and held alive by shadow.
            let into = unsafe { std::slice::from_raw_parts_mut(self.direct.map as *mut u8, len) };
            #[cfg(feature = "diagnostics")]
            {
                let mut beside = vec![0u8; len];
                if !crate::host::read_title(self.shadow.start as *const u8, &mut beside) {
                    beside.fill(0);
                }
                into.copy_from_slice(&beside);
                crate::bufobj::sent(self.object, self.why, &beside);
            }
            #[cfg(not(feature = "diagnostics"))]
            {
                if !crate::host::read_title(self.shadow.start as *const u8, into) {
                    into.fill(0);
                }
                crate::bufobj::sent(self.object, self.why, into);
            }
        }
        if matches!(self.why, crate::bufobj::Sent::Close) {
            COUNTS[0].fetch_add(1, Relaxed);
            COUNTS[1].fetch_add(self.shadow.len, Relaxed);
        }
    }
}

/// Coalesces sorted stripe indices into contiguous `[start_byte, end_byte)` runs.
fn push_run(runs: &mut Vec<(usize, usize)>, start: usize, end: usize) {
    if let Some(last) = runs.last_mut()
        && last.1 == start
    {
        last.1 = end;
    } else {
        runs.push((start, end));
    }
}

/// Reusable classification buffers for [`Direct::classify_stripes`] and
/// [`close_striped`]（线程本地复用，避免每次 close 重新分配 4 个 `Vec`）。
#[derive(Default)]
struct StripePlan {
    dirty_stripes: Vec<(usize, [u64; 2])>,
    direct_stripes: Vec<(usize, [u64; 2])>,
    queued_stripes: Vec<(usize, [u64; 2])>,
    direct_runs: Vec<(usize, usize)>,
    queued_runs: Vec<(usize, usize)>,
    skipped_bytes: u64,
    direct_bytes: u64,
    queued_bytes: u64,
}

impl StripePlan {
    fn clear(&mut self) {
        self.dirty_stripes.clear();
        self.direct_stripes.clear();
        self.queued_stripes.clear();
        self.direct_runs.clear();
        self.queued_runs.clear();
        self.skipped_bytes = 0;
        self.direct_bytes = 0;
        self.queued_bytes = 0;
    }

    /// 仅清空阶段 2 的分类结果，保留阶段 1 已计算的 `dirty_stripes` 与 `skipped_bytes`。
    fn clear_classification(&mut self) {
        self.direct_stripes.clear();
        self.queued_stripes.clear();
        self.direct_runs.clear();
        self.queued_runs.clear();
        self.direct_bytes = 0;
        self.queued_bytes = 0;
    }
}

thread_local! {
    /// 每个翻译线程复用的 stripe 分类缓冲。
    static STRIPE_PLAN: RefCell<StripePlan> = RefCell::new(StripePlan::default());
}

/// Maps coalesced queued destination runs `[run_start, run_end)` onto contiguous
/// upload staging sub-ranges `(upload_offset, dest_at, run_len)`.
fn queued_send_ranges(base_offset: u64, queued_runs: &[(usize, usize)]) -> impl Iterator<Item = (u64, u64, u64)> + '_ {
    let mut cursor = 0u64;
    queued_runs.iter().map(move |&(run_start, run_end)| {
        let run_len = (run_end - run_start) as u64;
        let send_offset = base_offset + cursor;
        cursor += run_len;
        (send_offset, run_start as u64, run_len)
    })
}

impl Direct {
    /// 阶段 1：扫描全部 4 KiB stripe，仅记录指纹与已发送指纹不同的脏块。
    /// 调用方必须只持有 `direct.lock()`（绝不持有 `OWNED_SENDS`）。
    fn scan_dirty_stripes(&self, state: &DirectState, snap: &[u8], plan: &mut StripePlan) {
        plan.dirty_stripes.clear();
        plan.skipped_bytes = 0;
        let len = snap.len();
        for s in 0..self.marks.len() {
            let start = s * STRIPE;
            if start >= len {
                break;
            }
            let end = (start + STRIPE).min(len);
            let h = hash_stripe(&snap[start..end]);
            if state.hashes[s] == Some(h) {
                plan.skipped_bytes += (end - start) as u64;
            } else {
                plan.dirty_stripes.push((s, h));
            }
        }
    }

    /// 阶段 2：仅对已确认的脏块按 marks 与 `(finished, cut, post_cut)` 分类。
    fn classify_dirty_stripes(
        &self,
        dirty: &[(usize, [u64; 2])],
        len: usize,
        finished: u64,
        cut: u64,
        post_cut: bool,
        plan: &mut StripePlan,
    ) {
        plan.clear_classification();
        for &(s, h) in dirty {
            let start = s * STRIPE;
            if start >= len {
                break;
            }
            let end = (start + STRIPE).min(len);
            let can_direct = !post_cut
                && crate::heapfeed::direct_may_write(
                    self.marks[s][0].load(Relaxed),
                    self.marks[s][1].load(Relaxed),
                    finished,
                    cut,
                );
            if can_direct {
                plan.direct_stripes.push((s, h));
                push_run(&mut plan.direct_runs, start, end);
                plan.direct_bytes += (end - start) as u64;
            } else {
                plan.queued_stripes.push((s, h));
                push_run(&mut plan.queued_runs, start, end);
                plan.queued_bytes += (end - start) as u64;
            }
        }
    }

    /// Classifies every 4 KiB stripe of `snap` into unchanged-skipped, direct
    /// in-place WC writes, or queued sub-range GPU copies without mutating
    /// marks or hashes.
    #[cfg(test)]
    fn classify_stripes(
        &self,
        state: &DirectState,
        snap: &[u8],
        finished: u64,
        cut: u64,
        post_cut: bool,
        plan: &mut StripePlan,
    ) {
        plan.clear();
        let len = snap.len();
        for s in 0..self.marks.len() {
            let start = s * STRIPE;
            if start >= len {
                break;
            }
            let end = (start + STRIPE).min(len);
            let h = hash_stripe(&snap[start..end]);
            if state.hashes[s] == Some(h) {
                plan.skipped_bytes += (end - start) as u64;
                continue;
            }
            let can_direct = !post_cut
                && crate::heapfeed::direct_may_write(
                    self.marks[s][0].load(Relaxed),
                    self.marks[s][1].load(Relaxed),
                    finished,
                    cut,
                );
            if can_direct {
                plan.direct_stripes.push((s, h));
                push_run(&mut plan.direct_runs, start, end);
                plan.direct_bytes += (end - start) as u64;
            } else {
                plan.queued_stripes.push((s, h));
                push_run(&mut plan.queued_runs, start, end);
                plan.queued_bytes += (end - start) as u64;
            }
        }
    }
}

/// 全未变短路：记录 sent 计数并返回，全程不触碰 `OWNED_SENDS`。
fn finish_skipped_close(object: &crate::bufobj::Object, snap: &[u8], skipped_bytes: u64) {
    crate::bufobj::sent(object, crate::bufobj::Sent::Close, snap);
    COUNTS[4].fetch_add(1, Relaxed);
    if skipped_bytes > 0 {
        COUNTS[5].fetch_add(skipped_bytes, Relaxed);
    }
}

/// Striped dirty-tracked close/open-use upload for a `LARP_OBJECT_DIRECT`
/// buffer object. Returns `true` when handled (skip, direct, queued sub-ranges,
/// or OOM reported); returns `false` if this shadow is not a direct object or
/// `LARP_OBJECT_STRIPED=0`.
pub(super) fn close_striped(shadow: &Arc<Shadow>) -> bool {
    if !striped_enabled() {
        return false;
    }
    let (Some(direct), Some(object)) = (shadow.object_direct.as_deref(), shadow.uploaded.as_deref()) else {
        return false;
    };
    let len = shadow.len as usize;
    debug_assert_eq!(len, direct.len);
    let mut made: Option<crate::staging::Made> = None;

    with_snapshot(len, |snap| {
        STRIPE_PLAN.with(|cell| {
            let mut plan = cell.borrow_mut();
            plan.clear();

            // 阶段 1：仅持 `direct.lock()` 读取标题内存并扫描脏块，绝不触碰全局 `OWNED_SENDS`。
            let mut seen_version = {
                let state = direct.lock();
                if !crate::host::read_title(object.start as *const u8, snap) {
                    snap.fill(0);
                }
                direct.scan_dirty_stripes(&state, snap, &mut plan);
                state.version
            };

            // 全量未变化极速短路：全程零次获取 `OWNED_SENDS`。
            if plan.dirty_stripes.is_empty() {
                finish_skipped_close(object, snap, plan.skipped_bytes);
                return;
            }

            // 阶段 2：仅有脏块时按严格锁序 `OWNED_SENDS -> direct.lock()` 进入。
            loop {
                let mut sends = OWNED_SENDS.lock().unwrap_or_else(|e| e.into_inner());
                let mut state = direct.lock();
                let (finished, cut, post_cut) =
                    (crate::host::finished(), crate::heapfeed::direct_cut(), crate::heapfeed::post_cut());

                // 版本漂移（罕见的并发 close 同对象）：用当前 snap 原地重算脏块。
                if state.version != seen_version {
                    direct.scan_dirty_stripes(&state, snap, &mut plan);
                    seen_version = state.version;
                    if plan.dirty_stripes.is_empty() {
                        let skipped = plan.skipped_bytes;
                        drop(state);
                        drop(sends);
                        finish_skipped_close(object, snap, skipped);
                        return;
                    }
                }

                let dirty = std::mem::take(&mut plan.dirty_stripes);
                direct.classify_dirty_stripes(&dirty, snap.len(), finished, cut, post_cut, &mut plan);
                plan.dirty_stripes = dirty;

                // 在修改任何 marks/hashes 之前先为所有 queued runs 切一整段
                // staging，保证 arena 扩容重试的原子性。
                if plan.queued_bytes > 0 {
                    match sends.staging.cut_from(plan.queued_bytes, &mut made) {
                        Ok(piece) => {
                            let crate::staging::Piece { buffer: upload, offset, data, arena } = piece;
                            for (send_offset, at, run_len) in queued_send_ranges(offset, &plan.queued_runs) {
                                let cursor = (send_offset - offset) as usize;
                                // SAFETY: `piece` holds `plan.queued_bytes` bytes; `cursor + run_len <= plan.queued_bytes`.
                                unsafe {
                                    std::ptr::copy_nonoverlapping(
                                        snap.as_ptr().add(at as usize),
                                        data.add(cursor),
                                        run_len as usize,
                                    );
                                }
                                sends.sends.push(OwnedSend {
                                    copy: shadow.clone(),
                                    upload: upload.clone(),
                                    offset: send_offset,
                                    at,
                                    len: run_len,
                                    arena,
                                });
                            }
                            for &(s, h) in &plan.queued_stripes {
                                direct.marks[s][0].store(PENDING, Relaxed);
                                state.hashes[s] = Some(h);
                            }
                            OWNED_WAITING.store(true, Release);
                        }
                        Err(want) => {
                            drop(state);
                            drop(sends);
                            drop(made.take());
                            match want.make() {
                                Some(m) => {
                                    made = Some(m);
                                    continue;
                                }
                                None => {
                                    super::no_upload(shadow);
                                    return;
                                }
                            }
                        }
                    }
                }

                // 发布 direct-stripe marks 与 hashes；在 `OWNED_SENDS` 下进入
                // 写 epoch，随后释放 `OWNED_SENDS` 再执行 WC PCIe 拷贝。
                if plan.direct_bytes > 0 {
                    for &(s, h) in &plan.direct_stripes {
                        direct.marks[s][1].fetch_max(cut + 1, Relaxed);
                        state.hashes[s] = Some(h);
                    }
                }
                if plan.direct_bytes > 0 || plan.queued_bytes > 0 {
                    state.version = state.version.wrapping_add(1);
                }
                if plan.direct_bytes > 0 {
                    let epoch = WriteEpoch::enter();
                    drop(sends);
                    drop(made);
                    #[cfg(feature = "diagnostics")]
                    check::written(shadow);
                    for &(run_start, run_end) in &plan.direct_runs {
                        // SAFETY: `direct.map` maps `len` bytes and `state` serializes writers.
                        unsafe {
                            std::ptr::copy_nonoverlapping(
                                snap.as_ptr().add(run_start),
                                (direct.map + run_start) as *mut u8,
                                run_end - run_start,
                            );
                        }
                    }
                    drop(epoch);
                    crate::bufobj::sent(object, crate::bufobj::Sent::Close, snap);
                    drop(state);
                } else {
                    crate::bufobj::sent(object, crate::bufobj::Sent::Close, snap);
                    drop(state);
                    drop(sends);
                    drop(made);
                }

                // Telemetry: track exact byte totals across direct, queued, and unchanged-skipped.
                if plan.skipped_bytes > 0 {
                    COUNTS[5].fetch_add(plan.skipped_bytes, Relaxed);
                }
                if plan.direct_bytes > 0 {
                    COUNTS[0].fetch_add(1, Relaxed);
                    COUNTS[1].fetch_add(plan.direct_bytes, Relaxed);
                }
                if plan.queued_bytes > 0 {
                    COUNTS[2].fetch_add(1, Relaxed);
                    COUNTS[3].fetch_add(plan.queued_bytes, Relaxed);
                }
                if plan.direct_bytes == 0 && plan.queued_bytes == 0 {
                    COUNTS[4].fetch_add(1, Relaxed);
                }
                return;
            }
        });
    });
    true
}

/// Diagnostics, `LARP_OBJECT_DIRECT`: buffer objects' copies written in
/// place. Never reads the card back: the copies sit in write-combined card
/// memory, and a CPU read of them would crawl over PCIe, so direct objects
/// are excluded from every read-back and only their guard conditions are
/// re-checked here. Up to [`check::EACH`] copies a submission, in turn.
#[cfg(feature = "diagnostics")]
pub(crate) mod check {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    use std::sync::{Arc, Mutex, Weak};

    use super::Shadow;

    /// Copies written in place checked a submission at most.
    pub(crate) const EACH: usize = 16;

    /// The copies written in place so far, by address.
    static COPIES: Mutex<Vec<(usize, Weak<Shadow>)>> = Mutex::new(Vec::new());
    static NEXT: AtomicU64 = AtomicU64::new(0);
    /// Since the last line: re-checked, passed over (a lock open, left, or an
    /// upload pending); direct copies are never read back over PCIe.
    static COUNTS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

    /// `shadow` was written in place: watched from now on.
    pub(super) fn written(shadow: &Arc<Shadow>) {
        let at = Arc::as_ptr(shadow) as usize;
        let mut copies = COPIES.lock().unwrap_or_else(|e| e.into_inner());
        if !copies.iter().any(|(a, w)| *a == at && w.strong_count() > 0) {
            copies.retain(|(_, w)| w.strong_count() > 0);
            copies.push((at, Arc::downgrade(shadow)));
        }
    }

    /// At a submission: the next copies' guard conditions re-checked. The
    /// card's bytes are deliberately NOT read: write-combined card memory
    /// must never be read back over PCIe ([`super`]).
    pub(crate) fn sweep() {
        let picked: Vec<Arc<Shadow>> = {
            let copies = COPIES.lock().unwrap_or_else(|e| e.into_inner());
            if copies.is_empty() {
                return;
            }
            let from = NEXT.fetch_add(EACH as u64, Relaxed) as usize;
            (0..EACH.min(copies.len())).filter_map(|k| copies[(from + k) % copies.len()].1.upgrade()).collect()
        };
        let finished = crate::host::finished();
        for copy in picked {
            let (Some(object), Some(d)) = (&copy.uploaded, &copy.object_direct) else { continue };
            let pending = d.marks.iter().any(|m| m[0].load(Relaxed) > finished);
            // Under its lock, so a close writing in place meanwhile is
            // ordered against this look: the guards it decided by still hold.
            let _writing = d.lock();
            if object.lock_open() || !object.in_class() || pending {
                COUNTS[1].fetch_add(1, Relaxed);
                continue;
            }
            COUNTS[0].fetch_add(1, Relaxed);
        }
    }

    /// The line, since the last one.
    pub(super) fn line() {
        let [checked, passed] = std::array::from_fn(|i| COUNTS[i].swap(0, Relaxed));
        if checked + passed > 0 {
            tracing::debug!(
                "buffer objects' copies written in place (LARP_OBJECT_DIRECT): {checked} re-checked, \
                 {passed} passed over (a lock open, left the class or an upload pending); never read back over PCIe"
            );
        }
    }
}

/// `LARP_OBJECT_DIRECT`'s line with the frame line, when in use.
pub(crate) fn line(frames: f64) {
    if !crate::bufobj::direct_wanted() {
        return;
    }
    #[cfg(feature = "diagnostics")]
    check::line();
    let c: [u64; 6] = std::array::from_fn(|i| COUNTS[i].swap(0, Relaxed));
    let total_bytes = c[1] + c[3] + c[5];
    let dirty_bytes = c[1] + c[3];
    let direct_of_dirty_pct = if dirty_bytes == 0 {
        100.0
    } else {
        100.0 * c[1] as f64 / dirty_bytes as f64
    };
    let skipped_pct = if total_bytes == 0 {
        0.0
    } else {
        100.0 * c[5] as f64 / total_bytes as f64
    };
    tracing::info!(
        "buffer objects at closes (LARP_OBJECT_DIRECT=1) per frame: in-place {:.1} ({:.2} MB, {:.1}% of dirty), \
         unchanged skipped {:.1} whole ({:.2} MB, {:.1}% of total), queued GPU copy {:.1} ({:.2} MB)",
        c[0] as f64 / frames,
        c[1] as f64 / 1e6 / frames,
        direct_of_dirty_pct,
        c[4] as f64 / frames,
        c[5] as f64 / 1e6 / frames,
        skipped_pct,
        c[2] as f64 / frames,
        c[3] as f64 / 1e6 / frames,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mapped_first_write_serializes_closes_and_marks_the_next_cut() {
        let mut byte = 0u8;
        let direct = Direct::new(&raw mut byte, 1);
        let first = direct.reserve_all(8, 10, false).expect("the new mapping has no pending copies");
        assert_eq!(direct.marks[0][1].load(Relaxed), 11);
        assert!(direct.state.try_lock().is_err());
        drop(first);
        // A later close before the cut can replace the same bytes. Once
        // the cut has seen them, the GPU must finish before the next one.
        assert!(direct.reserve_all(8, 10, false).is_some());
        assert!(direct.reserve_all(10, 11, false).is_none());
        assert!(direct.reserve_all(11, 11, false).is_some());
        assert_eq!(direct.marks[0][1].load(Relaxed), 12);
    }

    #[test]
    fn mapped_first_write_falls_back_across_a_cut_or_queued_copy() {
        let mut byte = 0u8;
        let direct = Direct::new(&raw mut byte, 1);
        assert!(direct.reserve_all(8, 10, true).is_none());
        direct.marks[0][0].store(PENDING, Relaxed);
        assert!(direct.reserve_all(8, 10, false).is_none());
        direct.marks[0][0].store(11, Relaxed);
        assert!(direct.reserve_all(10, 11, false).is_none());
        assert!(direct.reserve_all(11, 11, false).is_some());
    }

    #[test]
    fn striped_marks_and_hashes_isolate_independent_ring_slices() {
        assert!(parse_striped(None));
        assert!(parse_striped(Some("1")));
        assert!(!parse_striped(Some("0")));
        assert!(!parse_striped(Some("off")));

        // 3 stripes (12 KiB) simulating a 3-slice ring buffer object.
        let mut backing = vec![0u8; 3 * STRIPE];
        let direct = Direct::new(backing.as_mut_ptr(), backing.len());
        assert_eq!(direct.marks.len(), 3);
        assert_eq!(direct.stripe_range(0, STRIPE as u64), 0..1);
        assert_eq!(direct.stripe_range(STRIPE as u64, STRIPE as u64), 1..2);
        assert_eq!(direct.stripe_range(STRIPE as u64 + 100, STRIPE as u64), 1..3);

        // Busy stripe 0 must not block direct write on stripe 1.
        direct.marks[0][1].store(11, Relaxed);
        assert!(!crate::heapfeed::direct_may_write(
            direct.marks[0][0].load(Relaxed),
            direct.marks[0][1].load(Relaxed),
            10,
            11,
        ));
        assert!(crate::heapfeed::direct_may_write(
            direct.marks[1][0].load(Relaxed),
            direct.marks[1][1].load(Relaxed),
            10,
            11,
        ));

        // 128-bit 非密码学指纹检测 stripe 内任意单 bit 改动，且
        // `DirectState::record_full` 独立跟踪每个 stripe。
        let mut slice = vec![0x5Au8; 2 * STRIPE + 123];
        let mut st = direct.lock();
        st.record_full(&slice);
        assert_eq!(st.hashes[0], Some(hash_stripe(&slice[..STRIPE])));
        assert_eq!(st.hashes[1], Some(hash_stripe(&slice[STRIPE..2 * STRIPE])));
        assert_eq!(st.hashes[2], Some(hash_stripe(&slice[2 * STRIPE..])));
        slice[STRIPE + 7] ^= 1;
        assert_eq!(st.hashes[0], Some(hash_stripe(&slice[..STRIPE])));
        assert_ne!(st.hashes[1], Some(hash_stripe(&slice[STRIPE..2 * STRIPE])));
        assert_eq!(st.hashes[2], Some(hash_stripe(&slice[2 * STRIPE..])));
        drop(st);

        // Contiguous runs coalesce cleanly while disjoint runs stay separate.
        let mut runs = Vec::new();
        push_run(&mut runs, 0, STRIPE);
        push_run(&mut runs, STRIPE, 2 * STRIPE);
        push_run(&mut runs, 3 * STRIPE, 3 * STRIPE + 512);
        assert_eq!(runs, vec![(0, 2 * STRIPE), (3 * STRIPE, 3 * STRIPE + 512)]);
    }

    #[test]
    fn classify_stripes_routes_post_cut_and_busy_stripes_to_coalesced_queued_sends() {
        // 5 stripes (4 full 4 KiB stripes + 512 B partial tail).
        let len = 4 * STRIPE + 512;
        let mut backing = vec![0u8; len];
        let direct = Direct::new(backing.as_mut_ptr(), len);
        let mut snap = vec![0x11u8; len];
        {
            let mut st = direct.lock();
            st.record_full(&snap);
        }

        // Modify stripes 0, 1, 3, 4 (leaving stripe 2 unchanged).
        snap[10] ^= 0xFF;
        snap[STRIPE + 20] ^= 0xFF;
        snap[3 * STRIPE + 30] ^= 0xFF;
        snap[4 * STRIPE + 40] ^= 0xFF;

        // Mark stripe 0 as PENDING queued copy, stripe 1 as InFlight direct,
        // stripe 3 and 4 as free (marks = [0, 0]).
        direct.marks[0][0].store(PENDING, Relaxed);
        direct.marks[1][1].store(11, Relaxed);

        let st = direct.lock();
        let mut plan = StripePlan::default();

        // Normal (post_cut = false): stripe 2 skipped; 0 & 1 coalesced into one
        // queued run; 3 & 4 coalesced into one direct run.
        direct.classify_stripes(&st, &snap, 10, 11, false, &mut plan);
        assert_eq!(plan.skipped_bytes, STRIPE as u64);
        assert_eq!(plan.queued_runs, vec![(0, 2 * STRIPE)]);
        assert_eq!(plan.queued_bytes, (2 * STRIPE) as u64);
        assert_eq!(plan.direct_runs, vec![(3 * STRIPE, len)]);
        assert_eq!(plan.direct_bytes, (STRIPE + 512) as u64);

        // Post-cut (post_cut = true): EVERY dirty stripe is forced to queued
        // (zero direct writes), while unchanged stripe 2 stays skipped and the
        // two disjoint dirty runs produce exact contiguous staging offsets.
        direct.classify_stripes(&st, &snap, 10, 11, true, &mut plan);
        assert_eq!(plan.skipped_bytes, STRIPE as u64);
        assert_eq!(plan.direct_bytes, 0);
        assert!(plan.direct_runs.is_empty());
        assert_eq!(plan.queued_runs, vec![(0, 2 * STRIPE), (3 * STRIPE, len)]);
        assert_eq!(plan.queued_bytes, (3 * STRIPE + 512) as u64);

        let sends: Vec<(u64, u64, u64)> = queued_send_ranges(1024, &plan.queued_runs).collect();
        assert_eq!(
            sends,
            vec![
                (1024, 0, (2 * STRIPE) as u64),
                (1024 + (2 * STRIPE) as u64, (3 * STRIPE) as u64, (STRIPE + 512) as u64),
            ]
        );
    }

    static CLOSE_TEST_LOCK: Mutex<()> = Mutex::new(());

    #[repr(C)]
    struct FakeVtbl {
        query_interface: unsafe extern "system" fn(
            *mut std::ffi::c_void,
            *const windows::core::GUID,
            *mut *mut std::ffi::c_void,
        ) -> windows::core::HRESULT,
        add_ref: unsafe extern "system" fn(*mut std::ffi::c_void) -> u32,
        release: unsafe extern "system" fn(*mut std::ffi::c_void) -> u32,
    }
    unsafe extern "system" fn fake_qi(
        _: *mut std::ffi::c_void,
        _: *const windows::core::GUID,
        _: *mut *mut std::ffi::c_void,
    ) -> windows::core::HRESULT {
        windows::Win32::Foundation::E_NOINTERFACE
    }
    unsafe extern "system" fn fake_add_ref(_: *mut std::ffi::c_void) -> u32 {
        1
    }
    unsafe extern "system" fn fake_release(_: *mut std::ffi::c_void) -> u32 {
        0
    }
    static FAKE_VTBL: FakeVtbl = FakeVtbl {
        query_interface: fake_qi,
        add_ref: fake_add_ref,
        release: fake_release,
    };
    #[repr(C)]
    struct FakeCom(*const FakeVtbl);
    unsafe impl Sync for FakeCom {}
    static FAKE_COM: FakeCom = FakeCom(&FAKE_VTBL);

    fn fake_resource() -> windows::Win32::Graphics::Direct3D12::ID3D12Resource {
        use windows::core::Interface;
        // SAFETY: 假 COM 对象拥有合法的 IUnknown 兼容 vtable，Release 为空操作。
        unsafe {
            windows::Win32::Graphics::Direct3D12::ID3D12Resource::from_raw(
                std::ptr::from_ref(&FAKE_COM).cast_mut().cast(),
            )
        }
    }

    /// 测试用 direct 对象：`title` 是可读的标题内存，`map` 是 CPU 映射副本。
    struct Fixture {
        title: Vec<u8>,
        map: Vec<u8>,
        shadow: Arc<Shadow>,
    }

    fn fixture(len: usize) -> Fixture {
        let title = vec![0x5Au8; len];
        let map = vec![0u8; len];
        let start = title.as_ptr() as usize;
        let mut shadow = Shadow::new(
            fake_resource(),
            std::ptr::null_mut(),
            0,
            start as u64,
            len as u64,
        );
        let object = crate::bufobj::Object::new(
            start,
            len,
            0,
            0,
            crate::bufobj::Heap::WcHeap,
            false,
            false,
        );
        shadow.uploaded = Some(object);
        shadow.object_direct = Some(Box::new(Direct::new(map.as_ptr() as *mut u8, len)));
        Fixture { title, map, shadow: Arc::new(shadow) }
    }

    #[test]
    fn fingerprint_detects_single_bit_changes() {
        let mut data = vec![0u8; 3 * STRIPE + 77];
        for (i, b) in data.iter_mut().enumerate() {
            *b = (i as u8).wrapping_mul(31).wrapping_add(7);
        }
        let base = hash_stripe(&data);
        for &pos in &[0usize, 1, 7, 8, 31, 32, STRIPE, data.len() - 1] {
            data[pos] ^= 1;
            assert_ne!(hash_stripe(&data), base, "flip at {pos} must change fingerprint");
            data[pos] ^= 1;
        }
        assert_ne!(hash_stripe(&data[..0]), hash_stripe(&data[..1]));
        assert_ne!(hash_stripe(&data[..8]), hash_stripe(&data[..9]));
        assert_ne!(hash_stripe(&data[..31]), hash_stripe(&data[..32]));
    }

    #[test]
    fn close_striped_short_circuits_without_touching_owned_sends_when_unchanged() {
        let _serial = CLOSE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let fixture = fixture(2 * STRIPE);
        let direct = fixture.shadow.object_direct.as_deref().unwrap();
        {
            let mut st = direct.lock();
            st.record_full(&fixture.title);
        }
        let version = direct.lock().version;
        // 持住全局 `OWNED_SENDS`：全未变路径若尝试加锁会阻塞并被超时捕获。
        let sends = OWNED_SENDS.lock().unwrap_or_else(|e| e.into_inner());
        let (tx, rx) = std::sync::mpsc::channel();
        let shadow = fixture.shadow.clone();
        let worker = std::thread::spawn(move || {
            let handled = close_striped(&shadow);
            let _ = tx.send(handled);
        });
        let handled = rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .expect("close_striped 全未变路径不得获取 OWNED_SENDS");
        assert!(handled);
        drop(sends);
        worker.join().unwrap();
        assert_eq!(direct.lock().version, version);
        assert!(fixture.map.iter().all(|&b| b == 0), "unchanged close must not write the map");
    }

    #[test]
    fn close_striped_writes_single_changed_stripe() {
        let _serial = CLOSE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut fixture = fixture(2 * STRIPE);
        let direct = fixture.shadow.object_direct.as_deref().unwrap();
        let version_before = {
            let mut st = direct.lock();
            st.record_full(&fixture.title);
            st.version
        };
        fixture.title[STRIPE + 7] ^= 1;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            assert!(close_striped(&fixture.shadow));
            if &fixture.map[STRIPE..] == &fixture.title[STRIPE..] {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "close_striped 未在时限内完成直接写入（可能被并发 post_cut 窗口阻塞）"
            );
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(fixture.map[..STRIPE].iter().all(|&b| b == 0));
        let st = direct.lock();
        assert_eq!(st.hashes[0], Some(hash_stripe(&fixture.title[..STRIPE])));
        assert_eq!(st.hashes[1], Some(hash_stripe(&fixture.title[STRIPE..])));
        assert_eq!(st.version, version_before.wrapping_add(1));
    }

    #[test]
    fn stage2_version_drift_rescans_and_short_circuits() {
        let _serial = CLOSE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let fixture = fixture(2 * STRIPE);
        let direct = fixture.shadow.object_direct.as_deref().unwrap();
        // 初始 hashes 全为 None：阶段 1 必然判定存在脏块。
        let sends = OWNED_SENDS.lock().unwrap_or_else(|e| e.into_inner());
        let shadow = fixture.shadow.clone();
        let worker = std::thread::spawn(move || close_striped(&shadow));
        // 阶段 1 仅对 8 KiB 做指纹，随后阻塞在阶段 2 的 `OWNED_SENDS` 上。
        std::thread::sleep(std::time::Duration::from_millis(50));
        {
            let mut st = direct.lock();
            st.record_full(&fixture.title); // 并发 close：hashes 与当前 snap 一致，version 漂移
            assert_eq!(st.version, 1);
        }
        drop(sends);
        assert!(worker.join().unwrap());
        assert!(fixture.map.iter().all(|&b| b == 0), "漂移重算为空后必须走短路，不得写入 map");
        let st = direct.lock();
        assert_eq!(st.version, 1);
        assert_eq!(st.hashes[0], Some(hash_stripe(&fixture.title[..STRIPE])));
        assert_eq!(st.hashes[1], Some(hash_stripe(&fixture.title[STRIPE..])));
    }
}
