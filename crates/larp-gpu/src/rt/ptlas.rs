//! Persistent TLAS (`LARP_PTLAS=1`, strictly default-OFF), ported from
//! `larp-more-better` (GPL-3.0-or-later).
//!
//! When `LARP_PTLAS=1` is explicitly enabled, this state machine:
//! - Adds `ALLOW_UPDATE` on initial / refresh full TLAS builds when destination
//!   and scratch budgets satisfy the `ALLOW_UPDATE` prebuild requirements.
//! - Converts steady-state subsequent builds at the same `guest_dest_va` with
//!   identical `num_descs`, compatible flags, and a resident prior TLAS into
//!   in-place `PERFORM_UPDATE` (`SourceAccelerationStructureData == Dest`,
//!   `ALLOW_UPDATE | PERFORM_UPDATE`).
//! - Periodically forces a clean SAH full rebuild every
//!   `LARP_PTLAS_REBUILD_EVERY` frames (default `30`).
//! - Substitutes a layer-owned inert stand-in BLAS (one finite degenerate
//!   zero-area triangle, `InstanceMask = 0xFF`) for missing/null BLASes so no
//!   instance ever toggles between inactive (`0`) and active across
//!   `PERFORM_UPDATE` without placing `NaN` bounds into BVH refits.
//! - Strictly fails closed to a normal non-`ALLOW_UPDATE` full build if
//!   `dest_size` or `scratch_size` cannot fit the `ALLOW_UPDATE` prebuild.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R32G32B32_FLOAT;
use windows::core::Interface;

pub(super) const ALLOW_UPDATE: u32 =
    D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_ALLOW_UPDATE.0 as u32;
pub(super) const ALLOW_COMPACTION: u32 =
    D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_ALLOW_COMPACTION.0 as u32;
pub(super) const PERFORM_UPDATE: u32 =
    D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PERFORM_UPDATE.0 as u32;
pub(super) const DEFAULT_REBUILD_EVERY: u32 = 30;
const MAX_REBUILD_EVERY: u32 = 10_000;
/// Root constants count for [`INSTANCES_PTLAS`]: `(count, entries, bias, unused, inert_lo, inert_hi)`.
pub(super) const INSTANCES_PTLAS_CONSTANTS: u32 = 6;

/// PTLAS-only variant of [`super::INSTANCES`].
pub(super) const INSTANCES_PTLAS: &str = r"
cbuffer C : register(b0) {
    uint count; uint entries; uint bias; uint unused;
    uint inert_lo; uint inert_hi;
};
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
                found = true;
                found_gpu = entry.zw;
                break;
            }
            if (entry.x == 0u && entry.y == 0u) {
                break;
            }
            slot = (slot + 1u) & mask;
        }
        if (found && (d3.x & 0xFF000000u) != 0u) {
            d3.zw = found_gpu;
            copy = copies.Load(4u * slot);
        } else {
            d0 = uint4(0x3F800000u, 0u, 0u, 0u);
            d1 = uint4(0u, 0x3F800000u, 0u, 0u);
            d2 = uint4(0u, 0u, 0x3F800000u, 0u);
            d3.x = (d3.x & 0x00FFFFFFu) | 0xFF000000u;
            d3.zw = uint2(inert_lo, inert_hi);
            if (!found) {
                uint was;
                misses.InterlockedAdd(0, 1u, was);
            }
        }
    } else {
        d0 = uint4(0x3F800000u, 0u, 0u, 0u);
        d1 = uint4(0u, 0x3F800000u, 0u, 0u);
        d2 = uint4(0u, 0u, 0x3F800000u, 0u);
        d3.x = (d3.x & 0x00FFFFFFu) | 0xFF000000u;
        d3.zw = uint2(inert_lo, inert_hi);
    }
    outb.Store4(64u * i, d0);
    outb.Store4(64u * i + 16u, d1);
    outb.Store4(64u * i + 32u, d2);
    outb.Store4(64u * i + 48u, d3);
    arrayb.Store(4u * i, copy);
}
";

/// The pass and the inert BLAS are created independently. If either failed,
/// use ordinary TLAS builds, even if the other one is available.
#[inline]
pub(super) fn select_pass<T>(enabled: bool, pass: Option<&T>, gpu: Option<u64>) -> Option<(&T, u64)> {
    if !enabled {
        return None;
    }
    Some((pass?, gpu.filter(|&address| address != 0)?))
}

/// Finite degenerate zero-area triangle for the inert stand-in BLAS so BVH
/// refits never ingest `NaN` AABB bounds on RDNA 4 GPURT.
const INERT_DEGENERATE_TRI: [f32; 9] = [0.0; 9];

