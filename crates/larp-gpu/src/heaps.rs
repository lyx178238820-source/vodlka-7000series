//! Host buffers cut from heaps of ours, for the buffers a frame makes and
//! lets go.
//!
//! A committed buffer is an allocation of the graphics kernel's on
//! Microsoft's runtime (`crate::made`): made and freed every frame by the
//! hundred, they keep the card at paging work. A placed buffer is a piece of
//! a heap that stays: making one maps nothing, and letting it go gives its
//! piece back for the next. vkd3d-proton cuts its buffers so by itself.
//!
//! A piece is whole multiples of 64 KiB, the alignment D3D12 places a
//! buffer on; it is given back when the host destroys the buffer, by a
//! private-data object of the buffer's that the host releases then (as
//! `crate::host`'s `Gone`). The layer lets a buffer go only once the
//! submissions that name it have finished (`crate::host::retire`, a list's
//! reset), so a piece is never taken again while the card may use it.
//!
//! What a piece holds when it is taken again is what the buffer before it
//! held: a committed buffer starts zeroed, a placed one does not. So only
//! buffers whose taker writes every byte it reads later are cut here: upload
//! memory the CPU fills, read-back buffers a copy fills, ray tracing's
//! structures, scratch, decoded inputs, instance arrays and compacted sizes
//! (zeroed by their maker), and a list's indirect arguments. Host copies of
//! title memory, which are read where nothing was written, stay committed
//! (the fed graphics heap's is placed over a heap of its own, new and
//! zeroed: `Host::uav_buffer_in_heap`).
//!
//! A piece may also be taken with no buffer in it ([`Tiles`]): the memory
//! that tiles of a reserved buffer are mapped to, ray tracing's structure
//! memory and positions' pool (`crate::sparse`), whose takers write every
//! byte before it is read too. Those two never move and lie in small card
//! heaps of their own ([`Kind::CardTilesFixed`], [`FIXED_TILE_HEAP`]).
//!
//! **Heaps go back.** A piece is taken from the fullest heap that has room
//! for it, so that pieces gather in few heaps and the others empty. A heap
//! with every piece free is released, but for one spare of each kind kept
//! empty for the next buffers (uploads keep a bounded burst reserve): made and let go every frame, they would
//! otherwise make and release a heap at the boundary. When memory use
//! reaches the target on a tight-budget card, the sweep can release a card
//! spare that has stayed empty for several seconds. A heap's number stays
//! its own while it lives (pieces name it); a released
//! one's number is taken by the next heap made. Releasing is safe once every
//! piece is free: a buffer's piece is given back when the host destroys the
//! buffer, and a [`Tiles`] only once no tile is mapped to it and no
//! submission may use it.
//!
//! **The lock.** `POOLS` protects the table of heaps and their free pieces.
//! The driver call that makes a heap is made outside the pool lock; the heap is
//! installed under the lock afterwards, its number looked for again there
//! ([`take`]). A heap is released after the lock is let go ([`put_back`]).

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
use windows::core::{GUID, HRESULT, IUnknown, Interface};

/// A heap's size, and the largest buffer cut from one (larger ones are
/// committed, as before).
const HEAP: u64 = 128 << 20;
const MOST: u64 = 32 << 20;
/// What a buffer is placed on (`D3D12_DEFAULT_RESOURCE_PLACEMENT_ALIGNMENT`).
const STEP: u64 = 64 << 10;
/// Let buffers made every frame keep reusing the spare under pressure.
const SPARE_IDLE_MS: u64 = 5_000;
/// An empty card spare over the budget goes back sooner.
const OVER_BUDGET_IDLE_MS: u64 = 1_000;

/// A heap's size for [`Kind::CardTilesFixed`]. Port of the standalone
/// fixed-heap sizing of LarpCity PR #5692 (commit `15e0c686`), without the
/// PR's chunk moves. Its chunks are the ray tracing structures' single
/// tiles (`crate::rt` `BLOCK_CHUNK`, 64 KiB) and the positions' pool's
/// 1 MiB (`crate::rt` `POOL_CHUNK`), let go in no order and never moved, so
/// a heap goes back only once its last chunk does. Among the frame's
/// buffers in the card's [`HEAP`]s they kept those from emptying; in heaps
/// of 16 MiB of their own a 6 GB card still kept 13 of them with 125-145 MB
/// free after the world loaded. In 4 MiB heaps: 39 heaps holding 15-38 MB
/// free, about 90 MB back to the texture streamer, fps unchanged (#5692).
const FIXED_TILE_HEAP: u64 = 4 << 20;
/// Larger fixed tile heaps on GPUs with >= [`SMALL_CARD`] VRAM to reduce
/// heap-object churn from ray-tracing structures and positions.
const LARGE_FIXED_TILE_HEAP: u64 = 32 << 20;

fn parse_large_tile_heaps(raw: Option<&str>) -> bool {
    !matches!(
        raw.map(|v| v.trim().to_ascii_lowercase()).as_deref(),
        Some("0" | "off" | "false" | "no")
    )
}

/// Whether cards with >= [`SMALL_CARD`] VRAM use 32 MiB [`Kind::CardTilesFixed`]
/// heaps with background spare pre-growth (`LARP_LARGE_TILE_HEAPS`, default on;
/// `0`/`off`/`false`/`no` keeps 4 MiB heaps and disables spare pre-growth).
fn large_tile_heaps_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| parse_large_tile_heaps(std::env::var("LARP_LARGE_TILE_HEAPS").ok().as_deref()))
}

fn fixed_tile_heap_for(dedicated: u64, enabled: bool) -> u64 {
    if enabled && dedicated >= SMALL_CARD { LARGE_FIXED_TILE_HEAP } else { FIXED_TILE_HEAP }
}

fn fixed_tile_heap_size() -> u64 {
    static SIZE: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    if let Some(&size) = SIZE.get() {
        return size;
    }
    let Some(host) = crate::host::host() else { return FIXED_TILE_HEAP };
    *SIZE.get_or_init(|| fixed_tile_heap_for(host.adapter_memory(), large_tile_heaps_enabled()))
}

/// Where a buffer's memory is and how it is reached.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(usize)]
pub(crate) enum Kind {
    /// The card's memory; shaders may write it.
    Card = 0,
    /// Upload memory, mapped for writing.
    Upload = 1,
    /// Read-back memory.
    ReadBack = 2,
    /// System memory the CPU maps (write-back) and shaders read and write
    /// (`Host::shared_buffer`'s).
    Shared = 3,
    /// The card's memory for [`Tiles`] of chunks that never move: ray
    /// tracing's structures and positions' pool (`crate::sparse`), in heaps
    /// of [`FIXED_TILE_HEAP`] apart from the buffers a frame makes (LarpCity
    /// #5692). Chosen by [`tiles`] only; callers ask for [`Kind::Card`].
    CardTilesFixed = 4,
    /// The card's memory for `Pool::RayTracing` buffers (`crate::rt`):
    /// isolated from `Copies`/`Bind` so RT bursts drain and return empty
    /// heaps to Windows without pinning larger shared card heaps
    /// (ported from `xSavunBeyHD/redline` `07271cf4`, GPL-3.0-or-later).
    CardRt = 5,
}

