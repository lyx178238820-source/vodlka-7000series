//! Early recording for CPU texture uploads (on by default; `LARP_MIP_EARLY=0` disables).
//! The original queue stays authoritative. Multiple bounded offers run in flight
//! across a small worker pool, preserving and remapping tickets across budgeted splits.
//! Only the submitting thread executes command lists.
use super::{FastMap, FastSet, HOST, Small};
use crate::mips::Op;
use crate::texevents::Hosted;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering::AcqRel, Ordering::Acquire, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex, OnceLock, mpsc};
use windows::Win32::Graphics::Direct3D12::*;

const MIN_OPS: usize = 16;
const MIN_UPLOADS: usize = 8;
const MAX_UPLOADS: usize = 64;
const MAX_REGIONS: usize = 1024;
const MAX_OFFER_OPS: usize = 256;
const MAX_OFFERS: usize = 48;
const WORKERS: usize = 4;
const MAX_QUEUED_JOBS: usize = 64;

const STATE_QUEUED: u8 = 0;
const STATE_RUNNING: u8 = 1;
const STATE_CANCELLED: u8 = 2;

static CHECKED: AtomicU64 = AtomicU64::new(0);
static OFFERED: AtomicU64 = AtomicU64::new(0);
static BUSY: AtomicU64 = AtomicU64::new(0);
static LATE: AtomicU64 = AtomicU64::new(0);
static FAILED: AtomicU64 = AtomicU64::new(0);
static CONFLICT: AtomicU64 = AtomicU64::new(0);
static USED: AtomicU64 = AtomicU64::new(0);
static REGIONS: AtomicU64 = AtomicU64::new(0);

pub(super) fn line() {
    if !enabled() {
        return;
    }
    tracing::info!(
        "mip early cumulative: checked={} offered={} busy={} late={} failed={} conflict={} used={} regions={}",
        CHECKED.load(Relaxed),
        OFFERED.load(Relaxed),
        BUSY.load(Relaxed),
        LATE.load(Relaxed),
        FAILED.load(Relaxed),
        CONFLICT.load(Relaxed),
        USED.load(Relaxed),
        REGIONS.load(Relaxed)
    );
}

fn parse_mip_early(raw: Option<&str>) -> bool {
    !matches!(
        raw.map(|v| v.trim().to_ascii_lowercase()).as_deref(),
        Some("0" | "off" | "false" | "no")
    )
}

fn enabled() -> bool {
    static ENABLE: OnceLock<bool> = OnceLock::new();
    *ENABLE.get_or_init(|| parse_mip_early(std::env::var("LARP_MIP_EARLY").ok().as_deref()))
}

pub(super) enum ResolvedOp {
    Upload {
        op_idx: usize,
        into: usize,
        mask: Option<u64>,
    },
    GpuUpload {
        op_idx: usize,
        into: usize,
        subresource: u32,
    },
    Copy {
        op_idx: usize,
        from: usize,
        into: usize,
        dst_mask: Option<u64>,
    },
}

pub(super) fn subresource_mask(subresources: impl Iterator<Item = u32>) -> Option<u64> {
    let mut mask = 0u64;
    for s in subresources {
        if s >= 64 {
            return None;
        }
        mask |= 1u64 << s;
    }
    Some(mask)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct TargetUse {
    uploads: u8,
    blocked: bool,
    other_dst_mask: u64,
}

impl TargetUse {
    fn allows_upload(self, mask: Option<u64>) -> bool {
        if self.uploads != 1 || self.blocked {
            return false;
        }
        match mask {
            Some(m) => (m & self.other_dst_mask) == 0,
            None => self.other_dst_mask == 0,
        }
    }
}

// A candidate must be a fresh COPY_DEST touched by exactly one CPU upload
// whose subresources are disjoint from any GpuUpload or Copy destination on
// the same texture, and never read as a Copy source.
fn candidates(ops: &[ResolvedOp], n: usize, fresh: impl Fn(usize) -> bool) -> Vec<(usize, usize)> {
    let mut uses = vec![TargetUse::default(); n];
    for op in ops {
        match *op {
            ResolvedOp::Upload { into, .. } => {
                uses[into].uploads = uses[into].uploads.saturating_add(1);
            }
            ResolvedOp::GpuUpload { into, subresource, .. } => {
                if subresource < 64 {
                    uses[into].other_dst_mask |= 1u64 << subresource;
                } else {
                    uses[into].blocked = true;
                }
            }
            ResolvedOp::Copy { from, into, dst_mask, .. } => {
                uses[from].blocked = true;
                match dst_mask {
                    Some(m) => uses[into].other_dst_mask |= m,
                    None => uses[into].blocked = true,
                }
            }
        }
    }
    ops.iter()
        .filter_map(|op| match *op {
            ResolvedOp::Upload { op_idx, into, mask }
                if uses[into].allows_upload(mask) && fresh(into) =>
            {
                Some((op_idx, into))
            }
            _ => None,
        })
        .collect()
}

// SAFETY: the caller holds both resources through completion of this
// submission, and is the sole recorder on this open list.
pub(super) unsafe fn record(
    list: &ID3D12GraphicsCommandList,
    texture: &ID3D12Resource,
    buffer: &ID3D12Resource,
    copies: &[(u32, D3D12_PLACED_SUBRESOURCE_FOOTPRINT)],
) {
    for &(subresource, footprint) in copies {
        unsafe {
            let to = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(texture),
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    SubresourceIndex: subresource,
                },
            };
            let from = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(buffer),
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    PlacedFootprint: footprint,
                },
            };
            list.CopyTextureRegion(&to, 0, 0, 0, &from, None);
        }
    }
}

struct Item {
    index: usize,
    target: Arc<Hosted>,
    buffer: ID3D12Resource,
    copies: Vec<(u32, D3D12_PLACED_SUBRESOURCE_FOOTPRINT)>,
}

struct RecordedItem {
    index: usize,
    target: Arc<Hosted>,
    texture: ID3D12Resource,
    buffer: ID3D12Resource,
    copies_len: usize,
}

// Drop a discarded closed list before its allocator and resource references.
struct Ready {
    list: ID3D12GraphicsCommandList,
    lease: crate::allocators::Lease,
    items: Vec<RecordedItem>,
}

struct Job {
    items: Vec<Item>,
    done: mpsc::SyncSender<Ready>,
    state: Arc<AtomicU8>,
}