/// Strips `ALLOW_COMPACTION` from all TLAS builds (TLASes are never compacted,
/// and DXR requires `PERFORM_UPDATE` to match the initial build's flags) and
/// from NVIDIA BLAS updates (avoiding Xid 109 / CardWait hangs), while keeping
/// AMD BLAS compaction flags intact for `#66`.
#[inline]
pub(super) fn strip_update_compaction(
    top: bool,
    updating: bool,
    host_nvidia: bool,
    flags: u32,
) -> u32 {
    if top || (updating && host_nvidia) {
        flags & !ALLOW_COMPACTION
    } else {
        flags
    }
}

/// Effective destination byte limit for PTLAS promotion: when a reserved
/// block holds a sparse tile span, never exceed the span's mapped bytes.
#[inline]
pub(super) fn effective_dest_size(dest_capacity: Option<u64>, span_bytes: Option<u64>) -> Option<u64> {
    match (dest_capacity, span_bytes) {
        (Some(cap), Some(mapped)) => Some(cap.min(mapped)),
        (Some(cap), None) => Some(cap),
        (None, Some(mapped)) => Some(mapped),
        (None, None) => None,
    }
}

/// Chooses the byte size to map/place for a top-level build with PTLAS enabled:
/// prefers `allow_need` when it exceeds `base_need` and fits inside `range`,
/// falls back to `base_need` when only the base build fits, and returns `None`
/// when `range < base_need`.
#[inline]
pub(super) fn select_top_placement_need(base_need: u64, allow_need: Option<u64>, range: u64) -> Option<u64> {
    if let Some(allow) = allow_need
        && allow > base_need
        && range >= allow
    {
        Some(allow)
    } else if range >= base_need {
        Some(base_need)
    } else {
        None
    }
}

/// Builds a single layer-owned inert BLAS (1 finite degenerate zero-area
/// triangle, paired with identity transform and `InstanceMask = 0xFF` in
/// `INSTANCES_PTLAS` so instances stay DXR-active across `PERFORM_UPDATE`)
/// once at `Ready` creation when `LARP_PTLAS=1`.
pub(super) fn build_inert_blas(
    host: &'static crate::host::Host,
    device: &ID3D12Device5,
) -> Option<(ID3D12Resource, u64)> {
    let (verts, vptr) = host.upload_buffer(crate::hostmem::Pool::RayTracing, 36)?;
    // SAFETY: 36 bytes mapped in `verts`.
    unsafe { std::ptr::copy_nonoverlapping(INERT_DEGENERATE_TRI.as_ptr().cast::<u8>(), vptr, 36) };
    let geometry = D3D12_RAYTRACING_GEOMETRY_DESC {
        Type: D3D12_RAYTRACING_GEOMETRY_TYPE_TRIANGLES,
        Flags: D3D12_RAYTRACING_GEOMETRY_FLAG_NONE,
        Anonymous: D3D12_RAYTRACING_GEOMETRY_DESC_0 {
            Triangles: D3D12_RAYTRACING_GEOMETRY_TRIANGLES_DESC {
                VertexCount: 3,
                VertexFormat: DXGI_FORMAT_R32G32B32_FLOAT,
                VertexBuffer: D3D12_GPU_VIRTUAL_ADDRESS_AND_STRIDE {
                    // SAFETY: `verts` is live through build completion.
                    StartAddress: unsafe { verts.GetGPUVirtualAddress() },
                    StrideInBytes: 12,
                },
                ..Default::default()
            },
        },
    };
    let mut build_flags = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PREFER_FAST_TRACE.0 as u32;
    if false { // SM 6.10 triangle_positions not ported; never set ALLOW_DATA_ACCESS
        build_flags |= super::ALLOW_DATA_ACCESS;
    }
    let inputs = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS {
        Type: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_BOTTOM_LEVEL,
        Flags: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAGS(build_flags as i32),
        NumDescs: 1,
        DescsLayout: D3D12_ELEMENTS_LAYOUT_ARRAY,
        Anonymous: D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS_0 { pGeometryDescs: &geometry },
    };
    let mut info = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO::default();
    // SAFETY: `geometry` lives through the prebuild query.
    unsafe { device.GetRaytracingAccelerationStructurePrebuildInfo(&inputs, &mut info) };
    if info.ResultDataMaxSizeInBytes == 0 {
        return None;
    }
    let structure = super::buffer(
        info.ResultDataMaxSizeInBytes,
        D3D12_RESOURCE_STATE_RAYTRACING_ACCELERATION_STRUCTURE,
        "ray tracing PTLAS inert stand-in BLAS",
    )?;
    let scratch = super::buffer(
        info.ScratchDataSizeInBytes.max(256),
        D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
        "ray tracing PTLAS inert stand-in scratch",
    )?;
    crate::host::name(&structure, || "host ray tracing: PTLAS inert stand-in BLAS".into());
    let list = host.new_list().ok()?;
    let l4 = list.list.cast::<ID3D12GraphicsCommandList4>().ok()?;
    // SAFETY: open list with live buffers held until `host.execute` finishes.
    let gpu = unsafe {
        let gpu = structure.GetGPUVirtualAddress();
        let desc = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC {
            DestAccelerationStructureData: gpu,
            Inputs: inputs,
            SourceAccelerationStructureData: 0,
            ScratchAccelerationStructureData: scratch.GetGPUVirtualAddress(),
        };
        l4.BuildRaytracingAccelerationStructure(&desc, None);
        list.list.ResourceBarrier(&[super::uav_barrier()]);
        gpu
    };
    list.note_gpu_work();
    list.keep(&verts);
    list.keep(&scratch);
    list.close();
    host.execute(&[&list]);
    (gpu != 0).then_some((structure, gpu))
}