/// How many [`Kind`]s there are.
const KINDS: usize = 6;
/// The kinds whose heaps are in the card's own memory.
const CARD_KINDS: [Kind; 3] = [Kind::Card, Kind::CardTilesFixed, Kind::CardRt];

/// A heap's size on a card with under [`SMALL_CARD`] of its own memory. A
/// heap goes back only when every piece of it is free, and the buffers a
/// frame makes come and go a few megabytes at a time: half the size lets a
/// heap empty sooner, and the spare kept empty is half as large.
/// (LarpCity PR #5691.)
const SMALL_CARD_HEAP: u64 = 64 << 20;
const SMALL_CARD: u64 = 10 << 30;

/// Default `Kind::CardRt` heap sizes (32 MiB on >= 10 GiB / unknown cards,
/// 8 MiB under 10 GiB; `LARP_RT_CARD_HEAP_MB` overrides with `4|8|16|32|64`
/// or `0|off|false|no` to disable isolation and route back to `Kind::Card`).
/// Ported from `xSavunBeyHD/redline` `07271cf4` (GPL-3.0-or-later).
const RT_CARD_HEAP: u64 = 32 << 20;
const RT_SMALL_CARD_HEAP: u64 = 8 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RtHeapConfig {
    Auto,
    Disabled,
    Fixed(u64),
}

fn parse_rt_card_heap(raw: Option<&str>) -> RtHeapConfig {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return RtHeapConfig::Auto;
    };
    if matches!(s.to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no") {
        return RtHeapConfig::Disabled;
    }
    match s.parse::<u64>().ok() {
        Some(mb) if [4, 8, 16, 32, 64].contains(&mb) => RtHeapConfig::Fixed(mb << 20),
        _ => RtHeapConfig::Auto,
    }
}

fn rt_heap_size_for(dedicated: u64, cfg: RtHeapConfig) -> Option<u64> {
    match cfg {
        RtHeapConfig::Disabled => None,
        RtHeapConfig::Fixed(bytes) => Some(bytes),
        RtHeapConfig::Auto => Some(if dedicated != 0 && dedicated < SMALL_CARD {
            RT_SMALL_CARD_HEAP
        } else {
            RT_CARD_HEAP
        }),
    }
}

fn rt_heap_config() -> RtHeapConfig {
    static CFG: std::sync::OnceLock<RtHeapConfig> = std::sync::OnceLock::new();
    *CFG.get_or_init(|| {
        let cfg = parse_rt_card_heap(std::env::var("LARP_RT_CARD_HEAP_MB").ok().as_deref());
        if cfg == RtHeapConfig::Disabled {
            tracing::info!("card heaps: Kind::CardRt isolation disabled (LARP_RT_CARD_HEAP_MB=0)");
        }
        cfg
    })
}

fn rt_heap_size() -> u64 {
    static SIZE: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    if let Some(&size) = SIZE.get() {
        return size;
    }
    let cfg = rt_heap_config();
    let Some(host) = crate::host::host() else {
        return rt_heap_size_for(0, cfg).unwrap_or(RT_CARD_HEAP);
    };
    *SIZE.get_or_init(|| {
        let size = rt_heap_size_for(host.adapter_memory(), cfg).unwrap_or(RT_CARD_HEAP);
        tracing::info!(
            heap_mb = size >> 20,
            auto = matches!(cfg, RtHeapConfig::Auto),
            "card heaps: Kind::CardRt size (LARP_RT_CARD_HEAP_MB)"
        );
        size
    })
}

fn rt_buffer_kind_with(kind: Kind, pool: crate::hostmem::Pool, isolated: bool) -> Kind {
    if isolated && kind == Kind::Card && pool == crate::hostmem::Pool::RayTracing {
        Kind::CardRt
    } else {
        kind
    }
}

fn rt_buffer_kind(kind: Kind, pool: crate::hostmem::Pool) -> Kind {
    rt_buffer_kind_with(kind, pool, rt_heap_config() != RtHeapConfig::Disabled)
}

/// Largest placed buffer allowed in a heap of `kind` and `heap_bytes`.
/// For `CardRt`, cap at half the heap so large allocations fall back to
/// committed buffers and return straight to Windows on drop.
fn max_piece_for_size(kind: Kind, heap_bytes: u64) -> u64 {
    match kind {
        Kind::CardRt => (heap_bytes / 2).min(MOST),
        _ => MOST,
    }
}

fn max_piece_for(kind: Kind) -> u64 {
    match kind {
        Kind::CardRt => max_piece_for_size(kind, heap_size_of(kind)),
        _ => MOST,
    }
}

/// Free bytes currently held inside each card-memory heap kind:
/// `[Card, CardTilesFixed, CardRt]`.
pub(crate) fn free_by_card_kind() -> [u64; 3] {
    let pools = pools();
    CARD_KINDS.map(|k| pools[k as usize].heaps.iter().flatten().map(|h| h.free_bytes).sum())
}

/// The heap size for a card of `dedicated` bytes of its own memory (0:
/// unknown).
/// (LarpCity PR #5691.)
fn heap_size_for(dedicated: u64) -> u64 {
    if dedicated != 0 && dedicated < SMALL_CARD { SMALL_CARD_HEAP } else { HEAP }
}

/// The heaps' size for the run, by the adapter's memory at the first heap.
/// (LarpCity PR #5691.)
fn heap_size() -> u64 {
    static SIZE: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    if let Some(&size) = SIZE.get() {
        return size;
    }
    // Before the host is made the default, not kept: each heap keeps its own size.
    let Some(host) = crate::host::host() else { return HEAP };
    *SIZE.get_or_init(|| heap_size_for(host.adapter_memory()))
}

/// The size of a new heap of `kind`: [`FIXED_TILE_HEAP`] for tiles that
/// never move, else [`heap_size`] (smaller on a card under [`SMALL_CARD`]).
fn heap_size_of(kind: Kind) -> u64 {
    match kind {
        Kind::CardTilesFixed => fixed_tile_heap_size(),
        Kind::CardRt => rt_heap_size(),
        _ => heap_size(),
    }
}

impl Kind {
    /// Where its heaps lie, for `crate::hostmem`.
    fn place(self) -> crate::hostmem::Place {
        if self.on_card() { crate::hostmem::Place::Card } else { crate::hostmem::Place::Pc }
    }

    /// Whether its heaps are in the card's own memory.
    fn on_card(self) -> bool {
        matches!(self, Kind::Card | Kind::CardTilesFixed | Kind::CardRt)
    }
}