fn record_batch(items: Vec<Item>) -> Option<Ready> {
    // Resolve textures before opening a BULK_DIRECT list so allocators are
    // never held open across resource creation and empty batches never touch the pool.
    let mut resolved = Vec::with_capacity(items.len());
    for item in items {
        let texture = item
            .target
            .made()
            .cloned()
            .or_else(|| crate::mips::make_early_bounded(&item.target));
        if let Some(texture) = texture {
            resolved.push((item, texture));
        }
    }
    if resolved.is_empty() {
        return None;
    }
    // Never initiate device creation from the helper.
    let host = HOST.get()?.as_ref()?;
    let (lease, list) = host.small_list()?;
    let mut recorded = Vec::with_capacity(resolved.len());
    for (item, texture) in resolved {
        // SAFETY: this worker alone records the dedicated list. Each item pins
        // both resources and owns the exact footprints from the queued op.
        // On adoption the ordinary drain holds them to the submission fence.
        unsafe { record(&list, &texture, &item.buffer, &item.copies) };
        recorded.push(RecordedItem {
            index: item.index,
            target: item.target,
            texture,
            buffer: item.buffer,
            copies_len: item.copies.len(),
        });
    }
    // SAFETY: no concurrent user of this open list. Only publish after Close.
    if unsafe { list.Close() }.is_err() {
        drop(list);
        return None;
    }
    Some(Ready { list, lease, items: recorded })
}

struct WorkerPool {
    queue: Mutex<VecDeque<Job>>,
    work: Condvar,
}

impl WorkerPool {
    fn new() -> Self {
        Self {
            queue: Mutex::new(VecDeque::with_capacity(MAX_QUEUED_JOBS)),
            work: Condvar::new(),
        }
    }

    fn try_send(&self, job: Job) -> bool {
        let mut queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        if queue.len() >= MAX_QUEUED_JOBS {
            return false;
        }
        queue.push_back(job);
        drop(queue);
        self.work.notify_one();
        true
    }

    fn pop(&self) -> Job {
        let mut queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(job) = queue.pop_front() {
                return job;
            }
            queue = self.work.wait(queue).unwrap_or_else(|e| e.into_inner());
        }
    }
}

static WORKER: OnceLock<Option<Arc<WorkerPool>>> = OnceLock::new();

// Called outside OPS, including on an empty drain. Producers never create
// a thread under the queue lock or wait for its initialization.
pub(crate) fn prepare() {
    if !enabled() {
        return;
    }
    WORKER.get_or_init(|| {
        let pool = Arc::new(WorkerPool::new());
        let workers = std::env::var("LARP_MIP_EARLY_WORKERS")
            .ok()
            .and_then(|v| v.trim().parse::<usize>().ok())
            .map_or(WORKERS, |n| n.clamp(1, WORKERS));
        let mut started = 0usize;
        for i in 0..workers {
            let p = pool.clone();
            let thread_name = format!("larp-mip-early-{i}");
            let spawn_name = thread_name.clone();
            if std::thread::Builder::new()
                .name(spawn_name)
                .spawn(move || {
                    larp_tracy::thread_name(&thread_name);
                    #[cfg(windows)]
                    unsafe {
                        use windows::Win32::System::Threading::{
                            GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
                        };
                        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
                    }
                    loop {
                        let job = p.pop();
                        if job
                            .state
                            .compare_exchange(STATE_QUEUED, STATE_RUNNING, AcqRel, Acquire)
                            .is_err()
                        {
                            continue;
                        }
                        if let Some(ready) = record_batch(job.items) {
                            // A late list is simply destroyed, never submitted.
                            let _ = job.done.try_send(ready);
                        }
                    }
                })
                .is_ok()
            {
                started += 1;
            }
        }
        tracing::info!(workers = started, "mip_early: workers started at BELOW_NORMAL");
        (started > 0).then_some(pool)
    });
}

struct PendingOffer {
    rx: mpsc::Receiver<Ready>,
    offered: Vec<usize>,
    target_ptrs: Vec<usize>,
    remap: Option<FastMap<usize, usize>>,
    state: Arc<AtomicU8>,
}

// A queue and its one-shot completions travel together through take(). No
// global ready slot or recycled generation can leak a result into a later drain.
// Up to `MAX_OFFERS` kept `PendingOffer`s may hold closed lists and allocator
// leases across budgeted splits until their ops drain or straddle a split.
pub(crate) struct Batch {
    ops: Vec<Op>,
    op_uses: Option<FastMap<usize, TargetUse>>,
    offers: Vec<PendingOffer>,
    offered_targets: Option<FastSet<usize>>,
    offered_end: usize,
    total_uploads: usize,
    retry_at_uploads: usize,
    retry_at_len: usize,
}

pub(crate) struct Ticket(Vec<PendingOffer>);

impl Default for Batch {
    fn default() -> Self {
        Self::new()
    }
}

fn build_old_to_new(take: &[bool], want: bool) -> Vec<Option<usize>> {
    let mut old_to_new = Vec::with_capacity(take.len());
    let mut next_new = 0usize;
    for &keep in take {
        if keep == want {
            old_to_new.push(Some(next_new));
            next_new += 1;
        } else {
            old_to_new.push(None);
        }
    }
    old_to_new
}

fn remap_subset(
    take: &[bool],
    want: bool,
    old_to_new: &[Option<usize>],
    cur_offered: &[usize],
    prev_remap: Option<&FastMap<usize, usize>>,
) -> Option<(Vec<usize>, FastMap<usize, usize>)> {
    if !cur_offered.iter().all(|&cur| take.get(cur).copied() == Some(want)) {
        return None;
    }
    let mut new_offered = Vec::with_capacity(cur_offered.len());
    for &cur in cur_offered {
        new_offered.push(old_to_new.get(cur).copied().flatten()?);
    }
    let mut new_remap = FastMap::with_capacity_and_hasher(cur_offered.len(), Default::default());
    if let Some(prev) = prev_remap {
        for (&orig, &cur) in prev {
            let new_idx = old_to_new.get(cur).copied().flatten()?;
            new_remap.insert(orig, new_idx);
        }
    } else {
        for (&cur, &new_idx) in cur_offered.iter().zip(&new_offered) {
            new_remap.insert(cur, new_idx);
        }
    }
    Some((new_offered, new_remap))
}

fn advance_on_too_few(window_len: usize) -> bool {
    window_len >= MAX_OFFER_OPS
}

fn should_check_offer(
    ops_len: usize,
    offered_end: usize,
    offers_len: usize,
    total_uploads: usize,
    retry_at_uploads: usize,
    retry_at_len: usize,
) -> bool {
    if offers_len >= MAX_OFFERS || ops_len.saturating_sub(offered_end) < MIN_OPS {
        return false;
    }
    total_uploads >= retry_at_uploads || ops_len >= retry_at_len
}

