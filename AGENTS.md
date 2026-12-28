# VODKA-RDNA (v1.33 base, `F:\vodka-rdna-v133`) 鈥?Mandatory Rules & Pitfalls

This repo builds `vodka.exe` (`cargo build --release -p larp --bin vodka`, package `larp`, binary `vodka`) for **RX 7900 XT (RDNA3, 20 GB)** on **Windows 11** using **OptiScaler + `dlssg-to-xefg` (4x XeFG, AMD intrinsics WMMA)**.

## Hard Red Lines (NEVER Violate)

1. **NEVER touch `crates/larp-shader/`** without explicit user approval.
   - Protects the **83,565+ compiled `fast_fp` PSO cache entries** in `D:\GTA6-PC\vodka-rdna\cache\pipelines\blobs\warm-manifest-v1.bin` (`LARP_AMD_FAST_FP=1`, `strict_fp=false`, `shader_opt=16383`).
2. **NEVER call DeepSeek / `deepseek-co-op_dsh` MCP** for edits or builds 鈥?do all work directly.
3. **NEVER run `vodka.exe` on the user's visible desktop** for automated tests.
   - Always use the Win32 hidden desktop script: `scratch\vodka_bench_hidden.ps1 -Mode Bench3D -BenchSec 75 -Tag <tag> -MoveCamera` (`WinSta0\LarpHiddenBench`).
4. **Every new `LARP_*` runtime env knob MUST be added to `crates/larp-gpu/src/pipeline/manifest.rs` `RUNTIME_ONLY`** (and its unit test list), otherwise changing the knob invalidates/rebuilds PSOs or mismatches warm-manifest.
5. **Keep `dlssg-to-xefg` on `build-29`** (`16,573,952 B` at `D:\GTA6-PC\vodka-rdna\OptiScaler\custom\dlssg-to-xefg\dlssg\dlssg_to_xefg_intel_is_better.dll`). Do NOT upgrade to `build-30` or `build-31` (measured 4K 4x 1% Low regression on RX 7900 XT).

## OptiScaler / XeFG WMMA Fast-Path Invariants (`OptiScaler.ini`)

- `Dx12Upscaler = ffx`, `Fsr4GpuSupport = auto` (**never** set a forced number 鈥?it swaps in `Custom IAmdExtD3DDevice8` and breaks XeFG WMMA).
- `WaveMatrices = 2`, `Tweaks = true`, `InterpolationCount = 3`, `FGInput = upscaler`, `FGOutput = dlssg`, `FGNvngxReplacement = dlssg-to-xefg`.
- `UiInterpolation = false` (prevents menu-transition HUD layer churn deadlocks; still interpolates 4x frames).
- `[Spoofing] Dxgi = false`.

## Forbidden Env / Config Switches (Each Caused a Verified Bug)

| Switch | Pitfall / Symptom on RX 7900 XT |
| :--- | :--- |
| `LARP_PTLAS=1` | Persistent TLAS `PERFORM_UPDATE` triggers `0x887A0006` GPU hang/device removal on Windows AMD. Keep `0`. |
| `LARP_HEAP_DIRECT=1` | Regressed GPU time by +6鈥?0 ms on RDNA3. Keep off. |
| `LARP_TEXHEAP_FAST_PLACE=1` | Bypasses `cardmem` budget checks -> over-commit GPU hang. Keep default `0`. |
| `LARP_LARGE_TILE_HEAPS=1` | Hoards >2 GB `Priority::Critical` idle tile heaps -> 9.9 FPS WDDM paging cliff on menu return. Keep `0`. |
| `keptMipsMb=1024` + `LARP_RT_LARGE_BLOCKS=1` + `LARP_RT_CARD_HEAP_MB=16` | Looks fine in 75s benchmarks (~12.8 GB), but after 8鈥?2 min of live play (`Textures ~4.17 GB`) pushes `card_mb` past `target_mb=14725` (`14.4鈥?4.6+ GB`) and triggers texture compaction storms (`moved=1515`, `level=1`, `p99=132 ms`). Keep `keptMipsMb=512`, `LARP_RT_LARGE_BLOCKS=0`, `LARP_RT_CARD_HEAP_MB=8` so steady `card_mb` keeps ~600 MB headroom below `target_mb`. |
| `LARP_CARD_BUDGET_MB > 15200` | WDDM DXGI budget is ~16.5 GB (Streamline 16.0 GB) and XeFG 4x bursts ~0.75鈥?.9 GB on menu return. Keep `15200` and steady `card_mb <= 14.5 GB`. |
| `LARP_ONE_QUEUE=0`, `LARP_ASYNC_RESIDENT=1`, `LARP_COPY_QUEUE_TILES=1` | Re-opens internal cross-queue `VidSch` fence deadlock channels (30s+ `CardWait` without TDR). Keep `1`, `0`, `0`. |
| `LARP_RT_FAST_TRACE=0` | Disables TLAS fast-trace. Keep TLAS fast (`TlasOnly` default or `all`; `all` was verified safe on RDNA3 with 0 BLAS copy refusals). |