struct Heap {
    heap: ID3D12Heap,
    /// Its size ([`heap_size_of`] its kind).
    size: u64,
    /// Free pieces: offset to length, none touching another.
    free: BTreeMap<u64, u64>,
    /// Their bytes.
    free_bytes: u64,
    /// When a DEFAULT or upload heap became completely free, cleared on reuse.
    empty_since: Option<u64>,
}

impl Heap {
    fn empty(&self) -> bool {
        self.free_bytes == self.size
    }
}

#[derive(Default)]
struct Pool {
    /// By number; `None`: released, the number free for the next heap made.
    heaps: Vec<Option<Heap>>,
    growth: Growth,
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
enum Growth {
    #[default]
    Ready,
    RetryAfter(u64),
    Unsupported,
}

impl Growth {
    fn allowed(self, now: u64) -> bool {
        match self {
            Self::Ready => true,
            Self::RetryAfter(deadline) => now >= deadline,
            Self::Unsupported => false,
        }
    }

    fn failed(self, error: Option<HRESULT>, now: u64) -> Self {
        if self != Self::Unsupported && error == Some(HRESULT(crate::object::E_OUTOFMEMORY)) {
            Self::RetryAfter(now.saturating_add(1_000))
        } else {
            Self::Unsupported
        }
    }
}

// SAFETY: D3D12 heaps are free-threaded.
unsafe impl Send for Pool {}

static POOLS: Mutex<[Pool; KINDS]> = Mutex::new([const { Pool { heaps: Vec::new(), growth: Growth::Ready } }; KINDS]);

/// Buffers placed, buffers given back, pieces lost (a buffer that took no
/// private data), heaps released.
static COUNT: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

fn pools() -> std::sync::MutexGuard<'static, [Pool; KINDS]> {
    POOLS.lock().unwrap_or_else(|e| e.into_inner())
}

// Adapted from iPixzl/larp's upload burst handling. Keep VODKA's
// five independent heap kinds, variable sizes and card pressure policy.
static GROWTH: [Mutex<()>; KINDS] = [const { Mutex::new(()) }; KINDS];
const UPLOAD_LIMIT: usize = 8;
const UPLOAD_IDLE_MS: u64 = 10_000;
static PRESSURE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn needs_room(pool: &Pool) -> bool {
    pool.growth == Growth::Ready && !PRESSURE.load(Ordering::Relaxed)
        && pool.heaps.iter().flatten().flat_map(|h| h.free.values()).map(|n| n / MOST).sum::<u64>() < 2
}

fn request_growth(device: &ID3D12Device) {
    use std::sync::{OnceLock, mpsc};
    static WORKER: OnceLock<Option<mpsc::SyncSender<()>>> = OnceLock::new();
    let worker = WORKER.get_or_init(|| {
        let (tx, rx) = mpsc::sync_channel(1);
        let device = device.clone();
        let work = move || {
            while rx.recv().is_ok() {
                let _growth = GROWTH[Kind::Upload as usize].lock().unwrap_or_else(|e| e.into_inner());
                let needed = needs_room(&pools()[Kind::Upload as usize]);
                if needed {
                    let _ = grow(&device, Kind::Upload, 0);
                }
            }
        };
        std::thread::Builder::new().name("larp-upload-heaps".into()).spawn(work).ok().map(|_| tx)
    });
    if let Some(tx) = worker {
        let _ = tx.try_send(());
    }
}

/// Minimum local VRAM headroom kept above a pre-grown 32 MiB fixed-tile spare.
const CARD_TILE_SPARE_HEADROOM: u64 = 512 << 20;

fn card_tile_spare_room(memory: Option<[u64; 4]>) -> bool {
    memory.is_some_and(|[budget, used, ..]| budget > 0 && used.saturating_add(CARD_TILE_SPARE_HEADROOM) <= budget)
}

fn card_tile_spare_wanted(
    dedicated: u64,
    free_bytes: u64,
    empty_heaps: usize,
    pressure: bool,
    memory: Option<[u64; 4]>,
    enabled: bool,
) -> bool {
    if !enabled || dedicated < SMALL_CARD || pressure || empty_heaps > 0 {
        return false;
    }
    let block = fixed_tile_heap_for(dedicated, enabled);
    if free_bytes >= block {
        return false;
    }
    memory.is_some_and(|[budget, used, ..]| {
        budget > 0 && used.saturating_add(block).saturating_add(CARD_TILE_SPARE_HEADROOM) <= budget
    })
}

fn needs_card_tile_spare(pool: &Pool, block: u64) -> bool {
    !PRESSURE.load(Ordering::Relaxed)
        && pool.growth == Growth::Ready
        && block >= LARGE_FIXED_TILE_HEAP
        && pool.heaps.iter().flatten().all(|h| !h.empty())
        && pool.heaps.iter().flatten().map(|h| h.free_bytes).sum::<u64>() < block
}

fn request_card_tile_growth(device: &ID3D12Device) {
    use std::sync::{OnceLock, mpsc};
    static WORKER: OnceLock<Option<mpsc::SyncSender<()>>> = OnceLock::new();
    let worker = WORKER.get_or_init(|| {
        let (tx, rx) = mpsc::sync_channel(1);
        let device = device.clone();
        let work = move || {
            while rx.recv().is_ok() {
                let i = Kind::CardTilesFixed as usize;
                let _growth = GROWTH[i].lock().unwrap_or_else(|e| e.into_inner());
                let Some(host) = crate::host::host() else { continue };
                let enabled = large_tile_heaps_enabled();
                let dedicated = host.adapter_memory();
                let block = fixed_tile_heap_for(dedicated, enabled);
                let (free_bytes, empty_heaps, ready) = {
                    let pools = pools();
                    let pool = &pools[i];
                    let free_bytes: u64 = pool.heaps.iter().flatten().map(|h| h.free_bytes).sum();
                    let empty_heaps = pool.heaps.iter().flatten().filter(|h| h.empty()).count();
                    (free_bytes, empty_heaps, pool.growth == Growth::Ready)
                };
                if !ready {
                    continue;
                }
                let pressure = PRESSURE.load(Ordering::Relaxed);
                let memory = host.video_memory();
                if card_tile_spare_wanted(dedicated, free_bytes, empty_heaps, pressure, memory, enabled) {
                    let _ = grow_sized(&device, Kind::CardTilesFixed, 0, block, Purpose::CardTileSpare);
                }
            }
        };
        std::thread::Builder::new().name("larp-tile-heaps".into()).spawn(work).ok().map(|_| tx)
    });
    if let Some(tx) = worker {
        let _ = tx.try_send(());
    }
}

fn trim_upload(empty: usize, since: Option<u64>, now: u64, pressure: bool) -> bool {
    pressure || (empty > 2 && since.is_some_and(|t| now.saturating_sub(t) >= UPLOAD_IDLE_MS))
}