impl Batch {
    pub(crate) const fn new() -> Self {
        Self {
            ops: Vec::new(),
            op_uses: None,
            offers: Vec::new(),
            offered_targets: None,
            offered_end: 0,
            total_uploads: 0,
            retry_at_uploads: 0,
            retry_at_len: 0,
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.ops.is_empty() && self.offers.is_empty()
    }

    fn maybe_offer(&mut self) {
        if !enabled() || WORKER.get().and_then(Option::as_ref).is_none() {
            return;
        }
        let targets = self.offered_targets.get_or_insert_with(FastSet::default);
        let ops = &self.ops;
        let all_counts = self.op_uses.get_or_insert_with(|| uses(ops));
        while self.offers.len() < MAX_OFFERS
            && self.ops.len().saturating_sub(self.offered_end) >= MIN_OPS
        {
            CHECKED.fetch_add(1, Relaxed);
            let slice_end = (self.offered_end + MAX_OFFER_OPS).min(self.ops.len());
            match offer(
                &self.ops[self.offered_end..slice_end],
                self.offered_end,
                all_counts,
                targets,
            ) {
                OfferOutcome::Sent { pending, consumed } => {
                    self.offers.push(pending);
                    self.offered_end += consumed.max(1);
                    self.retry_at_uploads = 0;
                    self.retry_at_len = 0;
                }
                OfferOutcome::Busy => {
                    self.retry_at_uploads = usize::MAX;
                    self.retry_at_len = self.ops.len().saturating_add(MIN_OPS);
                    break;
                }
                OfferOutcome::TooFew { found } => {
                    if advance_on_too_few(slice_end - self.offered_end) {
                        self.offered_end = slice_end;
                        self.retry_at_uploads = 0;
                        self.retry_at_len = 0;
                    } else {
                        self.retry_at_uploads = self
                            .total_uploads
                            .saturating_add(MIN_UPLOADS.saturating_sub(found).max(1));
                        self.retry_at_len = self.offered_end.saturating_add(MAX_OFFER_OPS);
                        break;
                    }
                }
            }
        }
    }

    pub(crate) fn extend(&mut self, ops: impl IntoIterator<Item = Op>) {
        if !enabled() {
            self.ops.extend(ops);
            return;
        }
        let counts = self.op_uses.get_or_insert_with(FastMap::default);
        for op in ops {
            if matches!(op, Op::Upload { .. }) {
                self.total_uploads = self.total_uploads.saturating_add(1);
            }
            track_op_uses(counts, &op);
            self.ops.push(op);
        }
        if should_check_offer(
            self.ops.len(),
            self.offered_end,
            self.offers.len(),
            self.total_uploads,
            self.retry_at_uploads,
            self.retry_at_len,
        ) {
            self.maybe_offer();
        }
    }

    pub(crate) fn take(&mut self) -> (Vec<Op>, Ticket) {
        self.offered_end = 0;
        self.total_uploads = 0;
        self.retry_at_uploads = 0;
        self.retry_at_len = 0;
        if let Some(counts) = self.op_uses.as_mut() {
            counts.clear();
        }
        if let Some(targets) = self.offered_targets.as_mut() {
            targets.clear();
        }
        (std::mem::take(&mut self.ops), Ticket(std::mem::take(&mut self.offers)))
    }

    pub(crate) fn take_budgeted(&mut self, max_shows: usize) -> (Vec<Op>, usize, Ticket) {
        if self.ops.is_empty() || max_shows == usize::MAX {
            let (ops, ticket) = self.take();
            let shows = ops.iter().filter(|op| matches!(op, Op::Shows { .. })).count();
            return (ops, shows, ticket);
        }
        let meta: Vec<OpMeta> = self.ops.iter().map(op_meta).collect();
        let (take, shows) = partition_budgeted_plan(&meta, max_shows);
        if take.iter().all(|&t| t) {
            let (ops, ticket) = self.take();
            (ops, shows, ticket)
        } else {
            let old_to_taken = build_old_to_new(&take, true);
            let old_to_rem = build_old_to_new(&take, false);
            let mut taken_offers = Vec::new();
            let mut kept_offers = Vec::new();
            for mut p in std::mem::take(&mut self.offers) {
                if let Some((_, map)) = remap_subset(&take, true, &old_to_taken, &p.offered, p.remap.as_ref()) {
                    p.remap = Some(map);
                    taken_offers.push(p);
                } else if let Some((new_offered, map)) =
                    remap_subset(&take, false, &old_to_rem, &p.offered, p.remap.as_ref())
                {
                    p.offered = new_offered;
                    p.remap = Some(map);
                    kept_offers.push(p);
                } else {
                    let _ = p.state.compare_exchange(STATE_QUEUED, STATE_CANCELLED, AcqRel, Acquire);
                }
            }
            let all = std::mem::take(&mut self.ops);
            let mut taken = Vec::with_capacity(all.len());
            let mut remaining = Vec::new();
            for (op, keep) in all.into_iter().zip(take) {
                if keep {
                    taken.push(op);
                } else {
                    remaining.push(op);
                }
            }
            self.ops = remaining;
            self.offers = kept_offers;
            self.offered_end = 0;
            self.retry_at_uploads = 0;
            self.retry_at_len = 0;
            if enabled() {
                self.total_uploads = self.ops.iter().filter(|op| matches!(op, Op::Upload { .. })).count();
                self.op_uses = Some(uses(&self.ops));
                let targets = self.offered_targets.get_or_insert_with(FastSet::default);
                targets.clear();
                for p in &self.offers {
                    targets.extend(p.target_ptrs.iter().copied());
                }
                self.maybe_offer();
            } else {
                self.total_uploads = 0;
                if let Some(counts) = self.op_uses.as_mut() {
                    counts.clear();
                }
                if let Some(targets) = self.offered_targets.as_mut() {
                    targets.clear();
                }
            }
            (taken, shows, Ticket(taken_offers))
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct OpMeta {
    is_shows: bool,
    deferrable: bool,
    handle: u64,
    tex_a: usize,
    tex_b: usize,
}

fn op_meta(op: &Op) -> OpMeta {
    match op {
        Op::Upload { into, .. } | Op::GpuUpload { into, .. } => OpMeta {
            is_shows: false,
            deferrable: true,
            handle: 0,
            tex_a: Arc::as_ptr(into) as usize,
            tex_b: 0,
        },
        Op::Copy { from, into, .. } => OpMeta {
            is_shows: false,
            deferrable: true,
            handle: 0,
            tex_a: Arc::as_ptr(from) as usize,
            tex_b: Arc::as_ptr(into) as usize,
        },
        Op::Shows {
            handle,
            hosted,
            deferrable,
        } => OpMeta {
            is_shows: true,
            deferrable: *deferrable,
            handle: *handle,
            tex_a: Arc::as_ptr(hosted) as usize,
            tex_b: 0,
        },
    }
}

/// O(N) backward-dependency-preserving partition for bounded per-frame mip draining.
/// Always takes every non-deferrable `Op::Shows` plus its transitive dependencies
/// (by `handle` and `Arc<Hosted>` pointer), then fills the remaining deferrable
/// show and op budgets left-to-right without reordering dependent ops.
/// When `max_shows == 0`, `effective_ops` is also `0`, so all remaining
/// non-required ops (including standalone uploads/detiles/copies) defer until
/// the next frame budget resets.
fn partition_budgeted_plan(meta: &[OpMeta], max_shows: usize) -> (Vec<bool>, usize) {
    let total_ops = meta.len();
    let total_shows = meta.iter().filter(|m| m.is_shows).count();
    if total_ops == 0 || max_shows == usize::MAX {
        return (vec![true; total_ops], total_shows);
    }
    let effective_shows = if max_shows > 0 && total_shows > 512 {
        max_shows.max((total_shows / 6).min(128))
    } else {
        max_shows
    };
    let effective_ops = if effective_shows == 0 {
        0
    } else if total_ops > 1024 {
        effective_shows.saturating_mul(2).max((total_ops / 8).min(256))
    } else {
        effective_shows.saturating_mul(2).max(1)
    };

    let mut must_take = vec![false; total_ops];
    let mut need_handles = FastSet::default();
    let mut need_tex = FastSet::default();
    for (i, m) in meta.iter().enumerate().rev() {
        let required = (m.is_shows && !m.deferrable)
            || (m.handle != 0 && need_handles.contains(&m.handle))
            || (m.tex_a != 0 && need_tex.contains(&m.tex_a))
            || (m.tex_b != 0 && need_tex.contains(&m.tex_b));
        if required {
            must_take[i] = true;
            if m.handle != 0 {
                need_handles.insert(m.handle);
            }
            if m.tex_a != 0 {
                need_tex.insert(m.tex_a);
            }
            if m.tex_b != 0 {
                need_tex.insert(m.tex_b);
            }
        }
    }

    let mut take = vec![false; total_ops];
    let mut deferred_handles = FastSet::default();
    let mut deferred_tex = FastSet::default();
    let mut taken_def_shows = 0usize;
    let mut taken_def_ops = 0usize;
    let mut taken_shows = 0usize;
    for (i, m) in meta.iter().enumerate() {
        if must_take[i] {
            take[i] = true;
            if m.is_shows {
                taken_shows += 1;
            }
            continue;
        }
        let blocked = (m.handle != 0 && deferred_handles.contains(&m.handle))
            || (m.tex_a != 0 && deferred_tex.contains(&m.tex_a))
            || (m.tex_b != 0 && deferred_tex.contains(&m.tex_b));
        let fits = !blocked
            && taken_def_ops < effective_ops
            && (!m.is_shows || taken_def_shows < effective_shows);
        if fits {
            take[i] = true;
            taken_def_ops += 1;
            if m.is_shows {
                taken_def_shows += 1;
                taken_shows += 1;
            }
        } else {
            if m.handle != 0 {
                deferred_handles.insert(m.handle);
            }
            if m.tex_a != 0 {
                deferred_tex.insert(m.tex_a);
            }
            if m.tex_b != 0 {
                deferred_tex.insert(m.tex_b);
            }
        }
    }
    (take, taken_shows)
}

#[derive(Clone, Copy, Debug)]
enum TargetUseKind {
    Upload,
    GpuUpload(u32),
    CopyFrom,
    CopyInto(Option<u64>),
}

fn apply_target_use(counts: &mut FastMap<usize, TargetUse>, ptr: usize, kind: TargetUseKind) {
    match kind {
        TargetUseKind::Upload => {
            let entry = counts.entry(ptr).or_default();
            entry.uploads = entry.uploads.saturating_add(1);
        }
        TargetUseKind::GpuUpload(subresource) => {
            let entry = counts.entry(ptr).or_default();
            if subresource < 64 {
                entry.other_dst_mask |= 1u64 << subresource;
            } else {
                entry.blocked = true;
            }
        }
        TargetUseKind::CopyFrom => {
            counts.entry(ptr).or_default().blocked = true;
        }
        TargetUseKind::CopyInto(mask) => {
            let dst = counts.entry(ptr).or_default();
            match mask {
                Some(m) => dst.other_dst_mask |= m,
                None => dst.blocked = true,
            }
        }
    }
}

// Mark every occurrence, even a Copy which fails to resolve in the drain.
// Shows is a publication after the copy phase, not another GPU access.
fn track_op_uses(counts: &mut FastMap<usize, TargetUse>, op: &Op) {
    match op {
        Op::Upload { into, .. } => {
            apply_target_use(counts, Arc::as_ptr(into) as usize, TargetUseKind::Upload);
        }
        Op::GpuUpload { into, subresource, .. } => {
            apply_target_use(
                counts,
                Arc::as_ptr(into) as usize,
                TargetUseKind::GpuUpload(*subresource),
            );
        }
        Op::Copy { from, into, subresources, .. } => {
            apply_target_use(counts, Arc::as_ptr(from) as usize, TargetUseKind::CopyFrom);
            apply_target_use(
                counts,
                Arc::as_ptr(into) as usize,
                TargetUseKind::CopyInto(subresource_mask(subresources.iter().map(|&(_, d)| d))),
            );
        }
        Op::Shows { .. } => {}
    }
}

fn uses(ops: &[Op]) -> FastMap<usize, TargetUse> {
    let mut counts = FastMap::with_capacity_and_hasher(ops.len(), Default::default());
    for op in ops {
        track_op_uses(&mut counts, op);
    }
    counts
}

fn eligible_upload(
    counts: &FastMap<usize, TargetUse>,
    target: &Arc<Hosted>,
    copies: &[(u32, D3D12_PLACED_SUBRESOURCE_FOOTPRINT)],
) -> bool {
    let Some(u) = counts.get(&(Arc::as_ptr(target) as usize)) else {
        return false;
    };
    u.allows_upload(subresource_mask(copies.iter().map(|&(s, _)| s)))
}

enum OfferOutcome {
    Sent { pending: PendingOffer, consumed: usize },
    Busy,
    TooFew { found: usize },
}

fn scan_offer_slice(
    entries: &[(bool, usize)],
    max_uploads: usize,
    max_regions: usize,
) -> (Vec<usize>, usize) {
    let mut selected = Vec::new();
    let mut regions = 0usize;
    let mut consumed = entries.len();
    for (local_idx, &(eligible, copies_len)) in entries.iter().enumerate() {
        if !eligible {
            continue;
        }
        if copies_len > max_regions.saturating_sub(regions) {
            if selected.is_empty() {
                continue;
            }
            consumed = local_idx;
            break;
        }
        regions += copies_len;
        selected.push(local_idx);
        if selected.len() == max_uploads {
            consumed = local_idx + 1;
            break;
        }
    }
    (selected, consumed)
}

fn offer(
    ops: &[Op],
    base_offset: usize,
    all_counts: &FastMap<usize, TargetUse>,
    already_offered: &mut FastSet<usize>,
) -> OfferOutcome {
    let Some(pool) = WORKER.get().and_then(Option::as_ref) else {
        return OfferOutcome::Busy;
    };
    let entries: Vec<(bool, usize)> = ops
        .iter()
        .map(|op| match op {
            Op::Upload {
                into, copies, ..
            } => {
                let ptr = Arc::as_ptr(into) as usize;
                let eligible = eligible_upload(all_counts, into, copies)
                    && !into.ready()
                    && !copies.is_empty()
                    && !already_offered.contains(&ptr);
                (eligible, copies.len())
            }
            _ => (false, 0),
        })
        .collect();
    let (selected, consumed) = scan_offer_slice(&entries, MAX_UPLOADS, MAX_REGIONS);
    if selected.len() < MIN_UPLOADS {
        return OfferOutcome::TooFew { found: selected.len() };
    }
    let mut items = Vec::with_capacity(selected.len());
    let mut offered = Vec::with_capacity(selected.len());
    let mut target_ptrs = Vec::with_capacity(selected.len());
    for local_idx in selected {
        let Op::Upload {
            into,
            buffer,
            copies,
            ..
        } = &ops[local_idx]
        else {
            continue;
        };
        let index = base_offset + local_idx;
        offered.push(index);
        target_ptrs.push(Arc::as_ptr(into) as usize);
        items.push(Item {
            index,
            target: into.clone(),
            buffer: buffer.clone(),
            copies: copies.clone(),
        });
    }
    let (done, rx) = mpsc::sync_channel(1);
    let state = Arc::new(AtomicU8::new(STATE_QUEUED));
    OFFERED.fetch_add(1, Relaxed);
    if !pool.try_send(Job { items, done, state: state.clone() }) {
        BUSY.fetch_add(1, Relaxed);
        return OfferOutcome::Busy;
    }
    for &ptr in &target_ptrs {
        already_offered.insert(ptr);
    }
    OfferOutcome::Sent {
        pending: PendingOffer {
            rx,
            offered,
            target_ptrs,
            remap: None,
            state,
        },
        consumed,
    }
}

// Both sets are in original op order. Reject the entire list before mutating
// the fallback path if even one item became dependent, stale or unresolved.
fn all_match(
    indices: impl IntoIterator<Item = usize>,
    allowed: &[(usize, usize)],
    mut same: impl FnMut(usize, usize) -> bool,
) -> bool {
    let mut left = allowed.iter().copied().peekable();
    for index in indices {
        while left.peek().is_some_and(|&(op, _)| op < index) {
            left.next();
        }
        let Some((op, into)) = left.next() else {
            return false;
        };
        if op != index || !same(op, into) {
            return false;
        }
    }
    true
}

fn collect_offers<T>(
    offers: Vec<(mpsc::Receiver<T>, Option<FastMap<usize, usize>>, Arc<AtomicU8>)>,
) -> (Vec<(usize, T, Option<FastMap<usize, usize>>)>, u64, u64) {
    let mut ready_list = Vec::with_capacity(offers.len());
    let mut late = 0u64;
    let mut failed = 0u64;
    for (offer_idx, (rx, remap, state)) in offers.into_iter().enumerate() {
        match rx.try_recv() {
            Ok(ready) => ready_list.push((offer_idx, ready, remap)),
            Err(mpsc::TryRecvError::Disconnected) => failed += 1,
            Err(mpsc::TryRecvError::Empty) => {
                let _ = state.compare_exchange(STATE_QUEUED, STATE_CANCELLED, AcqRel, Acquire);
                late += 1;
            }
        }
    }
    (ready_list, late, failed)
}

fn remap_and_validate_ready_indices(
    orig_indices: &[usize],
    remap: Option<&FastMap<usize, usize>>,
    allowed: &[(usize, usize)],
    claimed_ops: &FastSet<usize>,
    mut check_item: impl FnMut(usize, usize, usize) -> bool,
) -> Option<Vec<usize>> {
    let mut mapped = Vec::with_capacity(orig_indices.len());
    if let Some(map) = remap {
        for &orig in orig_indices {
            mapped.push(*map.get(&orig)?);
        }
    } else {
        mapped.extend_from_slice(orig_indices);
    }
    let mut pos = 0usize;
    let valid = all_match(mapped.iter().copied(), allowed, |index, slot| {
        let item_pos = pos;
        pos += 1;
        !claimed_ops.contains(&index) && check_item(item_pos, index, slot)
    });
    valid.then_some(mapped)
}

impl Ticket {
    pub(crate) fn empty() -> Self {
        Self(Vec::new())
    }

    pub(super) fn adopt(
        self,
        ops: &mut [Op],
        resolved: &[ResolvedOp],
        n: usize,
        fresh: impl Fn(usize) -> bool,
        texture_matches: impl Fn(usize, &ID3D12Resource) -> bool,
    ) -> Vec<Small> {
        if self.0.is_empty() {
            return Vec::new();
        }
        let allowed = candidates(resolved, n, fresh);
        let counts = uses(ops);
        let mut claimed_ops = FastSet::default();
        let mut adopted = Vec::new();
        let pending = self
            .0
            .into_iter()
            .map(|p| (p.rx, p.remap, p.state))
            .collect();
        let (ready_list, late, failed) = collect_offers(pending);
        if late != 0 {
            LATE.fetch_add(late, Relaxed);
        }
        if failed != 0 {
            FAILED.fetch_add(failed, Relaxed);
        }
        for (_, ready, remap) in ready_list {
            let orig_indices: Vec<usize> = ready.items.iter().map(|i| i.index).collect();
            let Some(mapped_indices) = remap_and_validate_ready_indices(
                &orig_indices,
                remap.as_ref(),
                &allowed,
                &claimed_ops,
                |item_pos, index, slot| {
                    let i = &ready.items[item_pos];
                    let Some(Op::Upload {
                        into,
                        buffer,
                        copies,
                        ..
                    }) = ops.get(index)
                    else {
                        return false;
                    };
                    // The Batch is append-only before take. No footprints have been
                    // moved or modified yet. The same indices still own the originals.
                    Arc::ptr_eq(&i.target, into)
                        && eligible_upload(&counts, into, copies)
                        && !into.ready()
                        && *buffer == i.buffer
                        && texture_matches(slot, &i.texture)
                        && copies.len() == i.copies_len
                },
            ) else {
                CONFLICT.fetch_add(1, Relaxed);
                continue;
            };
            let mut regions = 0;
            for index in mapped_indices {
                claimed_ops.insert(index);
                if let Op::Upload { copies, .. } = &mut ops[index] {
                    regions += copies.len() as u64;
                    copies.clear();
                }
            }
            USED.fetch_add(1, Relaxed);
            REGIONS.fetch_add(regions, Relaxed);
            adopted.push((ready.lease, ready.list));
        }
        adopted
    }
}

#[cfg(test)]
mod tests {
    use super::ResolvedOp::*;
    use super::*;
    #[test]
    fn only_isolated_new_cpu_targets_can_move() {
        let ops = [
            Upload { op_idx: 0, into: 0, mask: Some(1) },
            Upload { op_idx: 2, into: 1, mask: Some(1) },
            Upload { op_idx: 3, into: 2, mask: Some(1) },
            Copy {
                op_idx: 4,
                from: 1,
                into: 2,
                dst_mask: Some(1),
            },
            GpuUpload { op_idx: 5, into: 3, subresource: 0 },
            Upload { op_idx: 6, into: 3, mask: Some(1) },
            Upload { op_idx: 7, into: 4, mask: Some(1) },
            Upload { op_idx: 8, into: 4, mask: Some(2) },
            Upload { op_idx: 9, into: 5, mask: Some(1) },
            Upload {
                op_idx: 12,
                into: 6,
                mask: Some(1),
            },
        ];
        assert_eq!(candidates(&ops, 7, |i| i != 5), [(0, 0), (12, 6)]);
    }

    #[test]
    fn disjoint_subresources_allow_early_cpu_upload_alongside_gpu_and_copy() {
        let ops = [
            // Texture 0: Upload mips 4,5 + GpuUpload mip 0 + Copy dst mips 6,7 -> eligible!
            Upload { op_idx: 0, into: 0, mask: Some((1 << 4) | (1 << 5)) },
            GpuUpload { op_idx: 1, into: 0, subresource: 0 },
            Copy { op_idx: 2, from: 9, into: 0, dst_mask: Some((1 << 6) | (1 << 7)) },
            // Texture 1: Upload mip 0 overlaps GpuUpload mip 0 -> rejected.
            Upload { op_idx: 3, into: 1, mask: Some(1 << 0) },
            GpuUpload { op_idx: 4, into: 1, subresource: 0 },
            // Texture 2: Upload mip 2 overlaps Copy dst mip 2 -> rejected.
            Upload { op_idx: 5, into: 2, mask: Some(1 << 2) },
            Copy { op_idx: 6, from: 9, into: 2, dst_mask: Some(1 << 2) },
            // Texture 3: Upload subresource >= 64 alongside GpuUpload -> rejected conservatively.
            Upload { op_idx: 7, into: 3, mask: None },
            GpuUpload { op_idx: 8, into: 3, subresource: 0 },
            // Texture 4: Two Uploads to same target -> rejected even if disjoint.
            Upload { op_idx: 9, into: 4, mask: Some(1 << 3) },
            Upload { op_idx: 10, into: 4, mask: Some(1 << 4) },
            // Texture 9: Copy source -> rejected.
            Upload { op_idx: 11, into: 9, mask: Some(1 << 5) },
        ];
        assert_eq!(candidates(&ops, 10, |_| true), [(0, 0)]);
    }

    #[test]
    fn prior_reads_and_large_numbers_of_writes_exclude_the_entire_target() {
        let mut ops = vec![Copy {
            op_idx: 0,
            from: 0,
            into: 1,
            dst_mask: Some(1),
        }];
        ops.extend((1..=256).map(|op_idx| Upload { op_idx, into: 0, mask: Some(1) }));
        ops.push(Upload {
            op_idx: 257,
            into: 1,
            mask: Some(1),
        });
        assert!(candidates(&ops, 2, |_| true).is_empty());
    }

    #[test]
    fn only_a_complete_ordered_subset_can_be_adopted() {
        let allowed = [(2, 0), (3, 5), (7, 9), (8, 10)];
        assert!(all_match([2, 7], &allowed, |op, slot| matches!(
            (op, slot),
            (2, 0) | (7, 9)
        )));
        for bad in [[2, 6], [3, 9], [7, 2], [2, 2]] {
            assert!(!all_match(bad, &allowed, |_, _| true));
        }
        assert!(!all_match([2, 7], &allowed, |_, slot| slot != 9));
    }

    #[test]
    fn late_or_failed_work_never_spills_into_another_drain() {
        let mut batch = Batch::new();
        let (sender, rx) = mpsc::sync_channel(1);
        batch.offers.push(PendingOffer {
            rx,
            offered: Vec::new(),
            target_ptrs: Vec::new(),
            remap: None,
            state: Arc::new(AtomicU8::new(STATE_QUEUED)),
        });
        let (_, late) = batch.take();
        assert!(batch.take().1.0.is_empty());
        assert!(
            late.adopt(&mut [], &[], 0, |_| panic!(), |_, _| panic!())
                .is_empty()
        );
        drop(sender);
        let (sender, rx) = mpsc::sync_channel(1);
        drop(sender);
        let failed = Ticket(vec![PendingOffer {
            rx,
            offered: Vec::new(),
            target_ptrs: Vec::new(),
            remap: None,
            state: Arc::new(AtomicU8::new(STATE_RUNNING)),
        }]);
        assert!(
            failed
                .adopt(&mut [], &[], 0, |_| panic!(), |_, _| panic!())
                .is_empty()
        );
    }

    fn upload_meta(tex: usize) -> OpMeta {
        OpMeta {
            is_shows: false,
            deferrable: true,
            handle: 0,
            tex_a: tex,
            tex_b: 0,
        }
    }

    fn copy_meta(from: usize, into: usize) -> OpMeta {
        OpMeta {
            is_shows: false,
            deferrable: true,
            handle: 0,
            tex_a: from,
            tex_b: into,
        }
    }

    fn shows_meta(handle: u64, tex: usize, deferrable: bool) -> OpMeta {
        OpMeta {
            is_shows: true,
            deferrable,
            handle,
            tex_a: tex,
            tex_b: 0,
        }
    }

    #[test]
    fn partition_trailing_required_does_not_flush_unrelated_deferrable_ops() {
        let meta = [
            upload_meta(1),
            shows_meta(10, 1, true),
            upload_meta(2),
            shows_meta(20, 2, true),
            upload_meta(3),
            shows_meta(30, 3, false),
        ];
        // With budget 0, only the required op and its Upload(3) are taken.
        assert_eq!(
            partition_budgeted_plan(&meta, 0),
            (vec![false, false, false, false, true, true], 1)
        );
        // With budget 1, only handle 10's pair plus required handle 30's pair are taken.
        assert_eq!(
            partition_budgeted_plan(&meta, 1),
            (vec![true, true, false, false, true, true], 2)
        );
    }

    #[test]
    fn partition_pulls_transitive_chain_for_required_show() {
        // Upload(T1) -> Shows(H, T1, def) -> Copy(T1, T2) -> Shows(H, T2, req)
        let meta = [
            upload_meta(100),
            shows_meta(1, 100, true),
            upload_meta(999),
            shows_meta(9, 999, true),
            copy_meta(100, 200),
            shows_meta(1, 200, false),
        ];
        assert_eq!(
            partition_budgeted_plan(&meta, 0),
            (vec![true, true, false, false, true, true], 2)
        );
    }

    #[test]
    fn partition_defers_dependents_of_deferred_ops() {
        // Budget 1 show / 2 deferrable ops:
        // Op 0: Shows(10, 100, def) -> taken (shows=1/1, ops=1/2).
        // Op 1: Shows(20, 200, def) -> deferred (shows=1/1 exhausted) -> marks H=20, T=200 deferred.
        // Op 2: Copy(200, 300)      -> blocked because T=200 is deferred, even though ops=1/2 has room!
        // Op 3: Upload(400)         -> unrelated, fits (ops=2/2).
        let meta = [
            shows_meta(10, 100, true),
            shows_meta(20, 200, true),
            copy_meta(200, 300),
            upload_meta(400),
        ];
        assert_eq!(
            partition_budgeted_plan(&meta, 1),
            (vec![true, false, false, true], 1)
        );

        // With Copy(200, 300) deferred above, a later Shows(20, 300) or Upload(300) stays blocked too.
        let meta2 = [
            shows_meta(10, 100, true),
            shows_meta(20, 200, true),
            copy_meta(200, 300),
            upload_meta(300),
        ];
        assert_eq!(
            partition_budgeted_plan(&meta2, 1),
            (vec![true, false, false, false], 1)
        );
    }

    #[test]
    fn partition_backlog_acceleration_is_bounded_and_unlimited_drains_all() {
        let meta: Vec<OpMeta> = (0..1200)
            .map(|i| shows_meta(i as u64 + 1, i + 1, true))
            .collect();
        let (take, shows) = partition_budgeted_plan(&meta, 48);
        assert_eq!(shows, 128);
        assert_eq!(take.iter().filter(|&&t| t).count(), 128);

        let ops_only: Vec<OpMeta> = (0..2500)
            .map(|i| upload_meta(i + 1))
            .collect();
        let (take_ops, shows_ops) = partition_budgeted_plan(&ops_only, 48);
        assert_eq!(shows_ops, 0);
        assert_eq!(take_ops.iter().filter(|&&t| t).count(), 256);

        let (take_all, shows_all) = partition_budgeted_plan(&meta, usize::MAX);
        assert_eq!(shows_all, 1200);
        assert!(take_all.iter().all(|&t| t));

        let (take_empty, shows_empty) = partition_budgeted_plan(&[], 48);
        assert_eq!(shows_empty, 0);
        assert!(take_empty.is_empty());
    }

    #[test]
    fn parse_mip_early_defaults_on_and_honors_disable_values() {
        assert!(parse_mip_early(None));
        assert!(parse_mip_early(Some("")));
        assert!(parse_mip_early(Some("1")));
        assert!(parse_mip_early(Some("true")));
        assert!(parse_mip_early(Some("on")));
        assert!(!parse_mip_early(Some("0")));
        assert!(!parse_mip_early(Some("off")));
        assert!(!parse_mip_early(Some("OFF")));
        assert!(!parse_mip_early(Some("false")));
        assert!(!parse_mip_early(Some("no")));
        assert!(!parse_mip_early(Some("  False  ")));
    }

    #[test]
    fn remap_subset_composes_across_multiple_budgeted_splits() {
        // Split 1: indices [0, 1, 2, 3, 4, 5], take = [T, F, F, T, F, F].
        let take1 = [true, false, false, true, false, false];
        let o2t1 = build_old_to_new(&take1, true);
        let o2r1 = build_old_to_new(&take1, false);
        // Offer wholly taken on split 1.
        let (_, taken1) =
            remap_subset(&take1, true, &o2t1, &[0, 3], None).expect("all offered indices taken");
        assert_eq!(taken1.get(&0), Some(&0));
        assert_eq!(taken1.get(&3), Some(&1));
        // Straddling offer rejected on both sides.
        assert!(remap_subset(&take1, true, &o2t1, &[0, 1], None).is_none());
        assert!(remap_subset(&take1, false, &o2r1, &[0, 1], None).is_none());
        // Offer wholly remaining survives split 1: [1, 4] -> [0, 2] in remaining ([1,2,4,5]).
        let (rem_off1, rem_map1) =
            remap_subset(&take1, false, &o2r1, &[1, 4], None).expect("all offered indices remaining");
        assert_eq!(rem_off1, vec![0, 2]);
        assert_eq!(rem_map1.get(&1), Some(&0));
        assert_eq!(rem_map1.get(&4), Some(&2));

        // Split 2 on remaining (len 4): take2 = [T, F, T, F] -> [0, 2] taken into [0, 1].
        let take2 = [true, false, true, false];
        let o2t2 = build_old_to_new(&take2, true);
        let o2r2 = build_old_to_new(&take2, false);
        assert!(remap_subset(&take2, false, &o2r2, &rem_off1, Some(&rem_map1)).is_none());
        let (final_off, final_map) =
            remap_subset(&take2, true, &o2t2, &rem_off1, Some(&rem_map1))
                .expect("offer survives into split 2 taken set");
        assert_eq!(final_off, vec![0, 1]);
        // Original worker Item.index values (1 and 4) must map to final taken indices (0 and 1).
        assert_eq!(final_map.len(), 2);
        assert_eq!(final_map.get(&1), Some(&0));
        assert_eq!(final_map.get(&4), Some(&1));
    }

    #[test]
    fn scan_offer_slice_handles_oversized_region_cap_and_upload_cap() {
        // Oversized leading item is skipped without stalling subsequent items.
        let entries = [(true, 5000), (false, 0), (true, 10), (true, 15)];
        assert_eq!(scan_offer_slice(&entries, 8, 4096), (vec![2, 3], 4));

        // Region cap stops cleanly at the overflowing op so the next scan resumes there.
        let entries_reg = [(true, 2000), (true, 2000), (true, 200), (true, 100)];
        assert_eq!(scan_offer_slice(&entries_reg, 8, 4096), (vec![0, 1], 2));

        // Upload cap advances consumed to local_idx + 1.
        let entries_up = [(false, 0), (true, 4), (true, 4), (true, 4)];
        assert_eq!(scan_offer_slice(&entries_up, 2, 4096), (vec![1, 2], 3));
    }

    #[test]
    fn collect_offers_cancels_queued_and_preserves_ready_order() {
        let (tx_queued, rx_queued) = mpsc::sync_channel::<u32>(1);
        let st_queued = Arc::new(AtomicU8::new(STATE_QUEUED));

        let (tx_running_empty, rx_running_empty) = mpsc::sync_channel::<u32>(1);
        let st_running_empty = Arc::new(AtomicU8::new(STATE_RUNNING));

        let (tx_ready_first, rx_ready_first) = mpsc::sync_channel::<u32>(1);
        let st_ready_first = Arc::new(AtomicU8::new(STATE_RUNNING));

        let (tx_ready_second, rx_ready_second) = mpsc::sync_channel::<u32>(1);
        let st_ready_second = Arc::new(AtomicU8::new(STATE_RUNNING));
        // Send second offer before first to verify offer order (not send order) is preserved.
        tx_ready_second.send(20).unwrap();
        tx_ready_first.send(10).unwrap();

        let (tx_disc, rx_disc) = mpsc::sync_channel::<u32>(1);
        let st_disc = Arc::new(AtomicU8::new(STATE_RUNNING));
        drop(tx_disc);

        let (ready, late, failed) = collect_offers(vec![
            (rx_queued, None, st_queued.clone()),
            (rx_running_empty, None, st_running_empty.clone()),
            (rx_ready_first, None, st_ready_first),
            (rx_ready_second, None, st_ready_second),
            (rx_disc, None, st_disc),
        ]);
        drop((tx_queued, tx_running_empty));

        assert_eq!(st_queued.load(Acquire), STATE_CANCELLED);
        assert_eq!(st_running_empty.load(Acquire), STATE_RUNNING);
        assert_eq!(
            ready.iter().map(|(idx, val, _)| (*idx, *val)).collect::<Vec<_>>(),
            vec![(2, 10), (3, 20)]
        );
        assert_eq!(late, 2);
        assert_eq!(failed, 1);
    }

    #[test]
    fn incremental_op_uses_matches_independent_candidates_scan() {
        let resolved = [
            Upload { op_idx: 0, into: 0, mask: Some(1u64 << 0) },
            Copy { op_idx: 1, from: 4, into: 0, dst_mask: Some(1u64 << 3) },
            Upload { op_idx: 2, into: 1, mask: Some(1u64 << 0) },
            GpuUpload { op_idx: 3, into: 1, subresource: 2 },
            Upload { op_idx: 4, into: 2, mask: Some(1u64 << 0) },
            GpuUpload { op_idx: 5, into: 2, subresource: 64 },
            Upload { op_idx: 6, into: 3, mask: Some(1u64 << 3) },
            Copy { op_idx: 7, from: 5, into: 3, dst_mask: Some(1u64 << 3) },
            Upload { op_idx: 8, into: 4, mask: Some(1u64 << 0) },
        ];
        let mut inc = FastMap::default();
        for op in &resolved {
            match *op {
                Upload { into, .. } => apply_target_use(&mut inc, into, TargetUseKind::Upload),
                GpuUpload { into, subresource, .. } => {
                    apply_target_use(&mut inc, into, TargetUseKind::GpuUpload(subresource));
                }
                Copy { from, into, dst_mask, .. } => {
                    apply_target_use(&mut inc, from, TargetUseKind::CopyFrom);
                    apply_target_use(&mut inc, into, TargetUseKind::CopyInto(dst_mask));
                }
            }
        }
        let expected: FastSet<usize> = candidates(&resolved, 6, |_| true)
            .into_iter()
            .map(|(op_idx, _)| op_idx)
            .collect();
        for op in &resolved {
            if let Upload { op_idx, into, mask } = *op {
                assert_eq!(
                    inc[&into].allows_upload(mask),
                    expected.contains(&op_idx),
                    "mismatch for op_idx={op_idx}, into={into}"
                );
            }
        }
        assert_eq!(expected.len(), 2);
        assert!(expected.contains(&0));
        assert!(expected.contains(&2));

        let mut batch = Batch::new();
        assert!(batch.op_uses.is_none());
        batch.extend(std::iter::empty());
        assert_eq!(batch.op_uses.as_ref().map_or(0, FastMap::len), uses(&batch.ops).len());
        let (_taken, _cnt, _ticket) = batch.take_budgeted(1);
        assert_eq!(batch.op_uses.as_ref().map_or(0, FastMap::len), uses(&batch.ops).len());
        let (_all, _ticket) = batch.take();
        assert_eq!(batch.op_uses.as_ref().map_or(0, FastMap::len), 0);
    }

    #[test]
    fn budgeted_split_remaps_and_adopts_surviving_offer() {
        // Split 1: [Shows(1,defer), Upload(10), Upload(11), Shows(2,defer), Shows(3,non-defer)]
        // With max_shows = 1, Shows(3) is required and Shows(1) fills the single deferrable show.
        let meta1 = [
            shows_meta(1, 100, true),
            upload_meta(200),
            upload_meta(201),
            shows_meta(2, 300, true),
            shows_meta(3, 400, false),
        ];
        // Note: effective_ops = 2 so Upload(200) is also taken; Upload(201) and Shows(2) remain.
        let (take1, shows1) = partition_budgeted_plan(&meta1, 1);
        assert_eq!((take1.clone(), shows1), (vec![true, true, false, false, true], 2));
        let o2r1 = build_old_to_new(&take1, false);
        // Offer originally covered [2] (Upload(201)) in batch 1.
        let (rem_off1, rem_map1) =
            remap_subset(&take1, false, &o2r1, &[2], None).expect("Upload(201) survives split 1");
        assert_eq!(rem_off1, vec![0]);
        assert_eq!(rem_map1.get(&2), Some(&0));

        // Split 2 on remaining [Upload(201), Shows(2,defer)] with max_shows = 1: both taken.
        let meta2 = [upload_meta(201), shows_meta(2, 300, true)];
        let (take2, shows2) = partition_budgeted_plan(&meta2, 1);
        assert_eq!((take2.clone(), shows2), (vec![true, true], 1));
        let o2t2 = build_old_to_new(&take2, true);
        let (_, final_map) = remap_subset(&take2, true, &o2t2, &rem_off1, Some(&rem_map1))
            .expect("Upload(201) taken in split 2");

        let allowed = [(0usize, 0usize)];
        let mut claimed = FastSet::default();
        let mapped = remap_and_validate_ready_indices(
            &[2],
            Some(&final_map),
            &allowed,
            &claimed,
            |_, idx, slot| idx == 0 && slot == 0,
        )
        .expect("remapped offer adopts cleanly");
        assert_eq!(mapped, vec![0]);
        claimed.extend(mapped);

        // Duplicate claim rejected.
        assert!(
            remap_and_validate_ready_indices(&[2], Some(&final_map), &allowed, &claimed, |_, _, _| true)
                .is_none()
        );
        // Missing remap key rejected.
        let empty_claimed = FastSet::default();
        assert!(
            remap_and_validate_ready_indices(&[99], Some(&final_map), &allowed, &empty_claimed, |_, _, _| true)
                .is_none()
        );
    }

    #[test]
    fn should_check_offer_gates_retries_on_uploads_or_window_growth() {
        assert!(!should_check_offer(MIN_OPS - 1, 0, 0, 0, 0, 0));
        assert!(!should_check_offer(MIN_OPS, 0, MAX_OFFERS, 0, 0, 0));
        assert!(should_check_offer(MIN_OPS, 0, 0, 0, 0, 0));
        // After TooFew(found=2) at total_uploads=2, offered_end=0: waits until uploads=8 or len=256.
        assert!(!should_check_offer(32, 0, 0, 7, 8, 256));
        assert!(should_check_offer(32, 0, 0, 8, 8, 256));
        assert!(should_check_offer(256, 0, 0, 2, 8, 256));
        // After Busy at len=40: waits until len=40+MIN_OPS even with more uploads.
        assert!(!should_check_offer(40 + MIN_OPS - 1, 0, 0, 100, usize::MAX, 40 + MIN_OPS));
        assert!(should_check_offer(40 + MIN_OPS, 0, 0, 100, usize::MAX, 40 + MIN_OPS));
    }

    #[test]
    fn partition_budgeted_plan_respects_zero_max_shows_even_over_512() {
        let mut meta = Vec::with_capacity(601);
        for i in 0..600u64 {
            meta.push(OpMeta {
                is_shows: true,
                deferrable: true,
                handle: i + 1,
                tex_a: (i as usize + 1) * 16,
                tex_b: 0,
            });
        }
        meta.push(OpMeta {
            is_shows: true,
            deferrable: false,
            handle: 9999,
            tex_a: 0x10_0000,
            tex_b: 0,
        });
        let (take, shows) = partition_budgeted_plan(&meta, 0);
        assert_eq!(shows, 1);
        assert_eq!(take.iter().filter(|&&t| t).count(), 1);
        assert!(take[600]);
    }

    #[test]
    fn maybe_offer_only_advances_on_too_few_for_full_window() {
        assert!(!advance_on_too_few(MAX_OFFER_OPS - 1));
        assert!(advance_on_too_few(MAX_OFFER_OPS));
    }
}