/// Pure CPU mirror of [`INSTANCES_PTLAS`] word-3 translation for unit tests.
#[cfg(test)]
fn translate_instance_word3(
    mut d3: [u32; 4],
    lookup: Option<(u64, u32)>,
    inert_blas_gpu: u64,
) -> ([u32; 4], u32, bool) {
    d3[1] &= 0x0FFF_FFFF;
    let blas = u64::from(d3[2]) | (u64::from(d3[3]) << 32);
    let mut copy = u32::MAX;
    let mut missed = false;
    if blas != 0 {
        if let Some((host_gpu, offset)) = lookup {
            if (d3[0] & 0xFF00_0000) != 0 {
                d3[2] = host_gpu as u32;
                d3[3] = (host_gpu >> 32) as u32;
                copy = offset;
            } else {
                d3[0] = (d3[0] & 0x00FF_FFFF) | 0xFF00_0000;
                d3[2] = inert_blas_gpu as u32;
                d3[3] = (inert_blas_gpu >> 32) as u32;
            }
        } else {
            d3[0] = (d3[0] & 0x00FF_FFFF) | 0xFF00_0000;
            d3[2] = inert_blas_gpu as u32;
            d3[3] = (inert_blas_gpu >> 32) as u32;
            missed = true;
        }
    } else {
        d3[0] = (d3[0] & 0x00FF_FFFF) | 0xFF00_0000;
        d3[2] = inert_blas_gpu as u32;
        d3[3] = (inert_blas_gpu >> 32) as u32;
    }
    (d3, copy, missed)
}

/// Parse a strictly default-OFF opt-in boolean (`1`/`on`/`true`/`yes` enable; all else disables).
pub(super) fn parse_enabled(value: Option<&str>) -> bool {
    value.map(str::trim).is_some_and(|v| {
        v == "1"
            || v.eq_ignore_ascii_case("on")
            || v.eq_ignore_ascii_case("true")
            || v.eq_ignore_ascii_case("yes")
    })
}

/// Parse `LARP_PTLAS_REBUILD_EVERY` (default `30`, clamped to `1..=10_000`).
pub(super) fn parse_rebuild_every(value: Option<&str>) -> u32 {
    value
        .and_then(|v| v.trim().parse::<u32>().ok())
        .map_or(DEFAULT_REBUILD_EVERY, |n| n.clamp(1, MAX_REBUILD_EVERY))
}

/// Whether `LARP_PTLAS=1` is enabled (strictly default-OFF).
#[inline]
pub(super) fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    if let Some(&on) = ON.get() {
        return on;
    }
    enabled_init(&ON)
}

#[cold]
#[inline(never)]
fn enabled_init(cell: &OnceLock<bool>) -> bool {
    *cell.get_or_init(|| {
        let on = parse_enabled(std::env::var("LARP_PTLAS").ok().as_deref());
        if on {
            let every = rebuild_every();
            tracing::info!(
                every,
                "host ray tracing: persistent TLAS (LARP_PTLAS=1) enabled; SAH full rebuild every {every} frames"
            );
        }
        on
    })
}

/// Periodic SAH full-rebuild cadence (`LARP_PTLAS_REBUILD_EVERY`, default `30`).
#[inline]
pub(super) fn rebuild_every() -> u32 {
    static EVERY: OnceLock<u32> = OnceLock::new();
    *EVERY.get_or_init(|| {
        parse_rebuild_every(std::env::var("LARP_PTLAS_REBUILD_EVERY").ok().as_deref())
    })
}

/// Resident persistent TLAS slot keyed by `guest_dest_va`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Slot {
    pub(super) num_descs: u32,
    pub(super) base_flags: u32,
    pub(super) gpu: u64,
    pub(super) updates_since_rebuild: u32,
    pub(super) record_id: u64,
}

/// Summary of the currently mapped host acceleration structure at `guest_dest_va`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Resident {
    pub(super) top: bool,
    pub(super) updatable: bool,
    pub(super) gpu: u64,
    pub(super) ready: bool,
}

/// Buffer room and `ALLOW_UPDATE` prebuild size requirements checked before promoting a TLAS.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct SizeBudget {
    pub(super) dest_size: Option<u64>,
    pub(super) scratch_size: Option<u64>,
    pub(super) result_bytes: u64,
    pub(super) build_scratch_bytes: u64,
    pub(super) update_scratch_bytes: u64,
}