/// Trim one cold spare per tick, or all empty uploads under memory pressure.
/// Freeing a heap can enter the driver, so release after unlocking the table.
/// Sweep upload heaps at most once every 5 seconds so the Present thread
/// does not pay `QueryVideoMemoryInfo` + `POOLS` lock on every 1-second frame tick.
const HEAP_SWEEP_MS: u64 = 5_000;
static LAST_SWEEP_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Trim one cold spare per tick, or all empty uploads under memory pressure.
/// Freeing a heap can enter the driver, so release after unlocking the table.
pub(crate) fn second() {
    if !crate::perf_flags::upload_heap_retain() && !crate::perf_flags::heap_grow_one() {
        return;
    }
    let now = crate::host::now_ms();
    let last = LAST_SWEEP_MS.load(Ordering::Relaxed);
    if last != 0 && now.saturating_sub(last) < HEAP_SWEEP_MS {
        return;
    }
    LAST_SWEEP_MS.store(now, Ordering::Relaxed);
    let pressure = crate::host::host().and_then(|h| h.video_memory())
        .is_some_and(|[_, _, budget, used]| budget > 0 && used > budget / 4 * 3);
    PRESSURE.store(pressure, Ordering::Relaxed);
    if !crate::perf_flags::upload_heap_retain() {
        return;
    }
    let mut retired = Vec::new();
    {
        let mut pools = pools();
        let pool = &mut pools[Kind::Upload as usize];
        let empty = pool.heaps.iter().flatten().filter(|h| h.empty()).count();
        for slot in &mut pool.heaps {
            if slot.as_ref().is_some_and(|h| h.empty() && trim_upload(empty, h.empty_since, now, pressure)) {
                retired.extend(slot.take());
                if !pressure {
                    break;
                }
            }
        }
    }
    if !retired.is_empty() {
        retire_uploads(retired);
    }
}

/// Releasing a 128 MiB heap may block in the driver. Keep the sweep off the
/// presentation thread, with a bounded backlog and a synchronous fallback.
fn retire_uploads(heaps: Vec<Heap>) {
    use std::sync::{OnceLock, mpsc};
    static REAPER: OnceLock<Option<mpsc::SyncSender<Vec<Heap>>>> = OnceLock::new();
    static OVERFLOW: std::sync::Mutex<Vec<Heap>> = std::sync::Mutex::new(Vec::new());
    let release_all = |mut batch: Vec<Heap>| {
        for heap in batch.drain(..) {
            release(Kind::Upload, Some(heap));
        }
        let extra = {
            let mut ov = OVERFLOW.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut *ov)
        };
        for heap in extra {
            release(Kind::Upload, Some(heap));
        }
    };
    let worker = REAPER.get_or_init(|| {
        let (tx, rx) = mpsc::sync_channel(4);
        std::thread::Builder::new().name("larp-upload-release".into())
            .spawn(move || {
                while let Ok(batch) = rx.recv() {
                    release_all(batch);
                }
            }).ok().map(|_| tx)
    });
    match worker {
        Some(tx) => match tx.try_send(heaps) {
            Ok(()) => {}
            Err(mpsc::TrySendError::Full(batch)) => {
                // Never block the Present thread releasing 128 MiB D3D12 heaps
                // and never call `release` synchronously here; queue for reaper.
                OVERFLOW.lock().unwrap_or_else(|e| e.into_inner()).extend(batch);
            }
            Err(mpsc::TrySendError::Disconnected(batch)) => {
                // Reaper thread gone: defer release onto a detached worker thread.
                let _ = std::thread::Builder::new()
                    .name("larp-upload-release-orphan".into())
                    .spawn(move || {
                        for heap in batch {
                            release(Kind::Upload, Some(heap));
                        }
                    });
            }
        },
        None => {
            let _ = std::thread::Builder::new()
                .name("larp-upload-release-init".into())
                .spawn(move || {
                    for heap in heaps {
                        release(Kind::Upload, Some(heap));
                    }
                });
        }
    }
}

/// A piece of `len` bytes of a heap of `kind`: the heap, its number and the
/// offset. Taken from the fullest heap with a free piece that long (module
/// comment, "Heaps go back"), first fit within it; a heap is made when none
/// has room.
///
/// `POOLS` protects the table only: the heap is made outside the pool lock, so
/// that a creation (a driver call of 128 MiB) never holds up the buffers the
/// host gives back ([`put_back`]) or another take that finds room. The made
/// heap is then installed under the lock, in a free number looked for again
/// (one may have been released meanwhile), with its first piece cut from it.
/// A heap is in `POOLS` only once installed, so nothing cuts from it or
/// releases it before. Only misses serialize, and only within the same kind.
#[track_caller]
fn take(device: &ID3D12Device, kind: Kind, len: u64) -> Option<(ID3D12Heap, usize, u64)> {
    let one = crate::perf_flags::heap_grow_one();
    let mut growth = None;
    loop {
        let mut pools = pools();
        let pool = &mut pools[kind as usize];
        let fullest = pool
            .heaps
            .iter()
            .enumerate()
            .filter_map(|(i, h)| {
                let h = h.as_ref()?;
                let (&at, &n) = h.free.iter().find(|&(_, &n)| n >= len)?;
                Some((h.free_bytes, i, at, n))
            })
            .min_by_key(|&(free, ..)| free);
        if let Some((_, i, at, n)) = fullest
            && let Some(h) = pool.heaps[i].as_mut()
        {
            h.free.remove(&at);
            if n > len {
                h.free.insert(at + len, n - len);
            }
            h.free_bytes -= len;
            h.empty_since = None;
            let result = (h.heap.clone(), i, at);
            let ahead = one && kind == Kind::Upload && len >= MOST / 2 && needs_room(pool);
            let tile_ahead = kind == Kind::CardTilesFixed && needs_card_tile_spare(pool, fixed_tile_heap_size());
            drop(pools);
            if ahead {
                request_growth(device);
            }
            if tile_ahead {
                request_card_tile_growth(device);
            }
            return Some(result);
        }
        if pool.growth != Growth::Ready && !pool.growth.allowed(crate::host::now_ms()) {
            return None;
        }
        if !one || growth.is_some() {
            break;
        }
        // Recheck after waiting. Another allocator may have installed a
        // heap or the GPU may have finished using a piece in the meantime.
        drop(pools);
        growth = Some(GROWTH[kind as usize].lock().unwrap_or_else(|e| e.into_inner()));
    }
    let made = grow(device, kind, len)?;
    drop(growth);
    if one && kind == Kind::Upload && len >= MOST / 2 && heap_size_of(kind) - len < 2 * MOST {
        request_growth(device);
    }
    if kind == Kind::CardTilesFixed {
        let tile_ahead = {
            let pools = pools();
            needs_card_tile_spare(&pools[kind as usize], fixed_tile_heap_size())
        };
        if tile_ahead {
            request_card_tile_growth(device);
        }
    }
    Some(made)
}

/// What a new heap is made for: normal allocations, or a pre-grown empty spare
/// of [`Kind::CardTilesFixed`].
#[derive(Clone, Copy, PartialEq, Eq)]
enum Purpose {
    Normal,
    CardTileSpare,
}