## Known Deadlock / Lockup Signature (Historical 12+ Occurrences)

- `queues[GRAPHICS]` freezes (`done = target - 1`), internal `cmp/copy/tiles` 100% done, `larp-relay` in `CardWait`, submitting thread in `LineWait` (`WHY_MOST=8`), **zero TDR for 30s**, Streamline logs `waitCPUFence Wait on gpu fence timed out after 500ms` and `CPU pacer is skipping the frame`.
- Fixed via `decac36` (`should_drain_present` 20 ms bounded pre-Present drain on menu-to-3D draw spikes + `LARP_PRESENT_ADAPT`) + `UiInterpolation=false`. **Never remove `should_drain_present` or `LARP_PRESENT_ADAPT`.**
- Never call `ID3D12Device1::SetResidencyPriority` on placed resources (`0x887A0001`).

## Build & Test Commands (Windows PowerShell)

```powershell
$env:Path = "$env:USERPROFILE\.cargo\bin;$env:Path"
cd F:\vodka-rdna-v133
cargo test -p larp-gpu --lib
cargo build --release -p larp --bin vodka
Copy-Item target\release\vodka.exe D:\GTA6-PC\vodka-rdna\vodka.exe -Force
& D:\GTA6-PC\vodka-rdna\check_wmma_health.ps1
```

Full history & benchmark records: `docs/RDNA3_PITFALLS_AND_OPTIMIZATIONS.md`.

## GPU/CPU Hot-Path Rewrite Invariants (2026-12-28 PM, commit `1e086be`)

1. **Precision legacy texture transitions (`barriers.rs::state_sync_access`)**:
   - `title_transition` uses exact stage/access masks (`RENDER_TARGET`, `PIXEL_SHADING`, `COPY`, `DEPTH_STENCIL`, etc.) instead of blanket `SYNC_ALL`/`ACCESS_COMMON`. Unknown/mixed states (`0x1`, buffer-only, multi-write mixes) MUST fall back to `(SYNC_ALL, ACCESS_COMMON)`; `COMMON` (`0`) always uses `(SYNC_ALL, ACCESS_COMMON)` so implicit common promotion never races.
   - Consecutive `FULL` barriers (`sync_wait` and `title_groups` `[FULL]`) are deduplicated via `HostList::full_synced`, which is cleared by `note_gpu_commands` and any non-`FULL` barrier. Do NOT clear `full_synced` on `sync_wait`/`[FULL]` itself.
2. **Per-resource UAV barriers (`host.rs::uav_barrier`)**:
   - Replaced global `pResource=None` UAV drains in `record_prelude` (`PreludeWork::Fills`), `readback_up_send`, and `card_constants_at` with deduplicated per-resource UAV barriers on the exact destination/source `ID3D12Resource`. `uav_barrier` uses `transmute_copy` borrowed pointers (same lifetime pattern as `transition()`); never pass an owning COM clone without `ManuallyDrop`.
3. **`ClampIndirectCache` (`draw.rs`)**:
   - Caches `bound_mesh` / `bound_guarded` clamp output per `(list_id, indirect_epoch, kind, stride, max, arguments, count)`. Always cleared alongside `rect_indirect_cache` on `State::clear` / `mark_replay_needed` / epoch bumps 鈥?never reuse across `indirect_epoch` changes (count buffers may have been written by intervening GPU commands).
4. **Thin worker & Present pacing**:
   - `list/thin.rs` spins 48 iterations on `target.done()` before `Condvar::wait_timeout` to avoid kernel sleeps on micro-chunks; `LARP_THIN_THREADS=6` and `LARP_PRESENT_MAX_INFLIGHT=2` remain the measured sweet spot (`inflight=3` tested slightly lower avg fps: `36.66` vs `37.26`).