impl SizeBudget {
    #[inline]
    pub(super) fn fits_for(&self, is_update: bool) -> bool {
        let dest_ok = self.dest_size.is_none_or(|room| room >= self.result_bytes);
        let update_scratch_ok = self.scratch_size.is_none_or(|room| room >= self.update_scratch_bytes);
        let build_scratch_ok =
            is_update || self.scratch_size.is_none_or(|room| room >= self.build_scratch_bytes);
        dest_ok && update_scratch_ok && build_scratch_ok
    }
}

/// Why a full `ALLOW_UPDATE` rebuild was chosen instead of `PERFORM_UPDATE`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FullReason {
    Initial,
    CountChanged,
    CadenceRefresh,
    Incompatible,
}

/// Per-build persistent TLAS decision.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Decision {
    PerformUpdate { next_updates: u32 },
    FullAllowUpdate(FullReason),
    FallbackNormalFull,
}

/// Pure state-machine transition for one top-level acceleration structure build.
pub(super) fn decide(
    prev: Option<Slot>,
    resident: Option<Resident>,
    num_descs: u32,
    raw_flags: u32,
    sizes: SizeBudget,
    every: u32,
) -> Decision {
    let want_base_flags = (raw_flags & !PERFORM_UPDATE) | ALLOW_UPDATE;
    let cadence = every.max(1);

    if let (Some(slot), Some(res)) = (prev, resident)
        && res.top
        && res.updatable
        && res.ready
    {
        if slot.num_descs != num_descs {
            return if sizes.fits_for(false) {
                Decision::FullAllowUpdate(FullReason::CountChanged)
            } else {
                Decision::FallbackNormalFull
            };
        }
        let cmp_mask = !(PERFORM_UPDATE | ALLOW_COMPACTION);
        if slot.gpu != res.gpu || (slot.base_flags & cmp_mask) != (want_base_flags & cmp_mask) {
            return if sizes.fits_for(false) {
                Decision::FullAllowUpdate(FullReason::Incompatible)
            } else {
                Decision::FallbackNormalFull
            };
        }
        if slot.updates_since_rebuild.saturating_add(1) >= cadence {
            return if sizes.fits_for(false) {
                Decision::FullAllowUpdate(FullReason::CadenceRefresh)
            } else {
                Decision::FallbackNormalFull
            };
        }
        return if sizes.fits_for(true) {
            Decision::PerformUpdate { next_updates: slot.updates_since_rebuild + 1 }
        } else {
            Decision::FallbackNormalFull
        };
    }

    if sizes.fits_for(false) {
        Decision::FullAllowUpdate(FullReason::Initial)
    } else {
        Decision::FallbackNormalFull
    }
}

static SLOTS: Mutex<Option<HashMap<u64, Slot>>> = Mutex::new(None);
static HAS_SLOTS: AtomicBool = AtomicBool::new(false);

pub(super) fn get(dest: u64) -> Option<Slot> {
    if !HAS_SLOTS.load(Ordering::Acquire) {
        return None;
    }
    SLOTS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .and_then(|m| m.get(&dest).copied())
}

pub(super) fn note(dest: u64, slot: Option<Slot>) {
    if slot.is_none() && !HAS_SLOTS.load(Ordering::Acquire) {
        return;
    }
    let mut guard = SLOTS.lock().unwrap_or_else(|e| e.into_inner());
    match slot {
        Some(s) => {
            guard.get_or_insert_with(HashMap::new).insert(dest, s);
            HAS_SLOTS.store(true, Ordering::Release);
        }
        None => {
            if let Some(m) = guard.as_mut() {
                m.remove(&dest);
                if m.is_empty() {
                    HAS_SLOTS.store(false, Ordering::Release);
                }
            }
        }
    }
}