// A zero reservation installs a whole spare. Failure to make a speculative
// heap must never blacklist normal allocations.
fn grow(device: &ID3D12Device, kind: Kind, len: u64) -> Option<(ID3D12Heap, usize, u64)> {
    grow_sized(device, kind, len, heap_size_of(kind), Purpose::Normal)
}

fn grow_sized(
    device: &ID3D12Device,
    kind: Kind,
    len: u64,
    size: u64,
    purpose: Purpose,
) -> Option<(ID3D12Heap, usize, u64)> {
    let nz = crate::host::not_zeroed_heap_flag();
    let mut desc = D3D12_HEAP_DESC {
        SizeInBytes: size,
        Properties: match kind {
            Kind::Card | Kind::CardTilesFixed | Kind::CardRt => {
                D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() }
            }
            Kind::Upload => D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_UPLOAD, ..Default::default() },
            Kind::ReadBack => D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() },
            Kind::Shared => D3D12_HEAP_PROPERTIES {
                Type: D3D12_HEAP_TYPE_CUSTOM,
                CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_WRITE_BACK,
                MemoryPoolPreference: D3D12_MEMORY_POOL_L0,
                ..Default::default()
            },
        },
        Alignment: 0,
        Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS | nz,
    };
    let mut heap: Option<ID3D12Heap> = None;
    // SAFETY: plain creation.
    let mut made = unsafe { device.CreateHeap(&desc, &mut heap) };
    if made.is_err() && nz != D3D12_HEAP_FLAG_NONE {
        desc.Flags = D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS;
        // SAFETY: retry without CREATE_NOT_ZEROED.
        made = unsafe { device.CreateHeap(&desc, &mut heap) };
    }
    let error = made.as_ref().err().map(|e| e.code());
    let Some(heap) = made.ok().and(heap) else {
        if len == 0 {
            return None;
        }
        let mut pools = pools();
        let pool = &mut pools[kind as usize];
        let previous = pool.growth;
        pool.growth = previous.failed(error, crate::host::now_ms());
        let state = pool.growth;
        drop(pools);
        if previous == Growth::Ready || (previous != state && state == Growth::Unsupported) {
            tracing::warn!(kind = kind as usize, ?error, ?state, "heap growth failed, falling back to committed buffers");
        }
        return None;
    };
    // The driver can take longer than a maintenance tick. This sample
    // already includes the new heap. Never charge for it a second time.
    if purpose == Purpose::CardTileSpare {
        if !card_tile_spare_room(crate::host::host().and_then(|h| h.video_memory())) {
            return None;
        }
        let pools = pools();
        let pool = &pools[kind as usize];
        let empty = pool.heaps.iter().flatten().filter(|h| h.empty()).count();
        let free_bytes: u64 = pool.heaps.iter().flatten().map(|h| h.free_bytes).sum();
        let pressure = PRESSURE.load(Ordering::Relaxed);
        let admit = !pressure && empty == 0 && free_bytes < size && pool.growth == Growth::Ready;
        if !admit {
            return None;
        }
    }
    crate::made::at("heap of placed buffers", size);
    crate::hostmem::heap_of_pieces(kind.place(), size);
    crate::residency::set_heap(
        device,
        &heap,
        if kind.on_card() {
            crate::residency::Priority::Critical
        } else {
            crate::residency::Priority::Low
        },
    );
    crate::host::name(&heap, || "a heap of placed buffers".into());
    let mut free = BTreeMap::new();
    if size > len {
        free.insert(len, size - len);
    }
    let made = Heap { heap: heap.clone(), size, free, free_bytes: size - len, empty_since: (len == 0).then(crate::host::now_ms) };
    let mut pools = pools();
    let pool = &mut pools[kind as usize];
    if len != 0 && matches!(pool.growth, Growth::RetryAfter(_)) {
        pool.growth = Growth::Ready;
    }
    let number = match pool.heaps.iter().position(Option::is_none) {
        Some(i) => {
            pool.heaps[i] = Some(made);
            i
        }
        None => {
            pool.heaps.push(Some(made));
            pool.heaps.len() - 1
        }
    };
    Some((heap, number, 0))
}

/// Gives a placed buffer's piece back ([`put_back`]), counted.
fn give(kind: Kind, heap: usize, at: u64, len: u64) {
    put_back(kind, heap, at, len);
    COUNT[1].fetch_add(1, Ordering::Relaxed);
}

/// A piece free again: joined with the free pieces beside it. A heap it
/// leaves empty is released unless it is its kind's spare (module comment,
/// "Heaps go back").
fn put_back(kind: Kind, heap: usize, mut at: u64, mut len: u64) {
    let retain = kind == Kind::Upload && crate::perf_flags::upload_heap_retain();
    let released = {
        let mut pools = pools();
        let pool = &mut pools[kind as usize];
        let Some(Some(h)) = pool.heaps.get_mut(heap) else { return };
        h.free_bytes += len;
        if let Some((&before, &n)) = h.free.range(..at).next_back()
            && before + n == at
        {
            h.free.remove(&before);
            at = before;
            len += n;
        }
        if let Some(&n) = h.free.get(&(at + len)) {
            h.free.remove(&(at + len));
            len += n;
        }
        h.free.insert(at, len);
        if !h.empty() {
            return;
        }
        if kind.on_card() || retain {
            h.empty_since = Some(crate::host::now_ms());
        }
        if retain && pool.heaps.iter().flatten().filter(|h| h.empty()).count() <= UPLOAD_LIMIT {
            return;
        }
        if pool.heaps.iter().enumerate().any(|(i, h)| i != heap && h.as_ref().is_some_and(Heap::empty)) {
            pool.heaps[heap].take()
        } else {
            None
        }
    };
    // Dropped outside the lock: the host's release of the heap.
    release(kind, released);
}

fn release(kind: Kind, released: Option<Heap>) {
    if let Some(h) = released {
        crate::hostmem::heap_of_pieces_gone(kind.place(), h.size);
        COUNT[3].fetch_add(1, Ordering::Relaxed);
        drop(h);
    }
}

fn spare_idle(empty_since: Option<u64>, now: u64) -> bool {
    empty_since.is_some_and(|since| now.saturating_sub(since) >= SPARE_IDLE_MS)
}

fn should_trim_card_spares(urgent: bool, used: u64, target: u64, budget: u64) -> bool {
    urgent || used > budget || used >= target.saturating_sub(1536 << 20)
}