5. **RT CPU/VRAM switches verified on (`launcher-config.json`)**:
   - `LARP_OPT_RT_KEPT_PLACE="1"`, `LARP_RT_REHYDRATE_FAST_BUILD="1"` (`PREFER_FAST_BUILD` for rehydrated BLASes), and `LARP_RT_SCOPED_BARRIERS="1"` (Round 2: scopes post-build BLAS/TLAS UAV barriers to exact destination/pool/counts resources; verified 644/644 tests and zero errors). Keep `LARP_OPT_RT_NO_POSITIONS="0"` (`shader-replace/` holds 161 files) and `LARP_PTLAS="0"`.

## Round 2 Barrier & Zero-Alloc Optimizations (2026-12-28 PM)

1. `barriers::around()` uses `layout_sync_access(layout)` so `bracket()` transitions from known layouts (`RENDER_TARGET`, `UNORDERED_ACCESS`, `DEPTH_STENCIL_*`, `COPY_*`, `GENERIC_READ`) drain only the owning stage rather than `SYNC_ALL`/`ACCESS_COMMON`. `LAYOUT_COMMON` and unknown layouts keep `(SYNC_ALL, ACCESS_COMMON)`.
2. `rt::give_sizes` and `host::card_before` compare pass use per-resource `scoped_uav_barriers` / `uav_barrier` instead of `pResource=None` global UAV drains. All hot `PreludeWork::Fills`, `readback_up_send`, and `dedup_globals_with` buffers use reusable `thread_local!` scratch Vecs/Sets — always `.clear()` them after use so no borrowed COM pointers linger.
3. Benchmark note: automated `Bench3D` camera drifts between a `~4,500` draw area and a `~6,200–6,550` draw heavy street; compare FPS only alongside per-window `draws/frame`.

## Module Architecture Rewrites (2026-12-28 Night: RT O(1) Hash + Vectorized Position Copy + Unified `PreludeSends`)

1. **RT `INSTANCES` O(1) GPU hash table (`rt.rs::build_live_hash_table` / `rt_hash_slot`, `rt/ptlas.rs`)**:
   - `Live` now builds a power-of-2 open-addressed hash table (load factor <= 0.5, key `0` marks empty) instead of a sorted `(title, host)` array; `constants[1]` passes `inst.live.slots` (slot count), while `Live::entries` remains the logical BLAS count for stats/diagnostics.
   - `INSTANCES` and `INSTANCES_PTLAS` must use the exact same `rt_hash` mix (`k.x ^ (k.y * 0x9E3779B9u)` -> xor-shift 16 -> `* 0x85EBCA6B` -> xor-shift 13) and linear probing with termination on `(entry.x == 0 && entry.y == 0)`. Never pass `entries` (logical count) into the shader as the slot mask.
   - `#[cfg(feature = "diagnostics")]` `count_instances` probes via `rt_hash_slot` and skips when `live.gpu.is_some()` (CPU `table` vectors are dropped once GPU slabs upload).
2. **Vectorized RT `TRIANGLES` position copy (`rt.rs::TRIANGLES`)**:
   - Replaced per-scalar `index_of`/`byte_at`/`half_at` loads with `tri_indices` (`ib.Load3` for R32, `ib.Load2` for R16) and `load_u16x3`/`load_u16x2`/`load_u8x3`/`load_u8x2` vector reads in `switch (format)`. Keep `tf.Load4` hoisted outside the loop (verified by `triangles_shader_tests`).
3. **Unified single-list `PreludeSends` (`host.rs::PreludeSends`)**:
   - Coalesced `readback_up_send` and `texture_drain` now record into a single shared open helper list (`batch.open_list` / `batch.close_open`), avoiding per-segment `Close()`/command-list proliferation. Segments that submit standalone lists (`heap_scatter`, `mips` `prefixes`, `object_send`) call `batch.push(...)` (or explicit `batch.close_open()`) so strict chronological order is preserved.
   - `batch.close_open()` closes, runs `layer_prepend`, calls `keep_small`, and appends to `batch.lists`. Always call `close_open()` before `prepend_into` or `flush_prelude_sends`.