pub(super) fn cancel_recording(record_id: u64, dest: u64) {
    if !HAS_SLOTS.load(Ordering::Acquire) {
        return;
    }
    let mut guard = SLOTS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(m) = guard.as_mut()
        && m.get(&dest).is_some_and(|s| s.record_id == record_id)
    {
        m.remove(&dest);
        if m.is_empty() {
            HAS_SLOTS.store(false, Ordering::Release);
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Counters {
    pub(super) ptlas_updates: u64,
    pub(super) ptlas_full_rebuilds: u64,
    pub(super) ptlas_size_fallbacks: u64,
    pub(super) ptlas_cadence_refreshes: u64,
    pub(super) ptlas_count_change_rebuilds: u64,
}

static PTLAS_UPDATES: AtomicU64 = AtomicU64::new(0);
static PTLAS_FULL_REBUILDS: AtomicU64 = AtomicU64::new(0);
static PTLAS_SIZE_FALLBACKS: AtomicU64 = AtomicU64::new(0);
static PTLAS_CADENCE_REFRESHES: AtomicU64 = AtomicU64::new(0);
static PTLAS_COUNT_CHANGE_REBUILDS: AtomicU64 = AtomicU64::new(0);

pub(super) fn record_decision(decision: Decision) {
    match decision {
        Decision::PerformUpdate { .. } => {
            PTLAS_UPDATES.fetch_add(1, Ordering::Relaxed);
        }
        Decision::FullAllowUpdate(reason) => {
            PTLAS_FULL_REBUILDS.fetch_add(1, Ordering::Relaxed);
            match reason {
                FullReason::CadenceRefresh => {
                    PTLAS_CADENCE_REFRESHES.fetch_add(1, Ordering::Relaxed);
                }
                FullReason::CountChanged => {
                    PTLAS_COUNT_CHANGE_REBUILDS.fetch_add(1, Ordering::Relaxed);
                }
                FullReason::Initial | FullReason::Incompatible => {}
            }
        }
        Decision::FallbackNormalFull => {
            PTLAS_SIZE_FALLBACKS.fetch_add(1, Ordering::Relaxed);
        }
    }
}

#[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
pub(super) fn snapshot_counters() -> Counters {
    Counters {
        ptlas_updates: PTLAS_UPDATES.load(Ordering::Relaxed),
        ptlas_full_rebuilds: PTLAS_FULL_REBUILDS.load(Ordering::Relaxed),
        ptlas_size_fallbacks: PTLAS_SIZE_FALLBACKS.load(Ordering::Relaxed),
        ptlas_cadence_refreshes: PTLAS_CADENCE_REFRESHES.load(Ordering::Relaxed),
        ptlas_count_change_rebuilds: PTLAS_COUNT_CHANGE_REBUILDS.load(Ordering::Relaxed),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn generous_sizes() -> SizeBudget {
        SizeBudget {
            dest_size: Some(1 << 20),
            scratch_size: Some(1 << 20),
            result_bytes: 256 << 10,
            build_scratch_bytes: 128 << 10,
            update_scratch_bytes: 64 << 10,
        }
    }

    fn resident(gpu: u64) -> Resident {
        Resident { top: true, updatable: true, gpu, ready: true }
    }

    #[test]
    fn default_off_and_env_parsing() {
        assert!(!parse_enabled(None));
        assert!(!parse_enabled(Some("")));
        assert!(!parse_enabled(Some("0")));
        assert!(!parse_enabled(Some("off")));
        assert!(!parse_enabled(Some("false")));
        assert!(!parse_enabled(Some("no")));
        assert!(!parse_enabled(Some("2")));
        assert!(parse_enabled(Some("1")));
        assert!(parse_enabled(Some(" 1 ")));
        assert!(parse_enabled(Some("on")));
        assert!(parse_enabled(Some("TRUE")));
        assert!(parse_enabled(Some("yes")));
        assert_eq!(parse_rebuild_every(None), 30);
        assert_eq!(parse_rebuild_every(Some("invalid")), 30);
        assert_eq!(parse_rebuild_every(Some("0")), 1);
        assert_eq!(parse_rebuild_every(Some("15")), 15);
        assert_eq!(parse_rebuild_every(Some("999999")), 10_000);
    }

    #[test]
    fn ptlas_never_refits_an_unsubmitted_foreign_build() {
        let previous = super::super::Recorded::pending();
        let slot = Slot {
            num_descs: 4,
            base_flags: ALLOW_UPDATE,
            gpu: 0x10000,
            updates_since_rebuild: 0,
            record_id: 1,
        };
        let choose = |list| {
            let mut source = resident(slot.gpu);
            source.ready = previous.ptlas_source_visible(list);
            decide(Some(slot), Some(source), 4, 0, generous_sizes(), 30)
        };
        let full = Decision::FullAllowUpdate(FullReason::Initial);
        let update = Decision::PerformUpdate { next_updates: 1 };
        assert_eq!(choose(Some(77)), full);
        previous.list.store(77, Ordering::Release);
        assert_eq!(choose(Some(78)), full); // 78 can be submitted first, or 77 abandoned.
        assert_eq!(choose(Some(77)), update);
        previous.submitted.store(true, Ordering::Release);
        assert_eq!(choose(Some(78)), update);
        assert_eq!(choose(None), full);
    }

    #[test]
    fn initial_then_perform_update_then_cadence_refresh() {
        let sizes = generous_sizes();
        let gpu = 0x1_0000_0000;
        let raw_flags = 0x4;

        let d0 = decide(None, None, 2829, raw_flags, sizes, 4);
        assert_eq!(d0, Decision::FullAllowUpdate(FullReason::Initial));
        let mut slot = Slot {
            num_descs: 2829,
            base_flags: raw_flags | ALLOW_UPDATE,
            gpu,
            updates_since_rebuild: 0,
            record_id: 1,
        };

        for expected_updates in 1..=3 {
            let d = decide(Some(slot), Some(resident(gpu)), 2829, raw_flags, sizes, 4);
            assert_eq!(d, Decision::PerformUpdate { next_updates: expected_updates });
            slot.updates_since_rebuild = expected_updates;
        }

        let d4 = decide(Some(slot), Some(resident(gpu)), 2829, raw_flags, sizes, 4);
        assert_eq!(d4, Decision::FullAllowUpdate(FullReason::CadenceRefresh));
    }

    #[test]
    fn num_descs_change_triggers_full_rebuild() {
        let sizes = generous_sizes();
        let gpu = 0x2_0000_0000;
        let slot = Slot {
            num_descs: 2829,
            base_flags: 0x4 | ALLOW_UPDATE,
            gpu,
            updates_since_rebuild: 2,
            record_id: 10,
        };
        assert_eq!(
            decide(Some(slot), Some(resident(gpu)), 2830, 0x4, sizes, 30),
            Decision::FullAllowUpdate(FullReason::CountChanged)
        );
        assert_eq!(
            decide(Some(slot), Some(resident(gpu)), 2806, 0x4, sizes, 30),
            Decision::FullAllowUpdate(FullReason::CountChanged)
        );
    }

    #[test]
    fn incompatible_flags_gpu_or_unready_resident_forces_full_rebuild() {
        let sizes = generous_sizes();
        let gpu = 0x3_0000_0000;
        let slot = Slot {
            num_descs: 2829,
            base_flags: 0x4 | ALLOW_UPDATE,
            gpu,
            updates_since_rebuild: 1,
            record_id: 20,
        };
        // Different preference flag (0x8 FAST_BUILD vs 0x4 FAST_TRACE) -> Incompatible.
        assert_eq!(
            decide(Some(slot), Some(resident(gpu)), 2829, 0x8, sizes, 30),
            Decision::FullAllowUpdate(FullReason::Incompatible)
        );
        // NVIDIA strips ALLOW_COMPACTION (0x2) during updates; compatibility check must ignore it.
        let stripped_slot = Slot { base_flags: 0x4 | ALLOW_UPDATE, ..slot };
        assert_eq!(
            decide(Some(stripped_slot), Some(resident(gpu)), 2829, 0x4 | ALLOW_COMPACTION, sizes, 30),
            Decision::PerformUpdate { next_updates: 2 }
        );
        assert_eq!(
            decide(Some(slot), Some(resident(gpu + 0x1000)), 2829, 0x4, sizes, 30),
            Decision::FullAllowUpdate(FullReason::Incompatible)
        );
        assert_eq!(
            decide(Some(slot), Some(Resident { ready: false, ..resident(gpu) }), 2829, 0x4, sizes, 30),
            Decision::FullAllowUpdate(FullReason::Initial)
        );
        assert_eq!(
            decide(Some(slot), Some(Resident { updatable: false, ..resident(gpu) }), 2829, 0x4, sizes, 30),
            Decision::FullAllowUpdate(FullReason::Initial)
        );
        assert_eq!(
            decide(Some(slot), Some(Resident { top: false, ..resident(gpu) }), 2829, 0x4, sizes, 30),
            Decision::FullAllowUpdate(FullReason::Initial)
        );
    }

    #[test]
    fn insufficient_dest_or_scratch_size_fails_closed_to_normal_full_build() {
        let gpu = 0x4_0000_0000;
        let slot = Slot {
            num_descs: 2829,
            base_flags: 0x4 | ALLOW_UPDATE,
            gpu,
            updates_since_rebuild: 1,
            record_id: 30,
        };

        let short_dest = SizeBudget { dest_size: Some((256 << 10) - 1), ..generous_sizes() };
        assert_eq!(decide(None, None, 2829, 0x4, short_dest, 30), Decision::FallbackNormalFull);
        assert_eq!(
            decide(Some(slot), Some(resident(gpu)), 2829, 0x4, short_dest, 30),
            Decision::FallbackNormalFull
        );

        let short_update_scratch = SizeBudget {
            scratch_size: Some((64 << 10) - 1),
            build_scratch_bytes: 32 << 10,
            update_scratch_bytes: 64 << 10,
            ..generous_sizes()
        };
        assert_eq!(
            decide(Some(slot), Some(resident(gpu)), 2829, 0x4, short_update_scratch, 30),
            Decision::FallbackNormalFull
        );
        assert_eq!(
            decide(None, None, 2829, 0x4, short_update_scratch, 30),
            Decision::FallbackNormalFull
        );

        let update_only_scratch = SizeBudget {
            scratch_size: Some(64 << 10),
            build_scratch_bytes: 128 << 10,
            update_scratch_bytes: 64 << 10,
            ..generous_sizes()
        };
        assert_eq!(
            decide(Some(slot), Some(resident(gpu)), 2829, 0x4, update_only_scratch, 30),
            Decision::PerformUpdate { next_updates: 2 }
        );
        assert_eq!(
            decide(None, None, 2829, 0x4, update_only_scratch, 30),
            Decision::FallbackNormalFull
        );
        assert_eq!(
            decide(Some(slot), Some(resident(gpu)), 2830, 0x4, update_only_scratch, 30),
            Decision::FallbackNormalFull
        );
        assert_eq!(
            decide(
                Some(Slot { updates_since_rebuild: 29, ..slot }),
                Some(resident(gpu)),
                2829,
                0x4,
                update_only_scratch,
                30
            ),
            Decision::FallbackNormalFull
        );
    }

    #[test]
    fn slot_store_rollback_and_counters_track_transitions() {
        let dest_a = 0xDEAD_BEEF_0000_1000;
        let dest_b = 0xDEAD_BEEF_0000_2000;
        let rec1 = 900_001;
        let rec2 = 900_002;
        note(dest_a, Some(Slot { num_descs: 10, base_flags: 0x5, gpu: 0x1000, updates_since_rebuild: 0, record_id: rec1 }));
        note(dest_b, Some(Slot { num_descs: 10, base_flags: 0x5, gpu: 0x2000, updates_since_rebuild: 0, record_id: rec2 }));
        cancel_recording(rec1, dest_a);
        cancel_recording(rec1, dest_b);
        assert!(get(dest_a).is_none(), "discarded recording must drop its own slot");
        assert_eq!(get(dest_b).map(|s| s.record_id), Some(rec2), "newer owner must survive rollback");
        note(dest_b, None);

        let before = snapshot_counters();
        record_decision(Decision::FullAllowUpdate(FullReason::Initial));
        record_decision(Decision::PerformUpdate { next_updates: 1 });
        record_decision(Decision::FullAllowUpdate(FullReason::CountChanged));
        record_decision(Decision::FullAllowUpdate(FullReason::CadenceRefresh));
        record_decision(Decision::FallbackNormalFull);
        let after = snapshot_counters();
        assert_eq!(after.ptlas_updates - before.ptlas_updates, 1);
        assert_eq!(after.ptlas_full_rebuilds - before.ptlas_full_rebuilds, 3);
        assert_eq!(after.ptlas_count_change_rebuilds - before.ptlas_count_change_rebuilds, 1);
        assert_eq!(after.ptlas_cadence_refreshes - before.ptlas_cadence_refreshes, 1);
        assert_eq!(after.ptlas_size_fallbacks - before.ptlas_size_fallbacks, 1);
    }

    #[test]
    fn ptlas_pass_requires_both_compiled_pass_and_live_stand_in() {
        let pass = Some(&42);
        let address = Some(0xDEAD_0000);
        assert_eq!(select_pass(false, pass, address), None);
        assert_eq!(select_pass::<i32>(true, None, address), None);
        assert_eq!(select_pass(true, pass, None), None);
        assert_eq!(select_pass(true, pass, Some(0)), None);
        assert_eq!(select_pass(true, pass, address), Some((&42, 0xDEAD_0000)));
    }

    #[test]
    fn ptlas_stand_in_keeps_all_instances_non_null_across_flips() {
        let code = crate::host::compile(INSTANCES_PTLAS, windows::core::s!("main"), windows::core::s!("cs_5_1"))
            .expect("INSTANCES_PTLAS compute shader must compile cleanly");
        assert!(!code.is_empty());
        assert!(INERT_DEGENERATE_TRI.iter().all(|v| v.is_finite()));
        assert_eq!(INSTANCES_PTLAS.matches("d0 = uint4(0x3F800000u, 0u, 0u, 0u);").count(), 2);
        assert_eq!(INSTANCES_PTLAS.matches("d1 = uint4(0u, 0x3F800000u, 0u, 0u);").count(), 2);
        assert_eq!(INSTANCES_PTLAS.matches("d2 = uint4(0u, 0u, 0x3F800000u, 0u);").count(), 2);
        assert_eq!(INSTANCES_PTLAS.matches("d3.x = (d3.x & 0x00FFFFFFu) | 0xFF000000u;").count(), 2);
        assert_eq!(strip_update_compaction(true, true, false, ALLOW_UPDATE | ALLOW_COMPACTION), ALLOW_UPDATE);
        assert_eq!(strip_update_compaction(true, true, true, ALLOW_UPDATE | ALLOW_COMPACTION), ALLOW_UPDATE);
        assert_eq!(strip_update_compaction(false, true, false, ALLOW_UPDATE | ALLOW_COMPACTION), ALLOW_UPDATE | ALLOW_COMPACTION);
        assert_eq!(strip_update_compaction(false, true, true, ALLOW_UPDATE | ALLOW_COMPACTION), ALLOW_UPDATE);
        assert_eq!(strip_update_compaction(true, false, false, ALLOW_UPDATE | ALLOW_COMPACTION), ALLOW_UPDATE);
        assert_eq!(strip_update_compaction(true, false, true, ALLOW_UPDATE | ALLOW_COMPACTION), ALLOW_UPDATE);

        let inert_gpu: u64 = 0x0000_0001_2345_0000;
        let real_gpu: u64 = 0x0000_0002_ABCD_0000;
        let title_blas: u64 = 0x0000_0000_8888_0000;
        let active_d3 = [0xFF00_0007u32, 0xC000_0001u32, title_blas as u32, (title_blas >> 32) as u32];

        let (out_hit, copy_hit, missed_hit) =
            translate_instance_word3(active_d3, Some((real_gpu, 42)), inert_gpu);
        assert_eq!(out_hit[0], 0xFF00_0007);
        assert_eq!(out_hit[1], 0x0000_0001);
        assert_eq!(u64::from(out_hit[2]) | (u64::from(out_hit[3]) << 32), real_gpu);
        assert_eq!(copy_hit, 42);
        assert!(!missed_hit);

        let (out_miss, copy_miss, missed_miss) = translate_instance_word3(active_d3, None, inert_gpu);
        assert_eq!(out_miss[0] >> 24, 0xFF, "miss must keep InstanceMask active (0xFF)");
        assert_eq!(out_miss[0] & 0x00FF_FFFF, 7, "InstanceID preserved");
        assert_eq!(u64::from(out_miss[2]) | (u64::from(out_miss[3]) << 32), inert_gpu);
        assert_eq!(copy_miss, u32::MAX);
        assert!(missed_miss);

        let masked_d3 = [0x0000_000B, 0xC000_0001u32, title_blas as u32, (title_blas >> 32) as u32];
        let (out_masked, copy_masked, missed_masked) =
            translate_instance_word3(masked_d3, Some((real_gpu, 77)), inert_gpu);
        assert_eq!(out_masked[0] >> 24, 0xFF, "title-masked instance must redirect to active inert stand-in");
        assert_eq!(out_masked[0] & 0x00FF_FFFF, 0xB, "InstanceID preserved");
        assert_eq!(u64::from(out_masked[2]) | (u64::from(out_masked[3]) << 32), inert_gpu);
        assert_eq!(copy_masked, u32::MAX);
        assert!(!missed_masked, "title-masked hit must not count as a miss");

        let null_d3 = [0xFF00_0009u32, 0, 0, 0];
        let (out_null, copy_null, missed_null) = translate_instance_word3(null_d3, None, inert_gpu);
        assert_eq!(out_null[0] >> 24, 0xFF, "null BLAS must keep InstanceMask active (0xFF)");
        assert_eq!(u64::from(out_null[2]) | (u64::from(out_null[3]) << 32), inert_gpu);
        assert_eq!(copy_null, u32::MAX);
        assert!(!missed_null);

        let sizes = generous_sizes();
        let tlas_gpu = 0x5_0000_0000;
        let mut slot = Slot {
            num_descs: 1,
            base_flags: 0x8 | ALLOW_UPDATE,
            gpu: tlas_gpu,
            updates_since_rebuild: 0,
            record_id: 1,
        };
        for expected in 1..=3 {
            assert_eq!(
                decide(Some(slot), Some(resident(tlas_gpu)), 1, 0x8, sizes, 30),
                Decision::PerformUpdate { next_updates: expected }
            );
            slot.updates_since_rebuild = expected;
        }
    }

    #[test]
    fn effective_dest_size_caps_at_mapped_sparse_span_and_fails_closed() {
        assert_eq!(effective_dest_size(Some(8 << 20), Some(3_584 << 10)), Some(3_584 << 10));
        assert_eq!(effective_dest_size(Some(2 << 20), Some(4 << 20)), Some(2 << 20));
        assert_eq!(effective_dest_size(Some(8 << 20), None), Some(8 << 20));
        assert_eq!(effective_dest_size(None, Some(3_584 << 10)), Some(3_584 << 10));
        assert_eq!(effective_dest_size(None, None), None);

        let budget = SizeBudget {
            dest_size: effective_dest_size(Some(8 << 20), Some(3_584 << 10)),
            scratch_size: Some(16 << 20),
            result_bytes: 4_710 << 10,
            build_scratch_bytes: 1 << 20,
            update_scratch_bytes: 512 << 10,
        };
        assert_eq!(decide(None, None, 1000, 0x4, budget, 30), Decision::FallbackNormalFull);
    }

    #[test]
    fn select_top_placement_need_prefers_allow_update_only_when_it_fits() {
        assert_eq!(select_top_placement_need(3 << 20, Some(5 << 20), 8 << 20), Some(5 << 20));
        assert_eq!(select_top_placement_need(3 << 20, Some(5 << 20), 4 << 20), Some(3 << 20));
        assert_eq!(select_top_placement_need(3 << 20, Some(2 << 20), 4 << 20), Some(3 << 20));
        assert_eq!(select_top_placement_need(3 << 20, None, 4 << 20), Some(3 << 20));
        assert_eq!(select_top_placement_need(3 << 20, Some(5 << 20), 2 << 20), None);
    }
}