/// Releases cold, fully empty DEFAULT card heaps (`Card`, `CardTilesFixed`,
/// `CardRt`) once VRAM use approaches the target or exceeds the budget.
/// The pool lock covers the age check and removal, so a racing allocation
/// either gets the heap and clears its age or searches for another one.
pub(crate) fn trim_idle_card_spare() {
    // A texture waited for the driver's paging (`crate::cardmem`
    // `take_urgent_trim`): every empty card heap goes now, not after 1 s.
    // (taken only with figures: without them the request waits for a sweep
    // that has some)
    let Some(f) = crate::cardmem::figures() else { return };
    let urgent = crate::cardmem::take_urgent_trim();
    let over_budget = urgent || f.used > f.budget;
    if !should_trim_card_spares(urgent, f.used, f.target(), f.budget) {
        return;
    }
    let now = crate::host::now_ms();
    let mut released = Vec::new();
    {
        let mut pools = pools();
        for kind in CARD_KINDS {
            for slot in &mut pools[kind as usize].heaps {
                let idle = slot.as_ref().is_some_and(|h| {
                    h.empty()
                        && (urgent
                            || if over_budget {
                                h.empty_since.is_some_and(|since| now.saturating_sub(since) >= OVER_BUDGET_IDLE_MS)
                            } else {
                                spare_idle(h.empty_since, now)
                            })
                });
                if idle {
                    if let Some(h) = slot.take() {
                        released.push((kind, h));
                    }
                    // Reclaim up to 4 cold empty heaps per 1 s pass so spare
                    // empty heaps never swell to ~1 GB ahead of WDDM pressure.
                    if !urgent && released.len() >= 4 {
                        break;
                    }
                }
            }
            if !urgent && released.len() >= 4 {
                break;
            }
        }
    }
    for (kind, heap) in released {
        release(kind, Some(heap));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transient_memory_pressure_does_not_disable_a_pool_for_the_session() {
        let oom = Some(HRESULT(crate::object::E_OUTOFMEMORY));
        let cooling = Growth::Ready.failed(oom, 100);
        assert!(!cooling.allowed(1099));
        assert!(cooling.allowed(1100));
        let unsupported = cooling.failed(None, 1100);
        assert!(!unsupported.allowed(u64::MAX));
        assert_eq!(unsupported.failed(oom, 1200), Growth::Unsupported);
    }

    #[test]
    fn upload_bursts_hold_spares_only_while_useful() {
        assert!(!trim_upload(3, Some(20), UPLOAD_IDLE_MS + 19, false));
        assert!(trim_upload(3, Some(20), UPLOAD_IDLE_MS + 20, false));
        assert!(!trim_upload(2, Some(20), UPLOAD_IDLE_MS + 20, false));
        assert!(trim_upload(1, Some(20), 20, true));
    }

    #[test]
    fn trim_requires_a_continuously_empty_spare() {
        assert!(!spare_idle(None, 20_000));
        assert!(!spare_idle(Some(1_000), 999));
        assert!(!spare_idle(Some(1_000), 1_000 + SPARE_IDLE_MS - 1));
        assert!(spare_idle(Some(1_000), 1_000 + SPARE_IDLE_MS));
        assert!(!spare_idle(Some(6_001), 6_001));
    }

    #[test]
    fn card_spare_trim_covers_all_card_kinds_and_near_target_headroom() {
        assert_eq!(CARD_KINDS, [Kind::Card, Kind::CardTilesFixed, Kind::CardRt]);
        let budget = 16u64 << 30;
        let target = budget - (512 << 20);
        assert!(!should_trim_card_spares(false, target - (1537 << 20), target, budget));
        assert!(should_trim_card_spares(false, target - (1536 << 20), target, budget));
        assert!(should_trim_card_spares(false, budget + 1, target, budget));
        assert!(should_trim_card_spares(true, 0, target, budget));
    }

    #[test]
    fn fixed_chunks_have_small_card_heaps_of_their_own() {
        assert!(Kind::CardTilesFixed.on_card() && Kind::Card.on_card() && Kind::CardRt.on_card());
        assert!(!Kind::Upload.on_card() && !Kind::ReadBack.on_card() && !Kind::Shared.on_card());
        assert!(matches!(Kind::CardTilesFixed.place(), crate::hostmem::Place::Card));
        assert!(matches!(Kind::CardRt.place(), crate::hostmem::Place::Card));
        assert_eq!(Kind::CardRt as usize, KINDS - 1);
        assert_eq!(heap_size_of(Kind::CardTilesFixed), fixed_tile_heap_size());
        assert_eq!(heap_size_of(Kind::Card), heap_size());
        // (LarpCity PR #5691: HEAP on a large card, SMALL_CARD_HEAP under 10 GiB.)
        assert!(heap_size() == HEAP || heap_size() == SMALL_CARD_HEAP);
        // The fixed chunks (a structure's 64 KiB tile, the positions' pool's 1 MiB) fit,
        // several of the largest to a heap.
        assert!(FIXED_TILE_HEAP < HEAP && FIXED_TILE_HEAP.is_multiple_of(STEP));
        assert!(FIXED_TILE_HEAP >= 4 * (1 << 20));
        assert_eq!(fixed_kind(Kind::Card, crate::hostmem::Pool::RayTracing, 1 << 20), Kind::CardTilesFixed);
        assert_eq!(fixed_kind(Kind::Card, crate::hostmem::Pool::RayTracing, 64 << 10), Kind::CardTilesFixed);
        // Geometry's chunks keep the card's buffer heaps (they are not fixed upstream either),
        // and so does anything larger than a fixed heap.
        assert_eq!(fixed_kind(Kind::Card, crate::hostmem::Pool::Geometry, 4 << 20), Kind::Card);
        assert_eq!(fixed_kind(Kind::Card, crate::hostmem::Pool::RayTracing, fixed_tile_heap_size() + STEP), Kind::Card);
        assert_eq!(fixed_kind(Kind::Upload, crate::hostmem::Pool::RayTracing, 1 << 20), Kind::Upload);
    }

    #[test]
    fn small_cards_get_smaller_buffer_heaps_that_still_hold_the_largest_buffer() {
        // (LarpCity PR #5691.)
        assert_eq!(heap_size_for(6 << 30), SMALL_CARD_HEAP);
        assert_eq!(heap_size_for(12 << 30), HEAP);
        assert_eq!(heap_size_for(0), HEAP);
        assert!(SMALL_CARD_HEAP >= 2 * MOST);
        assert_eq!(SMALL_CARD_HEAP % STEP, 0);
    }

    #[test]
    fn card_tile_spare_room_checks_local_vram_only() {
        let headroom = CARD_TILE_SPARE_HEADROOM;
        let budget = 8 << 30;
        assert!(card_tile_spare_room(Some([budget, budget - headroom, 0, 0])));
        assert!(!card_tile_spare_room(Some([budget, budget - headroom + 1, 16 << 30, 0])));
        assert!(!card_tile_spare_room(Some([0, 0, 16 << 30, 0])));
        assert!(!card_tile_spare_room(None));
    }

    #[test]
    fn large_cards_get_larger_fixed_tile_heaps() {
        use super::{FIXED_TILE_HEAP, LARGE_FIXED_TILE_HEAP, STEP, fixed_tile_heap_for, parse_large_tile_heaps};
        assert!(parse_large_tile_heaps(None));
        assert!(parse_large_tile_heaps(Some("1")));
        assert!(parse_large_tile_heaps(Some("on")));
        assert!(!parse_large_tile_heaps(Some("0")));
        assert!(!parse_large_tile_heaps(Some("off")));
        assert!(!parse_large_tile_heaps(Some("false")));
        assert!(!parse_large_tile_heaps(Some("no")));
        assert!(!parse_large_tile_heaps(Some(" OFF ")));
        assert_eq!(fixed_tile_heap_for(0, true), FIXED_TILE_HEAP);
        assert_eq!(fixed_tile_heap_for(8 << 30, true), FIXED_TILE_HEAP);
        assert_eq!(fixed_tile_heap_for(10 << 30, true), LARGE_FIXED_TILE_HEAP);
        assert_eq!(fixed_tile_heap_for(16 << 30, true), LARGE_FIXED_TILE_HEAP);
        assert_eq!(fixed_tile_heap_for(16 << 30, false), FIXED_TILE_HEAP);
        assert_eq!(LARGE_FIXED_TILE_HEAP % STEP, 0);
    }

    #[test]
    fn card_tile_spare_wanted_checks_card_size_pressure_empty_and_budget() {
        use super::{CARD_TILE_SPARE_HEADROOM, LARGE_FIXED_TILE_HEAP, card_tile_spare_wanted};
        let budget = 16u64 << 30;
        let comfortable = Some([budget, 12u64 << 30, 0, 0]);
        assert!(card_tile_spare_wanted(16 << 30, 0, 0, false, comfortable, true));
        assert!(card_tile_spare_wanted(16 << 30, LARGE_FIXED_TILE_HEAP - 1, 0, false, comfortable, true));
        // Opt-out disables spare growth.
        assert!(!card_tile_spare_wanted(16 << 30, 0, 0, false, comfortable, false));
        // Already have a full block free or an empty heap.
        assert!(!card_tile_spare_wanted(16 << 30, LARGE_FIXED_TILE_HEAP, 0, false, comfortable, true));
        assert!(!card_tile_spare_wanted(16 << 30, 0, 1, false, comfortable, true));
        // Small or unknown card, or under pressure.
        assert!(!card_tile_spare_wanted(0, 0, 0, false, comfortable, true));
        assert!(!card_tile_spare_wanted(8 << 30, 0, 0, false, comfortable, true));
        assert!(!card_tile_spare_wanted(16 << 30, 0, 0, true, comfortable, true));
        // Unknown or tight local budget.
        assert!(!card_tile_spare_wanted(16 << 30, 0, 0, false, None, true));
        assert!(!card_tile_spare_wanted(16 << 30, 0, 0, false, Some([0, 0, 0, 0]), true));
        let tight = Some([budget, budget - CARD_TILE_SPARE_HEADROOM - LARGE_FIXED_TILE_HEAP + 1, 0, 0]);
        assert!(!card_tile_spare_wanted(16 << 30, 0, 0, false, tight, true));
        let exact = Some([budget, budget - CARD_TILE_SPARE_HEADROOM - LARGE_FIXED_TILE_HEAP, 0, 0]);
        assert!(card_tile_spare_wanted(16 << 30, 0, 0, false, exact, true));
    }
}

/// The piece a placed buffer lies in, given back when the host destroys the
/// buffer: private data of the buffer, a minimal COM object (its first
/// field the table of `IUnknown`'s three methods). Its bytes are counted in
/// `pool` (`crate::hostmem`) while it is taken.
#[repr(C)]
struct Piece {
    methods: &'static Methods,
    refs: AtomicU32,
    pool: crate::hostmem::Pool,
    kind: Kind,
    heap: usize,
    at: u64,
    len: u64,
}

#[repr(C)]
struct Methods {
    query: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
}

static METHODS: Methods = Methods { query: Piece::query, add_ref: Piece::add_ref, release: Piece::release };

/// The key of a [`Piece`] in a buffer's private data.
const KEY: GUID = GUID::from_u128(0x8f3a_2c51_6d0b_4e7a_9c14_5b2e_71d8_a6f3);

impl Piece {
    unsafe extern "system" fn query(this: *mut c_void, iid: *const GUID, out: *mut *mut c_void) -> HRESULT {
        if out.is_null() {
            return windows::Win32::Foundation::E_POINTER;
        }
        // SAFETY: the caller's pointers; `this` is a live `Piece`.
        unsafe {
            if !iid.is_null() && *iid == IUnknown::IID {
                Piece::add_ref(this);
                *out = this;
                return windows::Win32::Foundation::S_OK;
            }
            *out = std::ptr::null_mut();
        }
        windows::Win32::Foundation::E_NOINTERFACE
    }

    unsafe extern "system" fn add_ref(this: *mut c_void) -> u32 {
        // SAFETY: a live `Piece`.
        unsafe { &*this.cast::<Piece>() }.refs.fetch_add(1, Ordering::Relaxed) + 1
    }

    unsafe extern "system" fn release(this: *mut c_void) -> u32 {
        // SAFETY: a live `Piece`.
        let left = unsafe { &*this.cast::<Piece>() }.refs.fetch_sub(1, Ordering::AcqRel) - 1;
        if left == 0 {
            // SAFETY: the last reference: made by `Box::into_raw` in `buffer`.
            let piece = unsafe { Box::from_raw(this.cast::<Piece>()) };
            crate::hostmem::piece_back(piece.pool, piece.kind.place(), piece.len);
            give(piece.kind, piece.heap, piece.at, piece.len);
        }
        left
    }
}

/// A buffer of `size` bytes of `kind` for `pool`, placed in a heap of ours,
/// starting in `state` with `flags`; `None` where it is too large for one
/// or no heap can be made (the caller makes a committed one, as before).
/// Its bytes are not zeroed.
#[track_caller]
pub(crate) fn buffer(
    device: &ID3D12Device,
    kind: Kind,
    pool: crate::hostmem::Pool,
    size: u64,
    state: D3D12_RESOURCE_STATES,
    flags: D3D12_RESOURCE_FLAGS,
) -> Option<ID3D12Resource> {
    let kind = rt_buffer_kind(kind, pool);
    let len = size.max(1).next_multiple_of(STEP);
    if len > max_piece_for(kind) {
        return None;
    }
    let (heap, number, at) = take(device, kind, len)?;
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: size.max(1),
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: flags,
        ..Default::default()
    };
    let mut made: Option<ID3D12Resource> = None;
    // SAFETY: a heap of ours and a piece of it nothing else lies in.
    let placed = unsafe { device.CreatePlacedResource(&heap, at, &desc, state, None, &mut made) };
    let Some(buffer) = placed.as_ref().ok().and(made) else {
        give(kind, number, at, len);
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| {
            tracing::warn!(
                error = ?placed.err(),
                size,
                kind = kind as usize,
                "a buffer could not be placed in a heap of ours: committed instead (said once)"
            );
        });
        return None;
    };
    let piece = Box::into_raw(Box::new(Piece {
        methods: &METHODS,
        refs: AtomicU32::new(1),
        pool,
        kind,
        heap: number,
        at,
        len,
    }));
    // SAFETY: a COM object of ours, its first field its method table; the
    // `IUnknown` made here owns the reference it was made with.
    let unknown = unsafe { IUnknown::from_raw(piece.cast()) };
    // SAFETY: a plain call on a live buffer; the host takes a reference of
    // its own, and releases it when it destroys the buffer.
    if unsafe { buffer.SetPrivateDataInterface(&KEY, &unknown) }.is_err() {
        // The piece is given back when `unknown` goes, right here: keep it
        // out of the heap instead, so that nothing else is placed in it
        // while this buffer lives.
        std::mem::forget(unknown);
        COUNT[2].fetch_add(1, Ordering::Relaxed);
    }
    // Counted while taken; a lost piece stays counted, as it stays taken.
    crate::hostmem::piece(pool, kind.place(), len);
    COUNT[0].fetch_add(1, Ordering::Relaxed);
    Some(buffer)
}

