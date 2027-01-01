//! Host ray-tracing structures, the only ones the title's structures are made as.
//!
//! The title builds its structures through `XboxBvhBuilder.dll` ([`crate::bvh`] hooks the
//! calls). The DLL's prebuild, build, rehydrate and copy are not called: the prebuild is
//! answered with the host device's, and each other call is recorded on the host list of the
//! title's list as host D3D12 work in its place:
//!
//! - **prebuild** ([`prebuild`]): the host's sizes of the same inputs, translated as the build
//!   translates them ([`header`], [`describe`]: levels, counts, formats, flags, which buffers
//!   are present; no buffer is read, as D3D12's prebuild reads none). Every size the title has
//!   for a structure and its scratch comes from this call, so its arena, budget and caps count
//!   the host's bytes. Inputs the layer does not build by their description (procedural, a
//!   format or layout it does not take) are answered 0, the title's own word for no
//!   structure: it allocates and builds nothing for them;
//! - **build**: a bottom level from the call's geometry descriptions (vertex and index
//!   buffers from their host copies, each geometry's 3x4 transform as the title's bytes at the
//!   call ([`Job::transforms`]); the console's packed index format 53, as 16-bit indices, and
//!   its quantised vertex format 16 decoded by passes of ours first), a top level from its
//!   instance descriptions with every prebuilt bottom level's title address replaced by its
//!   host structure's (a pass of ours; an instance naming no host structure gets mask 0 and no
//!   structure, and is counted). An update needs the structure it updates; without one it is
//!   a full build, counted. Its scratch is the range of the title's scratch buffer the call
//!   names ([`title_scratch`]);
//! - **rehydrate**: a full build from the call's geometry descriptions (the build does not
//!   read the dehydrated bytes; diagnostics builds count their leaves' opaque bits), with
//!   scratch of the layer's own (the title gives a rehydrate none);
//! - **copy**: a clone of the source's host structure, or a compaction of it (below).
//!
//! **The title's structure memory is the layer's buffers.** Every block of it the title asks
//! for (`xmem_alloc_wc_256_or_break`: its arena's block, each top level's, the cube's and the
//! quad's) is a host buffer in the structures' state (reserved, below), and the title is
//! given its card address ([`block`]); the title's own allocator hands out ranges of the
//! arena's block as offsets from that address. So a structure the title allocates is named
//! by its card address: a build's or a copy's destination is used as it is, inside the block
//! it lies in, and an update is in place. A build or copy is refused, and counted, when the host's size is
//! larger than the range the title gave it (the arena's size entry for a range it handed out,
//! the block's size for a block) or when the address is in no such range ([`range_at`]). The
//! title's free (`xmem_free_bvh`, [`freed`]) of an arena range ends the layer's record of the
//! structure there and lets the arena have it back; of a block, releases the buffer once the
//! submissions in flight have run, and every record in it ends. The title's order (the fills
//! it waits before a free, its barriers) keeps a range from being written while a list that
//! reads what was there may run, as on the console.
//!
//! **Prebuilt structures** (a rehydrate's: the console builder's output inside a drawable's
//! streamed resource) are the one kind named by a title address, an address of streamed
//! memory. Each lies in a range on 256 bytes of a buffer of the layer's that several share
//! ([`Slab`], [`Lease`]); a rehydrate at a mapped address builds into the same range when it
//! is large enough, else into a new one. One ends when the streamed memory its address lies
//! in is taken back ([`released`]), as on the console, where it is bytes of that memory; its
//! range is free again once no top level built while it was alive can name it ([`Lease`]).
//! No buffer of the layer's that holds structures has a card range that meets streamed
//! memory's address range ([`structure_buffer`]), so a name is one kind or the other.
//!
//! The layer's record of a structure ([`Structure`], [`MAP`], by its name) says what it built
//! there: its level and flags (an update and a compaction need them), where the card writes
//! its compacted size, its copy of positions, and the buffer it lies in (held by the lists that
//! use it). Lifetime: a buffer is released only when the title frees it (a block) or its last
//! range goes (a slab), and no top level built from it and no list that used it (until that
//! list is reset) holds it. A top level holds the buffers its bottom levels lie in ([`Holds`]):
//! the arena's block and the slabs.
//!
//! Translated programs that query a structure view (`larp_shader::emit::sites`) are bound
//! the host top level of the view's address ([`structure`]), or an empty top level of ours
//! when none was built there.
//!
//! The title's compacted-size asks are answered from the host structure's own post-build
//! information (emitted into a layer buffer at the build, copied into the title's destination
//! on the same list, which the layer puts back into title memory after the submission), and a
//! compaction copy compacts the host structure to the size in that layer buffer. Without host
//! ray tracing ([`ready`]: no hooks, or a device below tier 1.1) the calls make nothing, the
//! prebuild is the console library's own and the title's memory functions run as they were
//! ([`crate::bvh`]).
//!
//! Each host bottom level also has a copy of its triangles' positions in one pool buffer
//! ([`Range`]), written by a pass of ours ([`TRIANGLES`]) from the inputs its build reads, and
//! each host top level an array of one dword an instance: the pool offset of the copy of the
//! bottom level the instance names, or [`NONE`]. A replacement shader that declares them
//! (`shader_replace`, `positions` in its `.views`) reads both through root UAVs
//! ([`SLOT_POOL`], [`SLOT_INSTANCES`]).
//!
//! **Memory where it is used.** The blocks of the title's structure memory and the positions'
//! pool are named by addresses that must not change, and are used in a small part of their
//! size: each is a reserved buffer whose memory is mapped chunk by chunk where it is used
//! (`crate::sparse`), made whole where that cannot be. What names bytes of one holds the span
//! of those bytes for as long as it does, so a chunk is not unmapped under it: a structure's
//! record ([`Structure`]), the top levels built over it ([`Holds`]), every list that builds into
//! it, copies from or into it, or binds a top level (the list's holds, until its reset), and a
//! view-heap slot that shows a top level ([`Shown`]); a range of the pool, which its holders
//! hold ([`Range`]). A list recorded before a fill's builds and run behind them traces
//! structures it holds no span of ([`structure`] binds the record of the build before): such a
//! list is of the frame of that fill, and the title gives a structure's memory back two fills
//! after its last request at the earliest,
//! so by then it has been submitted, and an unmapping goes behind everything
//! submitted. A chunk mapped again holds anything: every taker writes its bytes before anything
//! reads them (a build, a structure copy, the passes that write a copy of positions or an
//! instance array).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::ID3DBlob;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::{Interface, PCSTR, s};

use crate::askwhy::{Ask, Who};
use crate::host::{HostList, host, transition};
use crate::sparse::{Class, Span, Sparse};

mod opt;
mod ptlas;

/// The pool's size, `LARP_RT_POSITIONS_MB` (MiB, 1 to 4095: a pool offset is a dword),
/// default [`POOL_MB`]. The triangles alive are not known before a run counts them; the report
/// says the pool's most used.
fn pool_bytes() -> u64 {
    if off() {
        return 1 << 20;
    }
    let mb = std::env::var("LARP_RT_POSITIONS_MB")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|&mb| (1..4096).contains(&mb))
        .unwrap_or(POOL_MB);
    mb << 20
}

/// [`pool_bytes`] by default. Not measured: the triangles alive (a copy is 36 bytes a
/// triangle). Host structures were 144.1 MB in one run and 229.4 MB in another.
const POOL_MB: u64 = 512;

/// The pool's chunk where it is a reserved buffer ([`Sparse`]): its ranges are taken first fit
/// ([`Runs`]), so what is in use lies low, and a chunk of several tiles is mapped in one go.
const POOL_CHUNK: u64 = 1 << 20;

/// A chunk of a block of the title's structure memory where it is a reserved buffer: one tile
/// (where the title's allocators put a structure in a block was not read).
const BLOCK_CHUNK: u64 = 64 << 10;
/// Larger chunk on GPUs with >= [`LARGE_CARD_FOR_BLOCKS`] VRAM to cut
/// `UpdateTileMappings` churn inside structure blocks.
const LARGE_BLOCK_CHUNK: u64 = 256 << 10;
const LARGE_CARD_FOR_BLOCKS: u64 = 10 << 30;

fn parse_rt_large_blocks(raw: Option<&str>) -> bool {
    matches!(
        raw.map(|v| v.trim().to_ascii_lowercase()).as_deref(),
        Some("1" | "on" | "true" | "yes")
    )
}

/// Whether GPUs with >= 10 GiB VRAM use 256 KiB reserved structure block
/// chunks (`LARP_RT_LARGE_BLOCKS`, default off; `1`/`on`/`true`/`yes` opts in).
fn rt_large_blocks_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| parse_rt_large_blocks(std::env::var("LARP_RT_LARGE_BLOCKS").ok().as_deref()))
}

fn block_chunk_for(dedicated: u64) -> u64 {
    if dedicated >= LARGE_CARD_FOR_BLOCKS { LARGE_BLOCK_CHUNK } else { BLOCK_CHUNK }
}

/// The root UAV `u<SLOT_POOL> space1` of a replacement that declares positions: the pool
/// ([`Range`]), read only.
pub(crate) const SLOT_POOL: u8 = 254;
/// The root UAV `u<SLOT_INSTANCES + k> space1`: the instance array of the top level bound at
/// `t<SLOT_RTAS + k>` (in the pool, read only), beside the structure view `k`.
pub(crate) const SLOT_INSTANCES: u8 = larp_shader::emit::sites::SLOT_RTAS;

/// The structure view whose instance array root UAV `slot` is.
pub(crate) fn instances_view(slot: u8) -> Option<usize> {
    let k = slot.checked_sub(SLOT_INSTANCES)?;
    (k < larp_shader::emit::sites::RTAS_VIEWS).then_some(usize::from(k))
}

/// Whether root UAV `slot` is one of the positions' ([`SLOT_POOL`], [`SLOT_INSTANCES`]).
pub(crate) fn is_positions_slot(slot: u8) -> bool {
    slot == SLOT_POOL || instances_view(slot).is_some()
}

/// An instance array's dword for an instance whose bottom level has no copy.
const NONE: u32 = u32::MAX;

/// What the host side needs, made once: the device's ray-tracing interface, our passes,
/// the empty top level and the counters' buffer.
struct Ready {
    device: ID3D12Device5,
    decode: Pass,
    positions: Pass,
    /// The empty top level (built and run before anything could bind it),
    /// and its cached GPU virtual address.
    empty: ID3D12Resource,
    empty_gpu: u64,
    /// On a Radeon, what a top level holds where it would hold nothing.
    stand_in: Option<StandIn>,
    /// The sites' counters (`larp_shader::emit::sites::RT_COUNTS` dwords), then the
    /// instance misses: written by shaders, read here, plus its cached GPU address.
    counts: ID3D12Resource,
    counts_gpu: u64,
    #[cfg(feature = "diagnostics")]
    counts_data: usize,
    copies: Copies,
    ptlas_inert_blas: Option<(ID3D12Resource, u64)>,
}

impl Ready {
    fn ptlas_pass(&self) -> Option<(&Pass, u64)> {
        ptlas::select_pass(
            ptlas::enabled(),
            self.copies.instances_ptlas.as_ref(),
            self.ptlas_inert_blas.as_ref().map(|(_, gpu)| *gpu),
        )
    }
}

/// A bottom level of one triangle a tenth of a millimetre wide, and one instance of it far
/// below the world.
///
/// AMD's driver gives a top level without an active instance the address 0 (GPURT's
/// `PostHwBvhBuild`: "Overwrite the GPU VA to 0 to properly designate the TLAS as empty").
/// Its ray query ends at once there, but what a program reads of the hit afterwards is loaded
/// through that address, also where nothing was hit, and the device is removed. The programs
/// do read it (3592426e3e9142d8, Primary_GatherVBuffer_WithFar, its committed instance index),
/// so on a Radeon no top level of ours is built without an active instance: one of no
/// instances gets this one ([`host_inputs`]), and a first instance that would not be active
/// names this bottom level ([`INSTANCES`]).
struct StandIn {
    _level: ID3D12Resource,
    level: u64,
    _instance: ID3D12Resource,
    instance: u64,
}

/// The positions' pool and passes.
struct Copies {
    /// The pool, held for the process's life (the passes and binds use `gpu`): a reserved
    /// buffer mapped where its ranges lie ([`Range`]), or one made whole.
    _pool: ID3D12Resource,
    gpu: u64,
    /// Our pass that writes a bottom level's copy ([`TRIANGLES`]).
    triangles: Pass,
    /// Our pass that copies a range of the pool to another ([`COPY`]).
    copy: Pass,
    /// [`INSTANCES`], which also writes the instance array.
    instances: Pass,
    /// [`ptlas::INSTANCES_PTLAS`], compiled only when `LARP_PTLAS=1`.
    instances_ptlas: Option<Pass>,
}

// SAFETY: D3D12 objects are free-threaded; `counts_data` is a persistent mapping only read.
unsafe impl Send for Ready {}
// SAFETY: as above.
unsafe impl Sync for Ready {}

static READY: OnceLock<Option<Ready>> = OnceLock::new();

/// `LARP_RT=off` keeps the DXR bindings valid with an empty TLAS.
fn off() -> bool {
    static OFF: OnceLock<bool> = OnceLock::new();
    *OFF.get_or_init(|| {
        let value = std::env::var("LARP_RT").unwrap_or_default();
        match value.trim().to_ascii_lowercase().as_str() {
            "off" => {
                tracing::info!("host ray tracing: LARP_RT=off, rays trace against an empty TLAS");
                true
            }
            "" | "hardware" => false,
            value => {
                tracing::warn!(value, "host ray tracing: invalid LARP_RT, using hardware");
                false
            }
        }
    })
}

/// Minimum aligned size for the title's bookkeeping while BVH builds are off.
const OFF_SIZE: u64 = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BYTE_ALIGNMENT as u64;
static OFF_SLOTS: Mutex<BTreeSet<u64>> = Mutex::new(BTreeSet::new());

/// [`Ready`], made at the first ask (from a builder hook, the prebuild's or the structure
/// memory's detour: no lock of the layer is held there, and making it runs a list of ours);
/// `None` without the builder's hooks or below ray-tracing tier 1.1.
fn ready() -> Option<&'static Ready> {
    if !crate::bvh::hooked() {
        return None;
    }
    READY
        .get_or_init(|| {
            let r = make_ready();
            if r.is_none() {
                tracing::warn!(
                    "host ray tracing: off, the title's build, rehydrate and copy calls make no structures, and the \
                     dispatches of the programs translated with host queries are dropped"
                );
            }
            r
        })
        .as_ref()
}

/// Whether the dispatches that trace are held back now (dropped, as before [`Ready`]): for
/// `LARP_RT_HOLD_FRAMES` frames (60 on an AMD host, else 0) from the first one that traces,
/// and again from the first after [`HOLD_GAP`] frames with none (a loading screen).
///
/// port-gellhorn (gellhorn-050 387dc775, RESEARCH.md section 13): on an RX 7600 the device
/// hung (DXGI_ERROR_DEVICE_HUNG) at the first frames that traced on entering the world, with
/// every program tracing an empty top level or nothing built as well, so dropping dispatches
/// over unbuilt structures ([`drop_unbuilt`]) does not cover it: it is the first tracing
/// frames meeting the world's loading, not what is traced. Held back, 8 of 8 boots kept the
/// device, and the lighting was the same once they ran.
fn held() -> bool {
    static FRAMES: OnceLock<u64> = OnceLock::new();
    let frames = *FRAMES.get_or_init(|| {
        let asked = std::env::var("LARP_RT_HOLD_FRAMES").ok().and_then(|v| v.trim().parse().ok());
        let n = asked.unwrap_or(if larp_shader::emit::host_is_amd() { 60 } else { 0 });
        if n > 0 {
            tracing::info!(
                frames = n,
                "host ray tracing: the first frames that trace after a stretch without are held back \
                 (LARP_RT_HOLD_FRAMES)"
            );
        }
        n
    });
    if frames == 0 {
        return false;
    }
    static START: AtomicU64 = AtomicU64::new(0);
    static LAST: AtomicU64 = AtomicU64::new(u64::MAX);
    let now = crate::frame::current();
    let last = LAST.swap(now, Ordering::Relaxed);
    if last == u64::MAX || now > last.saturating_add(HOLD_GAP) {
        START.store(now, Ordering::Relaxed);
    }
    now < START.load(Ordering::Relaxed).saturating_add(frames)
}

/// Frames without a dispatch that traces after which [`held`] holds the next ones back again.
const HOLD_GAP: u64 = 30;

/// [`Ready`] if it is made, without making it.
fn made() -> Option<&'static Ready> {
    READY.get().and_then(Option::as_ref)
}

fn make_ready() -> Option<Ready> {
    let _zone = larp_tracy::zone!("ray tracing: set-up");
    let host = host()?;
    let mut options = D3D12_FEATURE_DATA_D3D12_OPTIONS5::default();
    // SAFETY: a plain query into a struct of its size.
    let asked = unsafe {
        host.device.CheckFeatureSupport(
            D3D12_FEATURE_D3D12_OPTIONS5,
            (&raw mut options).cast(),
            size_of_val(&options) as u32,
        )
    };
    let tier = if asked.is_ok() { options.RaytracingTier.0 } else { 0 };
    TIER.store(tier as u64, Ordering::Relaxed);
    tracing::info!(tier = format_args!("{}.{}", tier / 10, tier % 10), "host ray tracing: the device's ray-tracing tier");
    if tier < D3D12_RAYTRACING_TIER_1_1.0 {
        tracing::warn!("host ray tracing: needs tier 1.1 (inline ray queries, the tier-1.1 vertex formats)");
        return None;
    }
    let device = host.device.cast::<ID3D12Device5>().ok()?;
    let decode = pass(&host.device, "packed indices", DECODE, &DECODE_ROOT)?;
    let positions = pass(&host.device, "quantised positions", POSITIONS, &POSITIONS_ROOT)?;
    let size = pool_bytes();
    let Some(copies) = make_copies(&host.device, size) else {
        tracing::warn!(
            mb = size >> 20,
            "host ray tracing: the positions' pool or passes could not be made (its size: LARP_RT_POSITIONS_MB)"
        );
        return None;
    };
    if !off() {
        tracing::info!(mb = size >> 20, "host ray tracing: on, the triangles' positions are copied into a pool");
    }
    let dwords = COUNTS_DWORDS;
    let (counts, data) = host.shared_buffer(crate::hostmem::Pool::RayTracing, u64::from(dwords) * 4)?;
    crate::host::name(&counts, || "host ray tracing counts".into());
    // SAFETY: the mapping of a buffer of that many bytes.
    unsafe { std::ptr::write_bytes(data, 0, dwords as usize * 4) };
    let stand_in = if larp_shader::emit::host_is_amd() { make_stand_in(host, &device) } else { None };
    let empty = make_empty(host, &device, stand_in.as_ref())?;
    let ptlas_inert_blas = if ptlas::enabled() {
        let built = ptlas::build_inert_blas(host, &device);
        if built.is_none() {
            tracing::warn!("host ray tracing: PTLAS inert stand-in BLAS could not be built; persistent TLAS disabled");
        }
        built
    } else {
        None
    };
    // SAFETY: live buffers owned by `Ready` for the process lifetime.
    let empty_gpu = unsafe { empty.GetGPUVirtualAddress() };
    let counts_gpu = unsafe { counts.GetGPUVirtualAddress() };
    Some(Ready {
        device,
        decode,
        positions,
        empty,
        empty_gpu,
        stand_in,
        counts,
        counts_gpu,
        #[cfg(feature = "diagnostics")]
        counts_data: data as usize,
        copies,
        ptlas_inert_blas,
    })
}

/// The pool (in unordered access for good: it is written on some lists and read on others,
/// on both queues, and no list knows at its recording what state another left it in; a buffer
/// is promoted to it from the common state at its first use in a list) and its passes. The
/// pool is a reserved buffer ([`Sparse`], chunks of [`POOL_CHUNK`]): a run uses what its
/// triangles need of it, and its offsets stay where they are. Where one cannot be made it is
/// made whole.
fn make_copies(device: &ID3D12Device, size: u64) -> Option<Copies> {
    let triangles = pass(device, "triangle positions", TRIANGLES, &TRIANGLES_ROOT)?;
    let copy = pass(device, "copies of positions", COPY, &COPY_ROOT)?;
    let instances = pass(device, "instances with their copies", INSTANCES, &INSTANCES_ROOT)?;
    let instances_ptlas = if ptlas::enabled() {
        let compiled = pass(device, "PTLAS instances with inert stand-in", ptlas::INSTANCES_PTLAS, &INSTANCES_PTLAS_ROOT);
        if compiled.is_none() {
            tracing::warn!("host ray tracing: PTLAS instances pass failed to compile; persistent TLAS disabled");
        }
        compiled
    } else {
        None
    };
    const WHAT: &str = "ray tracing positions' pool";
    let sparse = if off() {
        None
    } else {
        Sparse::new(size, POOL_CHUNK, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, Class::Positions)
    };
    let pool = match &sparse {
        Some(s) => {
            crate::host::note_buffer(WHAT, s.resource(), size);
            s.resource().clone()
        }
        None => {
            crate::sparse::whole(Class::Positions);
            buffer(size, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, WHAT)?
        }
    };
    crate::host::name(&pool, || "host ray tracing: the positions' pool".into());
    // SAFETY: a live buffer.
    let gpu = unsafe { pool.GetGPUVirtualAddress() };
    *ranges() = Some(Pool::new(size, sparse));
    Some(Copies { _pool: pool, gpu, triangles, copy, instances, instances_ptlas })
}

/// The first dwords of the counts buffer: the sites' counters, the instance misses, then the
/// samples of the committed hits (`larp_shader::emit::sites::SAMPLES_AT`).
const COUNT_DWORDS: u32 = larp_shader::emit::sites::SAMPLES_AT + larp_shader::emit::sites::SAMPLES;

/// The counts buffer has [`POSITION_COUNTS`] dwords from here: what a
/// replacement that reads positions counts (`shaders/replace/README.md`, "Ray tracing"): per
/// block b (0 to 3) at 3b lanes at the block's position test, lanes with positions, normals of
/// length 0; at 12 lanes at the facing test, lanes passing it. The replacement writes them at
/// byte 4 x this (34000), which its sources state (`RT_COUNTS_AT`); the dwords between
/// [`COUNT_DWORDS`] and it are unused.
pub(crate) const POSITION_COUNTS_AT: u32 = 34000 / 4;
const POSITION_COUNTS: u32 = 16;
const _: () = assert!(COUNT_DWORDS <= POSITION_COUNTS_AT);

/// Dwords of the counts buffer.
const COUNTS_DWORDS: u32 = POSITION_COUNTS_AT + POSITION_COUNTS;

// ---- the pool ----

/// A range of the pool: a bottom level's copy of its triangles' positions, or a top level's
/// instance array. Its bytes go back to the pool when the last holder lets it go: the host
/// structure it belongs to, the top levels built while it was alive, and each list that wrote
/// or bound it (until that list is reset), as for a structure's buffer. Those are every list
/// that names its bytes (a pass that writes it, a copy from or into it, a bind of the top level
/// whose array it is or whose instances' copies it holds), so the range holds the span of its
/// bytes in a reserved pool ([`Span`]): they are mapped while it lives. A pass writes a copy or
/// an array before anything reads it, so a chunk mapped anew holds nothing that is read.
///
/// A copy: dword 0 the geometries G, dwords 1 to G the first triangle of each geometry, dword
/// G + 1 the triangles; from byte 4 (G + 2) 36 bytes a triangle, its three vertices' float3 in
/// the order of its indices, after the geometry's Transform3x4 (the bottom level's space). An
/// array: one dword an instance, in the top level's instance order: the pool offset of the
/// copy of the bottom level the instance names, or [`NONE`].
pub(crate) struct Range {
    at: u64,
    len: u64,
    /// A copy's triangles; 0 for an array.
    triangles: u64,
    array: bool,
    /// Its bytes' memory in a reserved pool ([`allocate`]); `None` in a whole one.
    span: Option<Span>,
}

impl Drop for Range {
    fn drop(&mut self) {
        if let Some(p) = ranges().as_mut() {
            p.give(self);
        }
    }
}

/// Free runs of a range of bytes, taken first fit: offset to length, none touching another. The
/// positions' pool ([`Pool`]) and each buffer of the prebuilt structures ([`Slab`]) are one.
struct Runs(BTreeMap<u64, u64>);

impl Runs {
    /// `len` bytes, all free.
    fn new(len: u64) -> Runs {
        Runs(BTreeMap::from([(0, len)]))
    }

    /// The first free run of `len` bytes.
    fn take(&mut self, len: u64) -> Option<u64> {
        let (&at, &free) = self.0.iter().find(|e| *e.1 >= len)?;
        self.0.remove(&at);
        if free > len {
            self.0.insert(at + len, free - len);
        }
        Some(at)
    }

    /// `len` bytes at `at` free again, joined with the free runs beside them.
    fn give(&mut self, at: u64, len: u64) {
        let (mut from, mut n) = (at, len);
        if let Some((&before, &l)) = self.0.range(..at).next_back()
            && before + l == at
        {
            self.0.remove(&before);
            from = before;
            n += l;
        }
        if let Some(l) = self.0.remove(&(at + len)) {
            n += l;
        }
        self.0.insert(from, n);
    }
}

/// The pool's ranges: free ones by offset, and what is in use (for the report).
#[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
struct Pool {
    size: u64,
    /// The pool's buffer where it is reserved.
    sparse: Option<Arc<Sparse>>,
    free: Runs,
    used: u64,
    most: u64,
    copies: u64,
    copy_bytes: u64,
    triangles: u64,
    arrays: u64,
    array_bytes: u64,
}

impl Pool {
    fn new(size: u64, sparse: Option<Arc<Sparse>>) -> Pool {
        Pool {
            size,
            sparse,
            free: Runs::new(size),
            used: 0,
            most: 0,
            copies: 0,
            copy_bytes: 0,
            triangles: 0,
            arrays: 0,
            array_bytes: 0,
        }
    }

    /// The first free range of `len` bytes (a multiple of 16).
    fn take(&mut self, len: u64, triangles: u64, array: bool) -> Option<Range> {
        let at = self.free.take(len)?;
        self.used += len;
        self.most = self.most.max(self.used);
        if array {
            self.arrays += 1;
            self.array_bytes += len;
        } else {
            self.copies += 1;
            self.copy_bytes += len;
            self.triangles += triangles;
        }
        Some(Range { at, len, triangles, array, span: None })
    }

    /// `r`'s bytes free again, joined with the free ranges beside them.
    fn give(&mut self, r: &Range) {
        self.free.give(r.at, r.len);
        self.used -= r.len;
        if r.array {
            self.arrays -= 1;
            self.array_bytes -= r.len;
        } else {
            self.copies -= 1;
            self.copy_bytes -= r.len;
            self.triangles -= r.triangles;
        }
    }
}

static POOL: Mutex<Option<Pool>> = Mutex::new(None);

/// The pool's ranges (taken inside [`map`]'s lock where both are held, never the reverse; the
/// reserved pool's lock, `crate::sparse`, is taken after this one, never before).
fn ranges() -> std::sync::MutexGuard<'static, Option<Pool>> {
    POOL.lock().unwrap_or_else(|e| e.into_inner())
}

/// A range of `len` bytes (on 16), or `None` when the pool has no room. In a reserved pool the
/// range takes the span of its bytes now (memory for its chunks that have none): where no heap
/// memory can be had it is refused as with no room.
fn allocate(len: u64, triangles: u64, array: bool) -> Option<Arc<Range>> {
    let len = len.max(16).next_multiple_of(16);
    let (taken, sparse) = {
        let mut p = ranges();
        let p = p.as_mut()?;
        (p.take(len, triangles, array), p.sparse.clone())
    };
    // (a range refused here drops, outside the pool's lock, and gives its bytes back)
    let r = taken.and_then(|mut r| {
        if let Some(s) = &sparse {
            r.span = Some(s.span(r.at, r.len)?);
        }
        Some(Arc::new(r))
    });
    if r.is_none() {
        POS[if array { X_ARRAYS_REFUSED } else { X_REFUSED }].fetch_add(1, Ordering::Relaxed);
    }
    r
}

/// The triangles of a geometry as the host builds it (D3D12's primitive indices run below it).
fn triangles_of(d: &D3D12_RAYTRACING_GEOMETRY_DESC) -> u32 {
    // SAFETY: triangle descriptions (`geometry` makes only those).
    let t = unsafe { d.Anonymous.Triangles };
    if t.VertexCount == 0 || t.VertexBuffer.StartAddress == 0 {
        0
    } else if t.IndexFormat == DXGI_FORMAT_UNKNOWN {
        t.VertexCount / 3
    } else {
        t.IndexCount / 3
    }
}

/// The bytes of a copy of `geometries`, with their triangles.
fn copy_len(geometries: &[D3D12_RAYTRACING_GEOMETRY_DESC]) -> (u64, u64) {
    let triangles: u64 = geometries.iter().map(|g| u64::from(triangles_of(g))).sum();
    (4 * (geometries.len() as u64 + 2) + 36 * triangles, triangles)
}

/// Positions' counts ([`POS`]): copies written (and of them in their own range again), their
/// triangles, copies refused (no room), copies of a copy, instance arrays written, arrays
/// refused (no room: the top level gets no host structure), and (diagnostics builds, counted
/// on the CPU from the instance descriptions the call read) instances whose bottom level has a
/// copy and instances whose bottom level has a host structure without one.
const X_WRITTEN: usize = 0;
const X_IN_PLACE: usize = 1;
const X_TRIANGLES: usize = 2;
const X_REFUSED: usize = 3;
const X_COPIED: usize = 4;
const X_ARRAYS: usize = 5;
const X_ARRAYS_REFUSED: usize = 6;
#[cfg(feature = "diagnostics")]
const X_WITH: usize = 7;
#[cfg(feature = "diagnostics")]
const X_WITHOUT: usize = 8;
/// Instance arrays made anew at another place for a top level that had one ([`instance_array`]).
const X_ARRAYS_MOVED: usize = 9;
static POS: [AtomicU64; 10] = [const { AtomicU64::new(0) }; 10];

/// The empty top level, built on a list of ours and run now; with `stand_in`, of that alone.
fn make_empty(
    host: &'static crate::host::Host,
    device: &ID3D12Device5,
    stand_in: Option<&StandIn>,
) -> Option<ID3D12Resource> {
    let inputs = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS {
        Type: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_TOP_LEVEL,
        DescsLayout: D3D12_ELEMENTS_LAYOUT_ARRAY,
        NumDescs: u32::from(stand_in.is_some()),
        Anonymous: D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS_0 {
            InstanceDescs: stand_in.map_or(0, |s| s.instance),
        },
        ..Default::default()
    };
    let structure = build_ours(host, device, &inputs)?;
    crate::host::name(&structure, || "host ray tracing: the empty top level".into());
    Some(structure)
}

/// [`StandIn`], built on a list of ours and run now.
fn make_stand_in(host: &'static crate::host::Host, device: &ID3D12Device5) -> Option<StandIn> {
    let filled = |bytes: &[u8]| -> Option<(ID3D12Resource, u64)> {
        let (buffer, data) = host.upload_buffer(crate::hostmem::Pool::RayTracing, 256)?;
        // SAFETY: a mapped buffer of 256 bytes, of which `bytes` takes at most 64; a live buffer.
        let gpu = unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), data, bytes.len());
            buffer.GetGPUVirtualAddress()
        };
        Some((buffer, gpu))
    };
    const WIDE: f32 = 1.0e-4;
    let corners = [0.0, 0.0, 0.0, WIDE, 0.0, 0.0, 0.0, WIDE, 0.0f32];
    let (_corners, corners_gpu) = filled(&corners.map(f32::to_le_bytes).concat())?;
    let geometry = D3D12_RAYTRACING_GEOMETRY_DESC {
        Type: D3D12_RAYTRACING_GEOMETRY_TYPE_TRIANGLES,
        Flags: D3D12_RAYTRACING_GEOMETRY_FLAG_OPAQUE,
        Anonymous: D3D12_RAYTRACING_GEOMETRY_DESC_0 {
            Triangles: D3D12_RAYTRACING_GEOMETRY_TRIANGLES_DESC {
                VertexFormat: DXGI_FORMAT_R32G32B32_FLOAT,
                VertexCount: 3,
                VertexBuffer: D3D12_GPU_VIRTUAL_ADDRESS_AND_STRIDE { StartAddress: corners_gpu, StrideInBytes: 12 },
                ..Default::default()
            },
        },
    };
    let inputs = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS {
        Type: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_BOTTOM_LEVEL,
        DescsLayout: D3D12_ELEMENTS_LAYOUT_ARRAY,
        NumDescs: 1,
        Anonymous: D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS_0 { pGeometryDescs: &raw const geometry },
        ..Default::default()
    };
    let structure = build_ours(host, device, &inputs)?;
    crate::host::name(&structure, || "host ray tracing: the stand-in bottom level".into());
    // SAFETY: a live buffer.
    let level = unsafe { structure.GetGPUVirtualAddress() };
    // A thousand times as wide, so that its box has an extent that far from the origin.
    const SCALE: f32 = 1000.0;
    const BELOW: f32 = -100_000.0;
    let rows = [SCALE, 0.0, 0.0, 0.0, 0.0, SCALE, 0.0, 0.0, 0.0, 0.0, SCALE, BELOW];
    let mut described = rows.map(f32::to_le_bytes).concat();
    // The instance ID 0 under the mask 0xFF; no hit group offset and no flags; the bottom level.
    described.extend([0xFF00_0000u32, 0].map(u32::to_le_bytes).concat());
    described.extend(level.to_le_bytes());
    let (instances, instance) = filled(&described)?;
    Some(StandIn { _level: structure, level, _instance: instances, instance })
}

/// A structure of our own of `inputs`, built on a list of ours and run now. What the inputs
/// name is held by the caller until then: [`Host::execute`](crate::host::Host::execute) keeps
/// only what the list does.
fn build_ours(
    host: &'static crate::host::Host,
    device: &ID3D12Device5,
    inputs: &D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS,
) -> Option<ID3D12Resource> {
    let mut info = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO::default();
    // SAFETY: inputs whose descriptions live through the call.
    unsafe { device.GetRaytracingAccelerationStructurePrebuildInfo(inputs, &mut info) };
    let structure = buffer(
        info.ResultDataMaxSizeInBytes,
        D3D12_RESOURCE_STATE_RAYTRACING_ACCELERATION_STRUCTURE,
        "ray tracing structure",
    )?;
    let scratch =
        buffer(info.ScratchDataSizeInBytes.max(256), D3D12_RESOURCE_STATE_UNORDERED_ACCESS, "ray tracing scratch")?;
    let list = host.new_list().ok()?;
    let l4 = list.list.cast::<ID3D12GraphicsCommandList4>().ok()?;
    // SAFETY: an open list of ours and live buffers.
    unsafe {
        let desc = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC {
            DestAccelerationStructureData: structure.GetGPUVirtualAddress(),
            Inputs: *inputs,
            SourceAccelerationStructureData: 0,
            ScratchAccelerationStructureData: scratch.GetGPUVirtualAddress(),
        };
        l4.BuildRaytracingAccelerationStructure(&desc, None);
    }
    list.note_gpu_work();
    list.keep(&scratch);
    list.close();
    host.execute(&[&list]);
    Some(structure)
}

/// A device-local buffer that shaders may write, starting in `state`; `what` it is for, as
/// `crate::host::note_buffer` logs it. Counted as ray tracing's (`crate::hostmem`): every
/// caller is.
#[track_caller]
fn buffer(size: u64, state: D3D12_RESOURCE_STATES, what: &'static str) -> Option<ID3D12Resource> {
    let host = host()?;
    // A piece of a heap of ours (`crate::heaps`): a build writes its
    // structure and uses its scratch as it likes, and the decoded inputs and
    // instance arrays are written before the build reads them.
    if let Some(made) = crate::heaps::buffer(
        &host.device,
        crate::heaps::Kind::Card,
        crate::hostmem::Pool::RayTracing,
        size.max(256).next_multiple_of(256),
        state,
        D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
    ) {
        crate::host::note_buffer(what, &made, size);
        return Some(made);
    }
    crate::made::at(what, size);
    let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: size.max(256).next_multiple_of(256),
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        ..Default::default()
    };
    let mut made: Option<ID3D12Resource> = None;
    let nz = crate::host::not_zeroed_heap_flag();
    // SAFETY: plain creation of a buffer.
    let mut r = unsafe {
        host.device
            .CreateCommittedResource(&heap, nz, &desc, state, None, &mut made)
    };
    if r.is_err() && nz != D3D12_HEAP_FLAG_NONE {
        made = None;
        r = unsafe {
            host.device
                .CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut made)
        };
    }
    match r {
        Ok(()) => made.inspect(|b| {
            crate::hostmem::committed(crate::hostmem::Pool::RayTracing, &heap, b);
            crate::host::note_buffer(what, b, size);
        }),
        Err(e) => {
            C[C_NO_MEMORY].fetch_add(1, Ordering::Relaxed);
            tracing::warn!(error = %e, size, "host ray tracing: no buffer");
            None
        }
    }
}

// ---- counts ----

static TIER: AtomicU64 = AtomicU64::new(0);

const C_BUILDS: usize = 0;
const C_UPDATES: usize = 1;
const C_REHYDRATES: usize = 2;
const C_COPIES: usize = 3;
const C_UPDATE_WITHOUT: usize = 4;
const C_TOPS: usize = 5;
const C_FREED: usize = 6;
const C_FREED_OTHER: usize = 7;
const C_COPY_WITHOUT: usize = 8;
const C_NO_MEMORY: usize = 9;
const C_NO_LIST: usize = 10;
const C_IN_PLACE: usize = 11;
const C_DECODED: usize = 12;
/// Geometries of vertex format 16 decoded, and their vertices.
const C_POSITIONS: usize = 13;
const C_POSITION_VERTICES: usize = 14;
/// The title's build, rehydrate and copy calls.
const C_CALL_BUILDS: usize = 15;
const C_CALL_REHYDRATES: usize = 16;
const C_CALL_COPIES: usize = 17;
/// Copies in the compacting mode made as host compactions, and their bytes before
/// and after; such copies made as clones because the source was built without
/// ALLOW_COMPACTION, or because its compacted size was not read back yet; copies of a mode
/// other than clone and compact (made as clones).
const C_COMPACTED: usize = 18;
const C_COMPACTED_FROM: usize = 19;
const C_COMPACTED_TO: usize = 20;
const C_COMPACT_UNFLAGGED: usize = 21;
const C_COMPACT_UNREAD: usize = 22;
const C_COPY_OTHER_MODE: usize = 23;
/// The title's post-build asks for a compacted size, the ones given (copied into
/// its destination), the ones of a structure built without ALLOW_COMPACTION, the ones whose
/// destination has no copy the title reads back (none, the GPU's own memory, a buffer
/// object's upload); asks of another info type.
const C_POST_ASKED: usize = 24;
const C_POST_GIVEN: usize = 25;
const C_POST_UNFLAGGED: usize = 26;
const C_POST_NO_COPY: usize = 27;
const C_POST_OTHER_TYPE: usize = 28;
/// Compacted-size asks of a structure built with ALLOW_COMPACTION whose call's
/// post-build buffer could not be made.
const C_POST_NO_BUFFER: usize = 29;
/// Geometry transforms put in lists' upload memory at the title's call ([`place_transforms`]).
const C_TRANSFORMS: usize = 30;
/// The title's prebuilds answered with the host's sizes, of a bottom level and of a top level;
/// answered by the console library (no host ray tracing); given a stream description.
const C_PREBUILD_BOTTOM: usize = 31;
const C_PREBUILD_TOP: usize = 32;
const C_PREBUILD_CONSOLE: usize = 33;
const C_PREBUILD_STREAM: usize = 34;
/// Structures ended with the streamed memory their title address lies in ([`released`]), and
/// of them those that lay in no [`Slab`] (made by no rehydrate: none is expected there);
/// rehydrates at an address where a structure stands ([`rehydrated`]); instances of a top-level
/// build naming a structure ended with its memory (diagnostics builds, [`count_instances`]);
/// [`Slab`]s made and released.
const C_ENDED_WITH_MEMORY: usize = 35;
const C_ENDED_UNLEASED: usize = 36;
const C_REHYDRATE_OVER: usize = 37;
#[cfg(feature = "diagnostics")]
const C_NAMED_ENDED: usize = 38;
const C_SLABS_MADE: usize = 39;
const C_SLABS_RELEASED: usize = 40;
/// The title's structure memory ([`block`], [`freed`]): blocks made as host buffers,
/// released at the title's free, made by the title's own function (no buffer could be made);
/// builds and copies refused because the host's size is larger than the range the title gave
/// them, and because their address is in no range the title handed out of a block of ours;
/// frees of an address that is neither a range the arena handed out nor a block; buffers kept
/// aside for meeting streamed memory's range.
const C_BLOCKS_MADE: usize = 41;
const C_BLOCKS_RELEASED: usize = 42;
const C_BLOCKS_TITLE: usize = 43;
const C_LARGER: usize = 44;
const C_UNPLACED: usize = 45;
const C_FREED_NEITHER: usize = 46;
const C_ASIDE: usize = 47;
/// Builds refused for their scratch ([`title_scratch`]): the description names none, the
/// address is in no memory the card owns, the range is smaller than the host's need, the host
/// address is not on 256 bytes.
const C_SCRATCH_NONE: usize = 48;
const C_SCRATCH_NOT_OWNED: usize = 49;
const C_SCRATCH_SHORT: usize = 50;
const C_SCRATCH_UNALIGNED: usize = 51;
/// Updates of a structure whose update before left another compacted size than its full
/// build's ([`Structure::resized`]).
const C_UPDATE_RESIZED: usize = 52;
/// Refusals of a build by [`Refusal`], from here; then prebuilds answered 0, by [`Refusal`],
/// from [`C_PREBUILD_ZERO`].
const C_REFUSED: usize = 53;
/// Structure buffers made before streamed memory's range was reserved that meet it
/// ([`window_opened`]; a total, not a count since the last report).
static MET_AT_OPEN: AtomicU64 = AtomicU64::new(0);
const C_PREBUILD_ZERO: usize = C_REFUSED + Refusal::ALL.len();
static C: [AtomicU64; C_PREBUILD_ZERO + Refusal::ALL.len()] = [const { AtomicU64::new(0) }; C_PREBUILD_ZERO + Refusal::ALL.len()];

/// Per program of the site table (`larp_shader::emit::sites::program`): its structure
/// views bound to a host top level, to the empty one, its dispatches dropped before the host
/// side was ready, and its dispatches bound with its walks.
const P_BOUND_HOST: usize = 0;
const P_BOUND_EMPTY: usize = 1;
const P_DROPPED: usize = 2;
const P_WALKS_BOUND: usize = 3;
static P: [[AtomicU64; 4]; larp_shader::emit::sites::PROGRAMS] =
    [const { [const { AtomicU64::new(0) }; 4] }; larp_shader::emit::sites::PROGRAMS];

/// The same counts (the first three) for each program outside the table whose structure
/// views its replacement declares (`shader_replace`, `<hash>.<stage>.views`), by hash, since
/// the last report.
#[cfg(feature = "diagnostics")]
static DECLARED: Mutex<Vec<(String, [u64; 3])>> = Mutex::new(Vec::new());

/// Counts `what` for the program with this hash (as logs name it): in [`P`] if it is in the
/// table, else (diagnostics builds) in [`DECLARED`]: a structure slot outside the table is
/// one a replacement declares.
fn count(hash: &str, what: usize) {
    if let Some(k) = u64::from_str_radix(hash, 16).ok().and_then(larp_shader::emit::sites::program) {
        P[k][what].fetch_add(1, Ordering::Relaxed);
        return;
    }
    #[cfg(feature = "diagnostics")]
    if what < 3 {
        let mut d = DECLARED.lock().unwrap_or_else(|e| e.into_inner());
        match d.iter_mut().find(|e| e.0 == hash) {
            Some(e) => e.1[what] += 1,
            None => {
                let mut n = [0; 3];
                n[what] = 1;
                d.push((hash.to_owned(), n));
            }
        }
    }
}
/// Bytes of the layer's own scratch (a rehydrate call's builds) of one call, the most.
static SCRATCH_MOST: AtomicU64 = AtomicU64::new(0);
/// Maximum packed layer scratch buffer allocated for a coalesced BLAS wave.
const MAX_LAYER_SCRATCH: u64 = 32 << 20;

static C_COALESCE_BATCHES: AtomicU64 = AtomicU64::new(0);
static C_COALESCE_RECORDS: AtomicU64 = AtomicU64::new(0);
static C_COALESCE_MAX: AtomicU64 = AtomicU64::new(0);
static C_COALESCE_CHUNKS: AtomicU64 = AtomicU64::new(0);
static C_COALESCE_SPLIT_GAP: AtomicU64 = AtomicU64::new(0);
static C_COALESCE_GAP_OP_LAST: AtomicU64 = AtomicU64::new(0);
static C_COALESCE_BRIDGED_BARRIERS: AtomicU64 = AtomicU64::new(0);

pub(crate) fn note_no_list() {
    C[C_NO_LIST].fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn note_rt_gap_op(op: u64) {
    C_COALESCE_SPLIT_GAP.fetch_add(1, Ordering::Relaxed);
    C_COALESCE_GAP_OP_LAST.store(op, Ordering::Relaxed);
}

pub(crate) fn note_rt_bridged_barriers(n: u64) {
    C_COALESCE_BRIDGED_BARRIERS.fetch_add(n, Ordering::Relaxed);
}

pub(crate) fn coalesce_line() {
    if !crate::cardzones::times() {
        return;
    }
    let batches = C_COALESCE_BATCHES.swap(0, Ordering::Relaxed);
    let records = C_COALESCE_RECORDS.swap(0, Ordering::Relaxed);
    let max_batch = C_COALESCE_MAX.swap(0, Ordering::Relaxed);
    let chunks = C_COALESCE_CHUNKS.swap(0, Ordering::Relaxed);
    let gap_splits = C_COALESCE_SPLIT_GAP.swap(0, Ordering::Relaxed);
    let last_gap_op = C_COALESCE_GAP_OP_LAST.load(Ordering::Relaxed);
    let bridged_barriers = C_COALESCE_BRIDGED_BARRIERS.swap(0, Ordering::Relaxed);
    if batches > 0 || gap_splits > 0 || bridged_barriers > 0 {
        tracing::info!(
            "rt coalesce: batches={batches} records={records} max_batch={max_batch} chunks={chunks} gap_splits={gap_splits} last_gap_op={last_gap_op} bridged_barriers={bridged_barriers}"
        );
    }
}

/// Why a structure gets no host structure. Those [`header`] and [`describe`] find (a format, a
/// stride, procedural, the layout, a description that cannot be read) are of the description
/// alone, and the prebuild answers 0 for them; the others only a build's buffers show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Refusal {
    VertexFormat,
    IndexFormat,
    /// A stride that is not a multiple of the vertex format's component (the description), or
    /// a buffer's host address that is not on its element's size (the build).
    Alignment,
    /// A vertex, index or instance buffer with no host copy.
    NoCopy,
    Procedural,
    /// Descriptions through an array of pointers.
    Layout,
    /// A description that cannot be read.
    Unreadable,
    /// Vertex format 16 whose header (the 32 bytes before the vertex buffer) is not readable
    /// title memory.
    Header,
}

impl Refusal {
    const ALL: [Refusal; 8] = [
        Refusal::VertexFormat,
        Refusal::IndexFormat,
        Refusal::Alignment,
        Refusal::NoCopy,
        Refusal::Procedural,
        Refusal::Layout,
        Refusal::Unreadable,
        Refusal::Header,
    ];

    #[cfg(feature = "diagnostics")]
    fn name(self) -> &'static str {
        match self {
            Refusal::VertexFormat => "vertex format",
            Refusal::IndexFormat => "index format",
            Refusal::Alignment => "alignment",
            Refusal::NoCopy => "no host copy",
            Refusal::Procedural => "procedural",
            Refusal::Layout => "array of pointers",
            Refusal::Unreadable => "unreadable",
            Refusal::Header => "format 16 header",
        }
    }

    fn index(self) -> usize {
        Refusal::ALL.iter().position(|r| *r == self).unwrap_or(0)
    }

    /// A build refused.
    fn count(self) {
        C[C_REFUSED + self.index()].fetch_add(1, Ordering::Relaxed);
    }

    /// A prebuild answered 0.
    fn zero(self) {
        C[C_PREBUILD_ZERO + self.index()].fetch_add(1, Ordering::Relaxed);
    }
}

// ---- the map ----

/// The layer's record of a host structure, by its name in [`MAP`].
struct Structure {
    /// The buffer it lies in: the [`Block`] of the title's structure memory its name lies in, or
    /// its [`Slab`]'s ([`lease`](Structure::lease)).
    resource: ID3D12Resource,
    /// Its card address: its name for one the title allocates, its range's for a prebuilt one.
    gpu: u64,
    /// The host's size of it.
    size: u64,
    /// Its range of a [`Slab`]: a prebuilt structure's (made by a rehydrate). `None`: one the
    /// title allocates.
    lease: Option<Arc<Lease>>,
    /// One the title allocates in a reserved [`Block`]: the span of its bytes ([`placed`]), held
    /// by the record, the top levels built over it ([`Holds`]) and every list and heap slot that
    /// names it. `None` in a slab or a block made whole.
    span: Option<Arc<Span>>,
    top: bool,
    /// Built with `ALLOW_UPDATE`.
    updatable: bool,
    /// Host build flags (without `PERFORM_UPDATE`) used when this structure was built,
    /// checked before permitting an in-place `PERFORM_UPDATE` (larp #5464).
    build_flags: u32,
    /// Stable signature of the geometry/instance layout used when this structure was built,
    /// checked before permitting an in-place `PERFORM_UPDATE` (larp #5464).
    geom_sig: u64,
    /// A top level: the bottom levels alive when it was built (what its instances may name).
    holds: Option<Arc<Holds>>,
    /// A bottom level's copy of its positions, a top level's instance
    /// array (none for a bottom level whose copy was refused, or with no triangles).
    range: Option<Arc<Range>>,
    /// A top level: the copies of the bottom levels alive when it was built.
    ranges: Option<Arc<Vec<Arc<Range>>>>,
    /// Built with `ALLOW_COMPACTION` (a clone keeps the flag; a compacted structure is not
    /// compacted again).
    compactable: bool,
    /// An asynchronous prebuilt BLAS compaction copy (`compact_prebuilt`) is
    /// currently reading this structure's slab lease; forbids in-place reuse
    /// until the copy completes or is cancelled.
    compacting: bool,
    /// Where the card writes the compacted size of the full build it stands on (a [`PostBuild`]
    /// and its qword), kept through its updates: the size the title is given (only a full build
    /// asks) and sizes a compaction copy's destination from.
    compacted: Option<(Arc<PostBuild>, u32)>,
    /// An updated structure: where the card writes its newest update's compacted size.
    updated: Option<(Arc<PostBuild>, u32)>,
    /// The host list that recorded this version, and whether it has been submitted since:
    /// until then a trace on another list does not see it ([`structure`]).
    recorded: Recorded,
    /// True when a deferred BLAS build or copy keeps the same `(gpu, resource, range, span)`
    /// as the previously visible version, so `live()` keeps emitting it without waiting for `bind`.
    in_place_ready: bool,
    /// Previous visible BLAS retained across an `UNRECORDED` replacement window until `bind` runs.
    prev_live: Option<Arc<Mutex<Option<LiveBottom>>>>,
    /// Monotonic id of this structure version, used to avoid removing a newer replacement.
    build_gen: u64,
    /// A top level: the earlier versions a trace on another list may still bind, oldest
    /// first, from the newest one submitted when this one was recorded ([`earlier_of`]).
    earlier: Vec<Earlier>,
}

/// Which host list recorded a version of a structure, and whether that list has been
/// submitted since. A version recorded on another list that is not submitted yet may run
/// after a trace recorded now, or never: its memory is not built yet, or never will be (a slab
/// range of a copy, the first build of a top level), and a trace over it reads garbage
/// (upstream vodka #3295). Only earlier commands of the same list, and lists submitted
/// before, are ordered before the trace.
const UNRECORDED: u64 = u64::MAX;

#[derive(Clone)]
struct Recorded {
    list: Arc<std::sync::atomic::AtomicU64>,
    submitted: Arc<std::sync::atomic::AtomicBool>,
}

impl Recorded {
    /// A version recorded on `l` now: submitted when `l` is (its submission-time steps).
    fn on(l: &HostList) -> Recorded {
        let submitted = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mark = submitted.clone();
        l.defer_host(move || mark.store(true, Ordering::Release));
        Recorded { list: Arc::new(std::sync::atomic::AtomicU64::new(l.id())), submitted }
    }

    /// A version prepared on the title thread before its commands are emitted on a host list.
    /// Until [`Self::bind`] runs on the recording list, no list may see it.
    fn pending() -> Recorded {
        Recorded {
            list: Arc::new(std::sync::atomic::AtomicU64::new(UNRECORDED)),
            submitted: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }
    }

    /// Binds this version to `l` once its commands are actually recorded on `l`, and marks it
    /// submitted when `l` is submitted. Returns `true` if this call transitioned it from
    /// `UNRECORDED`.
    fn bind(&self, l: &HostList) -> bool {
        if self
            .list
            .compare_exchange(UNRECORDED, l.id(), Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            let mark = self.submitted.clone();
            l.defer_host(move || mark.store(true, Ordering::Release));
            true
        } else {
            false
        }
    }

    fn is_recorded(&self) -> bool {
        self.list.load(Ordering::Acquire) != UNRECORDED
    }

    fn submitted(&self) -> bool {
        self.submitted.load(Ordering::Acquire)
    }

    /// A refit reads the previous build in place. A foreign recording may
    /// be submitted later, or discarded. Without a list, require a full build.
    fn ptlas_source_visible(&self, list: Option<u64>) -> bool {
        list.is_some_and(|id| self.visible_to(id))
    }

    /// Whether a command recorded on `list` now may see the version.
    fn visible_to(&self, list: u64) -> bool {
        let recorded = self.list.load(Ordering::Acquire);
        (recorded != UNRECORDED && recorded == list) || self.submitted()
    }
}

/// What a trace binds of an earlier version of a top level, held as the version held it.
#[derive(Clone)]
struct Earlier {
    recorded: Recorded,
    resource: ID3D12Resource,
    gpu: u64,
    lease: Option<Arc<Lease>>,
    span: Option<Arc<Span>>,
    holds: Option<Arc<Holds>>,
    range: Option<Arc<Range>>,
    ranges: Option<Arc<Vec<Arc<Range>>>>,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Earlier {}

/// The earlier versions a new version of the top level `old` was put over keeps: `old`'s,
/// and `old` itself, from the newest one submitted (no list needs an older one: a submitted
/// version is visible to every list); none over a bottom level.
fn earlier_of(old: Option<&Structure>) -> Vec<Earlier> {
    let Some(old) = old.filter(|s| s.top) else { return Vec::new() };
    let mut earlier = old.earlier.clone();
    earlier.push(Earlier {
        recorded: old.recorded.clone(),
        resource: old.resource.clone(),
        gpu: old.gpu,
        lease: old.lease.clone(),
        span: old.span.clone(),
        holds: old.holds.clone(),
        range: old.range.clone(),
        ranges: old.ranges.clone(),
    });
    from_newest_submitted(&mut earlier, |e| e.recorded.submitted());
    earlier
}

/// Drops what lies before the newest entry of `versions` (oldest first) that is submitted.
fn from_newest_submitted<T>(versions: &mut Vec<T>, submitted: impl Fn(&T) -> bool) {
    if let Some(newest) = versions.iter().rposition(submitted) {
        versions.drain(..newest);
    }
}

/// The version a command recorded on `list` now may see: `Some(None)` the current one,
/// `Some(Some(i))` `earlier[i]` (oldest first: the newest that it may), `None` none yet.
fn visible_version<T>(
    list: u64,
    current: &Recorded,
    earlier: &[T],
    recorded: impl Fn(&T) -> &Recorded,
) -> Option<Option<usize>> {
    if current.visible_to(list) {
        return Some(None);
    }
    earlier.iter().rposition(|e| recorded(e).visible_to(list)).map(Some)
}

impl Structure {
    /// The qword of `slot` as the card wrote it; 0 until then (volatile: written behind the
    /// CPU's back).
    fn qword(slot: &(Arc<PostBuild>, u32)) -> u64 {
        // SAFETY: the mapping of a buffer of at least `slot + 1` qwords, alive while `post` is;
        // the card writes it whole.
        unsafe { std::ptr::read_volatile(slot.0.data.cast::<u64>().add(slot.1 as usize)) }
    }

    /// The size a compaction copy recorded now compacts it to, if the card has written it: not
    /// 0 and no more than the structure. The copy reads the structure as its newest update left
    /// it: that update's compacted size once the card has run the update, else its full
    /// build's. The title compacts two fills after the build and updates the structure every
    /// fill in between, so the copy is recorded before the card has run the last update; the
    /// build's size is written whenever the title has read it (its readback is that qword, put
    /// into title memory after the list that wrote it has run, [`size_copied`]). D3D12 keeps an
    /// update's bytes ("the memory requirement for the output acceleration structure is the
    /// same as in the input") and does not say an update keeps the compacted size; the title
    /// takes it to, sizing the copy's destination from the build's. An update's size, written,
    /// that is larger than that range refuses the copy, counted ([`placed`]); one the card
    /// writes after the copy's recording is not seen here, and the card's copy takes that size:
    /// whether updates change it at all is counted ([`Structure::resized`]).
    fn compacted_size(&self) -> Option<u64> {
        let n = [&self.updated, &self.compacted].into_iter().flatten().map(Self::qword).find(|&n| n != 0)?;
        (n <= self.size).then_some(n)
    }

    /// Its newest update's compacted size, written, is not its full build's.
    fn resized(&self) -> bool {
        let written = |slot: &Option<(Arc<PostBuild>, u32)>| slot.as_ref().map(Self::qword).filter(|&n| n != 0);
        matches!((written(&self.updated), written(&self.compacted)), (Some(update), Some(build)) if update != build)
    }
}

/// A layer buffer the host builds of one call write their compacted sizes into
/// (D3D12 post-build information), a qword a structure built with `ALLOW_COMPACTION`: mapped,
/// zero until the card has written it. Held by the structures whose sizes it has (read at a
/// compaction copy) and by the list that writes it.
struct PostBuild {
    resource: ID3D12Resource,
    data: *mut u8,
}

// SAFETY: D3D12 objects are free-threaded; `data` is a persistent mapping only read.
unsafe impl Send for PostBuild {}
// SAFETY: as above.
unsafe impl Sync for PostBuild {}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Structure {}

/// The host structures by name, in address order: a card address in a [`Block`] for one the
/// title allocates, a title address of streamed memory for a prebuilt one (the two never meet:
/// [`structure_buffer`]). A range of streamed memory taken back finds the prebuilt structures
/// named in it ([`released`]); a block released, the structures in it ([`freed`]).
static MAP: std::sync::RwLock<Option<BTreeMap<u64, Structure>>> = std::sync::RwLock::new(None);

/// The last answer of each post-build slot of the title's staging buffer (its
/// address): the layer buffer holding the compacted size and where in its mapping. The title
/// numbers the slots from 0 in every build call, so at most its per-call limit of them exist.
static SLOTS: Mutex<BTreeMap<u64, (Arc<PostBuild>, usize)>> = Mutex::new(BTreeMap::new());

/// The title copies `len` bytes from `from` to `to` on `l` (its `CopyBufferRegion`). True if
/// `from` is a post-build slot the host answered ([`give_sizes`]): the title's copy of a
/// compacted size into the entry's readback buffer, which its CPU reads through `Map`
/// (`tex_readback_first_qword_q`). The host's size is stored at `to` when this list has run, in
/// place of the copy (the slot's bytes in title memory are not the answer when the copy is
/// recorded).
pub(crate) fn size_copied(l: &HostList, to: usize, from: usize, len: u64) -> bool {
    if len != 8 {
        return false;
    }
    if off() && OFF_SLOTS.lock().unwrap_or_else(|e| e.into_inner()).contains(&(from as u64)) {
        l.defer_write(to as *mut u8, crate::queue::Written::Value(OFF_SIZE), 8);
        C[C_POST_GIVEN].fetch_add(1, Ordering::Relaxed);
        return true;
    }
    let Some((post, at)) = SLOTS.lock().unwrap_or_else(|e| e.into_inner()).get(&(from as u64)).cloned() else {
        return false;
    };
    l.defer_write(to as *mut u8, crate::queue::Written::Mapped(at), 8);
    l.hold(Box::new(post));
    C[C_POST_GIVEN].fetch_add(1, Ordering::Relaxed);
    true
}

fn map() -> std::sync::RwLockWriteGuard<'static, Option<BTreeMap<u64, Structure>>> {
    MAP.write().unwrap_or_else(|e| e.into_inner())
}

#[inline]
fn map_read() -> std::sync::RwLockReadGuard<'static, Option<BTreeMap<u64, Structure>>> {
    MAP.read().unwrap_or_else(|e| e.into_inner())
}

/// Changes of what a top level's instance pass reads of the bottom levels in [`MAP`] (their
/// name, card address, buffer and copy), counted under the map's lock: [`live`] makes its
/// table again only after one.
static BOTTOMS: AtomicU64 = AtomicU64::new(1);

/// What the instance pass reads of a bottom level, with the chunks of its span (what a top
/// level built over it holds of its memory); `None` for a top level.
type BottomKey = (u64, usize, usize, Option<(u64, u32, u32)>);

#[derive(Clone)]
struct LiveBottom {
    gpu: u64,
    resource: ID3D12Resource,
    range: Option<Arc<Range>>,
    lease: Option<Arc<Lease>>,
    span: Option<Arc<Span>>,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for LiveBottom {}
// SAFETY: as above.
unsafe impl Sync for LiveBottom {}

impl LiveBottom {
    fn from_structure(s: &Structure) -> Self {
        Self {
            gpu: s.gpu,
            resource: s.resource.clone(),
            range: s.range.clone(),
            lease: s.lease.clone(),
            span: s.span.clone(),
        }
    }

    fn key(&self) -> BottomKey {
        bottom_key(self.gpu, &self.resource, self.range.as_ref(), self.span.as_ref())
    }
}

fn bottom_key(
    gpu: u64,
    resource: &ID3D12Resource,
    range: Option<&Arc<Range>>,
    span: Option<&Arc<Span>>,
) -> BottomKey {
    use windows::core::Interface;
    (
        gpu,
        resource.as_raw() as usize,
        range.map_or(0, |r| Arc::as_ptr(r) as usize),
        span.map(|p| p.chunks()),
    )
}

fn bottom(s: &Structure) -> Option<BottomKey> {
    (!s.top).then(|| bottom_key(s.gpu, &s.resource, s.range.as_ref(), s.span.as_ref()))
}

fn visible_live_bottom(s: &Structure) -> Option<LiveBottom> {
    if s.top {
        return None;
    }
    if s.recorded.is_recorded() || s.in_place_ready {
        return Some(LiveBottom::from_structure(s));
    }
    let slot = s.prev_live.as_ref()?;
    if let Some(prev) = slot.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        return Some(prev.clone());
    }
    s.recorded.is_recorded().then(|| LiveBottom::from_structure(s))
}

fn visible_bottom_key(s: &Structure) -> Option<BottomKey> {
    if s.top {
        return None;
    }
    if s.recorded.is_recorded() || s.in_place_ready {
        return bottom(s);
    }
    visible_live_bottom(s).map(|b| b.key())
}

/// Classifies deferred BLAS visibility relative to the previously visible entry:
/// returns `(in_place_ready, keep_prev_live, bump_bottoms_on_bind)`.
fn classify_bottom_visibility<K: Eq>(
    top: bool,
    is_sync: bool,
    new_key: K,
    old_vis_key: Option<K>,
) -> (bool, bool, bool) {
    if top || is_sync {
        return (false, false, false);
    }
    match old_vis_key {
        Some(prev) if prev == new_key => (true, false, false),
        Some(_) => (false, true, true),
        None => (false, false, true),
    }
}

/// Monotonic counter for [`Structure::build_gen`].
static BUILD_GEN: AtomicU64 = AtomicU64::new(1);

fn put_in<V, K: Eq>(
    m: &mut BTreeMap<u64, V>,
    at: u64,
    v: V,
    vis_key: impl Fn(&V) -> Option<K>,
    bottoms: &AtomicU64,
) -> Option<V> {
    let new = vis_key(&v);
    let old = m.insert(at, v);
    if new != old.as_ref().and_then(&vis_key) {
        bottoms.fetch_add(1, Ordering::Release);
    }
    old
}

fn gone_in<V>(
    m: &mut BTreeMap<u64, V>,
    at: u64,
    is_visible_bottom: impl Fn(&V) -> bool,
    bottoms: &AtomicU64,
) -> Option<V> {
    let old = m.remove(&at);
    if old.as_ref().is_some_and(is_visible_bottom) {
        bottoms.fetch_add(1, Ordering::Release);
    }
    old
}

fn gone_if_gen_in<V>(
    m: &mut BTreeMap<u64, V>,
    at: u64,
    expected_gen: u64,
    gen_of: impl Fn(&V) -> u64,
    is_visible_bottom: impl Fn(&V) -> bool,
    bottoms: &AtomicU64,
) -> Option<V> {
    if matches_build_gen(m.get(&at).map(gen_of), expected_gen) {
        gone_in(m, at, is_visible_bottom, bottoms)
    } else {
        None
    }
}

/// Maps `s` at `at`, returning any previous structure replaced so the caller
/// can keep it alive until its command list finishes on the GPU.
fn put(m: &mut BTreeMap<u64, Structure>, at: u64, s: Structure) -> Option<Structure> {
    #[cfg(feature = "diagnostics")]
    with(&ENDED, |e| e.remove(&at));
    put_in(m, at, s, visible_bottom_key, &BOTTOMS)
}

/// Takes the structure mapped at `at` out.
fn gone(m: &mut BTreeMap<u64, Structure>, at: u64) -> Option<Structure> {
    let old = gone_in(m, at, |s| visible_bottom_key(s).is_some(), &BOTTOMS);
    if old.as_ref().is_some_and(|s| s.top) {
        ptlas::note(at, None);
    }
    old
}

fn matches_build_gen(found: Option<u64>, expected_gen: u64) -> bool {
    found == Some(expected_gen)
}

/// Removes the structure mapped at `at` only if it still matches `expected_gen`.
fn gone_if_gen(m: &mut BTreeMap<u64, Structure>, at: u64, expected_gen: u64) -> Option<Structure> {
    let old = gone_if_gen_in(m, at, expected_gen, |s| s.build_gen, |s| visible_bottom_key(s).is_some(), &BOTTOMS);
    if old.as_ref().is_some_and(|s| s.top) {
        ptlas::cancel_recording(expected_gen, at);
    }
    old
}

/// Byte layout of the packed GPU buffer holding a [`Live`] snapshot's `(table, offsets)`
/// arrays: `(offsets_byte_offset, total_buffer_bytes)` (#1444).
fn live_table_layout(table_words: usize, offset_words: usize) -> (u64, u64) {
    let table_bytes = (table_words as u64 * 8).max(16);
    let offsets_at = table_bytes.next_multiple_of(256);
    let offsets_bytes = (offset_words as u64 * 4).max(16);
    let total = (offsets_at + offsets_bytes).next_multiple_of(256);
    (offsets_at, total)
}

/// Minimum size of a bump-suballocated GPU slab holding [`LiveGpu`] snapshots (2 MiB).
const LIVE_SLAB_MIN: u64 = 2 << 20;
/// Idle threshold before `trim_stale_live_slab` retires an unused `LIVE_SLAB` (`LARP_RT_TRIM_LIVE`).
const LIVE_SLAB_IDLE_MS: u64 = 1_000;

/// Whether `LARP_RT_TRIM_LIVE` is enabled (default on; `0`/`off`/`false`/`no` disables).
/// Ported from `xSavunBeyHD/redline` `b9fef78c` (originally `ka1qux/clancy-larp` `CLANCY_RT_TRIM_LIVE`, GPL-3.0-or-later).
fn rt_trim_live_enabled_from(val: Option<&str>) -> bool {
    !val.is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false" | "no"))
}

fn rt_trim_live_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| rt_trim_live_enabled_from(std::env::var("LARP_RT_TRIM_LIVE").ok().as_deref()))
}

fn should_trim_live_slab(enabled: bool, last_used_ms: u64, now_ms: u64) -> bool {
    enabled && last_used_ms != 0 && now_ms.saturating_sub(last_used_ms) >= LIVE_SLAB_IDLE_MS
}

static LIVE_SLAB_LAST_MS: AtomicU64 = AtomicU64::new(0);
static LIVE_SLABS_TRIMMED: AtomicU64 = AtomicU64::new(0);

fn trim_stale_pair<L, S>(
    live: &std::sync::RwLock<Option<L>>,
    slab: &Mutex<Option<S>>,
    last_ms: &AtomicU64,
    enabled: bool,
    now: u64,
) -> bool {
    let last = last_ms.load(Ordering::Acquire);
    if !should_trim_live_slab(enabled, last, now) {
        return false;
    }
    // Lock order matches `live()` (`LIVE` -> `LIVE_SLAB`).
    let (old_live, old_slab) = {
        let mut kept = live.write().unwrap_or_else(|e| e.into_inner());
        let mut cur = slab.lock().unwrap_or_else(|e| e.into_inner());
        if !should_trim_live_slab(true, last_ms.load(Ordering::Acquire), now) {
            (None, None)
        } else {
            let taken_live = kept.take();
            let taken_slab = cur.take();
            if taken_live.is_some() || taken_slab.is_some() {
                last_ms.store(0, Ordering::Release);
            }
            (taken_live, taken_slab)
        }
    };
    let trimmed = old_live.is_some() || old_slab.is_some();
    drop(old_live);
    drop(old_slab);
    trimmed
}

/// Retires the cached `LIVE` snapshot and `LIVE_SLAB` if unused for at least [`LIVE_SLAB_IDLE_MS`].
pub(crate) fn trim_stale_live_slab() {
    if trim_stale_pair(&LIVE, &LIVE_SLAB, &LIVE_SLAB_LAST_MS, rt_trim_live_enabled(), crate::host::now_ms()) {
        let n = LIVE_SLABS_TRIMMED.fetch_add(1, Ordering::Relaxed) + 1;
        tracing::debug!(trimmed = n, "host ray tracing: retired stale live BLAS slab (LARP_RT_TRIM_LIVE)");
    }
}

/// Append-only CPU-visible GPU slab for [`Live`] table/offset snapshots (#1444).
/// Placed in CPU-visible VRAM (`card_mapped_buffer`) when available so `INSTANCES`
/// binary-searches `table` in VRAM instead of across PCIe, with upload-buffer fallback.
struct LiveSlab {
    resource: Option<ID3D12Resource>,
    data: *mut u8,
    gpu: u64,
    cap: u64,
}
// SAFETY: D3D12 resources are free-threaded; each caller writes only its own disjoint slice.
unsafe impl Send for LiveSlab {}
// SAFETY: as above.
unsafe impl Sync for LiveSlab {}

impl Drop for LiveSlab {
    fn drop(&mut self) {
        if let Some(resource) = self.resource.take() {
            crate::host::retire(resource);
        }
    }
}

struct LiveSlabCursor {
    slab: Arc<LiveSlab>,
    used: u64,
}

static LIVE_SLAB: Mutex<Option<LiveSlabCursor>> = Mutex::new(None);

/// GPU-side slice of a [`Live`] snapshot's `table` and `offsets` arrays inside a [`LiveSlab`].
struct LiveGpu {
    slab: Arc<LiveSlab>,
    table_gpu: u64,
    offsets_gpu: u64,
}

/// Exact open-addressed hash slot shared with HLSL `rt_hash` in `INSTANCES` / `INSTANCES_PTLAS`.
#[inline]
pub(super) fn rt_hash_slot(title_gpu: u64, mask: u32) -> u32 {
    let lo = title_gpu as u32;
    let hi = (title_gpu >> 32) as u32;
    let mut h = lo ^ hi.wrapping_mul(0x9E37_79B9);
    h ^= h >> 16;
    h = h.wrapping_mul(0x85EB_CA6B);
    h ^= h >> 13;
    h & mask
}

/// Builds an open-addressed `(title_gpu, host_gpu)` hash table (`table`: 2 u64 per slot,
/// `offsets`: 1 u32 copy offset per slot) with load factor <= 0.5, returning `(table, offsets, slots)`.
/// Slot 0 key `0` marks empty (no BLAS lives at GPU address 0).
fn build_live_hash_table(pairs: &[(u64, u64, u32)]) -> (Vec<u64>, Vec<u32>, u32) {
    let count = pairs.iter().filter(|(t, _, _)| *t != 0).count();
    if count == 0 {
        return (Vec::new(), Vec::new(), 0);
    }
    let slots = (count.saturating_mul(2)).next_power_of_two().max(16) as u32;
    let mask = slots - 1;
    let mut table = vec![0u64; (slots as usize) * 2];
    let mut offsets = vec![NONE; slots as usize];
    for &(title_gpu, host_gpu, copy_off) in pairs {
        if title_gpu == 0 {
            continue;
        }
        let mut slot = rt_hash_slot(title_gpu, mask);
        loop {
            let existing = table[(slot as usize) * 2];
            if existing == 0 || existing == title_gpu {
                let i = (slot as usize) * 2;
                table[i] = title_gpu;
                table[i + 1] = host_gpu;
                offsets[slot as usize] = copy_off;
                break;
            }
            slot = (slot + 1) & mask;
        }
    }
    (table, offsets, slots)
}

fn room_for_live_table(cap: u64, used: u64) -> bool {
    cap.saturating_sub(used) >= live_table_layout(0, 0).1
}

/// Carves `total` bytes from `cur`; once the remaining tail is too small for
/// another minimal table, releases `LIVE_SLAB`'s `Arc` immediately so the full
/// slab can be freed as soon as its last command list finishes (LSKiller patch 25).
fn take_live_slice(cur: &mut Option<LiveSlabCursor>, total: u64) -> Option<(Arc<LiveSlab>, u64)> {
    let c = cur.as_mut()?;
    let end = c.used.checked_add(total)?;
    if end > c.slab.cap {
        return None;
    }
    let at = c.used;
    let slab = c.slab.clone();
    c.used = end;
    if !room_for_live_table(c.slab.cap, end) {
        *cur = None;
    }
    Some((slab, at))
}

fn upload_live_tables(table: &[u64], offsets: &[u32]) -> Option<LiveGpu> {
    let (offsets_at, total) = live_table_layout(table.len(), offsets.len());
    let existing = {
        let mut cur = LIVE_SLAB.lock().unwrap_or_else(|e| e.into_inner());
        take_live_slice(&mut cur, total)
    };
    let (slab, slice_at) = match existing {
        Some(pair) => pair,
        None => {
            let host = host()?;
            let cap = total.max(LIVE_SLAB_MIN);
            let (resource, data) = host
                .card_mapped_buffer(crate::hostmem::Pool::RayTracing, cap)
                .or_else(|| host.upload_buffer(crate::hostmem::Pool::RayTracing, cap))?;
            crate::host::name(&resource, || "host ray tracing: live bottom-level table slab".into());
            // SAFETY: a live buffer.
            let gpu = unsafe { resource.GetGPUVirtualAddress() };
            let slab = Arc::new(LiveSlab { resource: Some(resource), data, gpu, cap });
            let old = {
                let mut cur = LIVE_SLAB.lock().unwrap_or_else(|e| e.into_inner());
                let next = room_for_live_table(cap, total).then(|| LiveSlabCursor { slab: slab.clone(), used: total });
                std::mem::replace(&mut *cur, next)
            };
            drop(old);
            (slab, 0)
        }
    };
    // SAFETY: `[slice_at, slice_at + total)` is exclusively carved inside `slab.data`.
    unsafe {
        let base_ptr = slab.data.add(slice_at as usize);
        if table.is_empty() {
            std::ptr::write_bytes(base_ptr, 0, 16);
        } else {
            std::ptr::copy_nonoverlapping(table.as_ptr().cast::<u8>(), base_ptr, table.len() * 8);
        }
        let offsets_ptr = base_ptr.add(offsets_at as usize);
        if offsets.is_empty() {
            std::ptr::write_bytes(offsets_ptr, 0, 16);
        } else {
            std::ptr::copy_nonoverlapping(offsets.as_ptr().cast::<u8>(), offsets_ptr, offsets.len() * 4);
        }
    }
    let base_gpu = slab.gpu + slice_at;
    Some(LiveGpu { slab, table_gpu: base_gpu, offsets_gpu: base_gpu + offsets_at })
}

/// The bottom levels alive, as a top level's instance pass reads them: the table of (name,
/// card address) in the order of the names (the two equal for a structure the title
/// allocates; the pass puts a prebuilt one's card address in place of its title address),
/// beside each entry the pool offset of its copy, a cached GPU buffer holding both arrays,
/// what a top level built from the table holds ([`Holds`]), and the copies' ranges.
struct Live {
    table: Vec<u64>,
    offsets: Vec<u32>,
    #[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
    entries: u32,
    /// Power-of-two slot count of the open-addressed hash table (`0` when empty).
    slots: u32,
    gpu: Option<LiveGpu>,
    holds: Arc<Holds>,
    ranges: Arc<Vec<Arc<Range>>>,
}
// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Live {}
// SAFETY: as above.
unsafe impl Sync for Live {}

/// [`Live`]s made, for the report.
static TABLES: AtomicU64 = AtomicU64::new(0);

/// Traces bound to an earlier version of their top level, the current one being on a list not
/// submitted yet, and traces that found no version they may see ([`structure`]), for the report.
static EARLIER_BOUND: AtomicU64 = AtomicU64::new(0);
static UNSEEN: AtomicU64 = AtomicU64::new(0);

/// The last [`Live`] made and the count of [`BOTTOMS`] it was made at.
static LIVE: std::sync::RwLock<Option<(u64, Arc<Live>)>> = std::sync::RwLock::new(None);

/// The bottom levels alive now ([`Live`]): the one made last while no bottom level changed
/// since, else made here (the map is locked for the reading of its entries only).
fn live() -> Arc<Live> {
    let current = BOTTOMS.load(Ordering::Acquire);
    {
        let kept = LIVE.read().unwrap_or_else(|e| e.into_inner());
        if let Some((made_at, live)) = kept.as_ref()
            && *made_at == current
        {
            LIVE_SLAB_LAST_MS.store(crate::host::now_ms(), Ordering::Release);
            return live.clone();
        }
    }
    let mut kept = LIVE.write().unwrap_or_else(|e| e.into_inner());
    let (table, offsets, entries, slots, buffers, ranges, leases, spans) = {
        let m = map_read();
        let at = BOTTOMS.load(Ordering::Acquire);
        if let Some((made_at, live)) = kept.as_ref()
            && *made_at == at
        {
            LIVE_SLAB_LAST_MS.store(crate::host::now_ms(), Ordering::Release);
            return live.clone();
        }
        let cap = m.as_ref().map_or(0, BTreeMap::len);
        let mut pairs: Vec<(u64, u64, u32)> = Vec::with_capacity(cap);
        let mut seen_bufs: crate::host::FastSet<usize> = crate::host::FastSet::default();
        let mut buffers: Vec<ID3D12Resource> = Vec::with_capacity(32);
        let mut ranges: Vec<Arc<Range>> = Vec::with_capacity(cap);
        let mut leases: Vec<Arc<Lease>> = Vec::with_capacity(cap);
        let mut spans: Vec<Arc<Span>> = Vec::with_capacity(cap);
        if let Some(m) = m.as_ref() {
            // Single pass directly into pairs, deduplicating slab
            // ID3D12Resources by raw COM pointer BEFORE cloning.
            for (&a, s) in m.iter() {
                if s.top {
                    continue;
                }
                if s.recorded.is_recorded() || s.in_place_ready {
                    pairs.push((a, s.gpu, s.range.as_ref().map_or(NONE, |r| r.at as u32)));
                    if seen_bufs.insert(s.resource.as_raw() as usize) {
                        buffers.push(s.resource.clone());
                    }
                    if let Some(r) = &s.range {
                        ranges.push(r.clone());
                    }
                    if let Some(l) = &s.lease {
                        leases.push(l.clone());
                    }
                    if let Some(sp) = &s.span {
                        spans.push(sp.clone());
                    }
                } else if let Some(prev) = visible_live_bottom(s) {
                    pairs.push((a, prev.gpu, prev.range.as_ref().map_or(NONE, |r| r.at as u32)));
                    if seen_bufs.insert(prev.resource.as_raw() as usize) {
                        buffers.push(prev.resource);
                    }
                    if let Some(r) = prev.range {
                        ranges.push(r);
                    }
                    if let Some(l) = prev.lease {
                        leases.push(l);
                    }
                    if let Some(sp) = prev.span {
                        spans.push(sp);
                    }
                }
            }
        }
        let (table, offsets, slots) = build_live_hash_table(&pairs);
        (table, offsets, pairs.len() as u32, slots, buffers, ranges, leases, spans)
    };
    let (at, gpu) = (BOTTOMS.load(Ordering::Acquire), upload_live_tables(&table, &offsets));
    #[cfg(not(feature = "diagnostics"))]
    let (table, offsets) = if gpu.is_some() { (Vec::new(), Vec::new()) } else { (table, offsets) };
    let live = Arc::new(Live {
        table,
        offsets,
        entries,
        slots,
        gpu,
        ranges: Arc::new(ranges),
        holds: Arc::new(Holds { buffers, leases, spans }),
    });
    TABLES.fetch_add(1, Ordering::Relaxed);
    let old = kept.replace((at, live.clone()));
    LIVE_SLAB_LAST_MS.store(crate::host::now_ms(), Ordering::Release);
    drop(kept);
    drop(old);
    live
}

/// The instances in a build call can use one immutable upload until the
/// BLAS map changes. Keep the snapshot alive so its identity cannot be
/// reused for a different table.
fn instance_table<T>(
    cached: &mut Option<(Arc<T>, [u64; 2])>,
    snapshot: &Arc<T>,
    upload: impl FnOnce(&T) -> Option<[u64; 2]>,
) -> Option<[u64; 2]> {
    if let Some((old, addresses)) = cached
        && Arc::ptr_eq(old, snapshot)
    {
        return Some(*addresses);
    }
    let addresses = upload(snapshot)?;
    *cached = Some((snapshot.clone(), addresses));
    Some(addresses)
}

fn upload_instance_table(list: &HostList, live: &Live) -> Option<[u64; 2]> {
    if let Some(gpu) = &live.gpu
        && let Some(res) = &gpu.slab.resource
    {
        list.keep(res);
        return Some([gpu.table_gpu, gpu.offsets_gpu]);
    }
    // Fallback when LiveSlab allocation failed: pack into per-list upload scratch.
    let offsets_at = (live.table.len() * size_of::<u64>()).max(16);
    let size = offsets_at + (live.offsets.len() * size_of::<u32>()).max(16);
    let (gpu, data) = list.scratch(size as u64)?;
    // SAFETY: the list holds `size` upload bytes and the two slices fit
    // in disjoint regions of that allocation.
    unsafe {
        std::ptr::copy_nonoverlapping(live.table.as_ptr(), data.cast(), live.table.len());
        std::ptr::copy_nonoverlapping(live.offsets.as_ptr(), data.add(offsets_at).cast(), live.offsets.len());
    }
    Some([gpu, gpu + offsets_at as u64])
}

/// What a top level holds of the bottom levels alive when it was built ([`Live`]): the buffers
/// they lie in, each once (the arena's [`Block`], the [`Slab`]s), the prebuilt ones'
/// ranges ([`Lease`]) and the spans of the others' bytes in a reserved block ([`Span`]), so
/// that no buffer a top level's instances may name is released, no slab range is another
/// structure's, and no chunk of a bottom level's memory is unmapped, while the top level stands
/// or a list that built or used it is not reset (a top-level build may read its bottom levels).
/// (A range of the arena is the title's to hand out again, by its own order.)
struct Holds {
    #[allow(dead_code)]
    buffers: Vec<ID3D12Resource>,
    #[allow(dead_code)]
    leases: Vec<Arc<Lease>>,
    #[allow(dead_code)]
    spans: Vec<Arc<Span>>,
}
// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Holds {}
// SAFETY: as above.
unsafe impl Sync for Holds {}

/// What a top level holds, held by a list as one thing.
struct Held(#[allow(dead_code)] Arc<Holds>);
// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Held {}

/// `list` keeps what a top level holds until it is reset: the set once, whatever its
/// length.
fn keep_holds(list: &HostList, holds: &Arc<Holds>) {
    if list.first(Arc::as_ptr(holds) as usize) {
        list.hold(Box::new(Held(holds.clone())));
    }
}

/// `list` keeps the span of a structure's bytes (if it has one) until it is reset: once.
fn keep_span(list: &HostList, span: &Option<Arc<Span>>) {
    if let Some(span) = span
        && list.first(Arc::as_ptr(span) as usize)
    {
        list.hold(Box::new(span.clone()));
    }
}

/// The record at `at` ends, as the title gives the memory there back (counted: a structure
/// was there, or none was).
fn end_at(at: u64) {
    let gone = map().as_mut().and_then(|m| gone(m, at));
    C[if gone.is_some() { C_FREED } else { C_FREED_OTHER }].fetch_add(1, Ordering::Relaxed);
    ended(at, gone);
}

/// The structure at `at`, taken out of the map, ends: the heap slots that show it stop, and the
/// diagnostics' records of it. Dropped here, with no lock of this module held: its buffer, and
/// its range of a [`Slab`], live on while a top level or a list holds them.
fn ended(at: u64, gone: Option<Structure>) {
    // The heap slots that show it keep it until the title writes them again.
    if let Some(old) = heap_slots().as_mut().and_then(|s| s.built.remove(&at)) {
        crate::host::retire(old);
    }
    #[cfg(feature = "diagnostics")]
    {
        with(&MADE, |m| m.remove(&at));
        with(&TOPS, |m| m.remove(&at));
    }
    drop(gone);
}

/// The streaming allocator takes back `[at, at + len)` of its arena (`crate::pager`, a block or
/// a small page's slots, beside `crate::pieces::released`): the structures named in it end, as
/// [`freed`] ends one. On the console a prebuilt structure is bytes of its resource's memory
/// and goes with it; the title frees none. A structure the title
/// allocates is named by a card address, which never lies in streamed memory's range
/// ([`structure_buffer`]), so only prebuilt ones are found here (any other is counted).
///
/// Called under the title's pager lock and the allocator's, from a title thread: this module's
/// locks are taken one at a time here ([`MAP`], then [`HEAP_SLOTS`], the diagnostics' maps, and
/// [`SLABS`] and the positions' pool as the structures drop), and no lock of this module is held
/// where the pager's are taken.
pub(crate) fn released(at: usize, len: usize) {
    if made().is_none() || len == 0 {
        return;
    }
    let (from, to) = (at as u64, at as u64 + len as u64);
    let ended_here: Vec<(u64, Structure)> = {
        let mut m = map();
        let Some(m) = m.as_mut() else { return };
        let names: Vec<u64> = m.range(from..to).map(|(&a, _)| a).collect();
        names.into_iter().filter_map(|a| gone(m, a).map(|s| (a, s))).collect()
    };
    for (name, s) in ended_here {
        C[C_ENDED_WITH_MEMORY].fetch_add(1, Ordering::Relaxed);
        if s.lease.is_none() {
            C[C_ENDED_UNLEASED].fetch_add(1, Ordering::Relaxed);
        }
        #[cfg(feature = "diagnostics")]
        with(&ENDED, |e| e.insert(name, ()));
        ended(name, Some(s));
    }
}

/// The host GPU address of the top level a structure view names, for a translated query
/// (`draw.rs`): the host structure mapped at `title`, else our empty one; kept alive with
/// what it holds until `list` is reset. `None` before [`Ready`] is made: the dispatch is
/// dropped. Counted for the program `hash` (as logs name it), whose structure view `view`
/// (its slot: `sites::view_slot` for a program of the table, the `k` a replacement's
/// declaration gives otherwise) this is.
///
/// Beside it, from the same look-up, the address of that top level's instance array
/// ([`SLOT_INSTANCES`]): for the empty top level, or one with no instances, the pool's start
/// (a top level with no instances has no hit, so it is not read).
pub(crate) fn structure(list: &HostList, title: Option<u64>, hash: &str, view: u32) -> Option<(u64, u64)> {
    #[cfg(feature = "diagnostics")]
    if let (Some(t), Some(k)) = (title, u64::from_str_radix(hash, 16).ok().and_then(larp_shader::emit::sites::program)) {
        with(&BOUND_TOPS, |m| m.insert((k, view), t));
    }
    #[cfg(not(feature = "diagnostics"))]
    let _ = view;
    let ready = made();
    if ready.is_some() && held() {
        count(hash, P_DROPPED);
        return None;
    }
    let Some(ready) = ready else {
        count(hash, P_DROPPED);
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            tracing::warn!(
                "host ray tracing: a program translated with ray queries is dispatched before the host side is ready \
                 (no builder call yet, the builder not hooked, or the tier refused): its dispatches are dropped until it is"
            );
        });
        return None;
    };
    list.note_rt_read();
    let pool = ready.copies.gpu;
    let map = map_read();
    let mapped = title.and_then(|title| map.as_ref()?.get(&title)).filter(|s| s.top);
    // The version of it this list may see: its own, or one submitted (#3295).
    let version = mapped.and_then(|s| visible_version(list.id(), &s.recorded, &s.earlier, |e| &e.recorded));
    // What the current version holds stays held either way: an in-place rebuild shares its
    // address, and its list, submitted after this one was recorded, may still run first.
    let keep_current = |s: &Structure| {
        list.keep(&s.resource);
        keep_span(list, &s.span);
        if let Some(holds) = &s.holds {
            keep_holds(list, holds);
        }
        if let Some(r) = &s.ranges {
            list.hold(Box::new(r.clone()));
        }
    };
    if let (Some(s), Some(Some(i))) = (mapped, version) {
        keep_current(s);
        let e = &s.earlier[i];
        list.keep(&e.resource);
        keep_span(list, &e.span);
        if let Some(holds) = &e.holds {
            keep_holds(list, holds);
        }
        if let Some(lease) = &e.lease {
            list.hold(Box::new(lease.clone()));
        }
        if let Some(r) = &e.ranges {
            list.hold(Box::new(r.clone()));
        }
        let array = match &e.range {
            Some(r) => {
                list.hold(Box::new(r.clone()));
                pool + r.at
            }
            None => pool,
        };
        EARLIER_BOUND.fetch_add(1, Ordering::Relaxed);
        count(hash, P_BOUND_HOST);
        return Some((e.gpu, array));
    }
    if let (Some(s), Some(None)) = (mapped, version) {
        keep_current(s);
        let array = match &s.range {
            Some(r) => {
                list.hold(Box::new(r.clone()));
                pool + r.at
            }
            None => pool,
        };
        count(hash, P_BOUND_HOST);
        return Some((s.gpu, array));
    }
    // Every version mapped is on lists not submitted yet: as one not built yet.
    let unseen = mapped.is_some();
    drop(map);
    if unseen {
        UNSEEN.fetch_add(1, Ordering::Relaxed);
    }
    // A top level in the title's structure memory whose first build has not been recorded
    // yet: the dispatch is dropped until it has been, not bound to the empty one (SousaTrashBin
    // 747eec1). With a warm driver cache the title's first builds are recorded before the first
    // dispatches that trace them. With a cold cache (the driver making pipelines as they are
    // first used) the builds are recorded seconds later, and a program that traces the empty
    // top level there never ends: 3592426e3e9142d8 (Primary_GatherVBuffer_WithFar), the first
    // world frames after a driver cache rebuild, device removed 0x887A0006. A view of an
    // address outside that memory still gets the empty one. `LARP_DROP_UNBUILT_RT=0` binds the
    // empty one as before.
    if drop_unbuilt()
        && let Some(t) = title.filter(|&t| t != 0 && in_structure_memory(t))
    {
        count(hash, P_DROPPED);
        dropped_unbuilt(hash, t, "a top level in the title's structure memory not built yet");
        return None;
    }
    list.keep(&ready.empty);
    count(hash, P_BOUND_EMPTY);
    Some((ready.empty_gpu, pool))
}

/// Whether `at` lies in a block of the title's structure memory ([`Block`], named by its card
/// address): a top level the title allocated, built or not.
fn in_structure_memory(at: u64) -> bool {
    let b = blocks();
    b.by_gpu.range(..=at).next_back().is_some_and(|(&gpu, block)| at < gpu + block.width)
}

/// Whether a dispatch that would run over structures nothing has built is dropped: a top level
/// of the title's structure memory not built yet ([`structure`]), or a program walking the
/// console's structures ([`walks_unbuilt`]). On unless `LARP_DROP_UNBUILT_RT` is `0` or `off`.
fn drop_unbuilt() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("LARP_DROP_UNBUILT_RT")
            .map_or(true, |v| !matches!(v.trim().to_ascii_lowercase().as_str(), "0" | "off" | "false"))
    })
}

/// A dispatch of the program `hash` dropped by [`drop_unbuilt`]'s rule: said once per program.
fn dropped_unbuilt(hash: &str, title: u64, why: &str) {
    static SAID: Mutex<Vec<String>> = Mutex::new(Vec::new());
    let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
    if !said.iter().any(|h| h == hash) {
        said.push(hash.to_owned());
        tracing::warn!(
            hash,
            title = format_args!("{title:#x}"),
            why,
            "host ray tracing: a dispatch over structures nothing has built is dropped (LARP_DROP_UNBUILT_RT=0 runs it)"
        );
    }
}

// ---- the prebuilt structures' buffers ----

/// The size of a [`Slab`]. Structures are ranges of it on 256 bytes, so a structure costs its
/// own bytes and not the 64 KiB a buffer of its own is placed on; one slab is one piece of a heap of
/// `crate::heaps` (made and released without the kernel's allocation). Not measured: the sizes
/// of the prebuilt structures alive (the report gives their bytes against the slabs').
const SLAB: u64 = 4 << 20;

/// A structure over this many bytes has a slab of its own, of its size: one over half a slab
/// would leave the rest of it to smaller ones only (as `crate::pieces` gives a piece over half
/// a large buffer a buffer of its own).
const SLAB_OWN: u64 = SLAB / 2;

/// A buffer of the layer's in the structures' state that prebuilt structures lie in, several to
/// it, each in a range on 256 bytes (D3D12's alignment of a structure's address) ([`Lease`]).
struct Slab {
    resource: ID3D12Resource,
    gpu: u64,
    len: u64,
    free: Runs,
    /// Bytes leased.
    used: u64,
}

/// The slabs by the order they were made in, which is the order a range is looked for in: the
/// oldest fill first, and the newest are the first to empty and go.
struct Slabs {
    by_id: BTreeMap<u64, Slab>,
    next: u64,
    /// Leases alive and their bytes, for the report.
    #[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
    leases: u64,
    #[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
    leased: u64,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Slabs {}

static SLABS: Mutex<Slabs> = Mutex::new(Slabs { by_id: BTreeMap::new(), next: 0, leases: 0, leased: 0 });

fn slabs() -> std::sync::MutexGuard<'static, Slabs> {
    SLABS.lock().unwrap_or_else(|e| e.into_inner())
}

/// A structure's range of a [`Slab`]: its bytes are free again when its last holder drops it.
/// The holders are the structure and every top level built while the structure was alive
/// ([`Holds`]), with the lists that built or bound such a top level until their reset. So a
/// range is another structure's only once no top level that could name the first stands or is
/// in a list not yet run: when the title takes a resource's memory back relative to the last
/// top level that named its structure was not read in the title, so the layer does not rest on
/// it (the positions' copies are held the same way, [`Range`]).
///
/// A slab whose last range is given back leaves [`SLABS`] and its buffer is let go once the
/// submissions in flight have run (`crate::host::retire`).
struct Lease {
    slab: u64,
    at: u64,
    len: u64,
    resource: ID3D12Resource,
    /// The range's card address.
    gpu: u64,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Lease {}

impl Lease {
    /// A range for a structure of `size` bytes: in the first slab with room, else in a new one;
    /// over [`SLAB_OWN`] bytes, a slab of its own. `None` when no buffer could be made (counted).
    fn take(size: u64) -> Option<Lease> {
        let len = size.max(1).next_multiple_of(256);
        let mut s = slabs();
        let found = if len > SLAB_OWN {
            None
        } else {
            s.by_id.iter_mut().find_map(|(&id, b)| b.free.take(len).map(|at| (id, at)))
        };
        let (id, at) = match found {
            Some(f) => f,
            None => {
                let whole = if len > SLAB_OWN { len } else { SLAB };
                let (resource, _) = structure_buffer(whole, "ray tracing prebuilt structures", false)?;
                crate::host::name(&resource, || "host ray tracing: prebuilt structures".into());
                // SAFETY: a live buffer.
                let gpu = unsafe { resource.GetGPUVirtualAddress() };
                let mut free = Runs::new(whole);
                let at = free.take(len)?;
                let id = s.next;
                s.next += 1;
                s.by_id.insert(id, Slab { resource, gpu, len: whole, free, used: 0 });
                C[C_SLABS_MADE].fetch_add(1, Ordering::Relaxed);
                (id, at)
            }
        };
        let b = s.by_id.get_mut(&id)?;
        b.used += len;
        let (resource, gpu) = (b.resource.clone(), b.gpu + at);
        s.leases += 1;
        s.leased += len;
        Some(Lease { slab: id, at, len, resource, gpu })
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        let emptied = {
            let mut s = slabs();
            s.leases -= 1;
            s.leased -= self.len;
            match s.by_id.get_mut(&self.slab) {
                Some(b) => {
                    b.free.give(self.at, self.len);
                    b.used -= self.len;
                    if b.used == 0 { s.by_id.remove(&self.slab) } else { None }
                }
                None => None,
            }
        };
        if let Some(b) = emptied {
            C[C_SLABS_RELEASED].fetch_add(1, Ordering::Relaxed);
            crate::host::retire(b.resource);
        }
    }
}

/// The slabs now: (leases, their bytes, slabs, their bytes, slabs of one structure each).
#[cfg(feature = "diagnostics")]
fn slab_counts() -> (u64, u64, usize, u64, usize) {
    let s = slabs();
    let own = s.by_id.values().filter(|b| b.len != SLAB).count();
    (s.leases, s.leased, s.by_id.len(), s.by_id.values().map(|b| b.len).sum(), own)
}

// ---- the title's structure memory ----
//
// Lock order: the title's arena lock (taken inside its size and owns entries, `crate::bvh`)
// is never taken while a lock of this module is held; [`BLOCKS`] is taken alone, or before
// [`MAP`]'s ([`range_at`] lets it go first; [`freed`] takes them one after the other); the
// slabs' lock ([`SLABS`]) is held while a structure buffer is made, which takes no other lock
// of this module. A structure dropped under [`MAP`]'s lock gives its range back ([`SLABS`], the
// positions' pool): those are taken after [`MAP`]'s there and never before it. The reserved
// buffers' lock (`crate::sparse`) comes after every lock of this module: a span is taken or
// dropped under any of them or none (a record, a range, what a top level holds or a heap slot
// shows dropped under its lock; [`placed`] takes one with [`BLOCKS`] let go), and that module
// takes none of this one's.

/// A block of structure memory the title asked for (`xmem_alloc_wc_256_or_break`): a host
/// buffer in the structures' state, named by its card address ([`BLOCKS`]). It is a reserved
/// buffer ([`Sparse`], chunks of [`BLOCK_CHUNK`]) mapped where structures lie ([`placed`]):
/// the title sizes the arena's block for all it may hold and a top level's for its capacity,
/// not its instance count, and a structure in it is named by its address there. Where a
/// reserved buffer cannot be made the block is made whole.
struct Block {
    resource: ID3D12Resource,
    /// The reserved buffer it is; `None` for a block made whole.
    sparse: Option<Arc<Sparse>>,
    /// The size the title asked for.
    len: u64,
    /// The buffer's bytes (the size on D3D12's or a heap piece's step, or on a reserved
    /// buffer's chunk).
    width: u64,
    /// The title's arena lies over it (seen when a build or copy was given a range of it).
    #[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
    arena: bool,
}

/// The blocks alive by card address, and the addresses of blocks the title's own function made
/// where no buffer could be made (title memory: no structure is built there, and their free is
/// the title's).
struct Blocks {
    by_gpu: BTreeMap<u64, Block>,
    title: BTreeSet<u64>,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Blocks {}

static BLOCKS: Mutex<Blocks> = Mutex::new(Blocks { by_gpu: BTreeMap::new(), title: BTreeSet::new() });

fn blocks() -> std::sync::MutexGuard<'static, Blocks> {
    BLOCKS.lock().unwrap_or_else(|e| e.into_inner())
}

/// Buffers made one after another that met streamed memory's range, at most, before the
/// making is given up (a block or slab then has no buffer).
const ASIDE_MOST: usize = 16;

/// A device-local buffer of `size` bytes in the structures' state (`what` it is for, as
/// [`buffer`] logs it) whose card range does not meet the address range of streamed memory
/// (`crate::pager::meets_window`): one that does is kept aside until another is made, then
/// released (never named by anything, it goes at once), so that the next is not the same
/// range again. A structure in such a buffer is named by its card address, a prebuilt one by
/// its address in streamed memory: so no name is both, and the title's window test on a top
/// level's view address (`xmem_bvh_tlas_srv_init_q`, which rebases an address inside window
/// A) is never true. With `reserved`, a reserved buffer ([`Sparse`], chunks of
/// [`BLOCK_CHUNK`]; its card range is its whole size, and one set aside costs no memory) where
/// one can be made, else a whole one. `None` when no buffer could be made, or every one tried
/// met the range.
fn structure_buffer(size: u64, what: &'static str, reserved: bool) -> Option<(ID3D12Resource, Option<Arc<Sparse>>)> {
    const STATE: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_RAYTRACING_ACCELERATION_STRUCTURE;
    let mut aside = Vec::new();
    loop {
        let chunk = if rt_large_blocks_enabled() {
            block_chunk_for(host().map_or(0, |h| h.adapter_memory()))
        } else {
            BLOCK_CHUNK
        };
        let sparse = if reserved { Sparse::new(size, chunk, STATE, Class::Structures) } else { None };
        let made = match sparse {
            Some(s) => {
                crate::host::note_buffer(what, s.resource(), size);
                (s.resource().clone(), Some(s))
            }
            None => {
                if reserved {
                    crate::sparse::whole(Class::Structures);
                }
                (buffer(size, STATE, what)?, None)
            }
        };
        // SAFETY: a live buffer.
        let (gpu, width) = unsafe { (made.0.GetGPUVirtualAddress(), made.0.GetDesc().Width) };
        if !crate::pager::meets_window(gpu, width) {
            return Some(made);
        }
        C[C_ASIDE].fetch_add(1, Ordering::Relaxed);
        if aside.len() >= ASIDE_MOST {
            tracing::warn!(
                tries = ASIDE_MOST + 1,
                size,
                "host ray tracing: every structure buffer made met streamed memory's address range; none is made"
            );
            return None;
        }
        aside.push(made);
    }
}

/// In place of `xmem_alloc_wc_256_or_break(size)`: a host buffer of `size` bytes in the
/// structures' state ([`structure_buffer`]), and its card address, the name the title uses for
/// the block from now on. The title's own function (`title`) makes it without host ray tracing
/// ([`ready`]), and where no buffer could be made: rather than a null the title breaks on,
/// title memory, in which every build is then refused as in no block of ours (counted, said
/// once), and whose free is the title's.
pub(crate) fn block(size: u64, title: impl FnOnce(u64) -> u64) -> u64 {
    if ready().is_none() {
        return title(size);
    }
    let Some((resource, sparse)) = structure_buffer(size, "ray tracing structure memory", true) else {
        C[C_BLOCKS_TITLE].fetch_add(1, Ordering::Relaxed);
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| {
            tracing::warn!(
                size,
                "host ray tracing: no buffer for a block of the title's structure memory; the title's function makes it \
                 in title memory, and no structure is built in it"
            );
        });
        let at = title(size);
        if at != 0 {
            blocks().title.insert(at);
        }
        return at;
    };
    crate::host::name(&resource, || format!("host ray tracing: structure memory, {size} bytes"));
    // SAFETY: a live buffer.
    let (gpu, width) = unsafe { (resource.GetGPUVirtualAddress(), resource.GetDesc().Width) };
    blocks().by_gpu.insert(gpu, Block { resource, sparse, len: size, width, arena: false });
    C[C_BLOCKS_MADE].fetch_add(1, Ordering::Relaxed);
    tracing::trace!(at = format_args!("{gpu:#x}"), size, "host ray tracing: a block of the title's structure memory made");
    gpu
}

/// In place of `xmem_free_bvh(at)`: what the title gives back. True: the title's own function
/// runs after (it gives the address to the arena or the write-combined heap).
///
/// - A range the title's arena handed out (its owns entry, then its size entry not 0): the
///   record there ends, and the arena has the range back by the title's own free.
/// - A block of ours: the records in it end and its buffer is released once the submissions in
///   flight have run (`crate::host::retire`; a list or top level holding it keeps it until
///   then). The arena's block has the address of the first range the arena can hand out: the
///   arena's size entry tells them apart, 0 for its base when nothing is handed out there,
///   which is so whenever the title frees the block (at a re-creation after everything was
///   evicted, while the old arena is current; at the device's end, with the arena gone).
/// - A block the title's function made (no buffer): the title's.
/// - Anything else (no caller was found to pass one: a prebuilt entry's +0x20 is freed only
///   when the write-combined heap owns it, `xmem_bvh_deferred_free_list_flush_q`): counted,
///   its record (if any) ends, and the title's function does what it does with it.
///
/// Without host ray tracing nothing here was made, and the title's function runs.
pub(crate) fn freed(at: u64) -> bool {
    if at == 0 || made().is_none() {
        return true;
    }
    // The title's arena first: its entries take a lock of the title's.
    if crate::bvh::in_arena(at) && crate::bvh::handed_out(at) != 0 {
        end_at(at);
        arrays_end(at, 1);
        return true;
    }
    let (block, title) = {
        let mut b = blocks();
        match b.by_gpu.remove(&at) {
            Some(block) => (Some(block), false),
            None => (None, b.title.remove(&at)),
        }
    };
    if let Some(block) = block {
        let ended_here: Vec<(u64, Structure)> = {
            let mut m = map();
            m.as_mut().map_or_else(Vec::new, |m| {
                let names: Vec<u64> = m.range(at..at + block.len).map(|(&a, _)| a).collect();
                names.into_iter().filter_map(|a| gone(m, a).map(|s| (a, s))).collect()
            })
        };
        for (name, s) in ended_here {
            ended(name, Some(s));
        }
        arrays_end(at, block.len);
        C[C_BLOCKS_RELEASED].fetch_add(1, Ordering::Relaxed);
        // (a reserved block's memory goes once no span of it is left either)
        crate::host::retire((block.resource, block.sparse));
        return false;
    }
    if !title {
        C[C_FREED_NEITHER].fetch_add(1, Ordering::Relaxed);
        static SAID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        if SAID.fetch_add(1, Ordering::Relaxed) < 8 {
            tracing::warn!(
                at = format_args!("{at:#x}"),
                "host ray tracing: the title frees structure memory at an address that is neither a range its arena \
                 handed out nor a block; the title's function frees it (the first 8 are said)"
            );
        }
        end_at(at);
        arrays_end(at, 1);
    }
    true
}

/// The block a structure the title allocated at `dest` lies in, and the size of the range the
/// title gave it: the arena's size entry for an address in the arena's block (0 for one it did
/// not hand out), the block's size for a block's own address, else 0; with the block's
/// reserved buffer and `dest`'s offset in it. `None`: in no block of ours. Calls the arena's
/// entries, which take a lock of the title's: with no lock of the layer held.
#[allow(clippy::type_complexity)]
fn range_at(dest: u64) -> Option<(ID3D12Resource, u64, Option<(Arc<Sparse>, u64)>)> {
    let in_arena = crate::bvh::in_arena(dest);
    let handed = if in_arena { crate::bvh::handed_out(dest) } else { 0 };
    let mut b = blocks();
    let (&base, block) = b.by_gpu.range_mut(..=dest).next_back()?;
    if dest >= base + block.len {
        return None;
    }
    let range = if in_arena {
        block.arena = true;
        handed
    } else if dest == base {
        block.len
    } else {
        0
    };
    Some((block.resource.clone(), range, block.sparse.clone().map(|s| (s, dest - base))))
}

enum Placement {
    Block(ID3D12Resource, Option<Arc<Span>>, u64),
    Slab,
}

fn needs_blas_slab(top: bool, range: u64, need: u64) -> bool {
    !top && range != 0 && need > range
}

#[cfg(test)]
#[test]
fn oversized_blas_uses_slab_only_for_a_valid_short_allocation() {
    // Copy and subsequent update in issue 158 use the same title address and size.
    assert!(needs_blas_slab(false, 39_168, 62_848));
    assert!(!needs_blas_slab(false, 62_848, 62_848));
    assert!(!needs_blas_slab(false, 0, 62_848));
    assert!(!needs_blas_slab(true, 39_168, 62_848));
}

/// Select backing for a valid title allocation. Reserved blocks need their tiles mapped
/// before recording. A BLAS can use a slab because TLAS instance translation resolves its
/// title address. A TLAS still needs to fit at its title address.
fn placed(dest: u64, need: u64, top: bool, what: &'static str) -> Option<Placement> {
    let refuse = |why: Option<usize>| {
        if let Some(why) = why {
            C[why].fetch_add(1, Ordering::Relaxed);
        }
        map().as_mut().and_then(|m| gone(m, dest));
        None
    };
    if let Some((block, span)) = opt::kept_place(dest, need, top) {
        return Some(Placement::Block(block, span, need));
    }
    match range_at(dest) {
        None | Some((_, 0, _)) => refuse(Some(C_UNPLACED)),
        // TLAS instance translation already maps every BLAS name to its host GPU address.
        // Keep the title's valid allocation as the name and store oversized BLAS bytes in a slab.
        Some((_, range, _)) if needs_blas_slab(top, range, need) => Some(Placement::Slab),
        Some((_, range, _)) if need > range => {
            static SAID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            if SAID.fetch_add(1, Ordering::Relaxed) < 8 {
                tracing::warn!(
                    at = format_args!("{dest:#x}"),
                    host = need,
                    range,
                    what,
                    "host ray tracing: a structure's host size is larger than the range the title gave it; refused \
                     (the first 8 are said)"
                );
            }
            refuse(Some(C_LARGER))
        }
        Some((block, range, None)) => Some(Placement::Block(block, None, range)),
        Some((block, range, Some((sparse, at)))) => match sparse.span(at, need) {
            Some(span) => Some(Placement::Block(block, Some(Arc::new(span)), range)),
            None => refuse(None),
        },
    }
}

/// Top-level placement helper for `LARP_PTLAS=1`: maps the full `ALLOW_UPDATE`
/// span when it fits inside the title's arena range so `prepare_record` never
/// promotes a TLAS beyond its mapped sparse chunks; falls back cleanly to
/// `base_need` when only the base build fits or `allow_need <= base_need`.
fn placed_top_ptlas(dest: u64, base_need: u64, allow_need: u64, what: &'static str) -> Option<(Placement, u64)> {
    if allow_need <= base_need {
        return placed(dest, base_need, true, what).map(|p| (p, base_need));
    }
    if let Some((block, span)) = opt::kept_place(dest, allow_need, true) {
        return Some((Placement::Block(block, span, allow_need), allow_need));
    }
    if let Some((block, range, sparse)) = range_at(dest)
        && ptlas::select_top_placement_need(base_need, Some(allow_need), range) == Some(allow_need)
    {
        return match sparse {
            None => Some((Placement::Block(block, None, range), allow_need)),
            Some((sparse, at)) => match sparse.span(at, allow_need) {
                Some(span) => Some((Placement::Block(block, Some(Arc::new(span)), range), allow_need)),
                None => {
                    map().as_mut().and_then(|m| gone(m, dest));
                    None
                }
            },
        };
    }
    placed(dest, base_need, true, what).map(|p| (p, base_need))
}

/// Streamed memory's range `[base, base + len)` was reserved (`crate::pager::open`): a
/// structure buffer made before it, whose card range meets it, is counted and said (none is
/// expected: the title makes its structure memory after its pager's).
pub(crate) fn window_opened(base: u64, len: u64) {
    let meets = |gpu: u64, width: u64| gpu < base + len && base < gpu + width;
    let blocks = blocks().by_gpu.iter().filter(|(g, b)| meets(**g, b.width)).count();
    let slabs = slabs().by_id.values().filter(|b| meets(b.gpu, b.len)).count();
    let n = (blocks + slabs) as u64;
    if n > 0 {
        MET_AT_OPEN.fetch_add(n, Ordering::Relaxed);
        tracing::warn!(
            n,
            "host ray tracing: structure buffers made before streamed memory's range was reserved meet it"
        );
    }
}

/// The blocks alive: (the arena's: blocks, bytes; the others': blocks, bytes).
#[cfg(feature = "diagnostics")]
fn block_counts() -> (u64, u64, u64, u64) {
    let b = blocks();
    let (arena, other): (Vec<&Block>, Vec<&Block>) = b.by_gpu.values().partition(|b| b.arena);
    let bytes = |v: &[&Block]| v.iter().map(|b| b.width).sum::<u64>();
    (arena.len() as u64, bytes(&arena), other.len() as u64, bytes(&other))
}

// ---- heap slots ----
//
// Title view-heap slots that hold a structure view show, at the same host index, the host top
// level at that view's address: for programs that pick their structure from the heap by an
// index they read from memory. A top level's name is its card address and never changes, so
// a slot shows our empty top level until the first build there has run ([`Remake`], once per
// top level), and that address from then on; a build afterwards is in place and changes only
// what the slot keeps ([`shown_built`]). (Before the first build the address holds no
// structure D3D12 may trace; the title's window test leaves the view's address as it is.)

/// A top level, as a heap slot shows it and keeps it: its buffer, the span of its bytes in a
/// reserved block, and the bottom levels it holds.
#[derive(Clone)]
struct Shown {
    resource: ID3D12Resource,
    gpu: u64,
    span: Option<Arc<Span>>,
    holds: Option<Arc<Holds>>,
}

/// The slots, by the title slot's handle: the title address of the top level its view names,
/// and what it shows (`None`: a null view, made before [`Ready`]).
#[derive(Default)]
struct Slots {
    by_handle: HashMap<u64, (u64, Option<Shown>)>,
    /// By title address, the newest top level whose build has finished: what a slot shows.
    built: HashMap<u64, Shown>,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Slots {}

static HEAP_SLOTS: Mutex<Option<Slots>> = Mutex::new(None);

fn heap_slots() -> std::sync::MutexGuard<'static, Option<Slots>> {
    HEAP_SLOTS.lock().unwrap_or_else(|e| e.into_inner())
}

/// Counts: remakes retired (at a build's submission), remakes run (when it finished), slots made
/// while the host side was not ready, dispatches of programs that read heap structures, those
/// dispatched while no slot showed a structure.
const H_RETIRED: usize = 0;
const H_RUN: usize = 1;
const H_UNREADY: usize = 2;
const H_DISPATCHES: usize = 3;
const H_NONE_SHOWN: usize = 4;
static H: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];

/// Makes the host slot at `at` for the title slot `handle`, which holds a structure view of the
/// top level at `title`: a structure view of the newest top level built there, else of our empty
/// one. What the slot keeps; `None` before [`Ready`] is made (the slot is made null, and made
/// again at the first bind of a program that reads it).
pub(crate) fn show(handle: u64, title: u64, at: D3D12_CPU_DESCRIPTOR_HANDLE) -> Option<ID3D12Resource> {
    let mut s = heap_slots();
    let s = s.get_or_insert_with(Slots::default);
    let shown = s.built.get(&title).cloned().or_else(|| {
        made().map(|r| Shown {
            resource: r.empty.clone(),
            gpu: r.empty_gpu,
            span: None,
            holds: None,
        })
    });
    let Some(shown) = shown else {
        H[H_UNREADY].fetch_add(1, Ordering::Relaxed);
        s.by_handle.insert(handle, (title, None));
        return None;
    };
    let desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
        Format: DXGI_FORMAT_UNKNOWN,
        ViewDimension: D3D12_SRV_DIMENSION_RAYTRACING_ACCELERATION_STRUCTURE,
        Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
        Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
            RaytracingAccelerationStructure: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_SRV { Location: shown.gpu },
        },
    };
    let host = host()?;
    // SAFETY: a slot of our heap; a structure view names no resource.
    unsafe { host.device.CreateShaderResourceView(None::<&ID3D12Resource>, Some(&desc), at) };
    crate::shows::wrote(at, None, "as a structure's view");
    let resource = shown.resource.clone();
    // What it showed before goes once the submissions running now have finished.
    if let Some((_, Some(old))) = s.by_handle.insert(handle, (title, Some(shown))) {
        crate::host::retire(old);
    }
    Some(resource)
}

/// The top level at `dest` was built on `l` into `gpu` (its name), its bytes' span `span`: if
/// the slots of `dest` do not show it yet (its first build), they show it once `l`'s
/// submission has finished ([`Remake`]), the empty top level until then; else they keep what
/// it holds now.
fn shown_built(
    l: &HostList,
    dest: u64,
    resource: &ID3D12Resource,
    gpu: u64,
    span: &Option<Arc<Span>>,
    holds: &Option<Arc<Holds>>,
) {
    {
        let mut s = heap_slots();
        if let Some(s) = s.as_mut()
            && s.built.get(&dest).is_some_and(|b| b.gpu == gpu)
        {
            // Built in place: the slots show this buffer already, and keep what it holds now
            // (the bottom levels of before go once the submissions running now have finished;
            // a list that binds the slots keeps them too, `heap_structures`).
            let shown = s.built.get_mut(&dest).into_iter().chain(
                s.by_handle.values_mut().filter(|(t, _)| *t == dest).filter_map(|(_, now)| now.as_mut()),
            );
            for now in shown.filter(|n| n.gpu == gpu) {
                if let Some(old) = std::mem::replace(&mut now.holds, holds.clone()) {
                    crate::host::retire(old);
                }
                if let Some(old) = std::mem::replace(&mut now.span, span.clone()) {
                    crate::host::retire(old);
                }
            }
            return;
        }
    }
    let shown = Shown { resource: resource.clone(), gpu, span: span.clone(), holds: holds.clone() };
    l.defer_host(move || {
        H[H_RETIRED].fetch_add(1, Ordering::Relaxed);
        crate::host::retire(Remake { dest, shown: Some(shown.clone()) });
    });
}

/// Dropped when the submission that builds a top level has finished: the slots of `dest` show it.
struct Remake {
    dest: u64,
    shown: Option<Shown>,
}

impl Drop for Remake {
    fn drop(&mut self) {
        let Some(shown) = self.shown.take() else { return };
        H[H_RUN].fetch_add(1, Ordering::Relaxed);
        let handles: Vec<u64> = {
            let mut s = heap_slots();
            let s = s.get_or_insert_with(Slots::default);
            let gpu = shown.gpu;
            if let Some(old) = s.built.insert(self.dest, shown) {
                crate::host::retire(old);
            }
            s.by_handle
                .iter()
                .filter(|(_, (title, now))| *title == self.dest && now.as_ref().is_none_or(|n| n.gpu != gpu))
                .map(|(&h, _)| h)
                .collect()
        };
        // Only a slot that still holds a view of this top level: one the title wrote with
        // another view since leaves the registry.
        let (now, stale): (Vec<u64>, Vec<u64>) =
            handles.into_iter().partition(|&h| crate::descriptor::structure_view_at(h) == Some(self.dest));
        if !stale.is_empty() {
            let mut s = heap_slots();
            if let Some(s) = s.as_mut() {
                for h in &stale {
                    if let Some((_, Some(old))) = s.by_handle.remove(h) {
                        crate::host::retire(old);
                    }
                }
            }
        }
        for handle in now {
            crate::descriptor::remake(handle, crate::descriptor::host::By::Write);
        }
    }
}

/// At a bind of a program that picks structures from the view heap (`shader_replace`, a
/// `.views` file's `heap` line) on `list`: the slots made before the host side was ready are
/// made, and the list keeps what every slot shows and the structure at its title address now
/// (an in-place rebuild changes what a top level holds). False before [`Ready`] is made: the
/// dispatch is dropped (counted for `hash`).
pub(crate) fn heap_structures(list: &HostList, hash: &str) -> bool {
    if made().is_none() || held() {
        count(hash, P_DROPPED);
        return false;
    }
    list.note_rt_read();
    H[H_DISPATCHES].fetch_add(1, Ordering::Relaxed);
    // A slot the title wrote with another view since is let go of here.
    let entries: Vec<(u64, u64)> = heap_slots()
        .as_ref()
        .map(|s| s.by_handle.iter().map(|(&h, &(t, _))| (h, t)).collect())
        .unwrap_or_default();
    let stale: Vec<u64> = entries
        .iter()
        .filter(|&&(h, t)| crate::descriptor::structure_view_at(h) != Some(t))
        .map(|&(h, _)| h)
        .collect();
    let unmade: Vec<u64> = {
        let mut s = heap_slots();
        let s = s.get_or_insert_with(Slots::default);
        for h in &stale {
            if let Some((_, Some(old))) = s.by_handle.remove(h) {
                crate::host::retire(old);
            }
        }
        s.by_handle.iter().filter(|(_, (_, now))| now.is_none()).map(|(&h, _)| h).collect()
    };
    for handle in unmade {
        crate::descriptor::remake(handle, crate::descriptor::host::By::Write);
    }
    let mut titles: Vec<u64> = Vec::new();
    let mut shown = 0usize;
    if let Some(s) = heap_slots().as_ref() {
        for (title, now) in s.by_handle.values() {
            if let Some(now) = now {
                shown += 1;
                list.keep(&now.resource);
                keep_span(list, &now.span);
                if let Some(holds) = &now.holds {
                    keep_holds(list, holds);
                }
            }
            if !titles.contains(title) {
                titles.push(*title);
            }
        }
    }
    if let Some(m) = map_read().as_ref() {
        for title in &titles {
            if let Some(s) = m.get(title).filter(|s| s.top) {
                list.keep(&s.resource);
                keep_span(list, &s.span);
                if let Some(holds) = &s.holds {
                    keep_holds(list, holds);
                }
            }
        }
    }
    if shown == 0 {
        H[H_NONE_SHOWN].fetch_add(1, Ordering::Relaxed);
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            tracing::warn!(
                hash,
                "host ray tracing: a program that picks structures from the view heap is dispatched while no heap slot \
                 shows a structure: a slot its records name holds no structure view of the layer's"
            );
        });
    }
    true
}

/// The slots showing a host top level and the empty one, and the [`H`] counts.
#[cfg(feature = "diagnostics")]
fn heap_counts() -> [u64; 7] {
    let (mut host, mut empty) = (0u64, 0u64);
    let empty_gpu = made().map(|r| r.empty_gpu);
    if let Some(s) = heap_slots().as_ref() {
        for (_, now) in s.by_handle.values() {
            match now {
                Some(n) if Some(n.gpu) == empty_gpu => empty += 1,
                Some(_) => host += 1,
                None => {}
            }
        }
    }
    let h = |i: usize| H[i].load(Ordering::Relaxed);
    [host, empty, h(H_RETIRED), h(H_RUN), h(H_UNREADY), h(H_DISPATCHES), h(H_NONE_SHOWN)]
}

/// The pool's address ([`SLOT_POOL`]); `None` before [`Ready`] is made.
pub(crate) fn pool() -> Option<u64> {
    opt::pool_asked();
    Some(made()?.copies.gpu)
}

/// The host address of the sites' counters (`larp_shader::emit::sites::SLOT_RT_COUNTS`).
pub(crate) fn counters() -> Option<u64> {
    made().map(|r| r.counts_gpu)
}

/// A listed program bound with its walks (its translation without queries).
pub(crate) fn walks_bound(hash: &str) {
    count(hash, P_WALKS_BOUND);
    if opt::said_here(opt::SAID_BOUND, hash) {
        return;
    }
    static SAID: Mutex<Vec<String>> = Mutex::new(Vec::new());
    let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
    if !said.iter().any(|h| h == hash) {
        said.push(hash.to_owned());
        tracing::warn!(hash, "host ray tracing: a program with query sites runs with its walks (its translation says why)");
    }
}

/// A program that reads title memory by address and traces no host structure is bound for a
/// dispatch: one of the title's programs with a node test that is neither in the site table
/// nor replaced, whose walks read title memory where nothing
/// builds a structure. The first of each program is said once; diagnostics builds count the
/// dispatches by program for the report.
///
/// False: the dispatch is dropped ([`drop_unbuilt`]). Its walks read node memory that no
/// build ever writes in the console's layout (the host builds its own structures, and under
/// `LARP_RT=off` nothing builds at all), and on AMD such a walk can run without end: the
/// device removed 0x887A0006 in 6d7fe7745ab9c6d8 (RaytraceVBuffer_..._WithFar) right after
/// this program was said (2026-12-12). Its effect is lost either way: what it would have
/// traced is not there.
pub(crate) fn walks_unbuilt(hash: &str) -> bool {
    let run = !drop_unbuilt();
    if !run {
        dropped_unbuilt(hash, 0, "its walks of the console's structures, which nothing builds");
    } else if !opt::said_here(opt::SAID_UNBUILT, hash) {
        static SAID: Mutex<Vec<String>> = Mutex::new(Vec::new());
        let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
        if !said.iter().any(|h| h == hash) {
            said.push(hash.to_owned());
            tracing::warn!(
                hash,
                "host ray tracing: a program runs with its walks of the console's structures, which nothing builds"
            );
        }
    }
    #[cfg(feature = "diagnostics")]
    {
        let mut u = UNBUILT.lock().unwrap_or_else(|e| e.into_inner());
        match u.iter_mut().find(|e| e.0 == hash) {
            Some(e) => e.1 += 1,
            None => u.push((hash.to_owned(), 1)),
        }
    }
    run
}

/// [`walks_unbuilt`]'s dispatches since the last report: program, count.
#[cfg(feature = "diagnostics")]
static UNBUILT: Mutex<Vec<(String, u64)>> = Mutex::new(Vec::new());

// ---- the hooks ----

/// Reads a `T` of title memory (VEH-guarded in-place copy first to avoid
/// `ReadProcessMemory` kernel transitions in hot RT build jobs).
#[inline]
fn read<T: Copy + Default>(at: u64) -> Option<T> {
    if at == 0 {
        return None;
    }
    if let Some(v) = opt::windowed(at) {
        return Some(v);
    }
    let mut v = T::default();
    // SAFETY: `v` is plain data of that many bytes; `copy_known` is VEH-guarded.
    if crate::safecopy::copy_known(at as *const u8, (&raw mut v).cast::<u8>(), size_of::<T>()) {
        return Some(v);
    }
    let bytes = unsafe { std::slice::from_raw_parts_mut((&raw mut v).cast::<u8>(), size_of::<T>()) };
    crate::host::read_into(at as *const u8, bytes).then_some(v)
}

/// One structure of a call, as the host builds it.
struct Job {
    dest: u64,
    top: bool,
    flags: u32,
    count: u32,
    /// Bottom level: the geometry descriptions (host addresses).
    geometries: Vec<D3D12_RAYTRACING_GEOMETRY_DESC>,
    /// Bottom level: packed index buffers to decode (geometry, source, triangles, corner swap, ib bytes).
    decodes: Vec<(usize, (u64, u64), u32, bool, u32)>,
    /// Bottom level: quantised positions (vertex format 16) to decode (geometry, source of the
    /// header and vertices, vertices, stride).
    positions: Vec<(usize, (u64, u64), u32, u32)>,
    /// Bottom level: each geometry's 3x4 transform (geometry, title address, its 48 bytes as
    /// read at the call), put in the list's upload memory where the build reads it
    /// ([`place_transforms`]). The title writes a transform only where it makes the record
    /// that holds it (`rt_MakeBvhRecord_Prebuild`, `rt_make_blob_bvh_record`,
    /// `rt_bvh_record_copy`), before it hands the record to the call, in memory of the
    /// coherent heap no object holds; nothing on the GPU but the builder reads it.
    transforms: Vec<(usize, u64, [u32; 12])>,
    /// Top level: the title's instance array (host address, its bias from 16 bytes).
    instances: Option<(u64, u32)>,
    /// Top level: its instance array's range ([`instance_array`]).
    array: Option<Arc<Range>>,
    /// The host's sizes of the structure, built in full ([`size_job`]).
    info: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO,
    /// Top-level `ALLOW_UPDATE` prebuild sizes cached for `LARP_PTLAS=1`.
    ptlas_info: Option<D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO>,
    /// A build's: the [`Block`] its destination lies in ([`placed`]). `None` for a rehydrate's
    /// (a prebuilt structure, in a [`Slab`]).
    block: Option<ID3D12Resource>,
    /// A build's in a reserved block: the span of its destination's bytes, and the bytes it was
    /// taken for ([`placed`]).
    span: Option<(Arc<Span>, u64)>,
    /// Total destination block capacity in bytes for both sparse and whole `Block` placements.
    dest_capacity: Option<u64>,
    /// A build's: its range of the title's scratch buffer, the host address,
    /// the bytes, and the owning card buffer ([`title_scratch`]). `None` for
    /// a rehydrate's: the title gives a rehydrate no scratch, and the layer's
    /// own is used.
    scratch: Option<(u64, u64, ID3D12Resource)>,
    /// Where the title asks for the structure's compacted size (its post-build
    /// descriptions' destinations).
    posts: Vec<u64>,
    /// Top level: the title's instance descriptions as read at the call, for the report.
    #[cfg(feature = "diagnostics")]
    described: Vec<[u32; 16]>,
    /// Bottom level: where each geometry's triangles are in title memory, for the report.
    #[cfg(feature = "diagnostics")]
    sources: Vec<Source>,
}

struct SpanCache<T> {
    seq: u64,
    entries: [Option<(T, u64, u64, u64)>; 4],
    next: usize,
}

impl<T> Default for SpanCache<T> {
    fn default() -> Self {
        Self { seq: 0, entries: [None, None, None, None], next: 0 }
    }
}

impl<T: Clone> SpanCache<T> {
    fn get_with(
        &mut self,
        seq: u64,
        at: u64,
        len: u64,
        lookup: impl FnOnce(u64, u64) -> Option<(T, u64, u64, u64)>,
    ) -> Option<T> {
        if seq != self.seq {
            self.entries = [None, None, None, None];
            self.seq = seq;
        }
        let end = at.checked_add(len.max(1))?;
        for entry in self.entries.iter().flatten() {
            if entry.1 <= at && at < entry.2 && end <= entry.3 {
                return Some(entry.0.clone());
            }
        }
        let (value, from, until, span_end) = lookup(at, len)?;
        if until > from {
            self.entries[self.next] = Some((value.clone(), from, until, span_end));
            self.next = (self.next + 1) & 3;
        }
        Some(value)
    }
}

type ShadowCache = SpanCache<Arc<crate::shadow::Shadow>>;

impl ShadowCache {
    #[inline]
    fn find(&mut self, at: u64, len: u64) -> Option<Arc<crate::shadow::Shadow>> {
        self.get_with(crate::shadow::opened(), at, len, crate::shadow::find_with_span)
    }
}

/// In place of the DLL's `BuildRaytracingAccelerationStructureBatched2X(list, count, descs)`:
/// the title's asks for compacted sizes (the descriptions' post-build information) are
/// answered from the host structures.
///
/// Each structure is built at its destination, in the block of the title's structure memory
/// it lies in, when its host size fits the range the title gave it ([`placed`], decided here,
/// where no lock of the layer is held: the arena's entries take a lock of the title's), with
/// the scratch the title gave it ([`title_scratch`]).
pub(crate) fn built(list: usize, count: u32, descs: *const u8) {
    let count = u64::from(count.min(4096));
    if off() {
        ready();
        answer_off(list, count, descs as u64);
        return;
    }
    let Some(ready) = ready() else { return };
    C[C_CALL_BUILDS].fetch_add(1, Ordering::Relaxed);
    // Every description's destination (+0x00) and scratch address (+0x28): each build's
    // scratch range ends where the next of the call begins, and duplicate non-zero
    // destinations stay on the serial loop to preserve exact side-effect order.
    let dests: Vec<u64> = (0..count).map(|i| read::<u64>(descs as u64 + i * 80).unwrap_or(0)).collect();
    let scratches: Vec<u64> = (0..count).map(|i| read::<u64>(descs as u64 + i * 80 + 0x28).unwrap_or(0)).collect();
    let ordered_scratches = ordered_scratch_addresses(&scratches);
    let mut shadows = ShadowCache::default();
    let mut jobs = Vec::new();
    let place_job = |shadows: &mut ShadowCache,
                     i: usize,
                     mut job: Job,
                     standing: Option<u64>,
                     jobs: &mut Vec<Job>| {
        let (need, what) = match standing {
            Some(size) => (size, "an update"),
            None if job.flags & 0x20 != 0 => (job.info.ResultDataMaxSizeInBytes, "an update with no structure, a full build"),
            None => (job.info.ResultDataMaxSizeInBytes, "a build"),
        };
        let dest = job.dest;
        let placed_res = {
            let _z = larp_tracy::zone!("rt built: placed", "{need} B top={}", job.top);
            if job.top
                && let Some(allow_info) = job.ptlas_info
            {
                placed_top_ptlas(dest, need, allow_info.ResultDataMaxSizeInBytes, what)
            } else {
                placed(dest, need, job.top, what).map(|p| (p, need))
            }
        };
        let Some((placement, mapped_need)) = placed_res else { return };
        let scratch = {
            let _z = larp_tracy::zone!("rt built: title_scratch");
            title_scratch(shadows, dest, scratches[i], &ordered_scratches)
        };
        let Some(scratch) = scratch else { return };
        if let Placement::Block(block, span, capacity) = placement {
            job.block = Some(block);
            job.span = span.map(|s| (s, mapped_need));
            job.dest_capacity = Some(capacity);
        }
        job.scratch = Some(scratch);
        jobs.push(job);
    };
    if !can_batch_built_dests(&dests) {
        for (idx, &dest) in dests.iter().enumerate() {
            if dest == 0 {
                continue;
            }
            let d = descs as u64 + (idx as u64) * 80;
            let posts = post_asks(d);
            let made = {
                let _z = larp_tracy::zone!("rt built: job");
                job(&mut shadows, dest, d + 8)
            };
            if let Some(mut job) = made {
                job.posts = posts;
                {
                    let _z = larp_tracy::zone!("rt built: size_job");
                    size_job(ready, &mut job);
                }
                // An update writes where its source stands and needs the source's bytes (D3D12: "the
                // memory requirement for the output acceleration structure is the same as in the
                // input"), not a full build's: the title updates a compacted structure in the range
                // it allocated at the compacted size. An update with no structure to update is made
                // a full build ([`record_jobs`]) and needs a full build's.
                let standing = (job.flags & 0x20 != 0)
                    .then(|| map_read().as_ref().and_then(|m| m.get(&dest)).filter(|s| s.top == job.top && s.updatable).map(|s| s.size))
                    .flatten();
                place_job(&mut shadows, idx, job, standing, &mut jobs);
            }
        }
    } else {
        let mut parsed: Vec<(usize, Job)> = Vec::with_capacity(dests.len());
        for (idx, &dest) in dests.iter().enumerate() {
            if dest == 0 {
                continue;
            }
            let d = descs as u64 + (idx as u64) * 80;
            let posts = post_asks(d);
            let made = {
                let _z = larp_tracy::zone!("rt built: job");
                job(&mut shadows, dest, d + 8)
            };
            if let Some(mut job) = made {
                job.posts = posts;
                parsed.push((idx, job));
            }
        }
        size_jobs(ready, &mut parsed);
        let has_updates = parsed.iter().any(|(_, j)| j.flags & 0x20 != 0);
        let standings: Vec<Option<u64>> = if has_updates {
            let m = map_read();
            parsed
                .iter()
                .map(|(_, job)| {
                    (job.flags & 0x20 != 0)
                        .then(|| m.as_ref().and_then(|m| m.get(&job.dest)).filter(|s| s.top == job.top && s.updatable).map(|s| s.size))
                        .flatten()
                })
                .collect()
        } else {
            Vec::new()
        };
        for (pos, (i, job)) in parsed.into_iter().enumerate() {
            let standing = standings.get(pos).copied().flatten();
            place_job(&mut shadows, i, job, standing, &mut jobs);
        }
    }
    record(list, jobs, false);
}

/// The scratch the title gave the build of the structure at `dest`: its address `at` in the
/// title's scratch buffer (`rt_BuildBvhBatch_dup` hands each build of a batch the next range
/// of it, on 256 bytes, of the size its prebuild returned, the host's), as the host address
/// of the buffer's copy, and the bytes to the next build's range in the same call (`all`, the
/// sorted scratch addresses) or to the buffer's end. The title's buffer is memory the card
/// owns (`gbuf_new_rw_transient`: the alias pool or the write-combined heap), whose copy is a
/// buffer in the card's memory with unordered access that nothing copies in or out
/// (`crate::shadow`, `owned_copy`), kept by the list it is used on; between batches that
/// reuse the buffer the title puts an unordered access barrier, as on the console. Refused,
/// counted (the record at `dest` ends), when the description names no scratch, the address
/// is in no memory the card owns, or its host address is not on 256 bytes.
fn title_scratch(shadows: &mut ShadowCache, dest: u64, at: u64, all: &[u64]) -> Option<(u64, u64, ID3D12Resource)> {
    let refuse = |why: usize| {
        C[why].fetch_add(1, Ordering::Relaxed);
        map().as_mut().and_then(|m| gone(m, dest));
        None
    };
    if at == 0 {
        return refuse(C_SCRATCH_NONE);
    }
    let Some(copy) = shadows.find(at, 1).filter(|c| c.owned()) else {
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| {
            tracing::warn!(
                at = format_args!("{at:#x}"),
                "host ray tracing: a build's scratch is not in memory the card owns; refused"
            );
        });
        return refuse(C_SCRATCH_NOT_OWNED);
    };
    let left = copy.left(at);
    let range = scratch_range(all, at, left);
    let gpu = copy.gpu(at);
    // D3D12 wants a build's scratch on 256 bytes; the title's are (its cursor steps by 256 from
    // its buffer's start), so the host's are when the copy begins where the title's buffer does.
    if !gpu.is_multiple_of(256) {
        return refuse(C_SCRATCH_UNALIGNED);
    }
    let buffer = copy.buffer.clone();
    COPIES.with(|c| c.borrow_mut().push((copy, at, range)));
    Some((gpu, range, buffer))
}

fn ordered_scratch_addresses(addresses: &[u64]) -> std::borrow::Cow<'_, [u64]> {
    if addresses.is_sorted() {
        return std::borrow::Cow::Borrowed(addresses);
    }
    let mut sorted = addresses.to_vec();
    sorted.sort_unstable();
    std::borrow::Cow::Owned(sorted)
}

fn scratch_range(sorted: &[u64], at: u64, left: u64) -> u64 {
    let after = sorted.partition_point(|&address| address <= at);
    sorted.get(after).map_or(left, |&next| (next - at).min(left))
}

/// The compacted-size asks of the 80-byte build description at `d`: its post-build
/// descriptions (count at +0x30, pointer at +0x38; each D3D12's 16 bytes, the destination
/// then the info type). Asks of another type are counted and not answered (the first of each
/// type said once).
fn post_asks(d: u64) -> Vec<u64> {
    let (Some(n), Some(at)) = (read::<u32>(d + 0x30), read::<u64>(d + 0x38)) else { return Vec::new() };
    let mut asks = Vec::new();
    for p in 0..u64::from(n.min(16)) {
        let (Some(dest), Some(kind)) = (read::<u64>(at + p * 16), read::<u32>(at + p * 16 + 8)) else { continue };
        if dest == 0 {
            continue;
        }
        if kind == D3D12_RAYTRACING_ACCELERATION_STRUCTURE_POSTBUILD_INFO_COMPACTED_SIZE.0 as u32 {
            C[C_POST_ASKED].fetch_add(1, Ordering::Relaxed);
            asks.push(dest);
            continue;
        }
        C[C_POST_OTHER_TYPE].fetch_add(1, Ordering::Relaxed);
        static SAID: Mutex<Vec<u32>> = Mutex::new(Vec::new());
        let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
        if !said.contains(&kind) {
            said.push(kind);
            tracing::warn!(
                kind,
                dest = format_args!("{dest:#x}"),
                "host ray tracing: the title asks for post-build information of a type other \
                 than the compacted size; not answered"
            );
        }
    }
    asks
}

/// Answers compacted-size requests on the same submission without recording a BVH build.
fn answer_off(list: usize, count: u64, descs: u64) {
    let asks: Vec<_> = (0..count)
        .map(|i| descs + i * 80)
        .filter(|&d| read::<u64>(d).is_some_and(|dest| dest != 0))
        .flat_map(post_asks)
        .collect();
    if asks.is_empty() {
        return;
    }
    let done = crate::list::with_recording(list as crate::object::This, |l, _| {
        for dest in asks {
            if crate::pieces::holds(dest, 8) {
                crate::pieces::refused(crate::pieces::Refused::PostBuild, dest, 8);
                continue;
            }
            if !crate::regions::owned(dest as usize, 8) {
                C[C_POST_NO_COPY].fetch_add(1, Ordering::Relaxed);
                continue;
            }
            crate::bufobj::destination(dest as usize, 8);
            l.defer_write(dest as *mut u8, crate::queue::Written::Value(OFF_SIZE), 8);
            OFF_SLOTS.lock().unwrap_or_else(|e| e.into_inner()).insert(dest);
            C[C_POST_GIVEN].fetch_add(1, Ordering::Relaxed);
        }
    });
    if done.is_none() {
        C[C_NO_LIST].fetch_add(1, Ordering::Relaxed);
    }
}

fn can_batch_built_dests(dests: &[u64]) -> bool {
    if dests.len() < 16 {
        return false;
    }
    let mut seen = crate::host::FastSet::with_capacity_and_hasher(dests.len(), Default::default());
    for &dest in dests {
        if dest != 0 && !seen.insert(dest) {
            return false;
        }
    }
    true
}

fn size_items_parallel<T: Send + 'static>(
    items: &mut Vec<T>,
    work_fn: impl Fn(&mut T) + Send + Sync + 'static,
) {
    if items.len() >= 16 {
        let chunk_size = (items.len() / 5).max(4);
        let mut work: Vec<(usize, Vec<T>)> = Vec::new();
        let mut rest = std::mem::take(items);
        let mut idx = 0usize;
        while !rest.is_empty() {
            let take = chunk_size.min(rest.len());
            let tail = rest.split_off(take);
            work.push((idx, rest));
            rest = tail;
            idx += 1;
        }
        let slots: Arc<Vec<Mutex<Option<Vec<T>>>>> =
            Arc::new((0..work.len()).map(|_| Mutex::new(None)).collect());
        let slots_out = slots.clone();
        let work_fn = Arc::new(work_fn);
        crate::shadow::wide_for_each(work, move |(slot, mut chunk)| {
            let _z = larp_tracy::zone!("rt built: size_job");
            for item in &mut chunk {
                work_fn(item);
            }
            *slots_out[slot].lock().unwrap_or_else(|e| e.into_inner()) = Some(chunk);
        });
        for slot in slots.iter() {
            if let Some(chunk) = slot.lock().unwrap_or_else(|e| e.into_inner()).take() {
                items.extend(chunk);
            }
        }
    } else {
        let _z = larp_tracy::zone!("rt built: size_job");
        for item in items.iter_mut() {
            work_fn(item);
        }
    }
}

fn size_jobs(ready: &'static Ready, parsed: &mut Vec<(usize, Job)>) {
    size_items_parallel(parsed, move |(_, job)| size_job(ready, job));
}

/// In place of the DLL's `RehydrateRaytracingAccelerationStructureBatched2X(list, count, descs,
/// cpu)`: full builds from the descriptions' inputs. Diagnostics builds also count the opaque
/// bits of the dehydrated leaves against the geometries' flags ([`leaf_flags`]).
pub(crate) fn rehydrated(list: usize, count: u32, descs: *const u8, cpu: *const u64) {
    if off() {
        ready();
        return;
    }
    let Some(ready) = ready() else { return };
    C[C_CALL_REHYDRATES].fetch_add(1, Ordering::Relaxed);
    #[cfg(not(feature = "diagnostics"))]
    let _ = cpu;
    let mut shadows = ShadowCache::default();
    // (the description's index, its address, its destination)
    let dests: Vec<(u64, u64, u64)> = (0..u64::from(count.min(4096)))
        .filter_map(|i| {
            let d = descs as u64 + i * 48;
            read::<u64>(d).filter(|&a| a != 0).map(|dest| (i, d, dest))
        })
        .collect();
    // A rehydrate where a structure stands: the title rehydrates a blob again while its
    // resource is loaded (or names one where its memory was not seen taken back).
    let over = map_read().as_ref().map_or(0, |m| dests.iter().filter(|e| m.contains_key(&e.2)).count());
    C[C_REHYDRATE_OVER].fetch_add(over as u64, Ordering::Relaxed);
    let mut parsed: Vec<(usize, Job)> = Vec::with_capacity(dests.len());
    let fast_build = rehydrate_fast_build();
    let compact_prebuilt = compact_prebuilt_rt();
    for (i, d, dest) in dests {
        if let Some(mut job) = job(&mut shadows, dest, d + 8) {
            job.flags = rehydrate_flags(job.flags, job.top, compact_prebuilt);
            if fast_build {
                job.flags = apply_rehydrate_fast_build(job.top, job.flags);
            }
            parsed.push((i as usize, job));
        }
    }
    size_jobs(ready, &mut parsed);
    let mut jobs = Vec::with_capacity(parsed.len());
    for (i, job) in parsed {
        #[cfg(feature = "diagnostics")]
        leaf_flags(&job, descs as u64 + (i as u64) * 48, cpu as u64, i as u64);
        #[cfg(not(feature = "diagnostics"))]
        let _ = i;
        jobs.push(job);
    }
    record(list, jobs, true);
}

struct DeferredCopy {
    ready: &'static Ready,
    recorded: Recorded,
    prev_live_slot: Option<Arc<Mutex<Option<LiveBottom>>>>,
    bump_bottoms_on_bind: bool,
    dest: u64,
    top: bool,
    build_gen: u64,
    armed: bool,
    from_resource: ID3D12Resource,
    resource: ID3D12Resource,
    from_gpu: u64,
    gpu: u64,
    how: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_COPY_MODE,
    from_span: Option<Arc<Span>>,
    span: Option<Arc<Span>>,
    from_lease: Option<Arc<Lease>>,
    lease: Option<Arc<Lease>>,
    from_range: Option<Arc<Range>>,
    range: Option<Arc<Range>>,
    old: Option<Structure>,
}

impl Drop for DeferredCopy {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        if let Some(old) = self.old.take() {
            crate::host::retire(old);
        }
        if !self.recorded.is_recorded() {
            let removed = map().as_mut().and_then(|m| gone_if_gen(m, self.dest, self.build_gen));
            if let Some(removed) = removed {
                crate::host::retire(removed);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn prepare_copied(
    ready: &'static Ready,
    dest: u64,
    source: u64,
    source_gpu: u64,
    source_top: bool,
    compact: Option<u64>,
    size: u64,
    resource: ID3D12Resource,
    gpu: u64,
    span: Option<Arc<Span>>,
    lease: Option<Arc<Lease>>,
    sync_list: Option<&HostList>,
) -> Option<DeferredCopy> {
    let mut m = map();
    let m = m.get_or_insert_with(BTreeMap::new);
    let Some(from) = m.get(&source) else {
        C[C_COPY_WITHOUT].fetch_add(1, Ordering::Relaxed);
        gone(m, dest);
        return None;
    };
    let (from_gpu, top, holds) = (from.gpu, from.top, from.holds.clone());
    let (build_flags, geom_sig) = (from.build_flags, from.geom_sig);
    // A compacted structure takes updates as its source did (D3D12 keeps in it what an
    // update needs while ALLOW_UPDATE is set, and an update's output needs its input's
    // bytes: the title updates it in place, in the range of the compacted size) and is not
    // compacted again; a clone keeps the source's flags and compacted size.
    let (updatable, compactable, compacted, updated) = match compact {
        Some(_) => (from.updatable, false, None, None),
        None => (from.updatable, from.compactable, from.compacted.clone(), from.updated.clone()),
    };
    if let Some(n) = compact {
        C[C_COMPACTED].fetch_add(1, Ordering::Relaxed);
        C[C_COMPACTED_FROM].fetch_add(from.size, Ordering::Relaxed);
        C[C_COMPACTED_TO].fetch_add(n, Ordering::Relaxed);
    }
    let (from_resource, from_span) = (from.resource.clone(), from.span.clone());
    let from_lease = from.lease.clone();
    let (from_range, ranges) = (from.range.clone(), from.ranges.clone());
    // Sizing and recording take separate map locks. Never use a replacement
    // source with a destination sized for the previous structure.
    if from.gpu != source_gpu
        || from.top != source_top
        || compact.unwrap_or(from.size) != size
        || (compact.is_some() && (!from.compactable || from.compacted_size() != compact))
    {
        gone(m, dest);
        return None;
    }
    // The copy's positions: the destination's own range again where it holds them, else a
    // new one.
    let fits = |s: &Structure| s.range.as_ref().zip(from_range.as_ref()).is_some_and(|(d, f)| d.len >= f.len);
    let range = from_range.as_ref().and_then(|f| {
        let own = m.get(&dest).filter(|s| s.top == top && fits(s)).and_then(|s| s.range.clone());
        own.or_else(|| allocate(f.len, f.triangles, f.array))
    });
    if top && from_range.is_some() && range.is_none() {
        // No room for the instance array: no host structure.
        gone(m, dest);
        return None;
    }
    let how = if compact.is_some() {
        D3D12_RAYTRACING_ACCELERATION_STRUCTURE_COPY_MODE_COMPACT
    } else {
        D3D12_RAYTRACING_ACCELERATION_STRUCTURE_COPY_MODE_CLONE
    };
    let earlier = if top { earlier_of(m.get(&dest)) } else { Vec::new() };
    let new_key = bottom_key(gpu, &resource, range.as_ref(), span.as_ref());
    let old_vis = if !top && sync_list.is_none() {
        m.get(&dest).and_then(visible_live_bottom)
    } else {
        None
    };
    let (in_place_ready, keep_prev_live, bump_bottoms_on_bind) =
        classify_bottom_visibility(top, sync_list.is_some(), new_key, old_vis.as_ref().map(LiveBottom::key));
    let prev_live_slot = keep_prev_live.then(|| Arc::new(Mutex::new(old_vis)));
    let recorded = match sync_list {
        Some(l) => Recorded::on(l),
        None => Recorded::pending(),
    };
    let build_gen = BUILD_GEN.fetch_add(1, Ordering::Relaxed);
    let old = put(
        m,
        dest,
        Structure {
            recorded: recorded.clone(),
            in_place_ready,
            prev_live: prev_live_slot.clone(),
            build_gen,
            earlier,
            resource: resource.clone(),
            gpu,
            size,
            lease: lease.clone(),
            span: span.clone(),
            top,
            updatable,
            build_flags,
            geom_sig,
            holds,
            range: range.clone(),
            ranges,
            compactable,
            compacting: false,
            compacted,
            updated,
        },
    );
    if old.as_ref().is_some_and(|s| s.top) {
        ptlas::note(dest, None);
    }
    C[C_COPIES].fetch_add(1, Ordering::Relaxed);
    #[cfg(feature = "diagnostics")]
    if top {
        with(&TOPS, |m| {
            if let Some(d) = m.get(&source).cloned() {
                m.insert(dest, d);
            }
        });
    } else {
        with(&MADE, |m| {
            let geometries = m.get(&source).map(|f| f.geometries.clone()).unwrap_or_default();
            m.insert(dest, Made { how: format!("copied from {source:#x}"), geometries });
        });
    }
    Some(DeferredCopy {
        ready,
        recorded,
        prev_live_slot,
        bump_bottoms_on_bind,
        dest,
        top,
        build_gen,
        armed: true,
        from_resource,
        resource,
        from_gpu,
        gpu,
        how,
        from_span,
        span,
        from_lease,
        lease,
        from_range,
        range,
        old,
    })
}

fn record_copied_on(l: &HostList, state: &mut crate::draw::State, mut c: DeferredCopy) {
    let Ok(l4) = l.list.cast::<ID3D12GraphicsCommandList4>() else {
        return;
    };
    for held in c.from_lease.iter().chain(c.lease.iter()) {
        l.hold(Box::new(held.clone()));
    }
    // Scoped UAV barriers for CopyRaytracingAccelerationStructure + optional pool copy
    // so unrelated graphics/compute UAVs are not serialized across the GPU: always
    // `from`, `dest` when distinct from `from` (ordering against prior reads/writes
    // to a reused destination buffer on the same list), and `pool` when the positions
    // copy dispatch runs (RAW/WAR on `ready.copies._pool`).
    let copy_positions = c.from_range.is_some() && c.range.is_some();
    let (pre_targets, pre_len) = pre_copy_uav_targets(
        &c.from_resource,
        &c.resource,
        copy_positions.then_some(&c.ready.copies._pool),
    );
    let pre_barriers = pre_targets.map(pool_uav_barrier);
    // SAFETY: an open list; both structures (and the process-lifetime positions pool)
    // live while the list holds them.
    l.note_rt_write();
    if c.recorded.bind(l) {
        if let Some(slot) = &c.prev_live_slot
            && let Some(prev) = slot.lock().unwrap_or_else(|e| e.into_inner()).take()
        {
            l.hold(Box::new(prev));
        }
        if c.bump_bottoms_on_bind && !c.top {
            BOTTOMS.fetch_add(1, Ordering::Release);
        }
    }
    unsafe {
        l4.ResourceBarrier(&pre_barriers[..pre_len]);
        l4.CopyRaytracingAccelerationStructure(c.gpu, c.from_gpu, c.how);
    }
    if let (Some(f), Some(r)) = (&c.from_range, &c.range) {
        let copies = &c.ready.copies;
        copies.copy.bind(l);
        let quads = (f.len / 16) as u32;
        let groups = quads.div_ceil(64).clamp(1, MOST_GROUPS);
        // SAFETY: an open list; the pool lives as long as the process, both ranges while
        // the list holds them.
        unsafe {
            let constants = [f.at as u32, r.at as u32, quads, groups * 64];
            l.list.SetComputeRoot32BitConstants(0, 4, constants.as_ptr().cast(), 0);
            l.list.SetComputeRootUnorderedAccessView(1, copies.gpu);
            l.list.Dispatch(groups, 1, 1);
        }
        l.hold(Box::new([f.clone(), r.clone()]));
        state.host_compute_lost();
        POS[X_COPIED].fetch_add(1, Ordering::Relaxed);
    }
    // SAFETY: an open list; targeted UAV barriers on the written AS (and positions pool if copied).
    unsafe {
        if copy_positions {
            l4.ResourceBarrier(&[pool_uav_barrier(&c.resource), pool_uav_barrier(&c.ready.copies._pool)]);
        } else {
            l4.ResourceBarrier(&[pool_uav_barrier(&c.resource)]);
        }
    }
    l.keep(&c.from_resource);
    l.keep(&c.resource);
    keep_span(l, &c.from_span);
    keep_span(l, &c.span);
    if let Some(old) = c.old.take() {
        l.hold(Box::new(old));
    }
    c.armed = false;
}

/// In place of the DLL's `CopyRaytracingAccelerationStructure(list, dest, source, mode)`: a
/// copy in the compacting mode (D3D12's, 1) of a source built with `ALLOW_COMPACTION` whose
/// compacted size the card has written compacts the host structure to that size; any other
/// copy is a clone, counted by why. The copy is made at its destination, in its block, when
/// its size fits the range the title gave it ([`placed`]).
pub(crate) fn copied(list: usize, dest: u64, source: u64, mode: u32) {
    if off() {
        ready();
        return;
    }
    let Some(ready) = ready() else { return };
    const COMPACT: u32 = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_COPY_MODE_COMPACT.0 as u32;
    const CLONE: u32 = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_COPY_MODE_CLONE.0 as u32;
    C[C_CALL_COPIES].fetch_add(1, Ordering::Relaxed);
    // A self-clone leaves the structure in place. DXR copies require disjoint ranges.
    if mode == CLONE && dest == source {
        return;
    }
    if mode != COMPACT && mode != CLONE {
        C[C_COPY_OTHER_MODE].fetch_add(1, Ordering::Relaxed);
        static SAID: Mutex<Vec<u32>> = Mutex::new(Vec::new());
        let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
        if !said.contains(&mode) {
            said.push(mode);
            tracing::warn!(
                mode,
                "host ray tracing: a structure copy of a mode other than clone and compact; made as a clone"
            );
        }
    }
    // The compacted size when this copy compacts, read once (the card writes it), and the
    // bytes the copy needs: the map is not held over the title's arena entries ([`placed`]).
    let sized = map_read().as_ref().and_then(|m| m.get(&source)).map(|from| {
        let compact = (mode == COMPACT)
            .then(|| {
                if !from.compactable {
                    C[C_COMPACT_UNFLAGGED].fetch_add(1, Ordering::Relaxed);
                    return None;
                }
                let n = from.compacted_size();
                if n.is_none() {
                    C[C_COMPACT_UNREAD].fetch_add(1, Ordering::Relaxed);
                }
                n
            })
            .flatten();
        (compact, compact.unwrap_or(from.size), from.top, from.gpu)
    });
    let Some((compact, size, source_top, source_gpu)) = sized else {
        C[C_COPY_WITHOUT].fetch_add(1, Ordering::Relaxed);
        map().as_mut().and_then(|m| gone(m, dest));
        return;
    };
    // At the destination, in its block, when it fits the range the title gave it.
    let Some(placement) = placed(dest, size, source_top, if compact.is_some() { "a compaction copy" } else { "a copy" }) else {
        return;
    };
    let (resource, gpu, span, lease) = match placement {
        Placement::Block(block, span, _) => (block, dest, span, None),
        Placement::Slab => {
            let Some(lease) = Lease::take(size).map(Arc::new) else {
                map().as_mut().and_then(|m| gone(m, dest));
                return;
            };
            (lease.resource.clone(), lease.gpu, None, Some(lease))
        }
    };
    let title_list = list as crate::object::This;
    if !source_top && rt_defer_coalesce_enabled() && crate::list::can_defer_external(title_list) {
        let Some(payload) = prepare_copied(
            ready,
            dest,
            source,
            source_gpu,
            source_top,
            compact,
            size,
            resource,
            gpu,
            span,
            lease,
            None,
        ) else {
            return;
        };
        if let Err(payload) = crate::list::defer_external_with(
            title_list,
            &[],
            payload,
            |back_list, payload| {
                if crate::list::with_recording(back_list, |l, state| record_copied_on(l, state, payload)).is_none() {
                    C[C_NO_LIST].fetch_add(1, Ordering::Relaxed);
                }
            },
        ) && crate::list::with_recording(title_list, |l, state| record_copied_on(l, state, payload)).is_none()
        {
            C[C_NO_LIST].fetch_add(1, Ordering::Relaxed);
        }
        return;
    }
    let done = crate::list::with_recording(title_list, |l, state| {
        if l.list.cast::<ID3D12GraphicsCommandList4>().is_err() {
            map().as_mut().and_then(|m| gone(m, dest));
            return;
        }
        if let Some(payload) = prepare_copied(
            ready,
            dest,
            source,
            source_gpu,
            source_top,
            compact,
            size,
            resource,
            gpu,
            span,
            lease,
            Some(l),
        ) {
            record_copied_on(l, state, payload);
        }
    });
    if done.is_none() {
        C[C_NO_LIST].fetch_add(1, Ordering::Relaxed);
    }
}

/// The host form of the D3D12 inputs at `inputs` (type, flags, count, layout, pointer) for a
/// structure at `dest`; `None` (the structure loses any host structure it had) when refused.
fn job(shadows: &mut ShadowCache, dest: u64, inputs: u64) -> Option<Job> {
    let refuse = |r: Refusal| -> Option<Job> {
        r.count();
        map().as_mut().and_then(|m| gone(m, dest));
        None
    };
    let Header { top, flags, count, descs: at } = match header(inputs) {
        Ok(h) => h,
        Err(r) => return refuse(r),
    };
    let mut job = Job {
        dest,
        top,
        flags,
        count,
        geometries: Vec::new(),
        decodes: Vec::new(),
        positions: Vec::new(),
        transforms: Vec::new(),
        instances: None,
        array: None,
        info: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO::default(),
        ptlas_info: None,
        block: None,
        span: None,
        dest_capacity: None,
        scratch: None,
        posts: Vec::new(),
        #[cfg(feature = "diagnostics")]
        described: Vec::new(),
        #[cfg(feature = "diagnostics")]
        sources: Vec::new(),
    };
    if count == 0 {
        return Some(job);
    }
    if top {
        // 64-byte instance descriptions in title memory.
        let len = u64::from(count) * 64;
        let Some(copy) = shadows.find(at, len).filter(|c| c.left(at) >= len) else {
            return refuse(Refusal::NoCopy);
        };
        let gpu = copy.gpu(at);
        if gpu % 4 != 0 {
            return refuse(Refusal::Alignment);
        }
        job.instances = Some((gpu, (gpu & 15) as u32));
        #[cfg(feature = "diagnostics")]
        {
            let mut d = vec![[0u32; 16]; count.min(1 << 16) as usize];
            // SAFETY: plain data of that many bytes.
            let bytes = unsafe { std::slice::from_raw_parts_mut(d.as_mut_ptr().cast::<u8>(), d.len() * 64) };
            // Title memory holds the descriptions as the CPU wrote them, which is
            // what the build reads, also when the ring member is a buffer the GPU
            // owns (its shader writes come after the build): not a stale read.
            if crate::host::read_title(at as *const u8, bytes) {
                job.described = d;
            }
        }
        COPIES.with(|c| c.borrow_mut().push((copy, at, len)));
        return Some(job);
    }
    let mut copies = Vec::new();
    for i in 0..u64::from(count.min(MOST_GEOMETRIES)) {
        match geometry(shadows, at + i * 56, &mut copies) {
            Ok((g, decode, positions, transform, seen)) => {
                if let Some((source, triangles, swap, ib_bytes)) = decode {
                    job.decodes.push((job.geometries.len(), source, triangles, swap, ib_bytes));
                }
                if let Some((source, stride)) = positions {
                    // SAFETY: triangle descriptions (`geometry` makes only those).
                    let vertices = unsafe { g.Anonymous.Triangles.VertexCount };
                    job.positions.push((job.geometries.len(), source, vertices, stride));
                }
                if let Some((at, bytes)) = transform {
                    job.transforms.push((job.geometries.len(), at, bytes));
                }
                job.geometries.push(g);
                #[cfg(feature = "diagnostics")]
                job.sources.push(seen);
                #[cfg(not(feature = "diagnostics"))]
                let () = seen;
            }
            Err(r) => return refuse(r),
        }
    }
    COPIES.with(|c| c.borrow_mut().extend(copies));
    Some(job)
}

/// The host's sizes of `job` built in full (an update's scratch beside them), into
/// [`Job::info`]: the prebuild of the inputs the build will take, with the addresses the
/// build sets later (transforms, decoded indices and positions, the instances) present.
fn size_job(ready: &Ready, job: &mut Job) {
    let stand_in = ready.empty_gpu;
    let instances = if job.top && job.count > 0 { stand_in } else { 0 };
    // Keep `job.info` sized for `base_flags` (without forcing `ALLOW_UPDATE`) so
    // `ptlas::Decision::FallbackNormalFull` always has valid non-`ALLOW_UPDATE` sizes.
    let flags = job.flags & !0x20;
    if job.transforms.is_empty() && job.decodes.is_empty() && job.positions.is_empty() {
        let inputs = host_inputs(job.top, flags, job.count, &job.geometries, instances);
        if !opt::prebuild_known(&inputs, &job.geometries, &mut job.info) {
            // SAFETY: inputs whose descriptions live through the call; D3D12 reads no address.
            unsafe { ready.device.GetRaytracingAccelerationStructurePrebuildInfo(&inputs, &mut job.info) };
            opt::prebuild_asked(&job.info);
        }
    } else {
        let mut geometries = job.geometries.clone();
        for g in job.transforms.iter().map(|t| t.0) {
            geometries[g].Anonymous.Triangles.Transform3x4 = stand_in;
        }
        for g in job.decodes.iter().map(|d| d.0) {
            geometries[g].Anonymous.Triangles.IndexBuffer = stand_in;
        }
        for g in job.positions.iter().map(|p| p.0) {
            geometries[g].Anonymous.Triangles.VertexBuffer.StartAddress = stand_in;
        }
        let inputs = host_inputs(job.top, flags, job.count, &geometries, instances);
        if !opt::prebuild_known(&inputs, &geometries, &mut job.info) {
            // SAFETY: inputs whose descriptions live through the call; D3D12 reads no address.
            unsafe { ready.device.GetRaytracingAccelerationStructurePrebuildInfo(&inputs, &mut job.info) };
            opt::prebuild_asked(&job.info);
        }
    }
    if job.top && ready.ptlas_pass().is_some() {
        let allow_inputs = host_inputs(
            true,
            (flags & !ptlas::PERFORM_UPDATE) | ptlas::ALLOW_UPDATE,
            job.count,
            &job.geometries,
            instances,
        );
        let mut allow_info = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO::default();
        if !opt::prebuild_known(&allow_inputs, &job.geometries, &mut allow_info) {
            // SAFETY: plain top-level inputs; D3D12 reads no address.
            unsafe { ready.device.GetRaytracingAccelerationStructurePrebuildInfo(&allow_inputs, &mut allow_info) };
            opt::prebuild_asked(&allow_info);
        }
        job.ptlas_info = Some(allow_info);
    }
}

thread_local! {
    /// Host copies the jobs being made read, with the title range: brought up to date on the
    /// list the jobs are recorded on.
    static COPIES: std::cell::RefCell<Vec<(Arc<crate::shadow::Shadow>, u64, u64)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// The component bytes of a vertex format the host builds from (tier 1.1), `None` for
/// others.
fn component(format: u32) -> Option<u64> {
    match format {
        6 | 16 | 24 => Some(4),
        10 | 34 | 13 | 37 | 11 | 35 => Some(2),
        28 | 31 | 49 | 51 => Some(1),
        _ => None,
    }
}

/// The bytes of one vertex of a format [`component`] takes.
fn vertex_bytes(format: u32) -> u64 {
    match format {
        6 => 12,
        16 | 10 | 13 | 11 => 8,
        34 | 37 | 35 | 24 | 28 | 31 => 4,
        _ => 2,
    }
}

/// What [`geometry`] says of the title's side of a geometry: its [`Source`] in diagnostics
/// builds, nothing in others.
#[cfg(feature = "diagnostics")]
type Seen = Source;
#[cfg(not(feature = "diagnostics"))]
type Seen = ();

/// Geometries of one bottom level the host builds and sizes at most (the rest of a longer
/// list are not built).
const MOST_GEOMETRIES: u32 = 1 << 16;

/// The 24-byte D3D12 inputs at `at` (type, flags, count, layout, pointer) as the host takes
/// them: the level, the D3D12 build flags (the title's bits above them dropped), the count, the
/// title address of the instance or geometry descriptions. A layout other than an array is
/// refused (with descriptions to read).
struct Header {
    top: bool,
    flags: u32,
    count: u32,
    descs: u64,
}

fn header(at: u64) -> Result<Header, Refusal> {
    let _window = opt::window(at, 24);
    let (Some(kind), Some(flags), Some(count), Some(layout), Some(descs)) =
        (read::<u32>(at), read::<u32>(at + 4), read::<u32>(at + 8), read::<u32>(at + 12), read::<u64>(at + 16))
    else {
        return Err(Refusal::Unreadable);
    };
    if count > 0 && layout != 0 {
        return Err(Refusal::Layout);
    }
    Ok(Header { top: kind == 0, flags: flags & 0x3F, count, descs })
}

/// A geometry description as the host builds it, from its 56 bytes alone ([`describe`]), and
/// the title's side of it that the build reads buffers by.
struct Described {
    desc: D3D12_RAYTRACING_GEOMETRY_DESC,
    /// The title's index and vertex formats, the description's transform field (an address, or
    /// at a prebuild a marker: 0 none, else one), index and vertex counts, index and vertex
    /// buffers (title addresses), stride (the low 15 bits), corner swap (stride bit 15).
    index_format: u32,
    vertex_format: u32,
    transform: u64,
    indices: u32,
    vertices: u32,
    ib: u64,
    vb: u64,
    stride: u64,
    swap: bool,
}

/// The geometry description (56 bytes: type, flags, transform, index format, vertex format,
/// index count, vertex count, index buffer, vertex buffer, stride) at `g` in host form, reading
/// no buffer: what the build takes ([`geometry`] sets its addresses) and the prebuild sizes
/// ([`prebuild`]), so that the title is told the sizes of what the host builds. The host's
/// formats: format 16 (quantised positions) decoded to R32G32B32_FLOAT with a stride of 12,
/// the packed index format 53 decoded to R16_UINT, three indices a triangle (what the title
/// tells its prebuilds: 57 and that count). D3D12's prebuild may look at whether an address is
/// null and at nothing behind it: each address the build will have (a transform where the
/// field is not 0, an index buffer where there is an index format, a vertex buffer where there
/// are vertices) is `stand_in` here, the others 0.
fn describe(g: u64, stand_in: u64) -> Result<Described, Refusal> {
    let _window = opt::window(g, 56);
    let r = |at: u64| read::<u32>(at).ok_or(Refusal::Unreadable);
    let r64 = |at: u64| read::<u64>(at).ok_or(Refusal::Unreadable);
    if r(g)? != 0 {
        return Err(Refusal::Procedural);
    }
    let flags = r(g + 4)?;
    let transform = r64(g + 8)?;
    let (index_format, vertex_format) = (r(g + 16)?, r(g + 20)?);
    let (indices, vertices) = (r(g + 24)?, r(g + 28)?);
    let (ib, vb) = (r64(g + 32)?, r64(g + 40)?);
    let stride_word = r64(g + 48)?;
    // The console's stride is the low 15 bits; bit 15 swaps corners 0 and 2 of a packed
    // index buffer's triangles.
    let stride = stride_word & 0x7FFF;
    let swap = stride_word & 0x8000 != 0;
    let comp = component(vertex_format).ok_or(Refusal::VertexFormat)?;
    if vertices > 0 && stride % comp != 0 {
        return Err(Refusal::Alignment);
    }
    // What the build reads: the decoded positions of format 16, else the title's vertices.
    let (vertex_host, stride_host) =
        if vertex_format == 16 { (DXGI_FORMAT_R32G32B32_FLOAT, 12) } else { (DXGI_FORMAT(vertex_format as i32), stride) };
    let (index_host, count_host) = match index_format {
        0 => (DXGI_FORMAT_UNKNOWN, indices),
        57 | 42 => (DXGI_FORMAT(index_format as i32), indices),
        53 => (DXGI_FORMAT_R16_UINT, indices / 3 * 3),
        _ => return Err(Refusal::IndexFormat),
    };
    let present = |yes: bool| if yes { stand_in } else { 0 };
    let desc = D3D12_RAYTRACING_GEOMETRY_DESC {
        Type: D3D12_RAYTRACING_GEOMETRY_TYPE_TRIANGLES,
        Flags: D3D12_RAYTRACING_GEOMETRY_FLAGS(flags as i32 & 3),
        Anonymous: D3D12_RAYTRACING_GEOMETRY_DESC_0 {
            Triangles: D3D12_RAYTRACING_GEOMETRY_TRIANGLES_DESC {
                Transform3x4: present(transform != 0),
                IndexFormat: index_host,
                VertexFormat: vertex_host,
                IndexCount: count_host,
                VertexCount: vertices,
                IndexBuffer: present(index_format != 0),
                VertexBuffer: D3D12_GPU_VIRTUAL_ADDRESS_AND_STRIDE {
                    StartAddress: present(vertices > 0),
                    StrideInBytes: stride_host,
                },
            },
        },
    };
    Ok(Described { desc, index_format, vertex_format, transform, indices, vertices, ib, vb, stride, swap })
}

/// `D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_ALLOW_DATA_ACCESS` (0x100),
/// required on BLAS prebuilds and builds whenever SM 6.10 shaders read committed
/// triangle object positions directly from the acceleration structure.
const ALLOW_DATA_ACCESS: u32 = 0x100;

fn traversal_flags_with(top: bool, flags: u32, promote_fast_trace: bool, allow_data_access: bool) -> u32 {
    let flags = if promote_fast_trace {
        let fast_build = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PREFER_FAST_BUILD.0 as u32;
        let fast_trace = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PREFER_FAST_TRACE.0 as u32;
        (flags & !fast_build) | fast_trace
    } else {
        flags
    };
    if !top && allow_data_access {
        flags | ALLOW_DATA_ACCESS
    } else {
        flags
    }
}

/// Keep the traversal preference consistent between sizing, builds and updates.
/// Default promotes TLAS (`top`) only: forcing `PREFER_FAST_TRACE` on static BLASes
/// inflates their size by ~1.47x on NVIDIA, causing BLAS copies into the title's fixed
/// pool slots to be refused and leaving holes in RT shadows (issue #66). Set
/// `LARP_RT_FAST_TRACE=all` to opt back into BLAS promotion or `0`/`off` to disable.
fn fast_trace_flags(top: bool, flags: u32) -> u32 {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Mode {
        Off,
        TlasOnly,
        All,
    }
    static MODE: std::sync::OnceLock<Mode> = std::sync::OnceLock::new();
    let mode = *MODE.get_or_init(|| match std::env::var("LARP_RT_FAST_TRACE").ok().as_deref().map(str::trim) {
        Some("0" | "off") => Mode::Off,
        Some("all" | "blas") => Mode::All,
        _ => Mode::TlasOnly,
    });
    let allow_update = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_ALLOW_UPDATE.0 as u32;
    let promote = match mode {
        Mode::Off => false,
        Mode::TlasOnly => top,
        Mode::All => top || flags & allow_update == 0,
    };
    let allow_data_access = false; // SM 6.10 triangle_positions not ported; never set ALLOW_DATA_ACCESS
    traversal_flags_with(top, flags, promote, allow_data_access)
}

/// Defer BLAS-only RT builds and copies onto thin command lists and coalesce
/// consecutive BLAS waves (`LARP_RT_DEFER_COALESCE`, default on;
/// `0`/`off`/`false`/`no` restores synchronous `Recorded::on` recording, global
/// `title_scratch` barriers, and uncapped layer scratch).
fn parse_rt_defer_coalesce(raw: Option<&str>) -> bool {
    !matches!(
        raw.map(|v| v.trim().to_ascii_lowercase()).as_deref(),
        Some("0" | "off" | "false" | "no")
    )
}

fn rt_defer_coalesce_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| parse_rt_defer_coalesce(std::env::var("LARP_RT_DEFER_COALESCE").ok().as_deref()))
}

/// Opt-in: build rehydrated BLASes with `PREFER_FAST_BUILD` instead of `PREFER_FAST_TRACE`
/// when `LARP_RT_REHYDRATE_FAST_BUILD=1/on/true/yes` (default off).
fn parse_rehydrate_fast_build(raw: Option<&str>) -> bool {
    matches!(
        raw.map(|v| v.trim().to_ascii_lowercase()).as_deref(),
        Some("1" | "on" | "true" | "yes")
    )
}

fn rehydrate_fast_build() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| parse_rehydrate_fast_build(std::env::var("LARP_RT_REHYDRATE_FAST_BUILD").ok().as_deref()))
}

fn apply_rehydrate_fast_build(top: bool, flags: u32) -> u32 {
    if top {
        return flags;
    }
    let fast_build = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PREFER_FAST_BUILD.0 as u32;
    let fast_trace = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PREFER_FAST_TRACE.0 as u32;
    (flags & !fast_trace) | fast_build
}

/// Whether a structure stays eligible for `COMPACT` copies after a build or in-place update.
/// An in-place update's D3D12 call has `ALLOW_COMPACTION` stripped (no post-build query on an
/// update, avoiding NVIDIA hangs), but the structure keeps the compactability and compacted
/// size record of the full build it stands on: else the title's later compaction copy is
/// refused as unflagged and, made as a full-size copy, larger than its range (#66).
fn compactable_after_build(flags: u32, updating: bool, prev_compactable: bool) -> bool {
    flags & ALLOW_COMPACTION != 0 || (updating && prev_compactable)
}

#[cfg(test)]
mod compaction_tests {
    use super::{ALLOW_COMPACTION, compactable_after_build};

    #[test]
    fn in_place_update_preserves_prior_compactability() {
        // A full build with ALLOW_COMPACTION is compactable.
        assert!(compactable_after_build(ALLOW_COMPACTION, false, false));
        // An in-place update's D3D12 flags have ALLOW_COMPACTION stripped, but the structure
        // stays as compactable as the full build it stands on (#66: C_COMPACT_UNFLAGGED).
        assert!(compactable_after_build(0, true, true));
        // An update of a structure that was never compactable stays not compactable.
        assert!(!compactable_after_build(0, true, false));
        // A fresh full build without the flag is not compactable, whatever stood there before.
        assert!(!compactable_after_build(0, false, true));
    }
}

/// D3D12 inputs of a structure: `count` instances at `instances` for a top level, `geometries`
/// for a bottom level. The prebuild and the build make theirs here.
fn host_inputs(
    top: bool,
    flags: u32,
    count: u32,
    geometries: &[D3D12_RAYTRACING_GEOMETRY_DESC],
    instances: u64,
) -> D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS {
    // On a Radeon a top level of no instances is made of one that nothing hits ([`StandIn`]).
    let (count, instances) = match made().and_then(|r| r.stand_in.as_ref()) {
        Some(s) if top && count == 0 => (1, s.instance),
        _ => (count, instances),
    };
    let flags = if top { flags & !ALLOW_COMPACTION } else { flags };
    D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS {
        Type: if top {
            D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_TOP_LEVEL
        } else {
            D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_BOTTOM_LEVEL
        },
        Flags: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAGS(fast_trace_flags(top, flags) as i32),
        NumDescs: if top { count } else { geometries.len() as u32 },
        DescsLayout: D3D12_ELEMENTS_LAYOUT_ARRAY,
        Anonymous: if top {
            D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS_0 { InstanceDescs: instances }
        } else {
            D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS_0 { pGeometryDescs: geometries.as_ptr() }
        },
    }
}

/// In place of the DLL's `GetRaytracingAccelerationStructurePrebuildInfo(inputs, stream,
/// info)`: the sizes (result, scratch, update scratch) the title is told for a structure of the
/// 24-byte D3D12 inputs at `inputs` (descriptions as the build's, [`header`] and [`describe`]),
/// the host device's prebuild of them; 0 for inputs the layer does not build by their
/// description (counted by why), which the title takes as no structure. `None` without host
/// ray tracing ([`ready`]): the console library answers ([`crate::bvh`]). The stream
/// description (the console's, of a dehydrated structure) is null at every call the title
/// makes; one that is not is said once, counted and not read.
pub(crate) fn prebuild(inputs: u64, stream: u64) -> Option<[u64; 3]> {
    if off() {
        // Make the empty TLAS before the title creates views. The guest still
        // needs a nonzero size for its result and both scratch allocations.
        ready();
        return Some(if inputs == 0 { [0; 3] } else { [OFF_SIZE; 3] });
    }
    let Some(ready) = ready() else {
        C[C_PREBUILD_CONSOLE].fetch_add(1, Ordering::Relaxed);
        return None;
    };
    if stream != 0 {
        C[C_PREBUILD_STREAM].fetch_add(1, Ordering::Relaxed);
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| {
            tracing::warn!(
                stream = format_args!("{stream:#x}"),
                "host ray tracing: a prebuild with a stream description; answered with the host's sizes of its \
                 inputs, the description not read"
            );
        });
    }
    let stand_in = ready.empty_gpu;
    let sized = header(inputs).and_then(|h| {
        let mut geometries = Vec::new();
        if !h.top {
            for i in 0..u64::from(h.count.min(MOST_GEOMETRIES)) {
                geometries.push(describe(h.descs + i * 56, stand_in)?.desc);
            }
        }
        let instances = if h.top && h.count > 0 { stand_in } else { 0 };
        let flags = if h.top && ready.ptlas_pass().is_some() {
            h.flags | ptlas::ALLOW_UPDATE
        } else {
            h.flags
        };
        let inputs = host_inputs(h.top, flags, h.count, &geometries, instances);
        let mut info = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO::default();
        if !opt::prebuild_known(&inputs, &geometries, &mut info) {
            // SAFETY: inputs whose descriptions live through the call; D3D12 reads no address.
            unsafe { ready.device.GetRaytracingAccelerationStructurePrebuildInfo(&inputs, &mut info) };
            opt::prebuild_asked(&info);
        }
        Ok((h.top, h.top.then_some(h.count), info))
    });
    match sized {
        Ok((top, top_count, info)) => {
            C[if top { C_PREBUILD_TOP } else { C_PREBUILD_BOTTOM }].fetch_add(1, Ordering::Relaxed);
            if let Some(count) = top_count.filter(|_| info.ResultDataMaxSizeInBytes > 0) {
                let mut asked = top_asks();
                let most = asked.entry(info.ResultDataMaxSizeInBytes).or_insert(0);
                *most = (*most).max(count);
            }
            // A scratch of 0 is the title's word for no structure as much as a result of 0;
            // D3D12 may need none for a structure it builds: the title is told 256 bytes (the
            // scratch's alignment) for it.
            let result = info.ResultDataMaxSizeInBytes;
            let scratch = if result > 0 { info.ScratchDataSizeInBytes.max(256) } else { info.ScratchDataSizeInBytes };
            Some([result, scratch, info.UpdateScratchDataSizeInBytes])
        }
        Err(r) => {
            r.zero();
            Some([0; 3])
        }
    }
}

/// A geometry description (56 bytes) at `g` in host form ([`describe`], with the build's
/// addresses), the packed index buffer to decode for it: (host address and bias, triangles,
/// corner swap), the quantised positions to decode for it: (host address and bias of the
/// header, stride), its transform (title address, the 48 bytes there now; the description's
/// `Transform3x4` is set by [`place_transforms`]), and its title side.
#[allow(clippy::type_complexity)]
fn geometry(
    shadows: &mut ShadowCache,
    g: u64,
    copies: &mut Vec<(Arc<crate::shadow::Shadow>, u64, u64)>,
) -> Result<
    (
        D3D12_RAYTRACING_GEOMETRY_DESC,
        Option<((u64, u64), u32, bool, u32)>,
        Option<((u64, u64), u32)>,
        Option<(u64, [u32; 12])>,
        Seen,
    ),
    Refusal,
> {
    let Described { mut desc, index_format, vertex_format, transform, indices, vertices, ib, vb, stride, swap } =
        describe(g, 0)?;
    let comp = component(vertex_format).ok_or(Refusal::VertexFormat)?;
    let mut copy_of = |at: u64, len: u64| -> Result<u64, Refusal> {
        let c = shadows.find(at, len).ok_or(Refusal::NoCopy)?;
        if c.left(at) < len {
            return Err(Refusal::NoCopy);
        }
        let gpu = c.gpu(at);
        copies.push((c, at, len));
        Ok(gpu)
    };
    // The title's bytes now: it wrote them before the call and does not again while the
    // record is in use ([`Job::transforms`]).
    let transform_bytes = if transform != 0 {
        Some((transform, read::<[u32; 12]>(transform).ok_or(Refusal::Unreadable)?))
    } else {
        None
    };
    // Vertex format 16, the console's quantised position ([`POSITIONS`]): its header, before
    // the vertex buffer, is read with the vertices from the same host copy.
    let quantised = vertex_format == 16;
    let mut positions = None;
    let vertex_gpu = if vertices > 0 {
        let len = u64::from(vertices - 1) * stride + vertex_bytes(vertex_format);
        let gpu = if quantised {
            let header = vb.checked_sub(HEADER).ok_or(Refusal::Header)?;
            // Readable title memory: a page that is not reads as zeros in a
            // copy. A piece's address is not memory: its system copy is
            // read (`crate::pieces`), and a header outside the vertex
            // buffer's piece is counted.
            crate::pieces::header(header, vb);
            read::<[u32; 8]>(crate::pieces::readable(header, HEADER, crate::pieces::Reader::Header)).ok_or(Refusal::Header)?;
            copy_of(header, HEADER + len)? + HEADER
        } else {
            copy_of(vb, len)?
        };
        if gpu % comp != 0 {
            return Err(Refusal::Alignment);
        }
        if quantised {
            let header = gpu - HEADER;
            // (the decoded buffer's address is set when it is made)
            positions = Some(((header & !15, header & 15), stride as u32));
            0
        } else {
            gpu
        }
    } else {
        0
    };
    let (index_gpu, decode) = match index_format {
        0 => (0, None),
        57 | 42 => {
            let size = if index_format == 57 { 2 } else { 4 };
            let gpu = copy_of(ib, u64::from(indices) * size)?;
            if gpu % size != 0 {
                return Err(Refusal::Alignment);
            }
            (gpu, None)
        }
        // 53 ([`describe`] takes no other)
        _ => {
            let len = crate::bvh::packed_indices(ib);
            if len == 0 {
                return Err(Refusal::Unreadable);
            }
            let ib_bytes = u32::try_from(len)
                .ok()
                .filter(|&n| n <= u32::MAX - 16)
                .ok_or(Refusal::Unreadable)?;
            let gpu = copy_of(ib, len)?;
            if gpu % 4 != 0 {
                return Err(Refusal::Alignment);
            }
            // (the decoded buffer's address is set when it is made)
            (0, Some(((gpu & !15, gpu & 15), indices / 3, swap, ib_bytes)))
        }
    };
    // SAFETY: triangle descriptions (`describe` makes only those).
    unsafe {
        let t = &mut desc.Anonymous.Triangles;
        t.Transform3x4 = 0;
        t.IndexBuffer = index_gpu;
        t.VertexBuffer.StartAddress = vertex_gpu;
    }
    #[cfg(feature = "diagnostics")]
    let seen = Source {
        vertices_at: vb,
        indices_at: ib,
        transform_at: transform,
        stride,
        vertex_format,
        index_format,
        swap,
        vertices,
        indices,
    };
    #[cfg(not(feature = "diagnostics"))]
    let seen = ();
    Ok((desc, decode, positions, transform_bytes, seen))
}

/// The transforms' check (diagnostics builds), at the
/// submission of the list a call's builds were recorded on: the title's 48 bytes at each
/// transform's address against those read at the call ([`TRANSFORM_CHECK`]).
#[cfg(feature = "diagnostics")]
fn transforms_checked(kept: &[(u64, [u32; 12])]) {
    for &(at, bytes) in kept {
        let mut now = [0u32; 12];
        // SAFETY: plain data of 48 bytes.
        let to = unsafe { std::slice::from_raw_parts_mut(now.as_mut_ptr().cast::<u8>(), 48) };
        let i = if !crate::host::read_title(at as *const u8, to) {
            T_UNREADABLE
        } else if now != bytes {
            static SAID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            if SAID.fetch_add(1, Ordering::Relaxed) < 8 {
                tracing::warn!(
                    at = format_args!("{at:#x}"),
                    "host ray tracing: a geometry transform changed in title memory between the title's build call and \
                     the submission of its list, the build used the bytes at the call (the first 8 are said)"
                );
            }
            T_CHANGED
        } else {
            T_SAME
        };
        TRANSFORM_CHECK[i].fetch_add(1, Ordering::Relaxed);
    }
}

/// The transforms' check since the last report: the same at the submission, changed, not
/// readable.
#[cfg(feature = "diagnostics")]
static TRANSFORM_CHECK: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
#[cfg(feature = "diagnostics")]
const T_SAME: usize = 0;
#[cfg(feature = "diagnostics")]
const T_CHANGED: usize = 1;
#[cfg(feature = "diagnostics")]
const T_UNREADABLE: usize = 2;

/// Records `jobs` on the host list of the title's list `list`: the decodes and instance
/// passes, then the builds and the compacted sizes. On thin lists, `MAP` updates and
/// resource allocations run synchronously here while command recording runs in order on
/// the translator thread without blocking the title thread in `for_external`.
fn record(list: usize, jobs: Vec<Job>, rehydrate: bool) {
    let copies = COPIES.with(|c| std::mem::take(&mut *c.borrow_mut()));
    if jobs.is_empty() {
        return;
    }
    let Some(ready) = made() else { return };
    let title_list = list as crate::object::This;
    let has_top = jobs.iter().any(|j| j.top);
    if !has_top && rt_defer_coalesce_enabled() && crate::list::can_defer_external(title_list) {
        let prepared = {
            let _z = larp_tracy::zone!("rt record: prepare");
            prepare_record(ready, copies, jobs, rehydrate, None)
        };
        if let Err(prepared) = crate::list::defer_rt_record(title_list, Box::new(prepared))
            && crate::list::with_recording(title_list, |l, state| {
                record_prepared_batch_on(l, state, vec![*prepared], true);
            })
            .is_none()
        {
            C[C_NO_LIST].fetch_add(1, Ordering::Relaxed);
        }
        return;
    }
    let _with = larp_tracy::zone!("rt record: with_recording (all)");
    let done = crate::list::with_recording(title_list, |l, state| {
        let Ok(l4) = l.list.cast::<ID3D12GraphicsCommandList4>() else {
            return;
        };
        if compact_prebuilt_rt() && !rehydrate && has_top {
            compact_prebuilt(l, &l4);
        }
        let prepared = prepare_record(ready, copies, jobs, rehydrate, Some(l));
        record_prepared_batch_on(l, state, vec![prepared], false);
    });
    if done.is_none() {
        C[C_NO_LIST].fetch_add(1, Ordering::Relaxed);
    }
}

/// Takes the next entry for a job index from an index-sorted table list.
#[inline]
fn next_indexed<'a, T>(items: &'a [(usize, T)], cursor: &mut usize, index: usize) -> Option<&'a T> {
    while items.get(*cursor).is_some_and(|(at, _)| *at < index) {
        *cursor += 1;
    }
    let (at, item) = items.get(*cursor)?;
    if *at != index {
        return None;
    }
    *cursor += 1;
    Some(item)
}

#[cfg(test)]
mod indexed_table_tests {
    use super::next_indexed;

    #[test]
    fn sorted_cursor_matches_linear_lookup_for_sparse_indices() {
        let tables = [(1usize, 10usize), (4, 40), (7, 70)];
        let mut cursor = 0;

        for index in 0..9 {
            let expected = tables
                .iter()
                .find(|(at, _)| *at == index)
                .map(|(_, value)| value);
            assert_eq!(next_indexed(&tables, &mut cursor, index), expected);
        }
        assert_eq!(cursor, tables.len());
    }

    #[test]
    #[ignore = "microbenchmark; run in release mode with --ignored --nocapture"]
    fn benchmark_sorted_table_cursor() {
        use std::{hint::black_box, time::Instant};

        for (jobs, rounds) in [(64usize, 1_000usize), (256, 250), (1_024, 50), (4_096, 5)] {
            // Half the jobs have a table, matching a sparse set of top-level builds.
            let tables: Vec<(usize, usize)> =
                (0..jobs).step_by(2).map(|index| (index, index)).collect();

            let begin = Instant::now();
            for _ in 0..rounds {
                for job in 0..jobs {
                    black_box(
                        tables
                            .iter()
                            .find(|(at, _)| *at == job)
                            .map(|(_, value)| value),
                    );
                }
            }
            let linear = begin.elapsed();

            let begin = Instant::now();
            for _ in 0..rounds {
                let mut cursor = 0;
                for job in 0..jobs {
                    black_box(next_indexed(&tables, &mut cursor, job));
                }
            }
            let sorted = begin.elapsed();

            println!(
                "rt_table_lookup jobs={jobs} tables={} rounds={rounds} linear_find={:.2} ms sorted_cursor={:.2} ms speedup={:.2}x",
                tables.len(),
                linear.as_secs_f64() * 1_000.0,
                sorted.as_secs_f64() * 1_000.0,
                linear.as_secs_f64() / sorted.as_secs_f64().max(1e-9),
            );
        }
    }
}

struct PreparedInstance {
    job_index: usize,
    source: u64,
    bias: u32,
    count: u32,
    array: Arc<Range>,
    out: ID3D12Resource,
    out_gpu: u64,
    live: Arc<Live>,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for PreparedInstance {}

struct PreparedBuild {
    recorded: Recorded,
    prev_live_slot: Option<Arc<Mutex<Option<LiveBottom>>>>,
    bump_bottoms_on_bind: bool,
    job_index: usize,
    dest: u64,
    top: bool,
    build_gen: u64,
    resource: ID3D12Resource,
    gpu: u64,
    flags: u32,
    updating: bool,
    instance_descs: u64,
    span: Option<Arc<Span>>,
    lease: Option<Arc<Lease>>,
    holds: Option<Arc<Holds>>,
    ranges: Option<Arc<Vec<Arc<Range>>>>,
    slot: Option<u32>,
    /// `Some(title_gpu)` when the title supplied scratch (`built()`), `None`
    /// when the build uses the layer's packed scratch (`rehydrated()`).
    scratch: Option<u64>,
    scratch_resource: Option<ID3D12Resource>,
    scratch_size: u64,
    result_size: u64,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for PreparedBuild {}

struct PreparedTop {
    job_index: usize,
    dest: u64,
    resource: ID3D12Resource,
    gpu: u64,
    span: Option<Arc<Span>>,
    holds: Option<Arc<Holds>>,
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for PreparedTop {}

pub(crate) struct PreparedRecord {
    ready: &'static Ready,
    armed: bool,
    copies: Vec<(Arc<crate::shadow::Shadow>, u64, u64)>,
    jobs: Vec<Job>,
    decoded_len: u64,
    instances: Vec<PreparedInstance>,
    builds: Vec<PreparedBuild>,
    writes: Vec<(usize, Arc<Range>)>,
    tops: Vec<PreparedTop>,
    post: Option<Arc<PostBuild>>,
    olds: Vec<Structure>,
}

impl Drop for PreparedRecord {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        for old in self.olds.drain(..) {
            crate::host::retire(old);
        }
        let unrecorded: Vec<(u64, u64)> = self
            .builds
            .iter()
            .filter(|b| !b.recorded.is_recorded())
            .map(|b| (b.dest, b.build_gen))
            .collect();
        if !unrecorded.is_empty() {
            let removed: Vec<Structure> = {
                let mut m = map();
                unrecorded
                    .into_iter()
                    .filter_map(|(dest, expected_gen)| m.as_mut().and_then(|m| gone_if_gen(m, dest, expected_gen)))
                    .collect()
            };
            for s in removed {
                crate::host::retire(s);
            }
        }
        for b in &self.builds {
            if b.top && !b.recorded.is_recorded() {
                ptlas::cancel_recording(b.build_gen, b.dest);
            }
        }
    }
}

// SAFETY: D3D12 objects are free-threaded; `jobs` holds only plain geometry descriptors and
// COM handles, and `copies` holds `Arc<Shadow>` which is `Send + Sync`.
unsafe impl Send for PreparedRecord {}

/// Performs all synchronous `MAP` updates and device-level allocations for [`record`]
/// without touching a host command list.
fn prepare_record(
    ready: &'static Ready,
    copies: Vec<(Arc<crate::shadow::Shadow>, u64, u64)>,
    mut jobs: Vec<Job>,
    rehydrate: bool,
    sync_list: Option<&HostList>,
) -> PreparedRecord {
    let mut olds: Vec<Structure> = Vec::new();
    // Decoded indices ([`decoded_indices`]) and positions (12 bytes a vertex): sized here and
    // allocated once per coalesced chunk in [`record_prepared_chunk_on`].
    let decoded_len: u64 = jobs
        .iter()
        .flat_map(|j| {
            let indices = j.decodes.iter().map(|d| decoded_indices(d.2));
            indices.chain(j.positions.iter().map(|p| (u64::from(p.2) * 12).next_multiple_of(256)))
        })
        .sum();
    // Top levels: allocate instance arrays, per-call instance buffers, and snapshot `LIVE`
    // before updating `MAP` for this batch.
    type InstanceTable = (u64, Arc<Holds>, Arc<Vec<Arc<Range>>>);
    let mut tables: Vec<(usize, InstanceTable)> = Vec::new();
    let mut instances: Vec<PreparedInstance> = Vec::new();
    for (k, job) in jobs.iter_mut().enumerate() {
        // (an empty top level has its array too: a list recorded while it was empty binds it, and
        // may run after a build with instances)
        if job.top {
            job.array = instance_array(job);
        }
        let Some((source, bias)) = job.instances else { continue };
        let Some(array) = job.array.clone() else {
            // No room for its instance array: the top level gets no host structure.
            continue;
        };
        let Some(out) = buffer(u64::from(job.count) * 64, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, "ray tracing instances")
        else {
            continue;
        };
        let live = live();
        // SAFETY: a live buffer.
        let out_gpu = unsafe { out.GetGPUVirtualAddress() };
        tables.push((k, (out_gpu, live.holds.clone(), live.ranges.clone())));
        instances.push(PreparedInstance {
            job_index: k,
            source,
            bias,
            count: job.count,
            array,
            out,
            out_gpu,
            live,
        });
    }
    // The builds.
    let mut builds: Vec<PreparedBuild> = Vec::new();
    // The bottom levels' copies to write (job, range).
    let mut writes: Vec<(usize, Arc<Range>)> = Vec::new();
    // A qword of the call's post-build buffer for each structure built with ALLOW_COMPACTION
    // (one taken by a structure skipped below stays unused).
    let post = {
        let compactable = jobs.iter().filter(|j| !j.top && j.flags & ALLOW_COMPACTION != 0).count() as u64;
        (compactable > 0).then(|| post_build(compactable)).flatten()
    };
    let mut slots = 0u32;
    let mut tops: Vec<PreparedTop> = Vec::new();
    {
        let mut table_cursor = 0;
        let mut map_guard: Option<std::sync::RwLockWriteGuard<'static, Option<BTreeMap<u64, Structure>>>> = None;
        for (k, job) in jobs.iter_mut().enumerate() {
            let inst = next_indexed(&tables, &mut table_cursor, k);
            if job.top && job.count > 0 && job.array.is_none() {
                // No room for its instance array (counted).
                if let Some(old) = map_guard.get_or_insert_with(map).as_mut().and_then(|m| gone(m, job.dest)) {
                    olds.push(old);
                }
                continue;
            }
            if job.top && job.count > 0 && inst.is_none() {
                Refusal::NoCopy.count();
                if let Some(old) = map_guard.get_or_insert_with(map).as_mut().and_then(|m| gone(m, job.dest)) {
                    olds.push(old);
                }
                continue;
            }
            // The structure mapped there now (its level, whether it takes updates, its size,
            // buffer and address, its range of a slab, the flags + geometry signature it was
            // built with, and build visibility). Keep the guard until `Lease::take`.
            let current = map_guard.get_or_insert_with(map).as_ref().and_then(|m| m.get(&job.dest));
            let mapped = current.map(|s| {
                (
                    s.top,
                    s.updatable,
                    s.size,
                    s.resource.clone(),
                    s.gpu,
                    s.lease.clone(),
                    s.build_flags,
                    s.geom_sig,
                    s.compacting,
                )
            });
            let mut flags = job.flags;
            let mut info = job.info;
            let mut ptlas_decision: Option<(ptlas::Decision, u64)> = None;
            if job.top && ready.ptlas_pass().is_some() {
                let ptlas_prev = ptlas::get(job.dest);
                let resident = current.map(|s| ptlas::Resident {
                    top: s.top,
                    updatable: s.updatable,
                    gpu: s.gpu,
                    ready: s.recorded.ptlas_source_visible(sync_list.map(|l| l.id())),
                });
                let allow_info = match job.ptlas_info {
                    Some(cached) => cached,
                    None => {
                        let allow_inputs = host_inputs(
                            true,
                            (flags & !ptlas::PERFORM_UPDATE) | ptlas::ALLOW_UPDATE,
                            job.count,
                            &job.geometries,
                            if job.count > 0 { ready.empty_gpu } else { 0 },
                        );
                        let mut allow_info = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO::default();
                        if !opt::prebuild_known(&allow_inputs, &job.geometries, &mut allow_info) {
                            // SAFETY: plain top-level inputs; D3D12 reads no address.
                            unsafe { ready.device.GetRaytracingAccelerationStructurePrebuildInfo(&allow_inputs, &mut allow_info) };
                            opt::prebuild_asked(&allow_info);
                        }
                        allow_info
                    }
                };
                let budget = ptlas::SizeBudget {
                    dest_size: ptlas::effective_dest_size(job.dest_capacity, job.span.as_ref().map(|s| s.1)),
                    scratch_size: job.scratch.as_ref().map(|s| s.1),
                    result_bytes: allow_info.ResultDataMaxSizeInBytes,
                    build_scratch_bytes: allow_info.ScratchDataSizeInBytes,
                    update_scratch_bytes: allow_info.UpdateScratchDataSizeInBytes,
                };
                let decision = ptlas::decide(
                    ptlas_prev,
                    resident,
                    job.count,
                    flags,
                    budget,
                    ptlas::rebuild_every(),
                );
                match decision {
                    ptlas::Decision::PerformUpdate { .. } => {
                        flags |= ptlas::ALLOW_UPDATE | ptlas::PERFORM_UPDATE;
                        info = allow_info;
                    }
                    ptlas::Decision::FullAllowUpdate(_) => {
                        flags = (flags & !ptlas::PERFORM_UPDATE) | ptlas::ALLOW_UPDATE;
                        info = allow_info;
                    }
                    ptlas::Decision::FallbackNormalFull => {
                        flags &= !(ptlas::ALLOW_UPDATE | ptlas::PERFORM_UPDATE);
                    }
                }
                ptlas_decision = Some((decision, allow_info.ResultDataMaxSizeInBytes));
            }
            let geom_sig = geom_signature(job.top, job.count, &job.geometries, &job.transforms);
            let update = flags & 0x20 != 0;
            if update
                && ptlas_decision.is_none()
                && !mapped
                    .as_ref()
                    .is_some_and(|s| update_compatible((s.0, s.1, s.6, s.7), job.top, flags, geom_sig))
            {
                C[C_UPDATE_WITHOUT].fetch_add(1, Ordering::Relaxed);
                flags &= !0x20;
            }
            let updating = flags & 0x20 != 0;
            flags = ptlas::strip_update_compaction(job.top, updating, larp_shader::emit::host_nvidia(), flags);
            let instance_descs = inst.map_or(0, |t| t.0);
            let compactable = flags & ALLOW_COMPACTION != 0;
            // (buffer, address, the structure's range of a slab) it is built into. One the
            // title allocated: at its destination, in its block ([`placed`]), the console's
            // structure the same bytes; an update is in place there. A rehydrate's (a prebuilt
            // structure, [`Lease`]): into the mapped one's range where that is one and large
            // enough (the console's rehydrate is in place too, at the same address), else into
            // a new range, and the mapped one's goes back when the new one replaces it.
            let placed = match &job.block {
                Some(block) => Some((block.clone(), job.dest, None)),
                None => match mapped.filter(|s| {
                    // Never reuse a lease while an async compaction copy is reading it.
                    s.5.as_ref().is_some_and(|l| {
                        can_reuse_slab_in_place(
                            s.0 == job.top,
                            s.8,
                            updating,
                            l.len,
                            info.ResultDataMaxSizeInBytes,
                        )
                    })
                }) {
                    Some(s) => {
                        C[C_IN_PLACE].fetch_add(1, Ordering::Relaxed);
                        Some((s.3, s.4, s.5))
                    }
                    None => {
                        map_guard = None;
                        Lease::take(info.ResultDataMaxSizeInBytes)
                            .map(|l| (l.resource.clone(), l.gpu, Some(Arc::new(l))))
                    }
                },
            };
            let m = map_guard.get_or_insert_with(map).get_or_insert_with(BTreeMap::new);
            let Some((resource, gpu, lease)) = placed else {
                if let Some(old) = gone(m, job.dest) {
                    olds.push(old);
                }
                continue;
            };
            if updating && !m.get(&job.dest).is_some_and(|s| s.gpu == gpu && s.top == job.top && s.updatable) {
                if let Some(old) = gone(m, job.dest) {
                    olds.push(old);
                }
                continue;
            }
            // In a reserved block the build writes only bytes its span was taken for at the call
            // ([`built`]): an update the structure there no longer takes is a full build here,
            // larger than the standing structure the span covers, and is refused as a structure
            // larger than its range.
            if let Some(limit) = ptlas::effective_dest_size(job.dest_capacity, job.span.as_ref().map(|s| s.1)) {
                let full = info.ResultDataMaxSizeInBytes;
                let writes = if updating { m.get(&job.dest).map_or(full, |s| s.size) } else { full };
                if writes > limit {
                    C[C_LARGER].fetch_add(1, Ordering::Relaxed);
                    if let Some(old) = gone(m, job.dest) {
                        olds.push(old);
                    }
                    continue;
                }
            }
            let need = if updating { info.UpdateScratchDataSizeInBytes } else { info.ScratchDataSizeInBytes };
            let (scratch, scratch_resource) = match job.scratch.take() {
                // (an update the layer makes a full build needs the full build's scratch, more
                // than the title gave it)
                Some((_, range, _)) if need > range => {
                    C[C_SCRATCH_SHORT].fetch_add(1, Ordering::Relaxed);
                    if let Some(old) = gone(m, job.dest) {
                        olds.push(old);
                    }
                    continue;
                }
                Some((at, _, resource)) => (Some(at), Some(resource)),
                None => (None, None),
            };
            // Record the structure's size independently of its reusable backing capacity.
            let size = if updating {
                m.get(&job.dest).map_or(info.ResultDataMaxSizeInBytes, |s| s.size)
            } else {
                info.ResultDataMaxSizeInBytes
            };
            let span = job.span.as_ref().map(|s| s.0.clone());
            let (holds, ranges) = inst.map_or((None, None), |(_, holds, ranges)| {
                (Some(holds.clone()), Some(ranges.clone()))
            });
            // A bottom level's copy: in its own range again where its structure is built in
            // place (an update always is) and the range is large enough, else in a new one. A
            // top level built before keeps the range it was built with, so a structure built
            // in place whose copy moved is read through its old copy until the next top-level
            // build: positions of before, bounded by that copy's own counts.
            let range = if job.top {
                job.array.clone()
            } else {
                let (len, triangles) = copy_len(&job.geometries);
                let triangles = opt::copied_triangles(triangles);
                let own = m
                    .get(&job.dest)
                    .filter(|s| s.gpu == gpu)
                    .and_then(|s| s.range.clone())
                    .filter(|r| r.len >= len);
                let range = if triangles == 0 {
                    None
                } else if let Some(own) = own {
                    POS[X_IN_PLACE].fetch_add(1, Ordering::Relaxed);
                    Some(own)
                } else {
                    allocate(len, triangles, false)
                };
                if let Some(r) = &range {
                    writes.push((k, r.clone()));
                }
                range
            };
            // Its compacted size's qword.
            let slot = post.as_ref().filter(|_| compactable).map(|p| {
                slots += 1;
                (p.clone(), slots - 1)
            });
            let at = slot.as_ref().map(|s| s.1);
            if job.top {
                tops.push(PreparedTop {
                    job_index: k,
                    dest: job.dest,
                    resource: resource.clone(),
                    gpu,
                    span: span.clone(),
                    holds: holds.clone(),
                });
            }
            // (an update keeps the full build's qword of the structure it updates, and its own
            // is its newest update's, [`Structure::compacted_size`])
            if updating && m.get(&job.dest).is_some_and(Structure::resized) {
                C[C_UPDATE_RESIZED].fetch_add(1, Ordering::Relaxed);
            }
            let (compacted, updated, prev_compactable) = if updating {
                let prev = m.get(&job.dest);
                (prev.and_then(|s| s.compacted.clone()), slot, prev.is_some_and(|s| s.compactable))
            } else {
                (slot, None, false)
            };
            let stored_compactable = compactable_after_build(flags, updating, prev_compactable);
            let earlier = if job.top { earlier_of(m.get(&job.dest)) } else { Vec::new() };
            let new_key = bottom_key(gpu, &resource, range.as_ref(), span.as_ref());
            let old_vis = if !job.top && sync_list.is_none() {
                m.get(&job.dest).and_then(visible_live_bottom)
            } else {
                None
            };
            let (in_place_ready, keep_prev_live, bump_bottoms_on_bind) = classify_bottom_visibility(
                job.top,
                sync_list.is_some(),
                new_key,
                old_vis.as_ref().map(LiveBottom::key),
            );
            let prev_live_slot = keep_prev_live.then(|| Arc::new(Mutex::new(old_vis)));
            let recorded = match sync_list {
                Some(l) => Recorded::on(l),
                None => Recorded::pending(),
            };
            let build_gen = BUILD_GEN.fetch_add(1, Ordering::Relaxed);
            if let Some((decision, _)) = ptlas_decision {
                ptlas::record_decision(decision);
                let next_slot = match decision {
                    ptlas::Decision::PerformUpdate { next_updates } => Some(ptlas::Slot {
                        num_descs: job.count,
                        base_flags: flags & !ptlas::PERFORM_UPDATE,
                        gpu,
                        updates_since_rebuild: next_updates,
                        record_id: build_gen,
                    }),
                    ptlas::Decision::FullAllowUpdate(_) => Some(ptlas::Slot {
                        num_descs: job.count,
                        base_flags: flags & !ptlas::PERFORM_UPDATE,
                        gpu,
                        updates_since_rebuild: 0,
                        record_id: build_gen,
                    }),
                    ptlas::Decision::FallbackNormalFull => None,
                };
                ptlas::note(job.dest, next_slot);
            }
            if let Some(old) = put(
                m,
                job.dest,
                Structure {
                    recorded: recorded.clone(),
                    in_place_ready,
                    prev_live: prev_live_slot.clone(),
                    build_gen,
                    earlier,
                    resource: resource.clone(),
                    gpu,
                    size,
                    lease: lease.clone(),
                    span: span.clone(),
                    top: job.top,
                    updatable: flags & 0x1 != 0,
                    build_flags: flags & !0x20,
                    geom_sig,
                    holds: holds.clone(),
                    range,
                    ranges: ranges.clone(),
                    compactable: stored_compactable,
                    compacting: false,
                    compacted,
                    updated,
                },
            ) {
                if ptlas_decision.is_none() && old.top {
                    ptlas::note(job.dest, None);
                }
                olds.push(old);
            }
            builds.push(PreparedBuild {
                recorded,
                prev_live_slot,
                bump_bottoms_on_bind,
                job_index: k,
                dest: job.dest,
                top: job.top,
                build_gen,
                resource,
                gpu,
                flags,
                updating,
                instance_descs,
                span,
                lease,
                holds,
                ranges,
                slot: at,
                scratch,
                scratch_resource,
                scratch_size: need,
                result_size: size,
            });
            let counter = match (rehydrate, job.top, updating) {
                (true, ..) => C_REHYDRATES,
                (_, true, _) => C_TOPS,
                (_, _, true) => C_UPDATES,
                _ => C_BUILDS,
            };
            C[counter].fetch_add(1, Ordering::Relaxed);
            #[cfg(feature = "diagnostics")]
            if job.top {
                let described = Arc::new(std::mem::take(&mut job.described));
                with(&TOPS, |m| {
                    let builds = m.entry(job.dest).or_default();
                    builds.push_front(described);
                    builds.truncate(KEPT_BUILDS);
                });
            } else {
                let how = match (rehydrate, updating, job.flags & 0x20 != 0) {
                    (true, ..) => "rehydrated",
                    (_, true, _) => "updated",
                    (_, false, true) => "built (an update without a structure)",
                    _ => "built",
                };
                let geometries = job
                    .geometries
                    .iter()
                    .enumerate()
                    .map(|(g, d)| {
                        // SAFETY: triangle descriptions (`geometry` makes only those).
                        let t = unsafe { d.Anonymous.Triangles };
                        Geometry {
                            vertex_format: t.VertexFormat.0 as u32,
                            stride: t.VertexBuffer.StrideInBytes,
                            vertices: t.VertexCount,
                            index_format: t.IndexFormat.0 as u32,
                            indices: t.IndexCount,
                            transform: t.Transform3x4 != 0
                                || job.transforms.iter().any(|&(idx, _, _)| idx == g),
                            packed: job.decodes.iter().any(|x| x.0 == g),
                            quantised: job.positions.iter().any(|x| x.0 == g),
                            opaque: d.Flags.0 & 1 != 0,
                            source: job.sources[g],
                        }
                    })
                    .collect();
                with(&MADE, |m| m.insert(job.dest, Made { how: how.to_owned(), geometries }));
            }
        }
    }
    PreparedRecord {
        ready,
        armed: true,
        copies,
        jobs,
        decoded_len,
        instances,
        builds,
        writes,
        tops,
        post,
        olds,
    }
}

fn split_coalesced_chunks_by<T>(
    items: Vec<T>,
    mut is_solo: impl FnMut(&T) -> bool,
    mut for_each_dest: impl FnMut(&T, &mut dyn FnMut(u64)),
) -> Vec<Vec<T>> {
    let mut chunks: Vec<Vec<T>> = Vec::new();
    let mut current: Vec<T> = Vec::new();
    let mut seen_dests = crate::host::FastSet::default();
    for item in items {
        if is_solo(&item) {
            if !current.is_empty() {
                chunks.push(std::mem::take(&mut current));
                seen_dests.clear();
            }
            chunks.push(vec![item]);
            continue;
        }
        let mut collides = false;
        for_each_dest(&item, &mut |dest| {
            if seen_dests.contains(&dest) {
                collides = true;
            }
        });
        if !current.is_empty() && collides {
            chunks.push(std::mem::take(&mut current));
            seen_dests.clear();
        }
        for_each_dest(&item, &mut |dest| {
            seen_dests.insert(dest);
        });
        current.push(item);
    }
    if !current.is_empty() {
        chunks.push(current);
    }
    chunks
}

fn split_coalesced_chunks(batch: Vec<PreparedRecord>) -> Vec<Vec<PreparedRecord>> {
    split_coalesced_chunks_by(
        batch,
        |p| !p.instances.is_empty() || p.jobs.iter().any(|j| j.top),
        |p, f| {
            for j in &p.jobs {
                f(j.dest);
            }
        },
    )
}

fn pack_layer_scratch_offset(cursor: &mut u64, cap: u64, need: u64) -> u64 {
    let step = need.max(1).next_multiple_of(256);
    if *cursor + step > cap {
        *cursor = 0;
    }
    let at = *cursor;
    *cursor += step;
    at
}

/// Records one or more consecutive [`PreparedRecord`]s on `l`. When `coalesce` is true,
/// disjoint BLAS-only records merge into one wave with a capped packed scratch buffer and
/// scoped `scratch_resource` barriers; when false, each record runs singly with uncapped
/// layer scratch and global `title_scratch` barriers.
pub(crate) fn record_prepared_batch_on(
    l: &HostList,
    state: &mut crate::draw::State,
    batch: Vec<PreparedRecord>,
    coalesce: bool,
) {
    if batch.is_empty() {
        return;
    }
    if !coalesce {
        for p in batch {
            record_prepared_chunk_on(l, state, vec![p], false);
        }
        return;
    }
    let count = batch.len() as u64;
    C_COALESCE_BATCHES.fetch_add(1, Ordering::Relaxed);
    C_COALESCE_RECORDS.fetch_add(count, Ordering::Relaxed);
    C_COALESCE_MAX.fetch_max(count, Ordering::Relaxed);
    let chunks = split_coalesced_chunks(batch);
    C_COALESCE_CHUNKS.fetch_add(chunks.len() as u64, Ordering::Relaxed);
    for chunk in chunks {
        record_prepared_chunk_on(l, state, chunk, true);
    }
}

/// Records a coalesced chunk (or single synchronous record when `!coalesce`) on `l`.
fn record_prepared_chunk_on(
    l: &HostList,
    state: &mut crate::draw::State,
    mut chunk: Vec<PreparedRecord>,
    coalesce: bool,
) {
    let _zone = larp_tracy::zone!("ray tracing: host structure builds recorded");
    let ready = chunk[0].ready;
    let Ok(l4) = l.list.cast::<ID3D12GraphicsCommandList4>() else { return };
    for p in &mut chunk {
        for old in p.olds.drain(..) {
            l.hold(Box::new(old));
        }
        let _z = larp_tracy::zone!("rt record: refresh", "{} copies", p.copies.len());
        for (copy, at, len) in &p.copies {
            copy.refresh(l, *at, *len, Ask::sized(Who::RtRange, *len));
        }
    }
    let mut skipped: Vec<Vec<bool>> = chunk.iter().map(|p| vec![false; p.jobs.len()]).collect();
    let mut any_skipped = false;
    // Place geometry transforms into `l`'s upload scratch before recording decodes/builds.
    let transform_count: usize = chunk.iter().flat_map(|p| &p.jobs).map(|j| j.transforms.len()).sum();
    if transform_count > 0 {
        if let Some((gpu, data)) = l.scratch(48 * transform_count as u64) {
            let mut at = 0u64;
            for p in &mut chunk {
                for job in &mut p.jobs {
                    for &(g, _, bytes) in &job.transforms {
                        // SAFETY: `data` maps `48 * transform_count` bytes of upload memory the list
                        // holds until it is reset; `at` stays below that.
                        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr().cast::<u8>(), data.add(at as usize), 48) };
                        job.geometries[g].Anonymous.Triangles.Transform3x4 = gpu + at;
                        at += 48;
                    }
                }
            }
            C[C_TRANSFORMS].fetch_add(transform_count as u64, Ordering::Relaxed);
            #[cfg(feature = "diagnostics")]
            {
                let kept: Vec<(u64, [u32; 12])> = chunk
                    .iter()
                    .flat_map(|p| p.jobs.iter().flat_map(|j| j.transforms.iter().map(|&(_, at, bytes)| (at, bytes))))
                    .collect();
                l.defer_host(move || transforms_checked(&kept));
            }
        } else {
            C[C_NO_MEMORY].fetch_add(1, Ordering::Relaxed);
            let mut m = map();
            for (r, p) in chunk.iter().enumerate() {
                for b in &p.builds {
                    if p.jobs[b.job_index].transforms.is_empty() {
                        continue;
                    }
                    skipped[r][b.job_index] = true;
                    any_skipped = true;
                    if let Some(old) = m.as_mut().and_then(|m| gone_if_gen(m, b.dest, b.build_gen)) {
                        l.hold(Box::new(old));
                    }
                }
            }
        }
    }
    let mut passes = false;
    let mut written: Vec<ID3D12Resource> = Vec::new();
    let mut instances_prepared = InstanceBatch::default();
    let total_decoded: u64 = chunk.iter().map(|p| p.decoded_len).sum();
    if total_decoded > 0 {
        match buffer(total_decoded, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, "ray tracing decoded inputs") {
            Some(out) => {
                let has_decodes = chunk
                    .iter()
                    .enumerate()
                    .any(|(r, p)| p.jobs.iter().enumerate().any(|(k, j)| !skipped[r][k] && !j.decodes.is_empty()));
                let has_positions = chunk
                    .iter()
                    .enumerate()
                    .any(|(r, p)| p.jobs.iter().enumerate().any(|(k, j)| !skipped[r][k] && !j.positions.is_empty()));
                if has_decodes || has_positions {
                    // The decoders can read title shader writes, just like the builds.
                    // SAFETY: an open list and a live buffer.
                    let base = unsafe {
                        // Scoped to the decoded-inputs buffer the passes below write.
                        l.list.ResourceBarrier(&[resource_uav_barrier(&out)]);
                        out.GetGPUVirtualAddress()
                    };
                    let mut at = 0u64;
                    if has_decodes {
                        ready.decode.bind(l);
                    }
                    for (r, p) in chunk.iter_mut().enumerate() {
                        for (k, job) in p.jobs.iter_mut().enumerate() {
                            for &(g, (source, bias), triangles, swap, ib_bytes) in &job.decodes {
                                if !skipped[r][k] {
                                    // SAFETY: an open list, live buffers (the copy is held by the list).
                                    unsafe {
                                        let vertex_count = job.geometries[g].Anonymous.Triangles.VertexCount;
                                        let constants = [triangles, u32::from(swap), bias as u32, vertex_count, ib_bytes];
                                        l.list.SetComputeRoot32BitConstants(0, 5, constants.as_ptr().cast(), 0);
                                        l.list.SetComputeRootShaderResourceView(1, source);
                                        l.list.SetComputeRootUnorderedAccessView(2, base + at);
                                        l.list.Dispatch(triangles.div_ceil(2).div_ceil(64).max(1), 1, 1);
                                        job.geometries[g].Anonymous.Triangles.IndexBuffer = base + at;
                                    }
                                    C[C_DECODED].fetch_add(1, Ordering::Relaxed);
                                }
                                at += decoded_indices(triangles);
                            }
                        }
                    }
                    if has_positions {
                        ready.positions.bind(l);
                    }
                    for (r, p) in chunk.iter_mut().enumerate() {
                        for (k, job) in p.jobs.iter_mut().enumerate() {
                            for &(g, (source, bias), vertices, stride) in &job.positions {
                                if !skipped[r][k] {
                                    // SAFETY: an open list, live buffers (the copy is held by the list).
                                    unsafe {
                                        let constants = [vertices, stride, bias as u32, u32::from(rt_broken_points())];
                                        l.list.SetComputeRoot32BitConstants(0, 4, constants.as_ptr().cast(), 0);
                                        l.list.SetComputeRootShaderResourceView(1, source);
                                        l.list.SetComputeRootUnorderedAccessView(2, base + at);
                                        l.list.Dispatch(vertices.div_ceil(64).max(1), 1, 1);
                                        job.geometries[g].Anonymous.Triangles.VertexBuffer.StartAddress = base + at;
                                    }
                                    C[C_POSITIONS].fetch_add(1, Ordering::Relaxed);
                                    C[C_POSITION_VERTICES].fetch_add(u64::from(vertices), Ordering::Relaxed);
                                }
                                at += (u64::from(vertices) * 12).next_multiple_of(256);
                            }
                        }
                    }
                    passes = true;
                    written.push(out);
                }
            }
            None => {
                // No buffer: the structures with packed indices or quantised positions get none.
                let mut m = map();
                for (r, p) in chunk.iter().enumerate() {
                    for b in &p.builds {
                        let job = &p.jobs[b.job_index];
                        if skipped[r][b.job_index] || (job.decodes.is_empty() && job.positions.is_empty()) {
                            continue;
                        }
                        skipped[r][b.job_index] = true;
                        any_skipped = true;
                        if let Some(old) = m.as_mut().and_then(|m| gone_if_gen(m, b.dest, b.build_gen)) {
                            l.hold(Box::new(old));
                        }
                    }
                }
            }
        }
    }
    let mut table_upload = None;
    let mut bound_table = None;
    for (r, p) in chunk.iter_mut().enumerate() {
        for inst in std::mem::take(&mut p.instances) {
            if skipped[r][inst.job_index] {
                continue;
            }
            let Some(addresses) = instance_table(&mut table_upload, &inst.live, |live| upload_instance_table(l, live))
            else {
                skipped[r][inst.job_index] = true;
                any_skipped = true;
                if let Some(b) = p.builds.iter().find(|b| b.job_index == inst.job_index)
                    && let Some(old) = map().as_mut().and_then(|m| gone_if_gen(m, b.dest, b.build_gen))
                {
                    l.hold(Box::new(old));
                }
                continue;
            };
            let (first, synchronize) = instances_prepared.push(inst.array.at, passes);
            let ptlas_dispatch = ready.ptlas_pass();
            if first {
                match ptlas_dispatch {
                    Some((ptlas_pass, _)) => ptlas_pass.bind(l),
                    None => ready.copies.instances.bind(l),
                }
                l.keep(&ready.counts);
            }
            l.hold(Box::new(inst.array.clone()));
            #[cfg(feature = "diagnostics")]
            if inst.live.slots > 0 {
                count_instances(&p.jobs[inst.job_index].described, inst.live.slots, &inst.live.table, &inst.live.offsets);
            }
            let array_gpu = ready.copies.gpu + inst.array.at;
            // SAFETY: an open list, live buffers.
            unsafe {
                let stand_in = match ptlas_dispatch {
                    Some((_, inert_gpu)) => inert_gpu,
                    None => ready.stand_in.as_ref().map_or(0, |s| s.level),
                };
                let constants = [inst.count, inst.live.slots, inst.bias, 0, stand_in as u32, (stand_in >> 32) as u32];
                l.list.SetComputeRoot32BitConstants(0, constants.len() as u32, constants.as_ptr().cast(), 0);
                l.list.SetComputeRootShaderResourceView(1, inst.source - u64::from(inst.bias));
                if bound_table != Some(addresses) {
                    l.list.SetComputeRootShaderResourceView(2, addresses[0]);
                    l.list.SetComputeRootShaderResourceView(3, addresses[1]);
                    bound_table = Some(addresses);
                }
                l.list.SetComputeRootUnorderedAccessView(4, inst.out_gpu);
                if first {
                    l.list.SetComputeRootUnorderedAccessView(
                        5,
                        ready.counts_gpu + u64::from(larp_shader::emit::sites::RT_COUNTS) * 4,
                    );
                }
                l.list.SetComputeRootUnorderedAccessView(6, array_gpu);
                match synchronize {
                    InstanceWait::None => {}
                    // Scoped to this dispatch's writes: the pool instance array, the
                    // instances buffer, and (bound on the first dispatch) the counts.
                    InstanceWait::PriorWork => {
                        l.list.ResourceBarrier(&scoped_uav_barriers([&ready.copies._pool, &inst.out, &ready.counts]))
                    }
                    InstanceWait::SameArray => l.list.ResourceBarrier(&[pool_uav_barrier(&ready.copies._pool)]),
                }
                l.list.Dispatch(inst.count.div_ceil(64), 1, 1);
            }
            POS[X_ARRAYS].fetch_add(1, Ordering::Relaxed);
            passes = true;
            written.push(inst.out);
        }
    }
    if !written.is_empty() {
        let barriers: Vec<_> = written
            .iter()
            .map(|w| transition(w, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE))
            .collect();
        // SAFETY: an open list, live buffers in unordered access.
        unsafe { l.list.ResourceBarrier(&barriers) };
        for w in &written {
            l.keep(w);
        }
    }
    // Allocate a single capped layer scratch buffer for all non-skipped rehydrated builds.
    let mut total_layer_scratch = 0u64;
    let mut max_single_layer = 0u64;
    for (r, p) in chunk.iter().enumerate() {
        for b in &p.builds {
            if skipped[r][b.job_index] || b.scratch.is_some() {
                continue;
            }
            let step = b.scratch_size.max(1).next_multiple_of(256);
            total_layer_scratch = total_layer_scratch.saturating_add(step);
            max_single_layer = max_single_layer.max(step);
        }
    }
    let alloc_scratch = if total_layer_scratch == 0 {
        0
    } else if coalesce {
        total_layer_scratch.min(max_single_layer.max(MAX_LAYER_SCRATCH))
    } else {
        total_layer_scratch
    };
    let mut capacity = alloc_scratch;
    let scratch = if alloc_scratch == 0 {
        None
    } else if let Some((bytes, reused)) = l.take_rt_scratch(alloc_scratch) {
        capacity = bytes;
        Some(reused)
    } else {
        SCRATCH_MOST.fetch_max(alloc_scratch, Ordering::Relaxed);
        match buffer(alloc_scratch, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, "ray tracing scratch") {
            Some(scratch) => Some(scratch),
            None => {
                // The structures stay mapped but unbuilt this time: they are taken out.
                let mut m = map();
                for (r, p) in chunk.iter().enumerate() {
                    for b in &p.builds {
                        if skipped[r][b.job_index] || b.scratch.is_some() {
                            continue;
                        }
                        skipped[r][b.job_index] = true;
                        any_skipped = true;
                        if let Some(old) = m.as_mut().and_then(|m| gone_if_gen(m, b.dest, b.build_gen)) {
                            l.hold(Box::new(old));
                        }
                    }
                }
                None
            }
        }
    };
    // SAFETY: a live buffer.
    let base = scratch.as_ref().map_or(0, |s| unsafe { s.GetGPUVirtualAddress() });
    let mut layer_cursor = 0u64;
    // Build `descs` after transforms/decodes/positions updated `p.jobs[k].geometries`.
    let total_builds: usize = chunk.iter().map(|p| p.builds.len()).sum();
    let mut descs = Vec::with_capacity(total_builds);
    let mut build_resources: Vec<ID3D12Resource> = Vec::new();
    let mut build_memory = Vec::with_capacity(total_builds);
    let mut title_scratch = false;
    for (r, p) in chunk.iter().enumerate() {
        for b in &p.builds {
            if skipped[r][b.job_index] {
                continue;
            }
            if b.recorded.bind(l) {
                if let Some(slot) = &b.prev_live_slot
                    && let Some(prev) = slot.lock().unwrap_or_else(|e| e.into_inner()).take()
                {
                    l.hold(Box::new(prev));
                }
                if b.bump_bottoms_on_bind && !b.top {
                    BOTTOMS.fetch_add(1, Ordering::Release);
                }
            }
            l.keep(&b.resource);
            collect_build_resource(&mut build_resources, &b.resource);
            if coalesce && let Some(scratch_res) = &b.scratch_resource {
                l.keep(scratch_res);
                collect_build_resource(&mut build_resources, scratch_res);
            } else if b.scratch.is_some() {
                title_scratch = true;
            }
            keep_span(l, &b.span);
            if let Some(lease) = &b.lease {
                l.hold(Box::new(lease.clone()));
            }
            if let Some(h) = &b.holds {
                keep_holds(l, h);
            }
            if let Some(rs) = &b.ranges {
                l.hold(Box::new(rs.clone()));
            }
            let job = &p.jobs[b.job_index];
            let inputs = host_inputs(job.top, b.flags, job.count, &job.geometries, b.instance_descs);
            let scratch_gpu = match b.scratch {
                Some(title) => title,
                None => base + pack_layer_scratch_offset(&mut layer_cursor, alloc_scratch, b.scratch_size),
            };
            descs.push((
                D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC {
                    DestAccelerationStructureData: b.gpu,
                    Inputs: inputs,
                    SourceAccelerationStructureData: if b.updating { b.gpu } else { 0 },
                    ScratchAccelerationStructureData: scratch_gpu,
                },
                r,
                b.job_index,
                b.slot,
            ));
            build_memory.push((scratch_gpu, b.scratch_size, b.result_size));
        }
    }
    if descs.is_empty() {
        // A prepared instance array can still be visible to later title work.
        if !instances_prepared.arrays.is_empty() {
            // SAFETY: an open list.
            // Scoped to the instance dispatch's shared writes: the pool and counts.
            unsafe { l.list.ResourceBarrier(&scoped_uav_barriers([&ready.copies._pool, &ready.counts])) };
        }
        if passes {
            state.host_compute_lost();
        }
        for p in &mut chunk {
            p.armed = false;
        }
        return;
    }
    let mut post_resources: Vec<ID3D12Resource> = Vec::new();
    for p in &chunk {
        if let Some(post) = &p.post {
            collect_build_resource(&mut post_resources, &post.resource);
        }
    }
    let mut before = Vec::new();
    if !passes {
        // Scoped to the destination resources the builds write (and to the
        // layer's scratch, when it is ours); global only if none is known.
        before.extend(uav_barriers_or_global(build_resources.iter().chain(scratch.iter())));
    }
    for post in &post_resources {
        before.push(transition(post, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_UNORDERED_ACCESS));
    }
    if !before.is_empty() {
        // SAFETY: an open list; each post-build buffer starts in common.
        unsafe { l4.ResourceBarrier(&before) };
    }
    l.note_rt_write();
    l.used_pipeline_static("[layer: host ray-tracing builds]");
    // The copies of the positions, from what the builds read.
    let has_writes = chunk
        .iter()
        .enumerate()
        .any(|(r, p)| p.writes.iter().any(|(k, _)| !skipped[r][*k]));
    if has_writes {
        write_copies_batch(&ready.copies, l, &chunk, &skipped);
        passes = true;
        if order_position_copies() {
            // NVIDIA under vkd3d-proton can hang when builds overlap the position copies'
            // dispatches (upstream vodka #6204); apart from the inter-build waits.
            // SAFETY: an open list, after the position copies and before any build.
            unsafe { l4.ResourceBarrier(&[uav_barrier()]) };
        }
    }
    let _ = any_skipped;
    crate::cardzones::own(l, "layer: ray-tracing structure builds");
    // SAFETY: an open list; the structures, scratch and inputs live while the list holds
    // them; the geometry descriptions live through the calls.
    unsafe {
        let mut batch = (descs.len() > 1).then(BuildBatch::default);
        for ((desc, rec_idx, job_idx, slot), (scratch_gpu, scratch_size, result_size)) in
            descs.iter_mut().zip(build_memory)
        {
            desc.ScratchAccelerationStructureData = scratch_gpu;
            if batch.as_mut().is_some_and(|batch| {
                batch.push(
                    chunk[*rec_idx].jobs[*job_idx].top,
                    desc.DestAccelerationStructureData,
                    result_size,
                    scratch_gpu,
                    scratch_size,
                )
            }) {
                l4.ResourceBarrier(&build_barriers(&build_resources, scratch.as_ref(), title_scratch));
            }
            let info = slot.and_then(|s| {
                chunk[*rec_idx].post.as_ref().map(|post| D3D12_RAYTRACING_ACCELERATION_STRUCTURE_POSTBUILD_INFO_DESC {
                    DestBuffer: post.resource.GetGPUVirtualAddress() + 8 * u64::from(s),
                    InfoType: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_POSTBUILD_INFO_COMPACTED_SIZE,
                })
            });
            l4.BuildRaytracingAccelerationStructure(desc, info.as_ref().map(std::slice::from_ref));
        }
        // Global: besides the built structures and the scratch, this orders the positions'
        // pool and counters the passes above wrote (read by later traces) and the title's
        // later writes to the geometry the builds read (a vertex buffer skinned again while a
        // build still reads it corrupts the structure). `LARP_RT_SCOPED_BARRIERS=1` scopes it
        // to the structures and the layer's scratch as before, plus the pool and counters written.
        let mut after = if scoped_rt_barriers() {
            let mut scoped = build_barriers(&build_resources, scratch.as_ref(), title_scratch);
            let global = title_scratch || (build_resources.is_empty() && scratch.is_none());
            let tables = !instances_prepared.arrays.is_empty();
            if !global && (has_writes || tables) {
                scoped.push(pool_uav_barrier(&ready.copies._pool));
            }
            if !global && tables {
                scoped.push(pool_uav_barrier(&ready.counts));
            }
            scoped
        } else {
            vec![uav_barrier()]
        };
        for post in &post_resources {
            after.push(transition(post, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE));
        }
        l4.ResourceBarrier(&after);
    }
    for (r, p) in chunk.iter().enumerate() {
        for top in &p.tops {
            if !skipped[r][top.job_index] {
                shown_built(l, top.dest, &top.resource, top.gpu, &top.span, &top.holds);
            }
        }
    }
    give_sizes(l, &chunk, &descs);
    if let Some(scratch) = scratch {
        // The final barrier above orders this chunk's layer-owned scratch in
        // both global and scoped modes (LSKiller patch 31). Never lend title scratch.
        l.ordered_rt_scratch(capacity, scratch);
    }
    if passes {
        // Our passes set the compute root signature and pipeline.
        state.host_compute_lost();
    }
    for p in &mut chunk {
        p.armed = false;
    }
}

/// Instance dispatches share a pipeline and can overlap when they write
/// different pool allocations. The diagnostic count uses an atomic add.
#[derive(Default)]
struct InstanceBatch {
    arrays: std::collections::HashSet<u64>,
}

#[derive(Debug, PartialEq, Eq)]
enum InstanceWait {
    None,
    PriorWork,
    SameArray,
}

impl InstanceBatch {
    /// Whether to bind the pass and whether to order preceding GPU work.
    fn push(&mut self, at: u64, already_ordered: bool) -> (bool, InstanceWait) {
        let first = self.arrays.is_empty();
        let repeated = !self.arrays.insert(at);
        let wait = if first && !already_ordered {
            InstanceWait::PriorWork
        } else if repeated {
            // This orders all preceding writes to the pool, so only
            // remember the array about to be written in the new interval.
            self.arrays.clear();
            self.arrays.insert(at);
            InstanceWait::SameArray
        } else {
            InstanceWait::None
        };
        (first, wait)
    }
}

/// Builds at one level can overlap while both results and scratch are
/// disjoint. Updates in this path read their own destination. A TLAS can
/// read any mapped BLAS, so changing levels ends the batch.
#[derive(Default)]
struct BuildBatch {
    top: Option<bool>,
    results: BTreeMap<u64, u64>,
    scratch: BTreeMap<u64, u64>,
}

impl BuildBatch {
    /// Adds a build and says whether a UAV barrier must precede it.
    fn push(&mut self, top: bool, dest: u64, result_size: u64, scratch: u64, scratch_size: u64) -> bool {
        let dest_end = dest.saturating_add(result_size.max(1));
        let scratch_end = scratch.saturating_add(scratch_size.max(1));
        let overlaps = |ranges: &BTreeMap<u64, u64>, at, end| {
            ranges.range(..end).next_back().is_some_and(|(_, &last_end)| at < last_end)
        };
        let barrier = self.top.is_some_and(|old| old != top)
            || overlaps(&self.results, dest, dest_end)
            || overlaps(&self.scratch, scratch, scratch_end);
        if barrier {
            self.results.clear();
            self.scratch.clear();
        }
        self.top = Some(top);
        self.results.insert(dest, dest_end);
        self.scratch.insert(scratch, scratch_end);
        barrier
    }
}

#[cfg(test)]
mod uav_barrier_tests {
    use super::{build_barriers, scoped_uav_barriers, uav_barrier, uav_barriers_or_global};
    use windows::Win32::Graphics::Direct3D12::{D3D12_RESOURCE_BARRIER, D3D12_RESOURCE_BARRIER_TYPE_UAV, ID3D12Resource};

    /// Whether `barrier` is the global UAV barrier (`pResource` null).
    fn is_global(barrier: &D3D12_RESOURCE_BARRIER) -> bool {
        // SAFETY: every barrier here was just built as a UAV barrier.
        unsafe { barrier.Anonymous.UAV.pResource.is_none() }
    }

    #[test]
    fn global_uav_barrier_only_when_no_resource_is_known() {
        // The fallback is exactly one global UAV barrier (`pResource` null).
        let fallback = uav_barriers_or_global(std::iter::empty::<&ID3D12Resource>());
        assert_eq!(fallback.len(), 1);
        assert_eq!(fallback[0].Type, D3D12_RESOURCE_BARRIER_TYPE_UAV);
        assert!(is_global(&fallback[0]));
        assert!(scoped_uav_barriers(std::iter::empty::<&ID3D12Resource>()).is_empty());
        let global = uav_barrier();
        assert_eq!(global.Type, D3D12_RESOURCE_BARRIER_TYPE_UAV);
        assert!(is_global(&global));
        // A build on the title's scratch (resource unknown) stays global too.
        let titled = build_barriers(&[], None, true);
        assert_eq!(titled.len(), 1);
        assert!(is_global(&titled[0]));
        let no_scratch = build_barriers(&[], None, false);
        assert_eq!(no_scratch.len(), 1);
        assert!(is_global(&no_scratch[0]));
    }
}

#[cfg(test)]
mod build_batch_tests {
    use super::{
        BuildBatch, InstanceBatch, InstanceWait, changed_position_views, instance_table, ordered_scratch_addresses, scratch_range,
    };
    use std::sync::Arc;

    #[test]
    fn scratch_ranges_follow_address_order_and_ignore_duplicate_starts() {
        let inputs = [0x5000, 0x1000, 0, 0x1100, 0x1000];
        let sorted = ordered_scratch_addresses(&inputs);
        assert_eq!(scratch_range(&sorted, 0x1000, 0x1000), 0x100);
        assert_eq!(scratch_range(&sorted, 0x1100, 0x200), 0x200);
        assert_eq!(scratch_range(&sorted, 0x5000, 0x800), 0x800);
        assert_eq!(inputs[0], 0x5000);
        assert!(matches!(ordered_scratch_addresses(&sorted), std::borrow::Cow::Borrowed(_)));
    }

    #[test]
    fn position_views_rebind_only_when_their_gpu_address_changes() {
        let mut previous = None;
        assert_eq!(changed_position_views(&mut previous, [0, 2, 3, 4]), [true; 4]);
        assert_eq!(changed_position_views(&mut previous, [0, 2, 3, 4]), [false; 4]);
        assert_eq!(changed_position_views(&mut previous, [0, 5, 3, 6]), [false, true, false, true]);
        assert_eq!(changed_position_views(&mut previous, [0, 5, 3, 6]), [false; 4]);
    }

    #[test]
    fn instance_dispatches_bind_once_and_wait_for_prior_work_or_a_reused_array() {
        let mut instances = InstanceBatch::default();
        assert_eq!(instances.push(0x1000, false), (true, InstanceWait::PriorWork));
        assert_eq!(instances.push(0x2000, true), (false, InstanceWait::None));
        assert_eq!(instances.push(0x1000, true), (false, InstanceWait::SameArray));
        assert_eq!(instances.push(0x2000, true), (false, InstanceWait::None));
        assert_eq!(instances.push(0x2000, true), (false, InstanceWait::SameArray));

        let mut with_decodes = InstanceBatch::default();
        assert_eq!(with_decodes.push(0x1000, true), (true, InstanceWait::None));
    }

    #[test]
    fn instance_upload_reuses_only_the_same_snapshot_and_retries_failure() {
        let first = Arc::new(1);
        let second = Arc::new(1);
        let mut cached = None;
        assert_eq!(instance_table(&mut cached, &first, |_| Some([16, 32])), Some([16, 32]));
        assert_eq!(instance_table(&mut cached, &first, |_| panic!("already uploaded")), Some([16, 32]));
        assert_eq!(instance_table(&mut cached, &second, |_| None), None);
        assert_eq!(instance_table(&mut cached, &first, |_| panic!("failed upload did not replace it")), Some([16, 32]));
        assert_eq!(instance_table(&mut cached, &second, |_| Some([48, 64])), Some([48, 64]));
    }

    #[test]
    fn builds_share_an_end_barrier_until_result_scratch_or_level_changes() {
        let mut batch = BuildBatch::default();
        assert!(!batch.push(false, 0x1000, 0x100, 0x8000, 0x100));
        assert!(!batch.push(false, 0x1100, 0x100, 0x8100, 0x100));
        assert!(batch.push(false, 0x1200, 0x100, 0x8180, 0x100));
        assert!(!batch.push(false, 0x1000, 0x100, 0x8000, 0x100));
        assert!(batch.push(false, 0x1000, 0x100, 0x9000, 0x100));
        assert!(batch.push(true, 0x2000, 0x100, 0xA000, 0x100));
        assert!(!batch.push(true, 0x2100, 0x100, 0xA100, 0x100));
        assert!(batch.push(false, 0x3000, 0x100, 0xB000, 0x100));
    }
}

/// D3D12's (and the title's build descriptions') `ALLOW_COMPACTION` build flag.
const ALLOW_COMPACTION: u32 = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_ALLOW_COMPACTION.0 as u32;

/// A [`PostBuild`] of `qwords` qwords, zeroed; `None` (counted: no buffer) when it cannot be
/// made, and then the call's structures have no compacted size.
fn post_build(qwords: u64) -> Option<Arc<PostBuild>> {
    let (resource, data) = host()?.shared_scratch(crate::hostmem::Pool::RayTracing, qwords * 8).or_else(|| {
        C[C_NO_MEMORY].fetch_add(1, Ordering::Relaxed);
        None
    })?;
    crate::host::name(&resource, || "host ray tracing: compacted sizes".into());
    // SAFETY: the mapping of a buffer of that many bytes.
    unsafe { std::ptr::write_bytes(data, 0, qwords as usize * 8) };
    Some(Arc::new(PostBuild { resource, data }))
}

/// After the builds of [`record_jobs`] on `l` (their post-build information
/// written into `post`, in unordered access), each title ask for a compacted size of a
/// structure built here is answered: the qword copied from `post` into the host copy of the
/// title's destination, declared written, so that the layer puts it back into title memory
/// after the submission, where the title reads it (`gbuf_readback_size_qword_then_alloc_q`,
/// two BVH frames later). As a title copy into that memory is (`list.rs` `copy_owned`): a
/// buffer object there leaves its class first; a destination whose copy is the GPU's own
/// memory, or that has no copy, is not answered (counted).
fn give_sizes(
    l: &HostList,
    chunk: &[PreparedRecord],
    descs: &[(D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC, usize, usize, Option<u32>)],
) {
    for p in chunk {
        if let Some(post) = &p.post {
            l.keep(&post.resource);
        }
    }
    let mut written: Vec<ID3D12Resource> = Vec::new();
    for (_, rec_idx, k, slot) in descs {
        let p = &chunk[*rec_idx];
        let job = &p.jobs[*k];
        if job.posts.is_empty() {
            continue;
        }
        let (Some(post), Some(slot)) = (p.post.as_ref(), slot) else {
            // Built without ALLOW_COMPACTION, or the call's post-build buffer could not be
            // made.
            let why = if job.flags & ALLOW_COMPACTION == 0 { C_POST_UNFLAGGED } else { C_POST_NO_BUFFER };
            C[why].fetch_add(job.posts.len() as u64, Ordering::Relaxed);
            continue;
        };
        for &dest in &job.posts {
            // At a piece's address (`crate::pieces`): not memory; refused.
            if crate::pieces::holds(dest, 8) {
                crate::pieces::refused(crate::pieces::Refused::PostBuild, dest, 8);
                continue;
            }
            crate::bufobj::destination(dest as usize, 8);
            // The destination is a slot of the title's staging buffer, memory the GPU owns
            // (the write-combined heap): the size is stored there when the list has run, and
            // the slot remembers its answer for the title's own copy of it into the entry's
            // readback buffer ([`size_copied`]), which is what its CPU reads.
            if crate::regions::owned(dest as usize, 8) {
                let from = post.data as usize + 8 * *slot as usize;
                l.defer_write(dest as *mut u8, crate::queue::Written::Mapped(from), 8);
                SLOTS.lock().unwrap_or_else(|e| e.into_inner()).insert(dest, (post.clone(), from));
                continue;
            }
            let Some(copy) = crate::shadow::find(dest, 8).filter(|c| c.left(dest) >= 8 && !c.owned() && !c.uploaded())
            else {
                C[C_POST_NO_COPY].fetch_add(1, Ordering::Relaxed);
                continue;
            };
            copy.refresh(l, dest, 8, Ask::sized(Who::RtRange, 8));
            copy.gpu_writes(l, dest, 8);
            // SAFETY: an open list; both buffers live while the list holds them (the copy is
            // kept by its refresh).
            unsafe { l.list.CopyBufferRegion(&copy.buffer, copy.offset(dest), &post.resource, 8 * u64::from(*slot), 8) };
            C[C_POST_GIVEN].fetch_add(1, Ordering::Relaxed);
            written.push(copy.buffer.clone());
        }
    }
    if !written.is_empty() {
        // Preserve the ordering after GPU copies into title memory, scoped to
        // the exact destination copies so unrelated GPU UAV work is not stalled.
        // SAFETY: an open list.
        unsafe { l.list.ResourceBarrier(&scoped_uav_barriers(written.iter())) };
    }
}

/// Thread groups a pass of ours dispatches at most in x; its threads step by the threads
/// dispatched (D3D12's limit is 65535).
const MOST_GROUPS: u32 = 65535;

/// The instance counts the title asked top-level sizes for ([`prebuild`]): the host's size to
/// the largest count answered with it. The title sizes a top level's memory once, by a
/// prebuild of its capacity (`xmem_bvh_tlas_prebuild`), and builds any count up to that there.
static TOP_ASKS: Mutex<BTreeMap<u64, u32>> = Mutex::new(BTreeMap::new());

fn top_asks() -> std::sync::MutexGuard<'static, BTreeMap<u64, u32>> {
    TOP_ASKS.lock().unwrap_or_else(|e| e.into_inner())
}

/// The top levels' instance arrays by the structure's name, from its first build until the
/// title gives the memory at that name back ([`arrays_end`]). Taken with no other lock of this
/// module held but the pool's inside it.
static ARRAYS: Mutex<BTreeMap<u64, Arc<Range>>> = Mutex::new(BTreeMap::new());

fn arrays() -> std::sync::MutexGuard<'static, BTreeMap<u64, Arc<Range>>> {
    ARRAYS.lock().unwrap_or_else(|e| e.into_inner())
}

/// The title gives `len` bytes of structure memory at `at` back: the instance arrays of the
/// top levels named there go (a list or record that holds one keeps it until it is reset or
/// replaced).
fn arrays_end(at: u64, len: u64) {
    let ended: Vec<Arc<Range>> = {
        let mut a = arrays();
        let names: Vec<u64> = a.range(at..at + len.max(1)).map(|(&n, _)| n).collect();
        names.into_iter().filter_map(|n| a.remove(&n)).collect()
    };
    drop(ended);
}

/// The range of top-level `job`'s instance array: one for the structure's name, at one place
/// from its first build on. The structure is built in place at its name, so a list recorded
/// before a build and run after it traces the new structure: the array it bound when it was
/// recorded ([`structure`]) must be the one that build writes, in the same list order. So the
/// array is made for every count the title can build there: the largest count it asked a
/// top-level size for that fits the range it gave the structure ([`TOP_ASKS`]: its capacity),
/// and no less than this build's. A build of more instances than the array holds gets a new
/// one at another place (counted: must be 0; a list recorded before then reads the old one,
/// which is short of the new structure's instances). `None` when the pool has no room
/// (counted): the top level gets no host structure.
fn instance_array(job: &Job) -> Option<Arc<Range>> {
    let len = u64::from(job.count) * 4;
    if let Some(r) = arrays().get(&job.dest).filter(|r| r.len >= len) {
        return Some(r.clone());
    }
    // (the title's arena entries take a lock of its own: with none of ours held)
    let given = range_at(job.dest).map_or(0, |r| r.1);
    let most = top_asks().range(..=given).map(|(_, &count)| count).max().unwrap_or(0);
    let made = allocate(u64::from(most.max(job.count)) * 4, 0, true);
    match &made {
        Some(r) => {
            if arrays().insert(job.dest, r.clone()).is_some() {
                POS[X_ARRAYS_MOVED].fetch_add(1, Ordering::Relaxed);
            }
        }
        None => {
            map().as_mut().and_then(|m| gone(m, job.dest));
        }
    }
    made
}

/// Records [`TRIANGLES`] for each non-skipped bottom level across `chunk`:
/// one dispatch a geometry, from the geometry descriptions as the build takes them (the
/// decoded indices and positions in place of the console's formats).
fn write_copies_batch(copies: &Copies, l: &HostList, chunk: &[PreparedRecord], skipped: &[Vec<bool>]) {
    l.used_pipeline_static("[layer: position copies]");
    crate::cardzones::own(l, "layer: position copies for the builds");
    copies.triangles.bind(l);
    let align = |a: u64| (a & !15, (a & 15) as u32);
    let mut previous_views = None;
    for (rec_idx, p) in chunk.iter().enumerate() {
        for (k, range) in &p.writes {
            if skipped[rec_idx][*k] {
                continue;
            }
            let job = &p.jobs[*k];
            let geometries = job.geometries.len() as u32;
            let mut first = 0u32;
            for (g, d) in job.geometries.iter().enumerate() {
                let triangles = triangles_of(d);
                // SAFETY: triangle descriptions (`geometry` makes only those).
                let t = unsafe { d.Anonymous.Triangles };
                let index_size = match t.IndexFormat {
                    DXGI_FORMAT_R16_UINT => 2,
                    DXGI_FORMAT_R32_UINT => 4,
                    _ => 0,
                };
                // (a view nothing reads, where a geometry has no such buffer: the vertices', or the
                // pool's)
                let any = if t.VertexBuffer.StartAddress != 0 { t.VertexBuffer.StartAddress } else { copies.gpu };
                let (vb, vbias) = align(any);
                let (ib, ibias) = align(if index_size != 0 && t.IndexBuffer != 0 { t.IndexBuffer } else { any });
                let (tf, tbias) = align(if t.Transform3x4 != 0 { t.Transform3x4 } else { any });
                let groups = triangles.div_ceil(64).clamp(1, MOST_GROUPS);
                let constants = [
                    triangles,
                    first,
                    g as u32,
                    geometries,
                    t.VertexFormat.0 as u32,
                    t.VertexBuffer.StrideInBytes as u32,
                    t.VertexCount,
                    vbias,
                    index_size,
                    ibias,
                    u32::from(t.Transform3x4 != 0),
                    tbias,
                    groups * 64,
                    0,
                    0,
                    0,
                ];
                let output = copies.gpu + range.at;
                let [bind_vb, bind_ib, bind_tf, bind_out] = changed_position_views(&mut previous_views, [vb, ib, tf, output]);
                // SAFETY: an open list; the inputs live while the list holds them (their copies, the
                // call's decode buffer), the pool as long as the process.
                unsafe {
                    l.list.SetComputeRoot32BitConstants(0, constants.len() as u32, constants.as_ptr().cast(), 0);
                    if bind_vb {
                        l.list.SetComputeRootShaderResourceView(1, vb);
                    }
                    if bind_ib {
                        l.list.SetComputeRootShaderResourceView(2, ib);
                    }
                    if bind_tf {
                        l.list.SetComputeRootShaderResourceView(3, tf);
                    }
                    if bind_out {
                        l.list.SetComputeRootUnorderedAccessView(4, output);
                    }
                    l.list.Dispatch(groups, 1, 1);
                }
                first += triangles;
            }
            l.hold(Box::new(range.clone()));
            POS[X_WRITTEN].fetch_add(1, Ordering::Relaxed);
            POS[X_TRIANGLES].fetch_add(u64::from(first), Ordering::Relaxed);
        }
    }
}

fn changed_position_views(previous: &mut Option<[u64; 4]>, current: [u64; 4]) -> [bool; 4] {
    previous.replace(current).map_or([true; 4], |old| std::array::from_fn(|i| old[i] != current[i]))
}

/// Counts (diagnostics) the instances of a top-level build (`described`, as the call read them)
/// whose bottom level has a copy, and those whose bottom level has a host structure without
/// one, by the instance pass's table of (title, host) pairs and the copies' offsets beside it;
/// and those that name no host structure at an address whose structure ended with its memory
/// ([`ENDED`]).
#[cfg(feature = "diagnostics")]
fn count_instances(described: &[[u32; 16]], slots: u32, table: &[u64], offsets: &[u32]) {
    let (mut with, mut without) = (0u64, 0u64);
    let mut unnamed: Vec<u64> = Vec::new();
    if slots == 0 {
        return;
    }
    let mask = slots - 1;
    for d in described {
        let bottom = u64::from(d[14]) | u64::from(d[15]) << 32;
        if bottom == 0 {
            continue;
        }
        let mut slot = rt_hash_slot(bottom, mask);
        let mut found = false;
        for _ in 0..slots {
            let t = table[(slot as usize) * 2];
            if t == bottom {
                if offsets[slot as usize] != NONE {
                    with += 1;
                } else {
                    without += 1;
                }
                found = true;
                break;
            }
            if t == 0 {
                break;
            }
            slot = (slot + 1) & mask;
        }
        if !found {
            unnamed.push(bottom);
        }
    }
    POS[X_WITH].fetch_add(with, Ordering::Relaxed);
    POS[X_WITHOUT].fetch_add(without, Ordering::Relaxed);
    if !unnamed.is_empty() {
        let n = self::with(&ENDED, |e| unnamed.iter().filter(|a| e.contains_key(a)).count());
        C[C_NAMED_ENDED].fetch_add(n as u64, Ordering::Relaxed);
    }
}

fn uav_barrier() -> D3D12_RESOURCE_BARRIER {
    D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            UAV: std::mem::ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER { pResource: std::mem::ManuallyDrop::new(None) }),
        },
    }
}

/// A UAV barrier scoped to one resource (`pResource` set), so only that
/// resource's UAV accesses are ordered, unlike [`uav_barrier`]'s global one.
fn resource_uav_barrier(resource: &ID3D12Resource) -> D3D12_RESOURCE_BARRIER {
    D3D12_RESOURCE_BARRIER {
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            UAV: std::mem::ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER {
                // SAFETY: the barrier borrows the live resource for its call.
                pResource: std::mem::ManuallyDrop::new(unsafe { std::mem::transmute_copy(resource) }),
            }),
        },
        ..uav_barrier()
    }
}

/// One scoped UAV barrier per distinct resource in `resources` (several
/// builds may write ranges of one block resource), in first-seen order.
fn scoped_uav_barriers<'a>(resources: impl IntoIterator<Item = &'a ID3D12Resource>) -> Vec<D3D12_RESOURCE_BARRIER> {
    let mut seen: Vec<*mut core::ffi::c_void> = Vec::new();
    let mut barriers = Vec::new();
    for resource in resources {
        let ptr = resource.as_raw();
        if !seen.contains(&ptr) {
            seen.push(ptr);
            barriers.push(resource_uav_barrier(resource));
        }
    }
    barriers
}

/// [`scoped_uav_barriers`], or the single global UAV barrier when no
/// specific resource is known.
fn uav_barriers_or_global<'a>(resources: impl IntoIterator<Item = &'a ID3D12Resource>) -> Vec<D3D12_RESOURCE_BARRIER> {
    let barriers = scoped_uav_barriers(resources);
    if barriers.is_empty() { vec![uav_barrier()] } else { barriers }
}

/// `LARP_RT_SCOPED_BARRIERS=1`: the wait after a call's structure builds is scoped to what it
/// knows by resource, not global ([`record_jobs`]). Off by default, as upstream.
fn scoped_rt_barriers() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("LARP_RT_SCOPED_BARRIERS").is_some_and(|v| v == "1"))
}

// Prebuilt BLAS compaction ported from `xSavunBeyHD/redline` commits 1e968e05 and fd93a587
// (originally `JCLDEVER/vodka-radeon` `1d572cb` and `ka1qux/clancy-larp` `0d66ded8f507`, GPL-3.0-or-later).
const ALLOW_UPDATE: u32 = 0x1;
const PERFORM_UPDATE: u32 = 0x20;

fn parse_compact_prebuilt_rt(value: Option<&str>) -> Option<bool> {
    match value?.trim().to_ascii_lowercase().as_str() {
        "1" | "on" | "true" | "yes" => Some(true),
        "0" | "off" | "false" | "no" => Some(false),
        _ => None,
    }
}

/// Default ON for native Windows AMD RDNA 2 (RX 6000) and RDNA 3 (RX 7000);
/// strictly OFF on RDNA 4 (RX 9000) and Wine unless explicitly forced via
/// `LARP_RT_COMPACT_PREBUILT=1`.
fn compact_prebuilt_rt_for(asked: Option<bool>, amd: bool, wine: bool, rdna2_or_3: bool) -> bool {
    asked.unwrap_or(amd && !wine && rdna2_or_3)
}

fn compact_prebuilt_rt() -> bool {
    static ENV: OnceLock<Option<bool>> = OnceLock::new();
    static AUTO: OnceLock<bool> = OnceLock::new();
    static LOGGED: OnceLock<()> = OnceLock::new();
    let asked = *ENV.get_or_init(|| {
        parse_compact_prebuilt_rt(std::env::var("LARP_RT_COMPACT_PREBUILT").ok().as_deref())
    });
    let ready = crate::host::host().is_some();
    let on = match asked {
        Some(on) => on,
        None if ready => *AUTO.get_or_init(|| {
            compact_prebuilt_rt_for(
                None,
                larp_shader::emit::host_is_amd(),
                crate::host::on_wine(),
                crate::host::host_is_rdna2_or_3(),
            )
        }),
        None => false,
    };
    if asked.is_some() || AUTO.get().is_some() {
        LOGGED.get_or_init(|| {
            tracing::info!(
                on,
                auto = asked.is_none(),
                rdna2_or_3 = crate::host::host_is_rdna2_or_3(),
                "host ray tracing: prebuilt BLAS compaction (LARP_RT_COMPACT_PREBUILT)"
            );
        });
    }
    on
}

fn rehydrate_flags(flags: u32, top: bool, enabled: bool) -> u32 {
    let flags = flags & !PERFORM_UPDATE;
    if enabled && !top && flags & ALLOW_UPDATE == 0 {
        flags | ALLOW_COMPACTION
    } else {
        flags
    }
}

fn can_reuse_slab_in_place(
    same_level: bool,
    compacting: bool,
    updating: bool,
    lease_len: u64,
    needed: u64,
) -> bool {
    same_level && !compacting && (updating || lease_len >= needed)
}

fn compact_worthwhile(size: u64, len: u64) -> bool {
    size != 0 && size.checked_next_multiple_of(256).is_some_and(|n| n <= len - len.div_ceil(10))
}

fn compact_most(pressure: bool) -> usize {
    static LIMIT: OnceLock<Option<usize>> = OnceLock::new();
    LIMIT
        .get_or_init(|| std::env::var("LARP_RT_COMPACT_MOST").ok()?.trim().parse().ok())
        .unwrap_or(if pressure { 16 } else { 4 })
}

fn rt_compact_pressure(figures: Option<crate::cardmem::Figures>) -> bool {
    figures.is_some_and(|f| f.budget != 0 && f.used > f.target())
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct CompactCandidate {
    name: u64,
    build_gen: u64,
    old_len: u64,
    size: u64,
}

impl CompactCandidate {
    fn priority(&self, regular: u64) -> std::cmp::Reverse<(bool, u64, u64)> {
        std::cmp::Reverse((
            self.old_len > regular / 2,
            self.old_len.saturating_sub(self.size.next_multiple_of(256)),
            self.name,
        ))
    }
}

#[derive(Default)]
struct CompactBudget {
    frame: u64,
    bytes: u64,
}

impl CompactBudget {
    fn reserve(&mut self, frame: u64, pressure: bool, found: &mut Vec<CompactCandidate>) {
        if self.frame < frame {
            self.frame = frame;
            self.bytes = 0;
        }
        let limit = if pressure { 128 << 20 } else { 64 << 20 };
        for (i, c) in found.iter().enumerate() {
            if self.bytes != 0 && self.bytes.saturating_add(c.old_len) > limit {
                found.truncate(i);
                break;
            }
            self.bytes += c.old_len;
        }
    }
}

struct PrebuiltCompaction {
    name: u64,
    from_build_gen: u64,
    old_gpu: u64,
    old_lease: Arc<Lease>,
    old_resource: ID3D12Resource,
    new_lease: Arc<Lease>,
    size: u64,
}

struct RetiredPrebuilt {
    _old: Vec<(Arc<Lease>, ID3D12Resource)>,
    _copies: Vec<PrebuiltCompaction>,
}

// SAFETY: D3D12 objects and `Arc<Lease>` are free-threaded.
unsafe impl Send for RetiredPrebuilt {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PrebuiltDropAction {
    RestoreCompactable,
    SwapAndRetire,
    Skip,
}

fn prebuilt_drop_action(
    submitted: bool,
    cur_build_gen: u64,
    cur_gpu: u64,
    cur_top: bool,
    cur_compactable: bool,
    from_build_gen: u64,
    old_gpu: u64,
) -> PrebuiltDropAction {
    let matches = cur_build_gen == from_build_gen && cur_gpu == old_gpu && !cur_top;
    if !submitted {
        if matches {
            PrebuiltDropAction::RestoreCompactable
        } else {
            PrebuiltDropAction::Skip
        }
    } else if matches && !cur_compactable {
        PrebuiltDropAction::SwapAndRetire
    } else {
        PrebuiltDropAction::Skip
    }
}

struct PrebuiltLanded {
    copies: Vec<PrebuiltCompaction>,
    submitted: Arc<std::sync::atomic::AtomicBool>,
}

// SAFETY: D3D12 objects and Arc<Lease> are free-threaded; Landed drops only
// after the command list executing the compaction copies has finished on GPU
// (or is dropped unsubmitted, in which case `submitted` is false and claimed
// entries have `compactable` restored).
unsafe impl Send for PrebuiltLanded {}

impl Drop for PrebuiltLanded {
    fn drop(&mut self) {
        let copies = std::mem::take(&mut self.copies);
        let submitted = self.submitted.load(Ordering::Acquire);
        let mut to_retire: Vec<(Arc<Lease>, ID3D12Resource)> = Vec::new();
        let (mut count, mut from, mut to) = (0u64, 0u64, 0u64);
        {
            let mut guard = map();
            if let Some(m) = guard.as_mut() {
                for c in &copies {
                    let Some(s) = m.get_mut(&c.name) else { continue };
                    match prebuilt_drop_action(
                        submitted,
                        s.build_gen,
                        s.gpu,
                        s.top,
                        s.compactable,
                        c.from_build_gen,
                        c.old_gpu,
                    ) {
                        PrebuiltDropAction::RestoreCompactable => {
                            s.compactable = true;
                            s.compacting = false;
                        }
                        PrebuiltDropAction::SwapAndRetire => {
                            let old_lease = s.lease.replace(c.new_lease.clone());
                            let old_resource = std::mem::replace(&mut s.resource, c.new_lease.resource.clone());
                            from += s.size;
                            to += c.size;
                            count += 1;
                            s.gpu = c.new_lease.gpu;
                            s.size = c.size;
                            s.compactable = false;
                            s.compacting = false;
                            s.compacted = None;
                            s.updated = None;
                            s.in_place_ready = false;
                            s.prev_live = None;
                            s.build_gen = BUILD_GEN.fetch_add(1, Ordering::Relaxed);
                            if let Some(l) = old_lease {
                                to_retire.push((l, old_resource));
                            }
                        }
                        PrebuiltDropAction::Skip => {}
                    }
                }
                if count > 0 {
                    BOTTOMS.fetch_add(1, Ordering::Release);
                }
            }
        }
        if count > 0 {
            C[C_COMPACTED].fetch_add(count, Ordering::Relaxed);
            C[C_COMPACTED_FROM].fetch_add(from, Ordering::Relaxed);
            C[C_COMPACTED_TO].fetch_add(to, Ordering::Relaxed);
        }
        // Hold old leases and resources past all in-flight GPU submissions
        // outside `map()` so no active TLAS/trace can read overwritten bytes.
        if submitted {
            crate::host::retire(RetiredPrebuilt { _old: to_retire, _copies: copies });
        }
    }
}

fn prebuilt_candidates(most: usize, largest_first: bool) -> Vec<CompactCandidate> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let mut found = Vec::new();
    if most == 0 {
        return found;
    }
    let guard = map_read();
    let Some(m) = guard.as_ref() else { return found };
    let start = NEXT.load(Ordering::Relaxed);
    let mut next = start;
    let scan = if largest_first { 4096 } else { most.max(1024) };
    for (&name, s) in m.range(start..).chain(m.range(..start)).take(scan) {
        next = name.wrapping_add(1);
        if s.top || s.updatable || !s.compactable || s.compacting {
            continue;
        }
        if !s.recorded.submitted.load(Ordering::Acquire) {
            continue;
        }
        let Some(lease) = s.lease.as_ref() else { continue };
        let Some(size) = s.compacted_size() else { continue };
        if !compact_worthwhile(size, lease.len) {
            continue;
        }
        found.push(CompactCandidate { name, build_gen: s.build_gen, old_len: lease.len, size });
        if !largest_first && found.len() == most {
            break;
        }
    }
    NEXT.store(next, Ordering::Relaxed);
    drop(guard);
    if largest_first {
        let regular = SLAB;
        if found.len() > most {
            found.select_nth_unstable_by_key(most, |c| c.priority(regular));
            found.truncate(most);
        }
        found.sort_unstable_by_key(|c| c.priority(regular));
    }
    found
}

fn compact_prebuilt(l: &HostList, l4: &ID3D12GraphicsCommandList4) {
    static BUDGET: Mutex<CompactBudget> = Mutex::new(CompactBudget { frame: 0, bytes: 0 });
    let pressure = rt_compact_pressure(crate::cardmem::figures());
    let frame = crate::frame::current();
    let mut found = prebuilt_candidates(compact_most(pressure), pressure);
    if found.is_empty() {
        return;
    }
    BUDGET.lock().unwrap_or_else(|e| e.into_inner()).reserve(frame, pressure, &mut found);
    let mut taken = Vec::with_capacity(found.len());
    for c in found {
        // Allocate outside `map()`.
        let Some(new_lease) = Lease::take(c.size) else { break };
        taken.push((c, Arc::new(new_lease)));
    }
    if taken.is_empty() {
        return;
    }
    let mut copies = Vec::with_capacity(taken.len());
    {
        let mut guard = map();
        let Some(m) = guard.as_mut() else { return };
        for (c, new_lease) in taken {
            let Some(s) = m.get_mut(&c.name) else { continue };
            if s.build_gen != c.build_gen
                || s.top
                || s.updatable
                || !s.compactable
                || s.compacting
                || !s.recorded.submitted.load(Ordering::Acquire)
            {
                continue;
            }
            let Some(old_lease) = s.lease.as_ref() else { continue };
            let Some(now) = s.compacted_size() else { continue };
            if now != c.size || now > new_lease.len {
                continue;
            }
            let old_end = old_lease.gpu.saturating_add(old_lease.len);
            let new_end = new_lease.gpu.saturating_add(new_lease.len);
            let disjoint = old_end <= new_lease.gpu || new_end <= old_lease.gpu;
            if !disjoint {
                continue;
            }
            // Mark in-flight immediately so consecutive frames do not queue a
            // duplicate compaction copy or reuse `old_lease` in place;
            // PrebuiltLanded restores it if dropped without being submitted.
            s.compactable = false;
            s.compacting = true;
            copies.push(PrebuiltCompaction {
                name: c.name,
                from_build_gen: c.build_gen,
                old_gpu: old_lease.gpu,
                old_lease: old_lease.clone(),
                old_resource: s.resource.clone(),
                new_lease,
                size: now,
            });
        }
    }
    if copies.is_empty() {
        return;
    }
    let submitted = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mark = submitted.clone();
    l.defer_host(move || mark.store(true, Ordering::Release));
    let before = uav_barriers_or_global(copies.iter().flat_map(|c| [&c.old_resource, &c.new_lease.resource]));
    let after = uav_barriers_or_global(copies.iter().map(|c| &c.new_lease.resource));
    crate::host::trail(|| {
        let from: u64 = copies.iter().map(|c| c.old_lease.len).sum();
        let to: u64 = copies.iter().map(|c| c.size).sum();
        format!("prebuilt BLAS compaction: {} copies, {from} to {to} bytes", copies.len())
    });
    l.note_rt_write();
    // SAFETY: open list, disjoint slab leases held alive until the list finishes on GPU.
    unsafe {
        l4.ResourceBarrier(&before);
        for c in &copies {
            l4.CopyRaytracingAccelerationStructure(
                c.new_lease.gpu,
                c.old_gpu,
                D3D12_RAYTRACING_ACCELERATION_STRUCTURE_COPY_MODE_COMPACT,
            );
        }
        l4.ResourceBarrier(&after);
    }
    for c in &copies {
        l.keep(&c.old_resource);
        l.keep(&c.new_lease.resource);
    }
    l.hold(Box::new(PrebuiltLanded { copies, submitted }));
}

/// Whether a global wait stands between the position copies and the builds: NVIDIA under Wine.
fn order_position_copies() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| larp_shader::emit::host_nvidia() && crate::host::on_wine())
}

/// The UAV barriers that must precede a build whose batch cannot overlap
/// the builds before it: scoped to every build destination (and the
/// layer's scratch) when those resources are all known; global when a
/// build uses the title's scratch, whose resource is not known here.
fn build_barriers(
    resources: &[ID3D12Resource],
    scratch: Option<&ID3D12Resource>,
    title_scratch: bool,
) -> Vec<D3D12_RESOURCE_BARRIER> {
    if title_scratch {
        return vec![uav_barrier()];
    }
    uav_barriers_or_global(resources.iter().chain(scratch))
}

/// Adds `resource` to the distinct build destinations `resources`.
fn collect_build_resource(resources: &mut Vec<ID3D12Resource>, resource: &ID3D12Resource) {
    if resources.iter().all(|r| r.as_raw() != resource.as_raw()) {
        resources.push(resource.clone());
    }
}

fn pool_uav_barrier(pool: &ID3D12Resource) -> D3D12_RESOURCE_BARRIER {
    D3D12_RESOURCE_BARRIER {
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            UAV: std::mem::ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER {
                // SAFETY: the barrier borrows the live pool for its call.
                pResource: std::mem::ManuallyDrop::new(unsafe { std::mem::transmute_copy(pool) }),
            }),
        },
        ..uav_barrier()
    }
}

/// Deduplicated resources that need a UAV barrier ahead of
/// `CopyRaytracingAccelerationStructure` and its accompanying positions-pool
/// copy dispatch in [`copied`]: always `from`, `dest` when distinct from `from`
/// (ordering against prior reads/writes to a reused destination buffer on the
/// same list), and `pool` when the positions copy dispatch runs (RAW/WAR on
/// `ready.copies._pool`).
fn pre_copy_uav_targets<T: Copy + Eq>(from: T, dest: T, pool: Option<T>) -> ([T; 3], usize) {
    let mut out = [from; 3];
    let mut len = 1;
    if dest != from {
        out[len] = dest;
        len += 1;
    }
    if let Some(p) = pool
        && !out[..len].contains(&p)
    {
        out[len] = p;
        len += 1;
    }
    (out, len)
}

#[cfg(test)]
mod visibility_tests {
    use super::{Recorded, from_newest_submitted, visible_version};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

    fn recorded(list: u64, submitted: bool) -> Recorded {
        Recorded {
            list: Arc::new(AtomicU64::new(list)),
            submitted: Arc::new(AtomicBool::new(submitted)),
        }
    }

    fn see(list: u64, current: &Recorded, earlier: &[Recorded]) -> Option<Option<usize>> {
        visible_version(list, current, earlier, |r| r)
    }

    #[test]
    fn direct_trace_ignores_a_foreign_first_build_until_submission() {
        let first = recorded(10, false);
        assert_eq!(see(20, &first, &[]), None);
        assert_eq!(see(10, &first, &[]), Some(None));
        first.submitted.store(true, Ordering::Release);
        assert_eq!(see(20, &first, &[]), Some(None));
    }

    #[test]
    fn direct_trace_binds_its_own_or_the_newest_submitted_version() {
        let mut earlier = vec![recorded(10, true)];
        let own = recorded(20, false);
        // Its own list sees the new version; another sees the submitted one.
        assert_eq!(see(20, &own, &earlier), Some(None));
        assert_eq!(see(40, &own, &earlier), Some(Some(0)));
        // A rebuild on a third list over the pending one keeps both earlier versions.
        earlier.push(own.clone());
        from_newest_submitted(&mut earlier, Recorded::submitted);
        assert_eq!(earlier.len(), 2);
        let foreign = recorded(30, false);
        assert_eq!(see(30, &foreign, &earlier), Some(None));
        assert_eq!(see(20, &foreign, &earlier), Some(Some(1)));
        assert_eq!(see(40, &foreign, &earlier), Some(Some(0)));
        // Once the middle one is submitted, it is what other lists see, and the oldest goes.
        own.submitted.store(true, Ordering::Release);
        assert_eq!(see(40, &foreign, &earlier), Some(Some(1)));
        from_newest_submitted(&mut earlier, Recorded::submitted);
        assert_eq!(earlier.len(), 1);
        assert_eq!(earlier[0].list.load(Ordering::Acquire), 20);
    }

    #[test]
    fn a_list_never_submitted_is_never_seen_by_another() {
        // Reset without a submission: its id is gone, and its flag stays down.
        let dropped = recorded(10, false);
        let earlier = vec![recorded(5, true)];
        for list in [11, 12, 13] {
            assert_eq!(see(list, &dropped, &earlier), Some(Some(0)));
        }
        let mut none_submitted = vec![recorded(1, false), recorded(2, false)];
        from_newest_submitted(&mut none_submitted, Recorded::submitted);
        assert_eq!(none_submitted.len(), 2, "nothing is dropped before a submitted version");
        assert_eq!(see(3, &dropped, &none_submitted), None);
    }

    #[test]
    fn pending_record_is_invisible_until_bound() {
        let pending = Recorded::pending();
        let earlier = vec![recorded(5, true)];
        assert_eq!(see(10, &pending, &[]), None);
        assert_eq!(see(10, &pending, &earlier), Some(Some(0)));
        assert_eq!(see(u64::MAX, &pending, &[]), None);
        pending.list.store(10, Ordering::Release);
        assert_eq!(see(10, &pending, &earlier), Some(None));
        assert_eq!(see(20, &pending, &earlier), Some(Some(0)));
        pending.submitted.store(true, Ordering::Release);
        assert_eq!(see(20, &pending, &earlier), Some(None));
    }
}

#[cfg(test)]
mod pre_copy_uav_targets_tests {
    #[test]
    fn pre_copy_uav_targets_includes_dest_and_positions_pool_without_duplicates() {
        use super::pre_copy_uav_targets;

        // Distinct AS buffers + positions copy: barriers all three in one batch.
        let (targets, len) = pre_copy_uav_targets(1u32, 2, Some(3));
        assert_eq!(&targets[..len], &[1, 2, 3]);

        // Distinct AS buffers without positions copy: barriers source and destination.
        let (targets, len) = pre_copy_uav_targets(1u32, 2, None);
        assert_eq!(&targets[..len], &[1, 2]);

        // Suballocated source and destination in the same buffer + positions copy: deduplicates AS buffer.
        let (targets, len) = pre_copy_uav_targets(1u32, 1, Some(3));
        assert_eq!(&targets[..len], &[1, 3]);

        // Same AS buffer and no positions copy: single barrier.
        let (targets, len) = pre_copy_uav_targets(1u32, 1, None);
        assert_eq!(&targets[..len], &[1]);
    }
}

// ---- our passes ----

/// A compute pass of ours.
struct Pass {
    root: ID3D12RootSignature,
    pso: ID3D12PipelineState,
}

impl Pass {
    fn bind(&self, l: &HostList) {
        // SAFETY: an open list; the objects live as long as the process.
        unsafe {
            l.list.SetComputeRootSignature(&self.root);
            l.list.SetPipelineState(&self.pso);
        }
    }
}

/// Root parameters: `constants` constants at b0, then root SRVs and UAVs from register 0 each.
struct RootShape {
    constants: u32,
    srvs: u32,
    uavs: u32,
}

const DECODE_ROOT: RootShape = RootShape { constants: 5, srvs: 1, uavs: 1 };
const POSITIONS_ROOT: RootShape = RootShape { constants: 4, srvs: 1, uavs: 1 };
/// [`INSTANCES`]: the copies' offsets beside the table (t2), the instance array (u2).
const INSTANCES_ROOT: RootShape = RootShape { constants: 6, srvs: 3, uavs: 3 };
const INSTANCES_PTLAS_ROOT: RootShape = RootShape { constants: ptlas::INSTANCES_PTLAS_CONSTANTS, srvs: 3, uavs: 3 };
const TRIANGLES_ROOT: RootShape = RootShape { constants: 16, srvs: 3, uavs: 1 };
const COPY_ROOT: RootShape = RootShape { constants: 4, srvs: 0, uavs: 1 };

/// One of our passes, `source` compiled for a root signature of `shape`.
fn pass(device: &ID3D12Device, what: &str, source: &str, shape: &RootShape) -> Option<Pass> {
    let mut code: Option<ID3DBlob> = None;
    let mut errors: Option<ID3DBlob> = None;
    // SAFETY: the source and names live through the call; out pointers ours.
    let compiled = unsafe {
        D3DCompile(
            source.as_ptr().cast(),
            source.len(),
            PCSTR::null(),
            None,
            None,
            s!("main"),
            s!("cs_5_1"),
            0,
            0,
            &mut code,
            Some(&mut errors),
        )
    };
    if compiled.is_err() {
        let text = errors.map(|e| {
            // SAFETY: the blob's own bytes.
            let b = unsafe { std::slice::from_raw_parts(e.GetBufferPointer().cast::<u8>(), e.GetBufferSize()) };
            String::from_utf8_lossy(b).into_owned()
        });
        tracing::warn!(what, errors = text.unwrap_or_default(), "host ray tracing: a pass of ours does not compile");
        return None;
    }
    let code = code?;
    let mut params = vec![crate::host::root_param_constants(0, shape.constants)];
    params.extend((0..shape.srvs).map(|r| crate::host::root_param_descriptor(D3D12_ROOT_PARAMETER_TYPE_SRV, r)));
    params.extend((0..shape.uavs).map(|r| crate::host::root_param_descriptor(D3D12_ROOT_PARAMETER_TYPE_UAV, r)));
    let root = crate::host::root_signature_from_params(device, &params).ok()?;
    // SAFETY: the blob's own bytes; the root signature outlives the call.
    let pso = unsafe {
        let bytes = std::slice::from_raw_parts(code.GetBufferPointer().cast::<u8>(), code.GetBufferSize());
        device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
            pRootSignature: std::mem::transmute_copy(&root),
            CS: D3D12_SHADER_BYTECODE { pShaderBytecode: bytes.as_ptr().cast(), BytecodeLength: bytes.len() },
            ..Default::default()
        })
    };
    match pso {
        Ok(pso) => Some(Pass { root, pso }),
        Err(e) => {
            tracing::warn!(what, error = %e, "host ray tracing: a pass of ours has no pipeline");
            None
        }
    }
}

/// The bytes [`DECODE`] writes for `triangles` triangles, on 256 bytes: 12 a pair.
fn decoded_indices(triangles: u32) -> u64 {
    (u64::from(triangles.div_ceil(2)) * 12).next_multiple_of(256)
}

/// The console's packed index buffer (DXGI format 53) as 16-bit
/// indices (R16_UINT, what the title's prebuilds are told; an index is one of the buffer's
/// 16-bit values), in triangle order, one pair of triangles a thread: the pair's six indices are
/// three whole dwords at 12 bytes a pair, so no two threads write one dword (a store to a
/// `RWByteAddressBuffer` is of dwords). The last pair of an odd count has a second triangle of
/// 0 0 0, past the build's index count. At `bias` bytes into t0: a 12-byte header (dword 0 bits
/// 16:0 the block records, dword 1 the triangle dwords), the 16-byte block records, a dword per
/// triangle (corners in bits 6:0, 13:7, 20:14, block in 31:21), then the 16-bit indices; a
/// block's base in indices is its record's dword 0 bit 14 << 16 | dword 1 bits 15:0. A triangle
/// past the triangle dwords is 0 0 0. `swap`: corners 0 and 2 change places (the geometry's
/// stride bit 15).
const DECODE: &str = r"
cbuffer C : register(b0) { uint triangles; uint swap; uint bias; uint vertex_count; uint ib_bytes; };
ByteAddressBuffer ib : register(t0);
RWByteAddressBuffer outb : register(u0);
uint u16at(uint o) {
    uint a = bias + o;
    uint w = ib.Load(a & ~3u);
    return (w >> ((a & 2u) * 8u)) & 0xFFFFu;
}
uint3 corners(uint t, uint first, uint words, uint blocks, uint at) {
    if (t >= triangles || t >= words) return uint3(0u, 0u, 0u);
    uint tri = ib.Load(bias + first + 4u * t);
    uint id = tri >> 21;
    if (id >= blocks) return uint3(0u, 0u, 0u);
    uint2 rec = ib.Load2(bias + 12u + 16u * id);
    uint base = (((rec.x >> 14) & 1u) << 16) | (rec.y & 0xFFFFu);
    uint c0 = tri & 0x7Fu;
    uint c1 = (tri >> 7) & 0x7Fu;
    uint c2 = (tri >> 14) & 0x7Fu;
    if (swap != 0u) { uint c = c0; c0 = c2; c2 = c; }
    uint max_c = max(c0, max(c1, c2));
    uint max_off = 2u * (base + max_c);
    uint stream_bytes = ib_bytes - at;
    if (stream_bytes < 4u || (max_off & ~3u) > stream_bytes - 4u) return uint3(0u, 0u, 0u);
    uint3 v = uint3(u16at(at + 2u * (base + c0)), u16at(at + 2u * (base + c1)), u16at(at + 2u * (base + c2)));
    if (v.x >= vertex_count || v.y >= vertex_count || v.z >= vertex_count) {
        return uint3(0u, 0u, 0u);
    }
    return v;
}
[numthreads(64, 1, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    uint p = id.x;
    if (2u * p >= triangles) return;
    uint blocks = ib.Load(bias) & 0x1FFFFu;
    uint words = ib.Load(bias + 4u);
    uint first = 12u + 16u * blocks;
    if (vertex_count == 0u || first > ib_bytes || words > ((ib_bytes - first) >> 2)) {
        outb.Store3(12u * p, uint3(0u, 0u, 0u));
        return;
    }
    uint at = first + 4u * words;
    uint3 a = corners(2u * p, first, words, blocks, at);
    uint3 b = corners(2u * p + 1u, first, words, blocks, at);
    outb.Store3(12u * p, uint3(a.x | (a.y << 16), a.z | (b.x << 16), b.y | (b.z << 16)));
}
";

/// Bytes of vertex format 16's header before the vertex buffer ([`POSITIONS`]).
const HEADER: u64 = 32;

/// [`POSITIONS`] on the CPU, for the report: one vertex (dwords `d0`, `d1`) with its geometry's
/// header (8 dwords).
#[cfg(feature = "diagnostics")]
fn quantised(header: &[u32; 8], d0: u32, d1: u32) -> [f64; 3] {
    let q = [d0 >> 8, ((d1 & 0xFFFF) << 8) | (d0 & 0xFF), d1 >> 16];
    let p: [f32; 3] = std::array::from_fn(|i| q[i] as f32 * f32::from_bits(header[4 + i]) + f32::from_bits(header[i]));
    let p = p.map(f64::from);
    match header[3] {
        0 => [p[2], p[1], p[0]],
        1 => [p[1], p[2], p[0]],
        _ => p,
    }
}

/// The console's vertex format 16, a quantised position of 8 bytes, as the console's builder
/// decodes it (`LeafRehydration` block 404), written as R32G32B32_FLOAT
/// for every vertex of a geometry, one vertex a thread. [`HEADER`] bytes before the vertex
/// buffer (at `bias` bytes into t0): the offset (3 floats) and a mode dword, then the scale (3
/// floats) at -16. A vertex is two dwords d0, d1 at the stride's step: a = d0 bits 31:8, b = d1
/// bits 15:0 << 8 | d0 bits 7:0, c = d1 bits 31:16, as unsigned integers;
/// p = (a, b, c) * scale + offset per component. The mode orders p's components as x, y, z:
/// 0 (p2, p1, p0), 1 (p1, p2, p0), any other (p0, p1, p2).
/// Whether unloaded packed shapes (`POSITIONS`) clamp invalid/huge vertices to a finite
/// degenerate point `[0, 0, 0]` instead of quiet NaN (`LARP_RT_BROKEN_POINTS`, default ON
/// on AMD cards so BVH refits never ingest NaN bounds).
fn rt_broken_points_for(asked: Option<bool>, amd: bool) -> bool {
    asked.unwrap_or(amd)
}

fn parse_rt_broken_points(raw: Option<&str>, amd: bool) -> bool {
    let asked = raw.and_then(|v| match v.trim().to_ascii_lowercase().as_str() {
        "0" | "off" | "false" | "no" => Some(false),
        "1" | "on" | "true" | "yes" => Some(true),
        _ => None,
    });
    rt_broken_points_for(asked, amd)
}

fn rt_broken_points() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let raw = std::env::var("LARP_RT_BROKEN_POINTS").ok();
        let has_override = raw.as_deref().is_some_and(|v| {
            matches!(
                v.trim().to_ascii_lowercase().as_str(),
                "0" | "off" | "false" | "no" | "1" | "on" | "true" | "yes"
            )
        });
        let on = parse_rt_broken_points(raw.as_deref(), larp_shader::emit::host_is_amd());
        if on || has_override {
            tracing::info!(
                on,
                auto = !has_override,
                "host ray tracing: invalid quantised vertices clamped to finite origin (LARP_RT_BROKEN_POINTS)"
            );
        }
        on
    })
}

const POSITIONS: &str = r"
cbuffer C : register(b0) { uint vertices; uint stride; uint bias; uint broken_mode; };
ByteAddressBuffer vb : register(t0);
RWByteAddressBuffer outb : register(u0);
[numthreads(64, 1, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    uint v = id.x;
    if (v >= vertices) return;
    uint4 head = vb.Load4(bias);
    float3 offset = asfloat(head.xyz);
    float3 scale = asfloat(vb.Load3(bias + 16u));
    uint2 d = vb.Load2(bias + 32u + stride * v);
    float3 q = float3(float(d.x >> 8), float(((d.y & 0xFFFFu) << 8) | (d.x & 0xFFu)), float(d.y >> 16));
    float3 p = q * scale + offset;
    float3 o = head.w == 0u ? p.zyx : (head.w == 1u ? p.yzx : p);
    uint3 u = asuint(o);
    uint3 m = u & 0x7FFFFFFFu;
    // Map NaN, +/-Inf, or |coord| > 1e10 (0x501502F9) to finite origin when broken_mode != 0
    // (keeps triangles active without NaN bounds for BVH refits), else quiet NaN.
    if (m.x > 0x501502F9u || m.y > 0x501502F9u || m.z > 0x501502F9u) {
        u = (broken_mode != 0u)
            ? uint3(0u, 0u, 0u)
            : uint3(0x7FC00000u, 0x7FC00000u, 0x7FC00000u);
    }
    outb.Store3(12u * v, u);
}
";

/// The title's instance descriptions (64 bytes, the bottom level's title address at +56) with
/// that address replaced by its host structure's, found in an open-addressed power-of-two hash
/// table of `(title_gpu_lo, title_gpu_hi, host_gpu_lo, host_gpu_hi)` at stride 16 bytes (slot count
/// `entries`, load factor <= 0.5, key 0 marks an empty slot), with the flags byte (+55) cut to the
/// four D3D12 instance flags. An instance whose structure is not found gets mask 0 and no
/// structure (it stays in its place, so instance indices do not move), and is counted.
///
/// Beside the table, a dword per slot (`copies`, t2), the pool offset of the entry's copy or
/// [`NONE`]; instance i's goes to dword i of the instance array (`arrayb`, u2), [`NONE`] for an
/// instance that names no bottom level or one with no host structure.
///
/// With a stand-in (its card address in the last two constants, on a Radeon: [`StandIn`]) the
/// first instance is never left inactive: without a bottom level, with mask 0 or with a
/// transform of zeros it names the stand-in, where it is.
const INSTANCES: &str = r"
cbuffer C : register(b0) { uint count; uint entries; uint bias; uint unused; uint2 stand_in; };
ByteAddressBuffer src : register(t0);
ByteAddressBuffer table : register(t1);
RWByteAddressBuffer outb : register(u0);
RWByteAddressBuffer misses : register(u1);
ByteAddressBuffer copies : register(t2);
RWByteAddressBuffer arrayb : register(u2);
uint rt_hash(uint2 k) {
    uint h = k.x ^ (k.y * 0x9E3779B9u);
    h ^= h >> 16u;
    h *= 0x85EBCA6Bu;
    h ^= h >> 13u;
    return h;
}
[numthreads(64, 1, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    uint i = id.x;
    if (i >= count) return;
    uint at = bias + 64u * i;
    uint4 d0 = src.Load4(at);
    uint4 d1 = src.Load4(at + 16u);
    uint4 d2 = src.Load4(at + 32u);
    uint4 d3 = src.Load4(at + 48u);
    d3.y &= 0x0FFFFFFFu;
    uint2 blas = d3.zw;
    uint copy = 4294967295u;
    if (entries != 0u && (blas.x != 0u || blas.y != 0u)) {
        uint mask = entries - 1u;
        uint slot = rt_hash(blas) & mask;
        bool found = false;
        uint2 found_gpu = uint2(0u, 0u);
        for (uint probe = 0u; probe <= mask; ++probe) {
            uint4 entry = table.Load4(16u * slot);
            if (entry.x == blas.x && entry.y == blas.y) {
                found = entry.z != 0u || entry.w != 0u;
                found_gpu = entry.zw;
                if (found) {
                    copy = copies.Load(4u * slot);
                }
                break;
            }
            if (entry.x == 0u && entry.y == 0u) {
                break;
            }
            slot = (slot + 1u) & mask;
        }
        if (found) {
            d3.zw = found_gpu;
        } else {
            d3.x &= 0x00FFFFFFu;
            d3.zw = uint2(0u, 0u);
            uint was;
            misses.InterlockedAdd(0, 1u, was);
        }
    }
    if (i == 0u && (stand_in.x != 0u || stand_in.y != 0u)) {
        uint3 turned = (d0.xyz | d1.xyz | d2.xyz) & 0x7F800000u;
        bool flat = (turned.x | turned.y | turned.z) == 0u;
        if (flat || d3.x < 0x01000000u || (d3.z == 0u && d3.w == 0u)) {
            if (flat) {
                d0.xyz = uint3(0x3F800000u, 0u, 0u);
                d1.xyz = uint3(0u, 0x3F800000u, 0u);
                d2.xyz = uint3(0u, 0u, 0x3F800000u);
            }
            d3.x |= 0xFF000000u;
            d3.zw = stand_in;
            copy = 4294967295u;
        }
    }
    outb.Store4(64u * i, d0);
    outb.Store4(64u * i + 16u, d1);
    outb.Store4(64u * i + 32u, d2);
    outb.Store4(64u * i + 48u, d3);
    arrayb.Store(4u * i, copy);
}
";

/// A bottom level's copy of its triangles' positions ([`Range`]), one geometry a dispatch,
/// from the inputs its build reads: vertices at `vbias` bytes into t0 (stride, count, the DXGI
/// format the build takes: the decoded format 16 is R32G32B32_FLOAT), indices at `ibias` into
/// t1 (2 or 4 bytes; 0: none, the vertices in threes), the Transform3x4 at `tbias` into t2
/// (when `transform`), into u0 from the range's start. A vertex is decoded as D3D12 reads it:
/// UNORM n / (2^b - 1), SNORM max(n / (2^(b-1) - 1), -1), a two-component format's z 0, a
/// fourth component not read. An index past the vertices reads the last vertex (a root view
/// has no bounds). Thread 0 writes the geometry's dword of the header (and the first
/// geometry's the count, the last's the total); the threads step by `threads`.
const TRIANGLES: &str = r"
cbuffer C : register(b0) {
    uint triangles; uint first; uint geometry; uint geometries;
    uint format; uint stride; uint vertices; uint vbias;
    uint index_size; uint ibias; uint transform; uint tbias;
    uint threads; uint unused0; uint unused1; uint unused2;
};
ByteAddressBuffer vb : register(t0);
ByteAddressBuffer ib : register(t1);
ByteAddressBuffer tf : register(t2);
RWByteAddressBuffer outb : register(u0);
uint3 tri_indices(uint t) {
    if (index_size == 0u) return uint3(3u * t, 3u * t + 1u, 3u * t + 2u);
    if (index_size == 4u) return ib.Load3(ibias + 12u * t);
    uint base = ibias + 6u * t;
    uint2 iw = ib.Load2(base & ~3u);
    if ((base & 2u) == 0u) return uint3(iw.x & 0xFFFFu, iw.x >> 16u, iw.y & 0xFFFFu);
    return uint3(iw.x >> 16u, iw.y & 0xFFFFu, iw.y >> 16u);
}
uint3 load_u16x3(uint a) {
    uint2 w = vb.Load2(a & ~3u);
    if ((a & 2u) == 0u) return uint3(w.x & 0xFFFFu, w.x >> 16u, w.y & 0xFFFFu);
    return uint3(w.x >> 16u, w.y & 0xFFFFu, w.y >> 16u);
}
uint2 load_u16x2(uint a) {
    if ((a & 2u) == 0u) {
        uint w = vb.Load(a);
        return uint2(w & 0xFFFFu, w >> 16u);
    }
    uint2 w = vb.Load2(a & ~3u);
    return uint2(w.x >> 16u, w.y & 0xFFFFu);
}
uint3 load_u8x3(uint a) {
    uint sh = (a & 3u) * 8u;
    if (sh <= 8u) {
        uint w = vb.Load(a & ~3u) >> sh;
        return uint3(w & 0xFFu, (w >> 8u) & 0xFFu, (w >> 16u) & 0xFFu);
    }
    uint2 w = vb.Load2(a & ~3u);
    uint packed = (w.x >> sh) | (w.y << (32u - sh));
    return uint3(packed & 0xFFu, (packed >> 8u) & 0xFFu, (packed >> 16u) & 0xFFu);
}
uint2 load_u8x2(uint a) {
    uint sh = (a & 3u) * 8u;
    if (sh <= 16u) {
        uint w = vb.Load(a & ~3u) >> sh;
        return uint2(w & 0xFFu, (w >> 8u) & 0xFFu);
    }
    uint2 w = vb.Load2(a & ~3u);
    return uint2(w.x >> 24u, w.y & 0xFFu);
}
float unorm16(uint h) { return float(h) / 65535.0; }
float snorm16(uint h) { return max(float(asint(h << 16u) >> 16) / 32767.0, -1.0); }
float unorm8(uint b) { return float(b) / 255.0; }
float snorm8(uint b) { return max(float(asint(b << 24u) >> 24) / 127.0, -1.0); }
float3 vertex(uint v) {
    uint a = vbias + stride * min(v, max(vertices, 1u) - 1u);
    switch (format) {
        case 6u: return asfloat(vb.Load3(a));
        case 10u: { uint3 u = load_u16x3(a); return float3(f16tof32(u.x), f16tof32(u.y), f16tof32(u.z)); }
        case 34u: { uint2 u = load_u16x2(a); return float3(f16tof32(u.x), f16tof32(u.y), 0.0); }
        case 13u: { uint3 u = load_u16x3(a); return float3(snorm16(u.x), snorm16(u.y), snorm16(u.z)); }
        case 37u: { uint2 u = load_u16x2(a); return float3(snorm16(u.x), snorm16(u.y), 0.0); }
        case 11u: { uint3 u = load_u16x3(a); return float3(unorm16(u.x), unorm16(u.y), unorm16(u.z)); }
        case 35u: { uint2 u = load_u16x2(a); return float3(unorm16(u.x), unorm16(u.y), 0.0); }
        case 24u: { uint w = vb.Load(a); return float3(float(w & 0x3FFu), float((w >> 10u) & 0x3FFu), float((w >> 20u) & 0x3FFu)) / 1023.0; }
        case 28u: { uint3 u = load_u8x3(a); return float3(unorm8(u.x), unorm8(u.y), unorm8(u.z)); }
        case 31u: { uint3 u = load_u8x3(a); return float3(snorm8(u.x), snorm8(u.y), snorm8(u.z)); }
        case 49u: { uint2 u = load_u8x2(a); return float3(unorm8(u.x), unorm8(u.y), 0.0); }
        case 51u: { uint2 u = load_u8x2(a); return float3(snorm8(u.x), snorm8(u.y), 0.0); }
        default: return float3(0.0, 0.0, 0.0);
    }
}
float3 placed(float3 p, float4 r0, float4 r1, float4 r2) {
    if (transform == 0u) return p;
    return float3(dot(r0.xyz, p) + r0.w, dot(r1.xyz, p) + r1.w, dot(r2.xyz, p) + r2.w);
}
[numthreads(64, 1, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    if (id.x == 0u) {
        if (geometry == 0u) outb.Store(0u, geometries);
        outb.Store(4u + 4u * geometry, first);
        if (geometry + 1u == geometries) outb.Store(8u + 4u * geometry, first + triangles);
    }
    float4 r0 = float4(0.0, 0.0, 0.0, 0.0);
    float4 r1 = float4(0.0, 0.0, 0.0, 0.0);
    float4 r2 = float4(0.0, 0.0, 0.0, 0.0);
    if (transform != 0u && id.x < triangles) {
        r0 = asfloat(tf.Load4(tbias));
        r1 = asfloat(tf.Load4(tbias + 16u));
        r2 = asfloat(tf.Load4(tbias + 32u));
    }
    uint area = 4u * (geometries + 2u);
    for (uint t = id.x; t < triangles; t += threads) {
        uint3 idx = tri_indices(t);
        float3 p0 = placed(vertex(idx.x), r0, r1, r2);
        float3 p1 = placed(vertex(idx.y), r0, r1, r2);
        float3 p2 = placed(vertex(idx.z), r0, r1, r2);
        uint at = area + 36u * (first + t);
        outb.Store3(at, asuint(p0));
        outb.Store3(at + 12u, asuint(p1));
        outb.Store3(at + 24u, asuint(p2));
    }
}
";

/// A range of the pool copied to another: `quads` 16-byte units from byte `source` to byte
/// `dest` of u0, the threads stepping by `threads`.
const COPY: &str = r"
cbuffer C : register(b0) { uint source; uint dest; uint quads; uint threads; };
RWByteAddressBuffer pool : register(u0);
[numthreads(64, 1, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    for (uint q = id.x; q < quads; q += threads) {
        pool.Store4(dest + 16u * q, pool.Load4(source + 16u * q));
    }
}
";

// ---- what the report says of the structures the committed hits' samples name ----

/// A bottom level's geometry as the host built it.
#[cfg(feature = "diagnostics")]
#[derive(Clone)]
struct Geometry {
    vertex_format: u32,
    stride: u64,
    vertices: u32,
    /// The host's (a packed buffer: R16 after the decode).
    index_format: u32,
    indices: u32,
    transform: bool,
    /// From the title's packed format 53, decoded.
    packed: bool,
    /// From the title's quantised vertex format 16, decoded.
    quantised: bool,
    opaque: bool,
    source: Source,
}

/// Where a geometry's triangles are in title memory, as its build named them: what the report
/// needs to read one triangle again.
#[cfg(feature = "diagnostics")]
#[derive(Clone, Copy)]
struct Source {
    vertices_at: u64,
    indices_at: u64,
    /// 0: none.
    transform_at: u64,
    /// The low 15 bits, as the build masks it (bit 15 is `swap`).
    stride: u64,
    vertex_format: u32,
    /// The title's: 0 none, 57 R16, 42 R32, 53 packed.
    index_format: u32,
    /// Packed indices: corners 0 and 2 change places.
    swap: bool,
    vertices: u32,
    indices: u32,
}

/// How a bottom level's host structure was last made, and its geometries.
#[cfg(feature = "diagnostics")]
struct Made {
    how: String,
    geometries: Vec<Geometry>,
}

#[cfg(feature = "diagnostics")]
static MADE: Mutex<Option<HashMap<u64, Made>>> = Mutex::new(None);
/// Title addresses whose structure ended with its memory ([`released`]) and where none was
/// made since ([`put`]): an instance that names one ([`count_instances`]) is the title naming a
/// prebuilt structure after its resource's memory was taken back.
#[cfg(feature = "diagnostics")]
static ENDED: Mutex<Option<HashMap<u64, ()>>> = Mutex::new(None);
/// Top levels by title address: the instance descriptions as each of their last
/// [`KEPT_BUILDS`] builds read them, the last first. A top level is built every frame from
/// another instance list, so a sample's instance is looked for by its ID among these. The
/// samples are the first lanes after the report before cleared them, so their build is a
/// whole report interval back: about 65 frames in one run (a report every 5 s at 13 frames a
/// second), one build of a top level a frame.
#[cfg(feature = "diagnostics")]
static TOPS: Mutex<Option<HashMap<u64, std::collections::VecDeque<Arc<Vec<[u32; 16]>>>>>> = Mutex::new(None);
#[cfg(feature = "diagnostics")]
const KEPT_BUILDS: usize = 192;
/// The top level last bound to each (program, structure view).
#[cfg(feature = "diagnostics")]
static BOUND_TOPS: Mutex<Option<HashMap<(usize, u32), u64>>> = Mutex::new(None);

/// Opaque bits of rehydrated leaves, by [`leaf_flags`]:
/// structures read, their leaves, leaves whose opaque bit is set, leaves opaque whose geometry
/// is not, leaves not opaque whose geometry is, leaves naming a geometry past the call's,
/// structures not readable, structures whose leaf arrays lie in a buffer the card owns.
#[cfg(feature = "diagnostics")]
const L_STRUCTURES: usize = 0;
#[cfg(feature = "diagnostics")]
const L_LEAVES: usize = 1;
#[cfg(feature = "diagnostics")]
const L_OPAQUE: usize = 2;
#[cfg(feature = "diagnostics")]
const L_LEAF_ONLY: usize = 3;
#[cfg(feature = "diagnostics")]
const L_GEOMETRY_ONLY: usize = 4;
#[cfg(feature = "diagnostics")]
const L_NO_GEOMETRY: usize = 5;
#[cfg(feature = "diagnostics")]
const L_UNREADABLE: usize = 6;
#[cfg(feature = "diagnostics")]
const L_TAKEN: usize = 7;
/// [`L_STRUCTURES`].. since the last report (the report takes them) and since the start.
#[cfg(feature = "diagnostics")]
static LEAVES: [[AtomicU64; 8]; 2] = [const { [const { AtomicU64::new(0) }; 8] }; 2];
/// One line for each of the first [`MISMATCHED_KEPT`] structures with a leaf whose opaque bit
/// differs from its geometry's flag, and how many of them the report has said.
#[cfg(feature = "diagnostics")]
static MISMATCHED: Mutex<(Vec<String>, usize)> = Mutex::new((Vec::new(), 0));
#[cfg(feature = "diagnostics")]
const MISMATCHED_KEPT: usize = 8;
/// A leaf count above this is taken as a header misread.
#[cfg(feature = "diagnostics")]
const MOST_LEAVES: u32 = 1 << 22;

/// Counts the opaque bits of the leaves of the dehydrated source of the rehydrate description
/// at `desc` (the `i`th of its call; `cpu` the call's array of header CPU addresses, or 0)
/// against `job`'s geometries' flags as the host build takes them (`D3D12_RAYTRACING_GEOMETRY_
/// FLAG_OPAQUE`, [`geometry`]). The console's `LeafRehydration` stores each leaf's flags byte
/// as its node's flags, and its bit 0 is the node's opaque bit.
/// Where the DLL's Rehydrate takes them: the header at
/// `cpu[i]`, else at the source (desc +0x20); its +0xC the leaf count, its +0x34 the offset of
/// the leaf arrays from the source. Leaves in groups of 2048: group g's arrays at source +
/// [+0x34] + g * 0x20000, for n leaves: the geometry index (24 bits) of leaf l at 3l, its
/// flags byte at 3n + l. Read with [`peek`]'s reader: the report's reads, not the layer's.
#[cfg(feature = "diagnostics")]
fn leaf_flags(job: &Job, desc: u64, cpu: u64, i: u64) {
    let add = |k: usize, v: u64| {
        for c in &LEAVES {
            c[k].fetch_add(v, Ordering::Relaxed);
        }
    };
    let taken = |at: u64, len: usize| crate::regions::touches_taken(at as usize, len);
    let geometry_opaque: Vec<bool> = job.geometries.iter().map(|g| g.Flags.0 & 1 != 0).collect();
    let source = peek::<u64>(desc + 0x20).unwrap_or(0);
    let header = if cpu != 0 { peek::<u64>(cpu + 8 * i).unwrap_or(0) } else { source };
    if header != 0 && taken(header, 0x38) {
        add(L_TAKEN, 1);
        return;
    }
    let Some(h) = peek::<[u32; 14]>(header) else {
        add(L_UNREADABLE, 1);
        return;
    };
    let (leaves, base) = (h[3], h[13]);
    if source == 0 || leaves > MOST_LEAVES {
        add(L_UNREADABLE, 1);
        return;
    }
    let mut bytes = Vec::new();
    let (mut opaque, mut leaf_only, mut geometry_only, mut none) = (0u64, 0u64, 0u64, 0u64);
    for g in 0..leaves.div_ceil(2048) {
        let n = (leaves - g * 2048).min(2048) as usize;
        let at = source + u64::from(base) + u64::from(g) * 0x20000;
        if taken(at, 4 * n) {
            add(L_TAKEN, 1);
            return;
        }
        bytes.resize(4 * n, 0);
        if !crate::host::read_title(at as *const u8, &mut bytes) {
            add(L_UNREADABLE, 1);
            return;
        }
        for l in 0..n {
            let geometry = u32::from_le_bytes([bytes[3 * l], bytes[3 * l + 1], bytes[3 * l + 2], 0]);
            let leaf = bytes[3 * n + l] & 1 != 0;
            opaque += u64::from(leaf);
            match geometry_opaque.get(geometry as usize) {
                None => none += 1,
                Some(&g) if g != leaf => {
                    if leaf {
                        leaf_only += 1;
                    } else {
                        geometry_only += 1;
                    }
                }
                Some(_) => {}
            }
        }
    }
    add(L_STRUCTURES, 1);
    add(L_LEAVES, u64::from(leaves));
    add(L_OPAQUE, opaque);
    add(L_LEAF_ONLY, leaf_only);
    add(L_GEOMETRY_ONLY, geometry_only);
    add(L_NO_GEOMETRY, none);
    if leaf_only + geometry_only > 0 {
        let mut m = MISMATCHED.lock().unwrap_or_else(|e| e.into_inner());
        if m.0.len() < MISMATCHED_KEPT {
            m.0.push(format!(
                "    structure {:#x}: {} geometries ({} opaque), {leaves} leaves ({opaque} opaque), {} differ from their \
                 geometry's flag: {leaf_only} leaf opaque and geometry not, {geometry_only} geometry opaque and leaf \
                 not; {none} name no geometry",
                job.dest,
                geometry_opaque.len(),
                geometry_opaque.iter().filter(|&&o| o).count(),
                leaf_only + geometry_only,
            ));
        }
    }
}

/// `f` on one of the maps above (taken after [`map`]'s lock where both are held).
#[cfg(feature = "diagnostics")]
fn with<K, V, R>(m: &Mutex<Option<HashMap<K, V>>>, f: impl FnOnce(&mut HashMap<K, V>) -> R) -> R {
    f(m.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(HashMap::new))
}

/// The samples of the committed hits of site `n` (ordinal, a site with a candidate body; `k`
/// its view's place in program `program`, `label` its name in the report) as report lines,
/// from the counts buffer's mapping `counts` (whose sample count it clears). Under each hit:
/// the instance it names, found by its ID among the kept top-level builds ([`find`]), and its
/// triangle checked against title memory ([`check`]); then what the layer knows of each
/// instance found.
#[cfg(feature = "diagnostics")]
fn samples(counts: *mut u32, program: usize, hash: u64, n: usize, k: usize, label: &str) -> Vec<String> {
    use larp_shader::emit::sites::{SAMPLE_DWORDS, SAMPLE_SITES, SAMPLES_AT, SAMPLES_KEPT, SITE_SAMPLES};
    if n as u32 >= SAMPLE_SITES {
        return Vec::new();
    }
    let area = (SAMPLES_AT + n as u32 * SITE_SAMPLES) as usize;
    // SAFETY: the mapping holds COUNT_DWORDS dwords, the site's area among them.
    let dword = |i: usize| unsafe { counts.add(i).read_volatile() };
    let f = |w: u32| f32::from_bits(w);
    let bound = with(&BOUND_TOPS, |m| m.get(&(program, k as u32)).copied());
    let mut lines = Vec::new();
    // The instances found, with the geometry the sample names.
    let mut named: Vec<(Found, u32)> = Vec::new();
    let first = area + 1;
    let seen = dword(area);
    let records = seen.min(SAMPLES_KEPT) as usize;
    if seen > 0 {
        lines.push(format!("    {hash:016x} {label}, committed hit: {seen} lanes, the first {records}:"));
    }
    for r in 0..records {
        let w: Vec<u32> = (0..SAMPLE_DWORDS as usize).map(|i| dword(first + r * SAMPLE_DWORDS as usize + i)).collect();
        lines.push(format!(
            "      origin ({}, {}, {}) direction ({}, {}, {}) t min {} t max {}; query: t {} instance index {} ID {} \
             geometry {} primitive {} {} face",
            f(w[0]),
            f(w[1]),
            f(w[2]),
            f(w[3]),
            f(w[4]),
            f(w[5]),
            f(w[6]),
            f(w[7]),
            f(w[8]),
            w[9],
            w[10],
            w[11],
            w[12],
            if w[13] != 0 { "front" } else { "back" }
        ));
        let (index, id, geometry) = (w[9], w[10], w[11]);
        let Some(found) = find(bound, index, id) else {
            lines.push(format!("        instance index {index} ID {id}: no kept build of a top level has that ID at that index"));
            continue;
        };
        lines.push(format!("        instance index {index} ID {id}: {}; {}", found.at(), check(&found, &w)));
        if !named.iter().any(|(n, g)| n.top == found.top && n.back == found.back && n.index == index && *g == geometry) {
            named.push((found, geometry));
        }
    }
    // (a count of 0 again: the next lanes are kept)
    // SAFETY: as above.
    unsafe { counts.add(area).write_volatile(0) };
    if named.is_empty() {
        return lines;
    }
    lines.push(match bound {
        Some(top) => format!("      top level last bound to this view: {top:#x}"),
        None => "      (no top level bound to this site's view is known)".to_owned(),
    });
    for (found, geometry) in named {
        let d = found.d;
        let bottom = u64::from(d[14]) | u64::from(d[15]) << 32;
        let rows: Vec<String> = (0..3)
            .map(|r| format!("({}, {}, {}, {})", f(d[4 * r]), f(d[4 * r + 1]), f(d[4 * r + 2]), f(d[4 * r + 3])))
            .collect();
        lines.push(format!(
            "      instance {} ({}): transform {}; ID {} mask {:#x} contribution {} flags {:#x}; bottom level {bottom:#x}",
            found.index,
            found.at(),
            rows.join(" "),
            d[12] & 0xFF_FFFF,
            d[12] >> 24,
            d[13] & 0xFF_FFFF,
            d[13] >> 24,
        ));
        let Some(m) = with(&MADE, |m| m.get(&bottom).map(|m| (m.how.clone(), m.geometries.clone()))) else {
            lines.push("        bottom level: no host structure is known at that address".to_owned());
            continue;
        };
        let m = Made { how: m.0, geometries: m.1 };
        let g = match m.geometries.get(geometry as usize) {
            Some(g) => format!(
                "geometry {geometry}: vertex format {}{} stride {} vertices {}, index format {}{} indices {}, {}, {}; in \
                 title memory: vertices at {:#x}, indices at {:#x} (format {}{}), transform {}",
                g.vertex_format,
                if g.quantised { " (decoded from the quantised format 16)" } else { "" },
                g.stride,
                g.vertices,
                g.index_format,
                if g.packed { " (decoded from the packed format)" } else { "" },
                g.indices,
                if g.transform { "a Transform3x4" } else { "no transform" },
                if g.opaque { "opaque" } else { "not opaque" },
                g.source.vertices_at,
                g.source.indices_at,
                g.source.index_format,
                if g.source.swap { ", corners 0 and 2 swapped" } else { "" },
                if g.source.transform_at != 0 { format!("at {:#x}", g.source.transform_at) } else { "none".to_owned() },
            ),
            None => format!("geometry {geometry}: not among them"),
        };
        lines.push(format!("        bottom level: {}, {} geometries; {g}", m.how, m.geometries.len()));
    }
    lines
}

/// A sample's instance as a kept top-level build describes it.
#[cfg(feature = "diagnostics")]
struct Found {
    top: u64,
    /// Builds before the top level's last (0: the last).
    back: usize,
    /// Of the top level's kept builds, those with the sample's ID at that index.
    with_id: usize,
    /// Those all describe the instance alike, so which of them the sample saw does not matter.
    alike: bool,
    kept: usize,
    index: u32,
    /// The top level is the one last bound to the sample's view.
    bound: bool,
    /// The instance's description as that build read it.
    d: [u32; 16],
}

#[cfg(feature = "diagnostics")]
impl Found {
    /// Which build it is, for the report.
    fn at(&self) -> String {
        format!(
            "{} of top level {:#x}{} ({} of its {} kept builds have that ID there{})",
            if self.back == 0 { "the last build".to_owned() } else { format!("{} builds before the last", self.back) },
            self.top,
            if self.bound { "" } else { ", not the one last bound to this view" },
            self.with_id,
            self.kept,
            if self.with_id < 2 {
                ""
            } else if self.alike {
                ", all with the same description"
            } else {
                ", not all with the same description"
            },
        )
    }
}

/// The latest kept build with instance ID `id` at instance index `index`: among the builds of
/// the top level last bound to the view (`bound`) first, then among the other top levels'.
#[cfg(feature = "diagnostics")]
fn find(bound: Option<u64>, index: u32, id: u32) -> Option<Found> {
    with(&TOPS, |m| {
        let mut others: Vec<u64> = m.keys().copied().filter(|&t| Some(t) != bound).collect();
        others.sort_unstable();
        bound.into_iter().chain(others).find_map(|top| {
            let builds = m.get(&top)?;
            let at = |b: &Arc<Vec<[u32; 16]>>| b.get(index as usize).filter(|d| d[12] & 0xFF_FFFF == id).copied();
            let (back, d) = builds.iter().enumerate().find_map(|(i, b)| at(b).map(|d| (i, d)))?;
            Some(Found {
                top,
                back,
                with_id: builds.iter().filter(|b| at(*b).is_some()).count(),
                alike: builds.iter().filter_map(at).all(|other| other == d),
                kept: builds.len(),
                index,
                bound: Some(top) == bound,
                d,
            })
        })
    })
}

/// A query hit's triangle (sample record `w`) read from title memory, placed by its geometry's
/// Transform3x4 and by the found instance's transform, and the sample's ray intersected with
/// it on the CPU in double precision, beside the query's t and face. Title memory now is not
/// necessarily what the build read (a structure may have been rebuilt since, or its buffers
/// reused); the bottom level's geometries are those of its last build.
#[cfg(feature = "diagnostics")]
fn check(found: &Found, w: &[u32]) -> String {
    let f = |i: usize| f64::from(f32::from_bits(w[i]));
    let (geometry, primitive) = (w[11], w[12]);
    let bottom = u64::from(found.d[14]) | u64::from(found.d[15]) << 32;
    let source = with(&MADE, |m| m.get(&bottom).map(|m| m.geometries.get(geometry as usize).map(|g| g.source)));
    let source = match source {
        None => return format!("triangle: no host structure is known at the bottom level's address {bottom:#x}"),
        Some(None) => return format!("triangle: geometry {geometry} is not among the bottom level's"),
        Some(Some(s)) => s,
    };
    let (indices, v) = match triangle(&source, primitive) {
        Ok(t) => t,
        Err(e) => return format!("triangle (geometry {geometry} primitive {primitive}): {e}"),
    };
    let instance: [f64; 12] = std::array::from_fn(|i| f64::from(f32::from_bits(found.d[i])));
    let world = v.map(|p| apply(&instance, p));
    let (o, d, t_min, t_max) = ([f(0), f(1), f(2)], [f(3), f(4), f(5)], f(6), f(7));
    let cpu = match intersect(o, d, world) {
        None => "no intersection".to_owned(),
        Some((t, b1, b2, clockwise)) => {
            // D3D12 decides the face in object space: an instance transform that mirrors does
            // not turn it round; the instance flag TRIANGLE_FRONT_COUNTERCLOCKWISE (0x2) does.
            let front = clockwise ^ (det3(&instance) < 0.0) ^ (found.d[13] >> 24 & 2 != 0);
            format!(
                "t {t:.6}{} (barycentrics {b1:.4}, {b2:.4}) {} face",
                if t < t_min || t > t_max { ", outside t min..t max" } else { "" },
                if front { "front" } else { "back" }
            )
        }
    };
    let p = |p: [f64; 3]| format!("({:.4}, {:.4}, {:.4})", p[0], p[1], p[2]);
    format!(
        "triangle (geometry {geometry} primitive {primitive}, indices {} {} {}; world-space vertices from title memory \
         as it holds them now) {} {} {}; CPU: {cpu}; query: t {} {} face",
        indices[0],
        indices[1],
        indices[2],
        p(world[0]),
        p(world[1]),
        p(world[2]),
        f32::from_bits(w[8]),
        if w[13] != 0 { "front" } else { "back" },
    )
}

/// Reads a `T` of title memory for the report, with no count of a read inside a buffer the
/// card owns: the count is of the layer's reads, and this one is the report's.
#[cfg(feature = "diagnostics")]
fn peek<T: Copy + Default>(at: u64) -> Option<T> {
    if at == 0 {
        return None;
    }
    let mut v = T::default();
    // SAFETY: `v` is plain data of that many bytes.
    let bytes = unsafe { std::slice::from_raw_parts_mut((&raw mut v).cast::<u8>(), size_of::<T>()) };
    crate::host::read_title(at as *const u8, bytes).then_some(v)
}

/// Triangle `p` of a geometry from title memory: its three indices and its vertices in the
/// bottom level's space (the geometry's Transform3x4 applied), or what failed.
#[cfg(feature = "diagnostics")]
fn triangle(s: &Source, p: u32) -> Result<([u32; 3], [[f64; 3]; 3]), String> {
    let triangles = if s.index_format == 0 { s.vertices / 3 } else { s.indices / 3 };
    if p >= triangles {
        return Err(format!("primitive {p} is past the geometry's {triangles} triangles"));
    }
    let unreadable = |at: u64| format!("indices at {at:#x} not readable");
    let i: [u32; 3] = match s.index_format {
        0 => [3 * p, 3 * p + 1, 3 * p + 2],
        57 => {
            let at = s.indices_at + 6 * u64::from(p);
            peek::<[u16; 3]>(at).ok_or_else(|| unreadable(at))?.map(u32::from)
        }
        42 => {
            let at = s.indices_at + 12 * u64::from(p);
            peek::<[u32; 3]>(at).ok_or_else(|| unreadable(at))?
        }
        53 => packed(s, p)?,
        other => return Err(format!("index format {other} not decoded")),
    };
    if component(s.vertex_format).is_none() {
        return Err(format!("vertex format {} not decoded", s.vertex_format));
    }
    // Format 16: its header, before the vertices ([`POSITIONS`]).
    let header = if s.vertex_format == 16 {
        let at = s.vertices_at.saturating_sub(HEADER);
        Some(peek::<[u32; 8]>(at).ok_or_else(|| format!("the format 16 header at {at:#x} not readable"))?)
    } else {
        None
    };
    let mut v = [[0.0; 3]; 3];
    for (c, &x) in i.iter().enumerate() {
        if x >= s.vertices {
            return Err(format!("indices {i:?}: {x} is past the geometry's {} vertices", s.vertices));
        }
        let at = s.vertices_at + s.stride * u64::from(x);
        let mut b = [0u8; 12];
        if at == 0 || !crate::host::read_title(at as *const u8, &mut b[..vertex_bytes(s.vertex_format) as usize]) {
            return Err(format!("indices {i:?}: vertex {x} at {at:#x} not readable"));
        }
        v[c] = match &header {
            Some(h) => {
                let d = |k: usize| u32::from_le_bytes([b[4 * k], b[4 * k + 1], b[4 * k + 2], b[4 * k + 3]]);
                quantised(h, d(0), d(1))
            }
            None => position(s.vertex_format, &b)
                .ok_or_else(|| format!("vertex format {} not decoded", s.vertex_format))?,
        };
    }
    if s.transform_at != 0 {
        let t = peek::<[f32; 12]>(s.transform_at)
            .ok_or_else(|| format!("the Transform3x4 at {:#x} not readable", s.transform_at))?;
        let m = t.map(f64::from);
        v = v.map(|x| apply(&m, x));
    }
    Ok((i, v))
}

/// Triangle `p` of a packed index buffer (format 53) from title memory, decoded as [`DECODE`]
/// decodes it, with the corner swap.
#[cfg(feature = "diagnostics")]
fn packed(s: &Source, p: u32) -> Result<[u32; 3], String> {
    let ib = s.indices_at;
    let unreadable = |at: u64| format!("packed indices: {at:#x} not readable");
    let [head, words] = peek::<[u32; 2]>(ib).ok_or_else(|| unreadable(ib))?;
    if p >= words {
        return Err(format!(
            "primitive {p} is past the packed buffer's {words} triangle dwords (decoded as 0 0 0, an inactive triangle)"
        ));
    }
    let first = ib + 12 + 16 * u64::from(head & 0x1_FFFF);
    let tri_at = first + 4 * u64::from(p);
    let tri = peek::<u32>(tri_at).ok_or_else(|| unreadable(tri_at))?;
    let record_at = ib + 12 + 16 * u64::from(tri >> 21);
    let record = peek::<[u32; 2]>(record_at).ok_or_else(|| unreadable(record_at))?;
    let base = u64::from((((record[0] >> 14) & 1) << 16) | (record[1] & 0xFFFF));
    let at = first + 4 * u64::from(words);
    let mut c = [tri & 0x7F, (tri >> 7) & 0x7F, (tri >> 14) & 0x7F];
    if s.swap {
        c.swap(0, 2);
    }
    let mut i = [0u32; 3];
    for (k, corner) in c.into_iter().enumerate() {
        let a = at + 2 * (base + u64::from(corner));
        i[k] = u32::from(peek::<u16>(a).ok_or_else(|| unreadable(a))?);
    }
    Ok(i)
}

/// A vertex position of a format [`component`] takes but 16 ([`quantised`]), from its bytes: x,
/// y, z, with D3D12's third component 0 for a two-component format (a fourth is not read).
#[cfg(feature = "diagnostics")]
fn position(format: u32, b: &[u8; 12]) -> Option<[f64; 3]> {
    let u16at = |i: usize| u16::from_le_bytes([b[2 * i], b[2 * i + 1]]);
    let float = |i: usize| f64::from(f32::from_le_bytes([b[4 * i], b[4 * i + 1], b[4 * i + 2], b[4 * i + 3]]));
    let float16 = |i: usize| half(u16at(i));
    let unorm16 = |i: usize| f64::from(u16at(i)) / 65535.0;
    let snorm16 = |i: usize| (f64::from(u16at(i) as i16) / 32767.0).max(-1.0);
    let unorm8 = |i: usize| f64::from(b[i]) / 255.0;
    let snorm8 = |i: usize| (f64::from(b[i] as i8) / 127.0).max(-1.0);
    let (n, c): (usize, &dyn Fn(usize) -> f64) = match format {
        6 => (3, &float),
        10 => (3, &float16),
        34 => (2, &float16),
        13 => (3, &snorm16),
        37 => (2, &snorm16),
        11 => (3, &unorm16),
        35 => (2, &unorm16),
        28 => (3, &unorm8),
        49 => (2, &unorm8),
        31 => (3, &snorm8),
        51 => (2, &snorm8),
        24 => {
            let w = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
            return Some([0, 10, 20].map(|s| f64::from((w >> s) & 0x3FF) / 1023.0));
        }
        _ => return None,
    };
    Some(std::array::from_fn(|i| if i < n { c(i) } else { 0.0 }))
}

/// An IEEE half.
#[cfg(feature = "diagnostics")]
fn half(h: u16) -> f64 {
    let sign = if h & 0x8000 != 0 { -1.0 } else { 1.0 };
    let exponent = i32::from((h >> 10) & 0x1F);
    let mantissa = f64::from(h & 0x3FF);
    sign * match exponent {
        0 => mantissa * 2f64.powi(-24),
        31 if mantissa == 0.0 => f64::INFINITY,
        31 => f64::NAN,
        e => (1.0 + mantissa / 1024.0) * 2f64.powi(e - 15),
    }
}

/// A 3x4 row-major affine transform applied to `p`.
#[cfg(feature = "diagnostics")]
fn apply(m: &[f64; 12], p: [f64; 3]) -> [f64; 3] {
    std::array::from_fn(|r| m[4 * r] * p[0] + m[4 * r + 1] * p[1] + m[4 * r + 2] * p[2] + m[4 * r + 3])
}

/// The determinant of a 3x4 transform's 3x3 part.
#[cfg(feature = "diagnostics")]
fn det3(m: &[f64; 12]) -> f64 {
    dot([m[0], m[1], m[2]], cross([m[4], m[5], m[6]], [m[8], m[9], m[10]]))
}

#[cfg(feature = "diagnostics")]
fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

#[cfg(feature = "diagnostics")]
fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[cfg(feature = "diagnostics")]
fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

/// The ray `o + t d` against triangle `v` (Moller-Trumbore): t, the barycentrics of vertices
/// 1 and 2, and whether the corners run clockwise seen along the ray (D3D12's front face, in
/// its left-handed space, before the instance's flags); `None` where the ray's line passes
/// outside the triangle or along its plane.
#[cfg(feature = "diagnostics")]
fn intersect(o: [f64; 3], d: [f64; 3], v: [[f64; 3]; 3]) -> Option<(f64, f64, f64, bool)> {
    let (e1, e2) = (sub(v[1], v[0]), sub(v[2], v[0]));
    let p = cross(d, e2);
    let det = dot(e1, p);
    if det == 0.0 {
        return None;
    }
    let s = sub(o, v[0]);
    let b1 = dot(s, p) / det;
    let q = cross(s, e1);
    let b2 = dot(d, q) / det;
    if !(0.0..=1.0).contains(&b1) || b2 < 0.0 || b1 + b2 > 1.0 {
        return None;
    }
    // det = -d . (e1 x e2): positive when the corners run clockwise seen along d.
    Some((dot(e2, q) / det, b1, b2, det > 0.0))
}

// ---- the report ----

/// The positions' line of the report: the pool, the copies and arrays in
/// it, what was written, and what a replacement that reads positions counted
/// ([`POSITION_COUNTS_AT`], `delta` the counts buffer's dwords since the last report).
#[cfg(feature = "diagnostics")]
fn positions_report(frames: f64, delta: &[u32]) {
    let x: Vec<u64> = POS.iter().map(|v| v.swap(0, Ordering::Relaxed)).collect();
    let per = |i: usize| x[i] as f64 / frames;
    let mb = |b: u64| b as f64 / (1 << 20) as f64;
    let Some((size, used, most, copies, copy_bytes, triangles, arrays, array_bytes)) = ranges()
        .as_ref()
        .map(|p| (p.size, p.used, p.most, p.copies, p.copy_bytes, p.triangles, p.arrays, p.array_bytes))
    else {
        return;
    };
    let d = |i: u32| delta.get((POSITION_COUNTS_AT + i) as usize).copied().unwrap_or(0);
    let blocks: Vec<String> = ["site 1", "sites 2 and 5", "site 3", "sites 4 and 6"]
        .iter()
        .enumerate()
        .map(|(b, name)| {
            let b = 3 * b as u32;
            format!(
                "{name}: lanes {:.0}, with positions {:.0}, normals of length 0 {:.0}",
                f64::from(d(b)) / frames,
                f64::from(d(b + 1)) / frames,
                f64::from(d(b + 2)) / frames
            )
        })
        .collect();
    tracing::debug!(
        "  host ray tracing, vertex positions: pool {:.0} MB, {:.1} MB in use, at most {:.1} \
         MB; copies alive {copies} ({:.1} MB, {triangles} triangles), instance arrays alive {arrays} ({:.2} MB); per \
         frame: copies written {:.2} (in their own range again {:.2}) with {:.0} triangles, copies of a copy {:.2}, \
         copies refused (no room) {:.2}, instance arrays written {:.2}, arrays refused (no room: no host top level) \
         {:.2}, arrays made anew at another place for a top level that had one {:.2} (must be 0); instances whose bottom level has a copy {:.1}, whose bottom level has a host structure without one \
         {:.1}; read by replacements, lanes per frame: {}; at the facing test {:.0}, passing it {:.0}",
        mb(size),
        mb(used),
        mb(most),
        mb(copy_bytes),
        mb(array_bytes),
        per(X_WRITTEN),
        per(X_IN_PLACE),
        per(X_TRIANGLES),
        per(X_COPIED),
        per(X_REFUSED),
        per(X_ARRAYS),
        per(X_ARRAYS_REFUSED),
        per(X_ARRAYS_MOVED),
        per(X_WITH),
        per(X_WITHOUT),
        blocks.join("; "),
        f64::from(d(12)) / frames,
        f64::from(d(13)) / frames,
    );
}

/// Counter values at the last report: the sites' cells, instance misses.
#[cfg(feature = "diagnostics")]
static LAST: Mutex<Vec<u32>> = Mutex::new(Vec::new());

/// The title's failed allocations of structure memory at the last report.
#[cfg(feature = "diagnostics")]
static FAILURES_SEEN: AtomicU64 = AtomicU64::new(0);

/// The report's lines (diagnostics): what the hooks built, refused and bound, and the counts
/// of the sites with a candidate body.
#[cfg(feature = "diagnostics")]
pub(crate) fn report(frames: f64) {
    let c: Vec<u64> = C.iter().map(|v| v.swap(0, Ordering::Relaxed)).collect();
    let pc: Vec<Vec<u64>> = P.iter().map(|p| p.iter().map(|v| v.swap(0, Ordering::Relaxed)).collect()).collect();
    let declared = std::mem::take(&mut *DECLARED.lock().unwrap_or_else(|e| e.into_inner()));
    let per = |i: usize| c[i] as f64 / frames;
    let tier = TIER.load(Ordering::Relaxed);
    let Some(ready) = made() else {
        tracing::debug!(
            "  host ray tracing: not running (builder hooked {}, tier {}.{}); prebuilds answered by the console \
             library per frame {:.2}",
            crate::bvh::hooked(),
            tier / 10,
            tier % 10,
            per(C_PREBUILD_CONSOLE),
        );
        return;
    };
    let (alive, bytes, tops) = map_read().as_ref().map_or((0, 0, 0), |m| {
        (m.len(), m.values().map(|s| s.size).sum::<u64>(), m.values().filter(|s| s.top).count())
    });
    let refused: Vec<String> = Refusal::ALL
        .iter()
        .enumerate()
        .filter(|(i, _)| c[C_REFUSED + i] > 0)
        .map(|(i, r)| format!("{} {:.2}", r.name(), per(C_REFUSED + i)))
        .collect();
    // SAFETY: the counts buffer's mapping, COUNTS_DWORDS dwords; shaders add to it while it
    // is read (a count may be one behind).
    let now: Vec<u32> = unsafe {
        std::slice::from_raw_parts(ready.counts_data as *const u32, COUNTS_DWORDS as usize).to_vec()
    };
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if last.len() != now.len() {
        *last = vec![0; now.len()];
    }
    let delta: Vec<u32> = now.iter().zip(last.iter()).map(|(n, l)| n.wrapping_sub(*l)).collect();
    *last = now;
    let misses = delta[larp_shader::emit::sites::RT_COUNTS as usize];
    let leaves: Vec<u64> = LEAVES[0].iter().map(|v| v.swap(0, Ordering::Relaxed)).collect();
    let all: Vec<u64> = LEAVES[1].iter().map(|v| v.load(Ordering::Relaxed)).collect();
    let lp = |k: usize| format!("{:.1} ({})", leaves[k] as f64 / frames, all[k]);
    let (earlier, unseen) = (EARLIER_BOUND.swap(0, Ordering::Relaxed), UNSEEN.swap(0, Ordering::Relaxed));
    if earlier + unseen != 0 {
        tracing::debug!(
            "  host ray tracing, per frame: traces bound to a top level's earlier version (its newest on a list \
             not submitted yet) {:.2}, traces that found no version submitted or of their own list {:.2}",
            earlier as f64 / frames,
            unseen as f64 / frames,
        );
    }
    tracing::debug!(
        "  host ray tracing (tier {}.{}), per frame: builds {:.2}, updates {:.2}, top-level builds \
         {:.2} (the table of the bottom levels made again {:.2} times), rehydrates {:.2}, copies {:.2}, rehydrates in the range of the structure they replace {:.2}, packed index buffers decoded {:.2}, quantised \
         (format 16) geometries decoded {:.2} with {:.0} vertices; updates without a structure (full builds) {:.2}, \
         copies without a source {:.2}; refused: {}; instances naming no host structure {:.1}; structures alive \
         {alive} ({tops} top levels), {:.1} MB; the layer's scratch (rehydrates) at most {:.1} MB a call; frees {:.2} of a structure, {:.2} \
         of other memory; no buffer {:.2}, not one of our lists {:.2}; rehydrated leaves' opaque bit against \
         their geometry's flag, per frame (since the start): structures read {}, leaves {}, opaque {}, differing \
         {} of which leaf opaque and geometry not {} and geometry opaque and leaf not {}, naming no geometry {}; \
         structures not read: unreadable {}, in a buffer the card owns {}",
        tier / 10,
        tier % 10,
        per(C_BUILDS),
        per(C_UPDATES),
        per(C_TOPS),
        TABLES.swap(0, Ordering::Relaxed) as f64 / frames,
        per(C_REHYDRATES),
        per(C_COPIES),
        per(C_IN_PLACE),
        per(C_DECODED),
        per(C_POSITIONS),
        per(C_POSITION_VERTICES),
        per(C_UPDATE_WITHOUT),
        per(C_COPY_WITHOUT),
        if refused.is_empty() { "none".to_owned() } else { refused.join(", ") },
        f64::from(misses) / frames,
        bytes as f64 / (1 << 20) as f64,
        SCRATCH_MOST.load(Ordering::Relaxed) as f64 / (1 << 20) as f64,
        per(C_FREED),
        per(C_FREED_OTHER),
        per(C_NO_MEMORY),
        per(C_NO_LIST),
        lp(L_STRUCTURES),
        lp(L_LEAVES),
        lp(L_OPAQUE),
        format!(
            "{:.1} ({})",
            (leaves[L_LEAF_ONLY] + leaves[L_GEOMETRY_ONLY]) as f64 / frames,
            all[L_LEAF_ONLY] + all[L_GEOMETRY_ONLY]
        ),
        lp(L_LEAF_ONLY),
        lp(L_GEOMETRY_ONLY),
        lp(L_NO_GEOMETRY),
        lp(L_UNREADABLE),
        lp(L_TAKEN),
    );
    {
        let (leases, leased, slabs, slab_bytes, own) = slab_counts();
        let mb = |b: u64| b as f64 / (1 << 20) as f64;
        tracing::debug!(
            "  host ray tracing, prebuilt structures (rehydrated, ended with their memory): ranges held {leases} ({:.1} MB) \
             in {slabs} buffers of the layer's ({:.1} MB; of them {own} of one structure); per frame: buffers made \
             {:.2}, released {:.2}; structures ended with their memory {:.2} (of them in no such buffer {:.2}); \
             rehydrates at an address where a structure stands {:.2}; instances of top-level builds naming a \
             structure ended with its memory {:.2} (must be 0)",
            mb(leased),
            mb(slab_bytes),
            per(C_SLABS_MADE),
            per(C_SLABS_RELEASED),
            per(C_ENDED_WITH_MEMORY),
            per(C_ENDED_UNLEASED),
            per(C_REHYDRATE_OVER),
            per(C_NAMED_ENDED),
        );
    }
    {
        let t: [u64; 3] = std::array::from_fn(|i| TRANSFORM_CHECK[i].swap(0, Ordering::Relaxed));
        let check = format!(
            "checked at the list's submission: the same as at the call {:.1}, changed since the call {:.1} (must be \
             0), not readable {:.1}",
            t[T_SAME] as f64 / frames,
            t[T_CHANGED] as f64 / frames,
            t[T_UNREADABLE] as f64 / frames
        );
        tracing::debug!(
            "  host ray tracing, geometry transforms per frame: {:.1} put in the lists' upload memory as the title's \
             bytes at its build and rehydrate calls ({:.1} KB); {check}",
            per(C_TRANSFORMS),
            per(C_TRANSFORMS) * 48.0 / 1024.0,
        );
    }
    {
        let [answered, missed, evicted] = opt::memo_counts();
        let pt = ptlas::snapshot_counters();
        tracing::debug!(
            answered,
            missed,
            evicted,
            ptlas_updates = pt.ptlas_updates,
            ptlas_full = pt.ptlas_full_rebuilds,
            ptlas_fallbacks = pt.ptlas_size_fallbacks,
            ptlas_cadence = pt.ptlas_cadence_refreshes,
            ptlas_count_changes = pt.ptlas_count_change_rebuilds,
            "  host ray tracing, prebuild memo and persistent TLAS counters"
        );
    }
    let [host_slots, empty_slots, retired, run, unready, dispatches, none_shown] = heap_counts();
    tracing::debug!(
        "  host ray tracing: structures in view-heap slots (since the start): slots showing a host top level \
         {host_slots}, the empty one {empty_slots}; made while the host side was not ready {unready}; remakes after \
         a build retired {retired}, run {run}; dispatches of programs that pick structures from the heap \
         {dispatches}, with no slot showing one {none_shown}"
    );
    {
        let mut unbuilt = std::mem::take(&mut *UNBUILT.lock().unwrap_or_else(|e| e.into_inner()));
        unbuilt.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        let walks = {
            let text: Vec<String> = unbuilt.iter().map(|u| format!("{} {:.2}", u.0, u.1 as f64 / frames)).collect();
            if text.is_empty() { "none".to_owned() } else { text.join(", ") }
        };
        let mb = |i: usize| c[i] as f64 / (1 << 20) as f64;
        tracing::debug!(
            "  host ray tracing, the title's calls per frame: builds {:.2}, rehydrates {:.2}, copies {:.2}; \
             compaction copies {:.2} \
             ({:.2} MB compacted to {:.2} MB over these frames), compaction copies made as clones: source without \
             ALLOW_COMPACTION {:.2}, its compacted size not read back yet {:.2}; updates of a structure whose update \
             before left another compacted size than its build's {:.2} (taken to be 0); copies of another mode {:.2}; the \
             title's asks for a compacted size {:.2}, given (copied into its readback) {:.2}, not given: structure \
             without ALLOW_COMPACTION {:.2}, no post-build buffer {:.2}, destination with no copy the title reads \
             {:.2}, the rest (no host structure built) {:.2}; asks of another type {:.2}; dispatches of programs \
             that walk the console's structures, which nothing builds: {}",
            per(C_CALL_BUILDS),
            per(C_CALL_REHYDRATES),
            per(C_CALL_COPIES),
            per(C_COMPACTED),
            mb(C_COMPACTED_FROM),
            mb(C_COMPACTED_TO),
            per(C_COMPACT_UNFLAGGED),
            per(C_COMPACT_UNREAD),
            per(C_UPDATE_RESIZED),
            per(C_COPY_OTHER_MODE),
            per(C_POST_ASKED),
            per(C_POST_GIVEN),
            per(C_POST_UNFLAGGED),
            per(C_POST_NO_BUFFER),
            per(C_POST_NO_COPY),
            c[C_POST_ASKED]
                .saturating_sub(c[C_POST_GIVEN] + c[C_POST_UNFLAGGED] + c[C_POST_NO_BUFFER] + c[C_POST_NO_COPY])
                as f64
                / frames,
            per(C_POST_OTHER_TYPE),
            walks,
        );
    }
    {
        let zero: Vec<String> = Refusal::ALL
            .iter()
            .enumerate()
            .filter(|(i, _)| c[C_PREBUILD_ZERO + i] > 0)
            .map(|(i, r)| format!("{} {:.2}", r.name(), per(C_PREBUILD_ZERO + i)))
            .collect();
        tracing::debug!(
            "  host ray tracing, the title's prebuilds per frame: answered with the host's sizes, bottom levels \
             {:.2}, top levels {:.2}; answered 0 (the title allocates and builds nothing): {}; by the console \
             library {:.2}; with a stream description {:.2}",
            per(C_PREBUILD_BOTTOM),
            per(C_PREBUILD_TOP),
            if zero.is_empty() { "none".to_owned() } else { zero.join(", ") },
            per(C_PREBUILD_CONSOLE),
            per(C_PREBUILD_STREAM),
        );
    }
    {
        let (arena, arena_bytes, other, other_bytes) = block_counts();
        let mb = |b: u64| b as f64 / (1 << 20) as f64;
        let failed = crate::bvh::alloc_failures();
        let failed_delta = failed.map(|n| n.saturating_sub(FAILURES_SEEN.swap(n, Ordering::Relaxed)));
        tracing::debug!(
            "  host ray tracing, the title's structure memory (host buffers named by their card address): blocks \
             alive, the arena's {arena} ({:.1} MB), the others' (top levels, cube, quad) {other} ({:.1} MB); per \
             frame: blocks made {:.2}, released {:.2}, made by the title's function for want of a buffer {:.2}; \
             builds and copies refused: the host's size larger than the range the title gave {:.2} (must be 0), at an \
             address in no range the title handed out {:.2}; frees of an address neither a range of the arena nor \
             a block {:.2}; structure buffers kept aside for meeting streamed memory's range {:.2}, met it when it \
             was reserved {} (must be 0); the title's failed allocations {}; builds refused for their scratch in \
             the title's buffer: none named {:.2}, not memory the card owns {:.2}, smaller than the host's need \
             {:.2}, a host address not on 256 bytes {:.2} (all must be 0)",
            mb(arena_bytes),
            mb(other_bytes),
            per(C_BLOCKS_MADE),
            per(C_BLOCKS_RELEASED),
            per(C_BLOCKS_TITLE),
            per(C_LARGER),
            per(C_UNPLACED),
            per(C_FREED_NEITHER),
            per(C_ASIDE),
            MET_AT_OPEN.load(Ordering::Relaxed),
            match (failed, failed_delta) {
                (Some(n), Some(d)) => format!("{:.2} per frame ({n} since the start)", d as f64 / frames),
                _ => "not known for this build".to_owned(),
            },
            per(C_SCRATCH_NONE),
            per(C_SCRATCH_NOT_OWNED),
            per(C_SCRATCH_SHORT),
            per(C_SCRATCH_UNALIGNED),
        );
    }
    for (class, what) in [(Class::Positions, "the positions' pool"), (Class::Structures, "blocks of the title's structure memory")] {
        let n = crate::sparse::counts(class);
        let mb = |b: u64| b as f64 / (1 << 20) as f64;
        tracing::debug!(
            "  host ray tracing, {what} as reserved buffers mapped where they are used (tiled resources tier {}): \
             reserved buffers alive {} ({:.1} MB reserved, {:.1} MB with memory, {} chunks mapped); per frame: \
             chunks mapped {:.2}, unmapped {:.2}; since the start: spans refused for want of heap memory {} (must \
             be 0), buffers made whole in place of reserved ones {}",
            n.tier,
            n.buffers,
            mb(n.reserved),
            mb(n.held),
            n.mapped,
            n.maps as f64 / frames,
            n.unmaps as f64 / frames,
            n.refused,
            n.whole,
        );
    }
    positions_report(frames, &delta);
    {
        let mut m = MISMATCHED.lock().unwrap_or_else(|e| e.into_inner());
        let said = m.1;
        if m.0.len() > said {
            tracing::debug!(
                "  host ray tracing, rehydrated structures whose leaves' opaque bit differs from their geometry's \
                 flag (the first {MISMATCHED_KEPT}):\n{}",
                m.0[said..].join("\n")
            );
            m.1 = m.0.len();
        }
    }
    // Per program: its bindings, then each site's agreement.
    let mut programs = Vec::new();
    let mut examples: Vec<String> = Vec::new();
    for (k, n) in pc.iter().enumerate() {
        let Some(hash) = larp_shader::emit::sites::program_hash(k) else { break };
        let mut sites = Vec::new();
        for s in 0..larp_shader::emit::sites::sites_listed() {
            let Some((h, site, of, entry)) = larp_shader::emit::sites::counter_site(s) else { break };
            if h != hash {
                continue;
            }
            // Numbered from 1, as the design numbers them, with the entry offset.
            let label = format!("site {} of {of} (E {entry:#x})", site + 1);
            let cell = |i: usize| delta.get(4 * s + i).copied().unwrap_or(0);
            // (a site without a candidate body counts nothing)
            if !larp_shader::emit::sites::has_body(s) {
                continue;
            }
            // The structure slot the site's view is bound at (`structure` keys by it).
            let view = larp_shader::emit::sites::view_slot(s as u32).unwrap_or(0) as usize;
            // (lanes traced, candidates, commits, committed hits)
            let lanes = cell(0);
            if lanes == 0 {
                continue;
            }
            let per = |i: usize| f64::from(cell(i)) / f64::from(lanes);
            sites.push(format!(
                "{label} (candidate body): {lanes} lanes traced, {} candidates ({:.2} per lane), {} commits ({:.2} per lane), committed hits {:.2}%",
                cell(1),
                per(1),
                cell(2),
                per(2),
                100.0 * per(3)
            ));
            examples.extend(samples(ready.counts_data as *mut u32, k, hash, s, view, &label));
        }
        if n.iter().all(|&v| v == 0) && sites.is_empty() {
            continue;
        }
        let per = |i: usize| n[i] as f64 / frames;
        programs.push(format!(
            "{hash:016x}: structure views bound to a host top level {:.2}, to the empty one {:.2}, dispatches \
             dropped before the host side was ready {:.2}, bound with its walks {:.2}; sites with a candidate \
             body (lanes over these frames): {}",
            per(P_BOUND_HOST),
            per(P_BOUND_EMPTY),
            per(P_DROPPED),
            per(P_WALKS_BOUND),
            if sites.is_empty() { "none".to_owned() } else { sites.join("; ") }
        ));
    }
    for (hash, n) in &declared {
        let per = |i: usize| n[i] as f64 / frames;
        programs.push(format!(
            "{hash}: (a replacement with declared structure views) structure views bound to a host top level \
             {:.2}, to the empty one {:.2}, dispatches dropped before the host side was ready {:.2}",
            per(P_BOUND_HOST),
            per(P_BOUND_EMPTY),
            per(P_DROPPED),
        ));
    }
    tracing::debug!(
        "  host ray tracing, query programs per frame: {}",
        if programs.is_empty() { "none".to_owned() } else { programs.join(" | ") }
    );
    if !examples.is_empty() {
        tracing::debug!("  host ray tracing, committed hits' samples (lanes since the last report):\n{}", examples.join("\n"));
    }
}

/// Checks whether an existing structure `(top, updatable, build_flags, geom_sig)` can legally be
/// updated in place with `PERFORM_UPDATE` (`flags` and `geom_sig`; larp #5464).
#[inline]
fn update_compatible(existing: (bool, bool, u32, u64), top: bool, flags: u32, geom_sig: u64) -> bool {
    // Preserve compatibility with the in-place ALLOW_COMPACTION strip below (`flags &= !ALLOW_COMPACTION`).
    let mask = !(0x20 | ALLOW_COMPACTION);
    existing.0 == top && existing.1 && (existing.2 & mask) == (flags & mask) && existing.3 == geom_sig
}

/// Stable signature of an RT structure's geometry/instance layout for validating in-place
/// `PERFORM_UPDATE` compatibility (larp #5464).
fn geom_signature(
    top: bool,
    count: u32,
    geometries: &[D3D12_RAYTRACING_GEOMETRY_DESC],
    transforms: &[(usize, u64, [u32; 12])],
) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    top.hash(&mut h);
    count.hash(&mut h);
    if !top {
        geometries.len().hash(&mut h);
        for (g, d) in geometries.iter().enumerate() {
            d.Type.0.hash(&mut h);
            d.Flags.0.hash(&mut h);
            if d.Type == D3D12_RAYTRACING_GEOMETRY_TYPE_TRIANGLES {
                // SAFETY: `d.Type` is `D3D12_RAYTRACING_GEOMETRY_TYPE_TRIANGLES`.
                let t = unsafe { d.Anonymous.Triangles };
                t.VertexFormat.0.hash(&mut h);
                t.VertexCount.hash(&mut h);
                t.IndexFormat.0.hash(&mut h);
                t.IndexCount.hash(&mut h);
                let has_transform = t.Transform3x4 != 0 || transforms.iter().any(|&(idx, _, _)| idx == g);
                has_transform.hash(&mut h);
            } else if d.Type == D3D12_RAYTRACING_GEOMETRY_TYPE_PROCEDURAL_PRIMITIVE_AABBS {
                // SAFETY: `d.Type` is `D3D12_RAYTRACING_GEOMETRY_TYPE_PROCEDURAL_PRIMITIVE_AABBS`.
                let a = unsafe { d.Anonymous.AABBs };
                a.AABBCount.hash(&mut h);
            }
        }
    }
    h.finish()
}

#[cfg(test)]
mod meshlet_bounds_tests {
    #[test]
    fn decode_and_positions_shaders_compile() {
        use super::{D3DCompile, DECODE, ID3DBlob, PCSTR, POSITIONS, s};

        for (name, src) in [("DECODE", DECODE), ("POSITIONS", POSITIONS)] {
            let mut code: Option<ID3DBlob> = None;
            let mut errors: Option<ID3DBlob> = None;
            // SAFETY: static source string and entry/target literals live for the call.
            let res = unsafe {
                D3DCompile(
                    src.as_ptr().cast(),
                    src.len(),
                    PCSTR::null(),
                    None,
                    None,
                    s!("main"),
                    s!("cs_5_1"),
                    0,
                    0,
                    &mut code,
                    Some(&mut errors),
                )
            };
            assert!(res.is_ok(), "{name} shader failed to compile: {res:?}");
            let blob = code.expect("compiled DXBC blob");
            // SAFETY: valid COM blob returned by D3DCompile.
            assert!(unsafe { blob.GetBufferSize() } > 0);
        }
    }

    #[test]
    fn decode_and_positions_enforce_bounds_and_nan_sanitize_on_gpu() {
        use super::{DECODE, DECODE_ROOT, POSITIONS, POSITIONS_ROOT, Pass, pass};
        use windows::Win32::Graphics::Direct3D12::*;
        use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;

        let Some(host) = crate::host::host() else {
            eprintln!("skipped: no host GPU here");
            return;
        };
        let decode = pass(&host.device, "test decode", DECODE, &DECODE_ROOT)
            .expect("DECODE PSO");
        let positions = pass(&host.device, "test positions", POSITIONS, &POSITIONS_ROOT)
            .expect("POSITIONS PSO");

        let queue_desc = D3D12_COMMAND_QUEUE_DESC {
            Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
            ..Default::default()
        };
        // SAFETY: standalone D3D12 objects created on the live host device for this test.
        let (queue, alloc, list, fence): (
            ID3D12CommandQueue,
            ID3D12CommandAllocator,
            ID3D12GraphicsCommandList,
            ID3D12Fence,
        ) = unsafe {
            let q = host.device.CreateCommandQueue(&queue_desc).unwrap();
            let a = host
                .device
                .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)
                .unwrap();
            let l: ID3D12GraphicsCommandList = host
                .device
                .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &a, None)
                .unwrap();
            l.Close().unwrap();
            let f = host.device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
            (q, a, l, f)
        };

        let make_buf = |heap_type: D3D12_HEAP_TYPE,
                        size: u64,
                        flags: D3D12_RESOURCE_FLAGS,
                        state: D3D12_RESOURCE_STATES|
         -> ID3D12Resource {
            let heap = D3D12_HEAP_PROPERTIES { Type: heap_type, ..Default::default() };
            let desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                Width: size,
                Height: 1,
                DepthOrArraySize: 1,
                MipLevels: 1,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                Flags: flags,
                ..Default::default()
            };
            let mut out: Option<ID3D12Resource> = None;
            // SAFETY: valid buffer creation parameters.
            unsafe {
                host.device
                    .CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut out)
                    .unwrap();
            }
            out.unwrap()
        };

        let mut fence_val = 0u64;
        let mut run_pass = |p: &Pass, input: &[u8], constants: &[u32], out_len: usize| -> Vec<u8> {
            let in_size = input.len().max(256) as u64;
            let out_size = out_len.max(256) as u64;
            let upload = make_buf(
                D3D12_HEAP_TYPE_UPLOAD,
                in_size,
                D3D12_RESOURCE_FLAG_NONE,
                D3D12_RESOURCE_STATE_GENERIC_READ,
            );
            let poison = make_buf(
                D3D12_HEAP_TYPE_UPLOAD,
                out_size,
                D3D12_RESOURCE_FLAG_NONE,
                D3D12_RESOURCE_STATE_GENERIC_READ,
            );
            let output = make_buf(
                D3D12_HEAP_TYPE_DEFAULT,
                out_size,
                D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
                D3D12_RESOURCE_STATE_COPY_DEST,
            );
            let readback = make_buf(
                D3D12_HEAP_TYPE_READBACK,
                out_size,
                D3D12_RESOURCE_FLAG_NONE,
                D3D12_RESOURCE_STATE_COPY_DEST,
            );
            // SAFETY: mapped CPU pointers match buffer sizes; command list submitted and awaited before readback.
            unsafe {
                let mut ptr = std::ptr::null_mut();
                upload.Map(0, None, Some(&mut ptr)).unwrap();
                std::ptr::write_bytes(ptr.cast::<u8>(), 0, in_size as usize);
                std::ptr::copy_nonoverlapping(input.as_ptr(), ptr.cast::<u8>(), input.len());
                upload.Unmap(0, None);

                let mut pptr = std::ptr::null_mut();
                poison.Map(0, None, Some(&mut pptr)).unwrap();
                std::ptr::write_bytes(pptr.cast::<u8>(), 0xEE, out_size as usize);
                poison.Unmap(0, None);

                alloc.Reset().unwrap();
                list.Reset(&alloc, Some(&p.pso)).unwrap();
                list.CopyBufferRegion(&output, 0, &poison, 0, out_size);
                list.ResourceBarrier(&[crate::host::transition(
                    &output,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                    D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                )]);
                list.SetComputeRootSignature(&p.root);
                list.SetComputeRoot32BitConstants(
                    0,
                    constants.len() as u32,
                    constants.as_ptr().cast(),
                    0,
                );
                list.SetComputeRootShaderResourceView(1, upload.GetGPUVirtualAddress());
                list.SetComputeRootUnorderedAccessView(2, output.GetGPUVirtualAddress());
                list.Dispatch(1, 1, 1);
                list.ResourceBarrier(&[crate::host::transition(
                    &output,
                    D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                    D3D12_RESOURCE_STATE_COPY_SOURCE,
                )]);
                list.CopyBufferRegion(&readback, 0, &output, 0, out_size);
                list.Close().unwrap();

                let cmd: ID3D12CommandList = windows::core::Interface::cast(&list).unwrap();
                queue.ExecuteCommandLists(&[Some(cmd)]);
                fence_val += 1;
                queue.Signal(&fence, fence_val).unwrap();
                while fence.GetCompletedValue() < fence_val {
                    std::thread::yield_now();
                }

                let mut rptr = std::ptr::null_mut();
                readback.Map(0, None, Some(&mut rptr)).unwrap();
                let mut res = vec![0u8; out_len];
                std::ptr::copy_nonoverlapping(rptr.cast::<u8>(), res.as_mut_ptr(), out_len);
                readback.Unmap(0, None);
                res
            }
        };
        let run_decode = |run: &mut dyn FnMut(&Pass, &[u8], &[u32], usize) -> Vec<u8>,
                          ib: &[u8],
                          ib_bytes: u32,
                          bias: u32,
                          triangles: u32,
                          swap: bool,
                          vertex_count: u32|
         -> Vec<u16> {
            let bytes = run(
                &decode,
                ib,
                &[triangles, u32::from(swap), bias, vertex_count, ib_bytes],
                12,
            );
            bytes
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect()
        };

        let pack_tri = |block: u32, c0: u32, c1: u32, c2: u32| -> u32 {
            (block << 21) | (c2 << 14) | (c1 << 7) | c0
        };
        let build_meshlet = |bias: usize,
                             blocks: u32,
                             words: u32,
                             base: u32,
                             tris: &[u32],
                             indices: &[u16]|
         -> (Vec<u8>, u32) {
            let mut buf = vec![0u8; bias];
            buf.extend_from_slice(&blocks.to_le_bytes());
            buf.extend_from_slice(&words.to_le_bytes());
            buf.extend_from_slice(&0u32.to_le_bytes());
            // 16-byte block record: dword0 bit14 = base>>16, dword1 low16 = base & 0xFFFF.
            let r0 = ((base >> 16) & 1) << 14;
            let r1 = base & 0xFFFF;
            buf.extend_from_slice(&r0.to_le_bytes());
            buf.extend_from_slice(&r1.to_le_bytes());
            buf.extend_from_slice(&0u64.to_le_bytes());
            for &t in tris {
                buf.extend_from_slice(&t.to_le_bytes());
            }
            for &idx in indices {
                buf.extend_from_slice(&idx.to_le_bytes());
            }
            while buf.len() % 4 != 0 {
                buf.push(0);
            }
            let ib_bytes = (buf.len() - bias) as u32;
            // Append non-zero sentinel indices past ib_bytes so an unchecked OOB read
            // would decode non-zero values rather than zeros.
            for sentinel in 1u16..=64 {
                buf.extend_from_slice(&sentinel.to_le_bytes());
            }
            (buf, ib_bytes)
        };

        // 1. Valid 2-triangle decode with bias=4, both unswapped and swapped.
        let tris = [pack_tri(0, 0, 1, 2), pack_tri(0, 1, 2, 3)];
        let (valid_buf, valid_len) = build_meshlet(4, 1, 2, 0, &tris, &[10, 20, 30, 40]);
        assert_eq!(
            run_decode(&mut run_pass, &valid_buf, valid_len, 4, 2, false, 50),
            vec![10, 20, 30, 20, 30, 40]
        );
        assert_eq!(
            run_decode(&mut run_pass, &valid_buf, valid_len, 4, 2, true, 50),
            vec![30, 20, 10, 40, 30, 20]
        );

        // 2. Hostile header: blocks exceeds ib_bytes.
        let (hostile_blocks, hb_len) = build_meshlet(0, 1000, 2, 0, &tris, &[10, 20, 30, 40]);
        assert_eq!(
            run_decode(&mut run_pass, &hostile_blocks, hb_len, 0, 2, false, 50),
            vec![0; 6]
        );

        // 3. Hostile header: words = u32::MAX (overflows 4 * words without subtraction check).
        let (hostile_overflow, ho_len) =
            build_meshlet(0, 1, u32::MAX, 0, &tris, &[10, 20, 30, 40]);
        assert_eq!(
            run_decode(&mut run_pass, &hostile_overflow, ho_len, 0, 2, false, 50),
            vec![0; 6]
        );

        // 4. Hostile header: words fits u32 multiply but exceeds ib_bytes.
        let (hostile_words, hw_len) = build_meshlet(0, 1, 64, 0, &tris, &[10, 20, 30, 40]);
        assert_eq!(
            run_decode(&mut run_pass, &hostile_words, hw_len, 0, 2, false, 50),
            vec![0; 6]
        );

        // 5. Hostile block base pointing past ib_bytes into trailing sentinel indices.
        let (hostile_base, base_len) = build_meshlet(0, 1, 2, 16, &tris, &[10, 20, 30, 40]);
        assert_eq!(
            run_decode(&mut run_pass, &hostile_base, base_len, 0, 2, false, 50),
            vec![0; 6]
        );

        // 6. Hostile triangle referencing block id >= blocks.
        let bad_id_tris = [pack_tri(1, 0, 1, 2), pack_tri(0, 1, 2, 3)];
        let (bad_id_buf, bad_id_len) = build_meshlet(0, 1, 2, 0, &bad_id_tris, &[10, 20, 30, 40]);
        assert_eq!(
            run_decode(&mut run_pass, &bad_id_buf, bad_id_len, 0, 2, false, 50),
            vec![0, 0, 0, 20, 30, 40]
        );

        // 7. VertexCount guard: index 40 >= 35 turns tri 1 degenerate; vertex_count == 0 turns all degenerate.
        assert_eq!(
            run_decode(&mut run_pass, &valid_buf, valid_len, 4, 2, false, 35),
            vec![10, 20, 30, 0, 0, 0]
        );
        assert_eq!(
            run_decode(&mut run_pass, &valid_buf, valid_len, 4, 2, false, 0),
            vec![0; 6]
        );

        // 8. Truncated header (ib_bytes < 12).
        assert_eq!(
            run_decode(&mut run_pass, &valid_buf, 8, 4, 2, false, 50),
            vec![0; 6]
        );
        // 9. POSITIONS sanitization: finite passes through; NaN, Inf, and |coord| > 1e10 map to quiet NaN.
        let build_pos = |offset: [f32; 3], scale: [f32; 3]| -> Vec<u8> {
            let mut b = Vec::with_capacity(40);
            for f in offset {
                b.extend_from_slice(&f.to_le_bytes());
            }
            b.extend_from_slice(&2u32.to_le_bytes()); // mode 2: identity xyz
            for f in scale {
                b.extend_from_slice(&f.to_le_bytes());
            }
            b.extend_from_slice(&0u32.to_le_bytes());
            // Vertex 0: q = (1, 1, 1) -> d0 = (1<<8) | 1, d1 = 1<<16.
            b.extend_from_slice(&((1u32 << 8) | 1u32).to_le_bytes());
            b.extend_from_slice(&(1u32 << 16).to_le_bytes());
            b
        };
        let to_u32s = |bytes: Vec<u8>| -> Vec<u32> {
            bytes
                .chunks_exact(4)
                .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
                .collect()
        };
        let ok_pos = to_u32s(run_pass(
            &positions,
            &build_pos([1.0, 2.0, 3.0], [0.5, 0.5, 0.5]),
            &[1, 8, 0, 0],
            12,
        ));
        assert_eq!(
            ok_pos,
            vec![1.5f32.to_bits(), 2.5f32.to_bits(), 3.5f32.to_bits()]
        );
        let ok_pos_finite = to_u32s(run_pass(
            &positions,
            &build_pos([1.0, 2.0, 3.0], [0.5, 0.5, 0.5]),
            &[1, 8, 0, 1],
            12,
        ));
        assert_eq!(ok_pos_finite, ok_pos);
        for bad_offset in [
            [f32::NAN, 0.0, 0.0],
            [0.0, f32::INFINITY, 0.0],
            [0.0, 0.0, -2.0e10],
        ] {
            let out_nan = to_u32s(run_pass(
                &positions,
                &build_pos(bad_offset, [1.0, 1.0, 1.0]),
                &[1, 8, 0, 0],
                12,
            ));
            assert_eq!(out_nan, vec![0x7FC0_0000; 3], "broken_mode=0 failed to sanitize {bad_offset:?}");
            let out_zero = to_u32s(run_pass(
                &positions,
                &build_pos(bad_offset, [1.0, 1.0, 1.0]),
                &[1, 8, 0, 1],
                12,
            ));
            assert_eq!(out_zero, vec![0; 3], "broken_mode=1 failed to clamp {bad_offset:?}");
        }
    }

    #[test]
    fn rt_broken_points_parses_env_and_defaults_by_vendor() {
        for raw in [None, Some(""), Some("bogus")] {
            assert!(super::parse_rt_broken_points(raw, true), "{raw:?} amd");
            assert!(!super::parse_rt_broken_points(raw, false), "{raw:?} non-amd");
        }
        for off in ["0", "off", "FALSE", " no "] {
            assert!(!super::parse_rt_broken_points(Some(off), true), "{off}");
            assert!(!super::parse_rt_broken_points(Some(off), false), "{off}");
        }
        for on in ["1", "on", "TRUE", " yes "] {
            assert!(super::parse_rt_broken_points(Some(on), true), "{on}");
            assert!(super::parse_rt_broken_points(Some(on), false), "{on}");
        }
    }
}
#[cfg(test)]
mod triangles_shader_tests {
    use super::*;

    #[test]
    fn triangles_shader_hoists_transform_loads_and_compiles() {
        let loop_pos = TRIANGLES.find("for (uint t = id.x;").expect("triangle loop present");
        let (before_loop, in_loop) = TRIANGLES.split_at(loop_pos);
        assert!(before_loop.contains("if (transform != 0u && id.x < triangles)"));
        assert_eq!(before_loop.matches("tf.Load4(").count(), 3);
        assert_eq!(in_loop.matches("tf.Load4(").count(), 0);

        let mut code: Option<ID3DBlob> = None;
        let mut errors: Option<ID3DBlob> = None;
        // SAFETY: static source string and entry/target literals live for the call.
        let res = unsafe {
            D3DCompile(
                TRIANGLES.as_ptr().cast(),
                TRIANGLES.len(),
                PCSTR::null(),
                None,
                None,
                s!("main"),
                s!("cs_5_1"),
                0,
                0,
                &mut code,
                Some(&mut errors),
            )
        };
        assert!(res.is_ok(), "TRIANGLES shader failed to compile: {res:?}");
        let blob = code.expect("compiled DXBC blob");
        // SAFETY: valid COM blob returned by D3DCompile.
        assert!(unsafe { blob.GetBufferSize() } > 0);
    }

    #[test]
    fn hash_table_and_vectorized_unpack_are_exact_and_compile() {
        // 1. Hash table open-addressing verification.
        let mut pairs = Vec::new();
        for i in 1u64..=2049 {
            let title = 0x1_0000_0000u64.wrapping_mul(i) ^ (i.wrapping_mul(0x1234_5678));
            let host = 0x7_0000_0000u64 + i * 0x4000;
            let off = (i as u32).wrapping_mul(37);
            pairs.push((title, host, off));
        }
        let (table, offsets, slots) = build_live_hash_table(&pairs);
        assert!(slots.is_power_of_two());
        assert!(slots >= 2 * (pairs.len() as u32));
        let mask = slots - 1;
        for &(title, host, off) in &pairs {
            let mut slot = rt_hash_slot(title, mask);
            loop {
                let t = table[(slot as usize) * 2];
                if t == title {
                    assert_eq!(table[(slot as usize) * 2 + 1], host);
                    assert_eq!(offsets[slot as usize], off);
                    break;
                }
                assert_ne!(t, 0, "all entries must be reachable");
                slot = (slot + 1) & mask;
            }
        }
        assert_eq!(build_live_hash_table(&[]).2, 0);

        // 2. Bit-exact check of HLSL load_u16x3 / load_u8x3 formulas vs scalar reference.
        let buf: Vec<u8> = (0..64u32).map(|i| (i * 37 + 11) as u8).collect();
        let load_u32_le = |at: usize| u32::from_le_bytes([buf[at], buf[at + 1], buf[at + 2], buf[at + 3]]);
        for a in (0..20).map(|x| x * 2) {
            let aligned = a & !3;
            let w0 = load_u32_le(aligned);
            let w1 = load_u32_le(aligned + 4);
            let got = if a & 2 == 0 {
                [w0 & 0xFFFF, w0 >> 16, w1 & 0xFFFF]
            } else {
                [w0 >> 16, w1 & 0xFFFF, w1 >> 16]
            };
            let want = [
                u32::from(u16::from_le_bytes([buf[a], buf[a + 1]])),
                u32::from(u16::from_le_bytes([buf[a + 2], buf[a + 3]])),
                u32::from(u16::from_le_bytes([buf[a + 4], buf[a + 5]])),
            ];
            assert_eq!(got, want, "load_u16x3 mismatch at byte {a}");
        }
        for a in 0..24 {
            let sh = (a & 3) * 8;
            let got = if sh <= 8 {
                let w = load_u32_le(a & !3) >> sh;
                [w & 0xFF, (w >> 8) & 0xFF, (w >> 16) & 0xFF]
            } else {
                let w0 = load_u32_le(a & !3);
                let w1 = load_u32_le((a & !3) + 4);
                let packed = (w0 >> sh) | (w1 << (32 - sh));
                [packed & 0xFF, (packed >> 8) & 0xFF, (packed >> 16) & 0xFF]
            };
            let want = [u32::from(buf[a]), u32::from(buf[a + 1]), u32::from(buf[a + 2])];
            assert_eq!(got, want, "load_u8x3 mismatch at byte {a}");
        }

        // 3. Compile INSTANCES, INSTANCES_PTLAS, and TRIANGLES via D3DCompile.
        for (name, src) in [("INSTANCES", INSTANCES), ("INSTANCES_PTLAS", ptlas::INSTANCES_PTLAS), ("TRIANGLES", TRIANGLES)] {
            let mut code: Option<ID3DBlob> = None;
            let mut errors: Option<ID3DBlob> = None;
            let res = unsafe {
                D3DCompile(
                    src.as_ptr().cast(),
                    src.len(),
                    PCSTR::null(),
                    None,
                    None,
                    s!("main"),
                    s!("cs_5_1"),
                    0,
                    0,
                    &mut code,
                    Some(&mut errors),
                )
            };
            if !res.is_ok() {
                if let Some(err) = errors {
                    let bytes = unsafe { std::slice::from_raw_parts(err.GetBufferPointer().cast::<u8>(), err.GetBufferSize()) };
                    panic!("{name} failed: {}", String::from_utf8_lossy(bytes));
                }
                panic!("{name} failed to compile: {res:?}");
            }
            assert!(unsafe { code.unwrap().GetBufferSize() } > 0);
        }
    }

    #[test]
    fn update_compatible_rejects_flag_and_geometry_mismatches() {
        let make_tri = |vcount, icount, ifmt, transform, flags| D3D12_RAYTRACING_GEOMETRY_DESC {
            Type: D3D12_RAYTRACING_GEOMETRY_TYPE_TRIANGLES,
            Flags: flags,
            Anonymous: D3D12_RAYTRACING_GEOMETRY_DESC_0 {
                Triangles: D3D12_RAYTRACING_GEOMETRY_TRIANGLES_DESC {
                    Transform3x4: transform,
                    IndexFormat: ifmt,
                    VertexFormat: DXGI_FORMAT_R32G32B32_FLOAT,
                    IndexCount: icount,
                    VertexCount: vcount,
                    IndexBuffer: 0,
                    VertexBuffer: Default::default(),
                },
            },
        };

        let base_geom = [make_tri(100, 300, DXGI_FORMAT_R16_UINT, 0, D3D12_RAYTRACING_GEOMETRY_FLAG_OPAQUE)];
        let sig_base = geom_signature(false, 1, &base_geom, &[]);
        let existing = (false, true, 0x05, sig_base);

        assert!(update_compatible(existing, false, 0x25, sig_base));
        assert!(update_compatible((false, true, 0x07, sig_base), false, 0x25, sig_base));
        assert!(!update_compatible(existing, false, 0x29, sig_base));
        assert!(!update_compatible(existing, true, 0x25, sig_base));
        assert!(!update_compatible((false, false, 0x05, sig_base), false, 0x25, sig_base));

        let diff_vcount = [make_tri(101, 300, DXGI_FORMAT_R16_UINT, 0, D3D12_RAYTRACING_GEOMETRY_FLAG_OPAQUE)];
        let diff_icount = [make_tri(100, 303, DXGI_FORMAT_R16_UINT, 0, D3D12_RAYTRACING_GEOMETRY_FLAG_OPAQUE)];
        let diff_ifmt = [make_tri(100, 300, DXGI_FORMAT_R32_UINT, 0, D3D12_RAYTRACING_GEOMETRY_FLAG_OPAQUE)];
        let diff_xform = [make_tri(100, 300, DXGI_FORMAT_R16_UINT, 0x1000, D3D12_RAYTRACING_GEOMETRY_FLAG_OPAQUE)];
        let diff_gflag = [make_tri(100, 300, DXGI_FORMAT_R16_UINT, 0, D3D12_RAYTRACING_GEOMETRY_FLAG_NONE)];
        for alt in [&diff_vcount, &diff_icount, &diff_ifmt, &diff_xform, &diff_gflag] {
            assert!(!update_compatible(existing, false, 0x25, geom_signature(false, 1, alt, &[])));
        }
        assert_eq!(
            geom_signature(false, 1, &base_geom, &[(0, 0x1000, [0; 12])]),
            geom_signature(false, 1, &diff_xform, &[]),
        );

        let tlas_sig_10 = geom_signature(true, 10, &[], &[]);
        let tlas_sig_11 = geom_signature(true, 11, &[], &[]);
        assert!(update_compatible((true, true, 0x01, tlas_sig_10), true, 0x21, tlas_sig_10));
        assert!(!update_compatible((true, true, 0x01, tlas_sig_10), true, 0x21, tlas_sig_11));
    }

    #[test]
    fn large_cards_use_larger_rt_block_chunks() {
        assert_eq!(super::block_chunk_for(0), super::BLOCK_CHUNK);
        assert_eq!(super::block_chunk_for(8 << 30), super::BLOCK_CHUNK);
        assert_eq!(super::block_chunk_for(10 << 30), super::LARGE_BLOCK_CHUNK);
        assert_eq!(super::block_chunk_for(16 << 30), super::LARGE_BLOCK_CHUNK);
        assert_eq!(super::LARGE_BLOCK_CHUNK % (64 << 10), 0);
    }

    #[test]
    fn rt_large_blocks_env_parsing() {
        assert!(!super::parse_rt_large_blocks(None));
        assert!(!super::parse_rt_large_blocks(Some("")));
        assert!(!super::parse_rt_large_blocks(Some("0")));
        assert!(!super::parse_rt_large_blocks(Some("off")));
        assert!(!super::parse_rt_large_blocks(Some("FALSE")));
        assert!(!super::parse_rt_large_blocks(Some("no")));
        assert!(super::parse_rt_large_blocks(Some("1")));
        assert!(super::parse_rt_large_blocks(Some("on")));
        assert!(super::parse_rt_large_blocks(Some("TRUE")));
        assert!(super::parse_rt_large_blocks(Some(" yes ")));
    }

    #[test]
    fn span_cache_hits_evicts_and_invalidates_on_seq() {
        let mut cache = super::SpanCache::<u32>::default();
        let lookups = std::cell::Cell::new(0u32);
        let fetch = |val: u32, from: u64, until: u64, end: u64| {
            lookups.set(lookups.get() + 1);
            Some((val, from, until, end))
        };

        assert_eq!(cache.get_with(1, 0x1000, 64, |_, _| fetch(1, 0x1000, 0x2000, 0x4000)), Some(1));
        assert_eq!(lookups.get(), 1);
        assert_eq!(cache.get_with(1, 0x1800, 128, |_, _| fetch(99, 0, 0, 0)), Some(1));
        assert_eq!(lookups.get(), 1);
        assert_eq!(cache.get_with(1, 0x1f00, 0x3000, |_, _| fetch(2, 0x1f00, 0x1f01, 0x5000)), Some(2));
        assert_eq!(lookups.get(), 2);
        assert_eq!(cache.get_with(2, 0x1800, 128, |_, _| fetch(3, 0x1000, 0x2000, 0x4000)), Some(3));
        assert_eq!(lookups.get(), 3);
        assert_eq!(cache.get_with(2, 0x3000, 16, |_, _| fetch(4, 0x3000, 0x3100, 0x3200)), Some(4));
        assert_eq!(cache.get_with(2, 0x4000, 16, |_, _| fetch(5, 0x4000, 0x4100, 0x4200)), Some(5));
        assert_eq!(cache.get_with(2, 0x5000, 16, |_, _| fetch(6, 0x5000, 0x5100, 0x5200)), Some(6));
        assert_eq!(cache.get_with(2, 0x6000, 16, |_, _| fetch(7, 0x6000, 0x6100, 0x6200)), Some(7));
        assert_eq!(lookups.get(), 7);
        assert_eq!(cache.get_with(2, 0x1800, 16, |_, _| fetch(8, 0x1000, 0x2000, 0x4000)), Some(8));
        assert_eq!(lookups.get(), 8);
    }

    #[test]
    fn apply_rehydrate_fast_build_rewrites_blas_only() {
        use windows::Win32::Graphics::Direct3D12::{
            D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_ALLOW_COMPACTION,
            D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PREFER_FAST_BUILD,
            D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PREFER_FAST_TRACE,
        };
        let compact = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_ALLOW_COMPACTION.0 as u32;
        let fast_trace = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PREFER_FAST_TRACE.0 as u32;
        let fast_build = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PREFER_FAST_BUILD.0 as u32;
        assert_eq!(
            super::apply_rehydrate_fast_build(false, compact | fast_trace),
            compact | fast_build
        );
        assert_eq!(
            super::apply_rehydrate_fast_build(true, compact | fast_trace),
            compact | fast_trace
        );
    }

    #[test]
    fn parse_rehydrate_fast_build_defaults_off_and_honors_enable() {
        assert!(!super::parse_rehydrate_fast_build(None));
        assert!(!super::parse_rehydrate_fast_build(Some("")));
        assert!(!super::parse_rehydrate_fast_build(Some("0")));
        assert!(!super::parse_rehydrate_fast_build(Some("off")));
        assert!(!super::parse_rehydrate_fast_build(Some("FALSE")));
        assert!(!super::parse_rehydrate_fast_build(Some("no")));
        assert!(super::parse_rehydrate_fast_build(Some("1")));
        assert!(super::parse_rehydrate_fast_build(Some("on")));
        assert!(super::parse_rehydrate_fast_build(Some("true")));
        assert!(super::parse_rehydrate_fast_build(Some(" yes ")));
    }

    #[test]
    fn size_items_parallel_preserves_order_across_serial_and_chunked_batches() {
        for len in [0usize, 1, 15, 16, 17, 64, 100] {
            let mut items: Vec<(usize, u32)> = (0..len).map(|i| (i, 0)).collect();
            super::size_items_parallel(&mut items, |(idx, count)| {
                *idx = (*idx).wrapping_mul(3).wrapping_add(7);
                *count += 1;
            });
            let expected: Vec<(usize, u32)> = (0..len)
                .map(|i| (i.wrapping_mul(3).wrapping_add(7), 1))
                .collect();
            assert_eq!(items, expected, "order/transform mismatch for len={len}");
        }
    }

    #[test]
    fn can_batch_built_dests_requires_threshold_and_unique_nonzero_dests() {
        let short: Vec<u64> = (1..=15).collect();
        assert!(!super::can_batch_built_dests(&short));

        let distinct: Vec<u64> = (1..=16).collect();
        assert!(super::can_batch_built_dests(&distinct));

        let mut dup = distinct.clone();
        dup[15] = 4;
        assert!(!super::can_batch_built_dests(&dup));

        let mut with_zeros: Vec<u64> = (1..=14).collect();
        with_zeros.push(0);
        with_zeros.push(0);
        assert!(super::can_batch_built_dests(&with_zeros));
    }

    #[test]
    fn rt_defer_coalesce_env_parsing() {
        assert!(super::parse_rt_defer_coalesce(None));
        assert!(super::parse_rt_defer_coalesce(Some("1")));
        assert!(super::parse_rt_defer_coalesce(Some("true")));
        assert!(!super::parse_rt_defer_coalesce(Some("0")));
        assert!(!super::parse_rt_defer_coalesce(Some("off")));
        assert!(!super::parse_rt_defer_coalesce(Some("FALSE")));
        assert!(!super::parse_rt_defer_coalesce(Some("no")));
    }

    #[test]
    fn recorded_pending_starts_unrecorded_and_gen_match_guards_newer_entry() {
        let pending = Recorded::pending();
        assert!(!pending.is_recorded());
        assert!(!pending.visible_to(1));
        assert!(!pending.submitted());
        assert!(matches_build_gen(Some(42), 42));
        assert!(!matches_build_gen(Some(43), 42));
        assert!(!matches_build_gen(None, 42));
    }

    #[test]
    fn gone_if_gen_in_removes_only_matching_gen_and_respects_visibility() {
        use std::collections::BTreeMap;

        struct Entry {
            build_gen: u64,
            visible: bool,
        }

        let mut map = BTreeMap::new();
        let bottoms = AtomicU64::new(1);
        map.insert(0x1000u64, Entry { build_gen: 10, visible: true });

        // Mismatched gen leaves entry and BOTTOMS untouched.
        assert!(gone_if_gen_in(&mut map, 0x1000, 9, |e| e.build_gen, |e| e.visible, &bottoms).is_none());
        assert!(map.contains_key(&0x1000));
        assert_eq!(bottoms.load(Ordering::Acquire), 1);

        // Matching gen removes visible entry and bumps BOTTOMS.
        assert!(gone_if_gen_in(&mut map, 0x1000, 10, |e| e.build_gen, |e| e.visible, &bottoms).is_some());
        assert!(!map.contains_key(&0x1000));
        assert_eq!(bottoms.load(Ordering::Acquire), 2);

        // Unrecorded brand-new BLAS removes without bumping BOTTOMS.
        map.insert(0x2000u64, Entry { build_gen: 11, visible: false });
        assert!(gone_if_gen_in(&mut map, 0x2000, 11, |e| e.build_gen, |e| e.visible, &bottoms).is_some());
        assert_eq!(bottoms.load(Ordering::Acquire), 2);
    }

    #[test]
    fn deferred_bottom_visibility_preserves_live_cache_and_prev_entry_until_bind() {
        use std::collections::BTreeMap;
        use std::sync::Mutex;

        #[derive(Clone)]
        struct Entry {
            build_gen: u64,
            top: bool,
            key: u64,
            recorded: Recorded,
            in_place_ready: bool,
            prev_live: Option<Arc<Mutex<Option<u64>>>>,
            bump_on_bind: bool,
        }

        impl Entry {
            fn vis_key(&self) -> Option<u64> {
                if self.top {
                    return None;
                }
                if self.recorded.is_recorded() || self.in_place_ready {
                    return Some(self.key);
                }
                let slot = self.prev_live.as_ref()?;
                if let Some(prev) = *slot.lock().unwrap_or_else(|e| e.into_inner()) {
                    return Some(prev);
                }
                self.recorded.is_recorded().then_some(self.key)
            }

            fn bind_for_test(&self, list_id: u64, bottoms: &AtomicU64) -> Option<u64> {
                if self
                    .recorded
                    .list
                    .compare_exchange(UNRECORDED, list_id, Ordering::AcqRel, Ordering::Acquire)
                    .is_err()
                {
                    return None;
                }
                let taken = self
                    .prev_live
                    .as_ref()
                    .and_then(|s| s.lock().unwrap_or_else(|e| e.into_inner()).take());
                if self.bump_on_bind && !self.top {
                    bottoms.fetch_add(1, Ordering::Release);
                }
                taken
            }
        }

        let insert_entry = |map: &mut BTreeMap<u64, Entry>,
                            bottoms: &AtomicU64,
                            at: u64,
                            build_gen: u64,
                            key: u64,
                            is_sync: bool|
         -> Entry {
            let old_vis = if is_sync {
                None
            } else {
                map.get(&at).and_then(Entry::vis_key)
            };
            let (in_place_ready, keep_prev, bump_on_bind) =
                classify_bottom_visibility(false, is_sync, key, old_vis);
            let prev_live = keep_prev.then(|| Arc::new(Mutex::new(old_vis)));
            let recorded = if is_sync {
                Recorded {
                    list: Arc::new(AtomicU64::new(1)),
                    submitted: Arc::new(std::sync::atomic::AtomicBool::new(false)),
                }
            } else {
                Recorded::pending()
            };
            let entry = Entry {
                build_gen,
                top: false,
                key,
                recorded,
                in_place_ready,
                prev_live,
                bump_on_bind,
            };
            put_in(map, at, entry.clone(), Entry::vis_key, bottoms);
            entry
        };

        let mut map = BTreeMap::new();
        let bottoms = AtomicU64::new(1);

        // 1. Brand-new deferred BLAS: invisible until bind, bumps BOTTOMS once on bind.
        let g1 = insert_entry(&mut map, &bottoms, 0x100, 1, 1001, false);
        assert_eq!(map[&0x100].vis_key(), None);
        assert_eq!(bottoms.load(Ordering::Acquire), 1);
        assert_eq!(g1.bind_for_test(10, &bottoms), None);
        assert_eq!(map[&0x100].vis_key(), Some(1001));
        assert_eq!(bottoms.load(Ordering::Acquire), 2);

        // 2. Deferred in-place refit (same key): stays visible, 0 BOTTOMS bumps on put or bind.
        let g1_refit = insert_entry(&mut map, &bottoms, 0x100, 2, 1001, false);
        assert!(g1_refit.in_place_ready);
        assert_eq!(map[&0x100].vis_key(), Some(1001));
        assert_eq!(bottoms.load(Ordering::Acquire), 2);
        assert_eq!(g1_refit.bind_for_test(11, &bottoms), None);
        assert_eq!(map[&0x100].vis_key(), Some(1001));
        assert_eq!(bottoms.load(Ordering::Acquire), 2);

        // 3. Deferred replacement G1 -> G2: G1 stays visible until G2 binds, 0 bumps on put, 1 on bind.
        let g2 = insert_entry(&mut map, &bottoms, 0x100, 3, 2002, false);
        assert_eq!(map[&0x100].vis_key(), Some(1001));
        assert_eq!(bottoms.load(Ordering::Acquire), 2);
        assert_eq!(g2.bind_for_test(12, &bottoms), Some(1001));
        assert_eq!(map[&0x100].vis_key(), Some(2002));
        assert_eq!(bottoms.load(Ordering::Acquire), 3);

        // 4. Back-to-back replacement G2 -> G3 -> G4 before G3 binds:
        //    G2 remains visible through both, stale G3 drop doesn't delete G4,
        //    and late G3 bind doesn't clear G4's prev_live slot.
        let g3 = insert_entry(&mut map, &bottoms, 0x100, 4, 3003, false);
        assert_eq!(map[&0x100].vis_key(), Some(2002));
        let g4 = insert_entry(&mut map, &bottoms, 0x100, 5, 4004, false);
        assert_eq!(map[&0x100].vis_key(), Some(2002));
        assert_eq!(bottoms.load(Ordering::Acquire), 3);
        assert!(gone_if_gen_in(&mut map, 0x100, g3.build_gen, |e| e.build_gen, |e| e.vis_key().is_some(), &bottoms).is_none());
        assert_eq!(map[&0x100].vis_key(), Some(2002));
        assert_eq!(g3.bind_for_test(13, &bottoms), Some(2002));
        assert_eq!(map[&0x100].vis_key(), Some(2002));
        assert_eq!(g4.bind_for_test(14, &bottoms), Some(2002));
        assert_eq!(map[&0x100].vis_key(), Some(4004));

        // 5. Abandoned replacement bumps BOTTOMS on removal because prev_live was visible.
        let b_before = bottoms.load(Ordering::Acquire);
        let g5 = insert_entry(&mut map, &bottoms, 0x100, 6, 5005, false);
        assert_eq!(bottoms.load(Ordering::Acquire), b_before);
        assert!(gone_if_gen_in(&mut map, 0x100, g5.build_gen, |e| e.build_gen, |e| e.vis_key().is_some(), &bottoms).is_some());
        assert_eq!(bottoms.load(Ordering::Acquire), b_before + 1);

        // 6. Synchronous is_sync=true records immediately without prev_live or bind bumps.
        let sync1 = insert_entry(&mut map, &bottoms, 0x200, 7, 7007, true);
        assert!(sync1.recorded.is_recorded());
        assert!(sync1.prev_live.is_none());
        assert!(!sync1.bump_on_bind);
        assert_eq!(bottoms.load(Ordering::Acquire), b_before + 2);
        let b_sync = bottoms.load(Ordering::Acquire);
        let _sync_refit = insert_entry(&mut map, &bottoms, 0x200, 8, 7007, true);
        assert_eq!(bottoms.load(Ordering::Acquire), b_sync);
    }

    #[test]
    fn compact_prebuilt_rt_defaults_to_rdna2_and_rdna3_only_with_env_override() {
        for unset in [None, Some(""), Some("auto")] {
            assert_eq!(parse_compact_prebuilt_rt(unset), None);
        }
        for on in [Some("1"), Some("on"), Some("TRUE"), Some(" yes ")] {
            assert_eq!(parse_compact_prebuilt_rt(on), Some(true));
        }
        for off in [Some("0"), Some("off"), Some("False"), Some("no")] {
            assert_eq!(parse_compact_prebuilt_rt(off), Some(false));
        }
        assert!(compact_prebuilt_rt_for(None, true, false, true));
        assert!(!compact_prebuilt_rt_for(None, true, false, false));
        assert!(!compact_prebuilt_rt_for(None, true, true, true));
        assert!(!compact_prebuilt_rt_for(None, false, false, false));
        assert!(!compact_prebuilt_rt_for(Some(false), true, false, true));
        assert!(compact_prebuilt_rt_for(Some(true), true, false, false));
        assert!(compact_prebuilt_rt_for(Some(true), true, true, true));
    }

    #[test]
    fn compact_prebuilt_helpers_filter_flags_ratio_and_frame_budget() {
        assert_eq!(rehydrate_flags(PERFORM_UPDATE, false, true), ALLOW_COMPACTION);
        assert_eq!(rehydrate_flags(PERFORM_UPDATE | ALLOW_UPDATE, false, true), ALLOW_UPDATE);
        assert_eq!(rehydrate_flags(PERFORM_UPDATE, true, true), 0);
        assert_eq!(rehydrate_flags(PERFORM_UPDATE, false, false), 0);

        assert!(!compact_worthwhile(0, 4096));
        assert!(!compact_worthwhile(3800, 4096));
        assert!(compact_worthwhile(3584, 4096));
        assert!(compact_worthwhile(2048, 4096));

        let mut budget = CompactBudget::default();
        let make = |name, old_len| CompactCandidate { name, build_gen: 1, old_len, size: old_len / 2 };
        let mut batch = vec![make(1, 50 << 20), make(2, 40 << 20)];
        budget.reserve(10, false, &mut batch);
        assert_eq!(batch.len(), 1);
        let mut pressure_batch = vec![make(1, 80 << 20), make(2, 40 << 20), make(3, 40 << 20)];
        budget.reserve(11, true, &mut pressure_batch);
        assert_eq!(pressure_batch.len(), 2);
        let mut huge = vec![make(1, 200 << 20), make(2, 1024)];
        budget.reserve(12, false, &mut huge);
        assert_eq!(huge.len(), 1);
    }

    #[test]
    fn prebuilt_drop_action_swaps_claimed_entries_and_restores_unsubmitted() {
        assert_eq!(
            prebuilt_drop_action(true, 7, 0x1000, false, false, 7, 0x1000),
            PrebuiltDropAction::SwapAndRetire
        );
        assert_eq!(
            prebuilt_drop_action(false, 7, 0x1000, false, false, 7, 0x1000),
            PrebuiltDropAction::RestoreCompactable
        );
        assert_eq!(
            prebuilt_drop_action(true, 8, 0x1000, false, false, 7, 0x1000),
            PrebuiltDropAction::Skip
        );
        assert_eq!(
            prebuilt_drop_action(false, 8, 0x1000, false, false, 7, 0x1000),
            PrebuiltDropAction::Skip
        );
        assert_eq!(
            prebuilt_drop_action(true, 7, 0x2000, false, false, 7, 0x1000),
            PrebuiltDropAction::Skip
        );
        assert_eq!(
            prebuilt_drop_action(true, 7, 0x1000, true, false, 7, 0x1000),
            PrebuiltDropAction::Skip
        );
        assert_eq!(
            prebuilt_drop_action(true, 7, 0x1000, false, true, 7, 0x1000),
            PrebuiltDropAction::Skip
        );
    }

    #[test]
    fn rt_trim_live_respects_flag_and_idle_window() {
        assert!(rt_trim_live_enabled_from(None));
        assert!(rt_trim_live_enabled_from(Some("1")));
        assert!(!rt_trim_live_enabled_from(Some("0")));
        assert!(!rt_trim_live_enabled_from(Some("off")));
        assert!(!should_trim_live_slab(false, 100, 100 + LIVE_SLAB_IDLE_MS));
        assert!(!should_trim_live_slab(true, 0, 10_000));
        assert!(!should_trim_live_slab(true, 100, 100 + LIVE_SLAB_IDLE_MS - 1));
        assert!(should_trim_live_slab(true, 100, 100 + LIVE_SLAB_IDLE_MS));
    }

    #[test]
    fn trim_stale_live_pair_releases_both_slots_and_drops_arc_refcount() {
        let shared = Arc::new(());
        let weak = Arc::downgrade(&shared);
        let live = std::sync::RwLock::new(Some((1u64, shared.clone())));
        let slab = Mutex::new(Some(shared));
        let last_ms = AtomicU64::new(500);

        assert_eq!(weak.strong_count(), 2);
        assert!(!trim_stale_pair(&live, &slab, &last_ms, false, 500 + LIVE_SLAB_IDLE_MS));
        assert_eq!(weak.strong_count(), 2);
        assert!(!trim_stale_pair(&live, &slab, &last_ms, true, 500 + LIVE_SLAB_IDLE_MS - 1));
        assert_eq!(weak.strong_count(), 2);
        assert!(trim_stale_pair(&live, &slab, &last_ms, true, 500 + LIVE_SLAB_IDLE_MS));
        assert!(live.read().unwrap().is_none());
        assert!(slab.lock().unwrap().is_none());
        assert_eq!(last_ms.load(Ordering::Acquire), 0);
        assert!(weak.upgrade().is_none());
    }

    #[test]
    fn in_place_slab_reuse_is_forbidden_while_compacting() {
        assert!(can_reuse_slab_in_place(true, false, false, 4096, 2048));
        assert!(!can_reuse_slab_in_place(true, true, false, 4096, 2048));
        assert!(!can_reuse_slab_in_place(true, true, true, 4096, 2048));
    }

    #[test]
    fn traversal_flags_sets_allow_data_access_on_all_blas_under_sm_6_10_only() {
        const FAST_TRACE: u32 = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PREFER_FAST_TRACE.0 as u32;
        const FAST_BUILD: u32 = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PREFER_FAST_BUILD.0 as u32;
        const ALLOW_UPDATE: u32 = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_ALLOW_UPDATE.0 as u32;
        const PERFORM_UPDATE: u32 = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PERFORM_UPDATE.0 as u32;
        const ALLOW_COMPACTION: u32 = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_ALLOW_COMPACTION.0 as u32;

        assert_eq!(traversal_flags_with(false, FAST_BUILD, false, false) & ALLOW_DATA_ACCESS, 0);
        assert_eq!(traversal_flags_with(false, ALLOW_UPDATE, true, false) & ALLOW_DATA_ACCESS, 0);
        assert_eq!(traversal_flags_with(true, FAST_TRACE, true, false) & ALLOW_DATA_ACCESS, 0);
        assert_eq!(traversal_flags_with(false, FAST_BUILD, true, true), FAST_TRACE | ALLOW_DATA_ACCESS);
        assert_eq!(
            traversal_flags_with(false, ALLOW_COMPACTION, true, true),
            ALLOW_COMPACTION | FAST_TRACE | ALLOW_DATA_ACCESS
        );
        assert_eq!(
            traversal_flags_with(false, ALLOW_UPDATE | FAST_BUILD, false, true),
            ALLOW_UPDATE | FAST_BUILD | ALLOW_DATA_ACCESS
        );
        assert_eq!(
            traversal_flags_with(false, ALLOW_UPDATE | PERFORM_UPDATE | FAST_BUILD, false, true),
            ALLOW_UPDATE | PERFORM_UPDATE | FAST_BUILD | ALLOW_DATA_ACCESS
        );
        assert_eq!(traversal_flags_with(true, FAST_BUILD, true, true) & ALLOW_DATA_ACCESS, 0);
    }
}