/// A piece of a heap of ours with no buffer placed in it: memory that tiles of a reserved
/// resource are mapped to (`crate::sparse`). Counted in its pool (`crate::hostmem`) while it is
/// held, and given back when it is dropped: its holder drops it only once no tile is mapped to
/// it and no submission that may use it is running, so a piece is never another buffer's while
/// the card may reach it through a mapping.
/// A piece that was one buffer's is another's only in a later submission: D3D12 needs no
/// aliasing barrier there ("the synchronization definition of ExecuteCommandLists is equivalent
/// to an aliasing barrier", `CreatePlacedResource`), and a buffer needs no initialization.
pub(crate) struct Tiles {
    heap: ID3D12Heap,
    number: usize,
    at: u64,
    len: u64,
    kind: Kind,
    pool: crate::hostmem::Pool,
}

// SAFETY: D3D12 heaps are free-threaded.
unsafe impl Send for Tiles {}
// SAFETY: as above.
unsafe impl Sync for Tiles {}

impl Tiles {
    /// The heap it lies in.
    pub(crate) fn heap(&self) -> &ID3D12Heap {
        &self.heap
    }

    /// Its offset in the heap, in bytes (on 64 KiB, a tile's size).
    pub(crate) fn at(&self) -> u64 {
        self.at
    }
}

impl Drop for Tiles {
    fn drop(&mut self) {
        crate::hostmem::piece_back(self.pool, self.kind.place(), self.len);
        put_back(self.kind, self.number, self.at, self.len);
    }
}

/// A piece of `len` bytes (whole 64 KiB tiles, at most the largest piece a buffer is cut from)
/// of a heap of `kind` for `pool`, with no buffer in it; `None` where it is larger or no heap
/// has room and none can be made.
pub(crate) fn tiles(device: &ID3D12Device, kind: Kind, pool: crate::hostmem::Pool, len: u64) -> Option<Tiles> {
    if len == 0 || !len.is_multiple_of(STEP) || len > MOST {
        return None;
    }
    let kind = fixed_kind(kind, pool, len);
    let (heap, number, at) = take(device, kind, len)?;
    crate::hostmem::piece(pool, kind.place(), len);
    Some(Tiles { heap, number, at, len, kind, pool })
}

/// Like [`tiles`], taking `count` pieces of `len` bytes under as few pool locks
/// as possible. Each returned [`Tiles`] accounts for its own `hostmem` entry so
/// returning `None` on a later growth failure cleanly returns all earlier pieces.
pub(crate) fn tiles_many(
    device: &ID3D12Device,
    kind: Kind,
    pool: crate::hostmem::Pool,
    len: u64,
    count: usize,
) -> Option<Vec<Tiles>> {
    if len == 0 || !len.is_multiple_of(STEP) || len > MOST {
        return None;
    }
    if count == 0 {
        return Some(Vec::new());
    }
    if count == 1 {
        return tiles(device, kind, pool, len).map(|t| vec![t]);
    }
    let kind = fixed_kind(kind, pool, len);
    let mut out = Vec::with_capacity(count);
    while out.len() < count {
        let mut batch = Vec::new();
        let tile_ahead = {
            let mut pools = pools();
            let p = &mut pools[kind as usize];
            while out.len() + batch.len() < count {
                let fullest = p
                    .heaps
                    .iter()
                    .enumerate()
                    .filter_map(|(i, h)| {
                        let h = h.as_ref()?;
                        let (&at, &n) = h.free.iter().find(|&(_, &n)| n >= len)?;
                        Some((h.free_bytes, i, at, n))
                    })
                    .min_by_key(|&(free, ..)| free);
                let Some((_, i, at, n)) = fullest else { break };
                let Some(h) = p.heaps[i].as_mut() else { break };
                h.free.remove(&at);
                if n > len {
                    h.free.insert(at + len, n - len);
                }
                h.free_bytes -= len;
                h.empty_since = None;
                batch.push((h.heap.clone(), i, at));
            }
            kind == Kind::CardTilesFixed && !batch.is_empty() && needs_card_tile_spare(p, fixed_tile_heap_size())
        };
        if tile_ahead {
            request_card_tile_growth(device);
        }
        for (heap, number, at) in batch {
            crate::hostmem::piece(pool, kind.place(), len);
            out.push(Tiles { heap, number, at, len, kind, pool });
        }
        if out.len() < count {
            let (heap, number, at) = take(device, kind, len)?;
            crate::hostmem::piece(pool, kind.place(), len);
            out.push(Tiles { heap, number, at, len, kind, pool });
        }
    }
    Some(out)
}

/// The kind a chunk of `len` bytes for `pool` asked of `kind` is taken from: the card's
/// chunks of ray tracing (the structures' and positions' pool's, `crate::sparse`, which never
/// move) go to heaps of their own of [`FIXED_TILE_HEAP`] (LarpCity #5692, `15e0c686`); the
/// rest as asked.
fn fixed_kind(kind: Kind, pool: crate::hostmem::Pool, len: u64) -> Kind {
    match kind {
        Kind::Card if matches!(pool, crate::hostmem::Pool::RayTracing) && len <= fixed_tile_heap_size() => {
            Kind::CardTilesFixed
        }
        kind => kind,
    }
}

/// For the line of `crate::made`: buffers placed and given back since the
/// start, pieces lost, heaps held, heaps released since the start.
pub(crate) fn counts() -> [u64; 5] {
    let heaps = pools().iter().map(|p| p.heaps.iter().flatten().count() as u64).sum();
    [
        COUNT[0].load(Ordering::Relaxed),
        COUNT[1].load(Ordering::Relaxed),
        COUNT[2].load(Ordering::Relaxed),
        heaps,
        COUNT[3].load(Ordering::Relaxed),
    ]
}
