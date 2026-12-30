# vodlka-7000series

**English** · [简体中文](README.zh-CN.md)

An AMD Radeon **RX 7000 series (RDNA 3, tuned and validated on RX 7900 XT)** fork of `vodka-rdna`.

Based on `VGLALALA/vodka-rdna` (v1.33), `skuza-oss/vodka` and `LarpCity/larp`, this fork focuses on eliminating GPU deadlocks, WDDM VRAM paging cliffs, and XeFG 4x frame-pacing snowball stalls on RDNA 3 cards.

> [!IMPORTANT]
> - **License**: Licensed under `GPL-3.0-or-later` (see [LICENSE](LICENSE)).
> - **No proprietary or game content**: This repository contains **no** game files, game code, game assets, saves, shader caches, or proprietary third-party runtime binaries (no OptiScaler, `dlssg-to-xefg`, Streamline, DLSS, or FidelityFX DLLs). You need your own copy of the game.
> - **Zero gameplay / character mods**: All third-party gameplay, appearance, and script plugins are **completely stripped and excluded**. This repository contains purely the low-level Xbox Series -> Windows D3D12 compatibility layer source code.

---

## Real Long-Session Gameplay Benchmarks

**Data provenance:** Every figure below is extracted from real, extended user gameplay sessions recorded in `logs/launcher.log` and `logs/launcher.log.1` (5-second FPS sampling windows and `times between presents` percentiles) — **not** from 30–75 second automated synthetic benchmarks.

### Hardware & Runtime Stack
- **GPU**: AMD Radeon RX 7900 XT (20 GB, RDNA 3), Adrenalin driver `32.0.32031.5009`
- **CPU / RAM**: AMD Ryzen 7 7800X3D / 48 GB DDR5
- **OS**: Windows 11 (build 26200)
- **Output & Frame Gen**: **`3840×2160` (4K)** output, hardware ray tracing enabled (`LARP_RT=hardware`, `rt_directional_shadows=low`, `rt_local_shadows=low`), upscaling via Cyboman FSR 4 tuned build through **OptiScaler**, and **4x Frame Generation (`4x`) via `FakeMichau/dlssg-to-xefg` `build-29`** (RDNA 3 hardware WMMA path, `WaveMatrices=2` / `AmdIntrinsics` enabled).
- **Metrics**:
  - **Base FPS** = native engine frames per second (before frame generation).
  - **Est. 4x Output FPS** = approximate display output rate with XeFG 4x active (~3.8–4.0× Base FPS).
  - **Native 1% Low (from P99)** = `1000 / mean_P99_ms` derived from 5-second `times between presents` windows.

| Preset / Scenario | Upscaler Mode (Internal -> Output) | Session Duration / Windows | Mean Draws | Native Avg FPS | Est. 4x Output | Median Frame Time | Mean P99 (Native 1% Low) | 95% Frame-Delta Jitter | Peak `card_mb` / Paging |
| --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | --- |
| **Console Default Custom** (Ultra-like + Special-4 water/volumetrics, RT on) | Quality (`2560×1440` -> `4K`) | **11.8 min** (142 windows) | 6,271 | **25.99 fps** (light `29.66` / heavy `22.89`) | ~`104 fps` | 37.4 ms | 51.8 ms (**19.31 fps**) | 8.4 ms | 14,422 MB (`moved=216`, `level=0`) |
| **Tuned High Preset** (`high` water/volumetrics, tighter LOD/cull, VRS off) | Balanced (`2224×1248` -> `4K`) | **26.3 min** (316 windows) | 6,798 | **29.00 fps** (light `33.90` / heavy `26.80`) | ~`116 fps` | 34.9 ms | 48.6 ms (**20.58 fps**) | 9.0 ms | 13,775 MB (`moved=0`, `level=0`) |
| **Tuned High + Full Deadlock & Barrier Optimizations** (DxcCache trim active) | Balanced (`2224×1248` -> `4K`) | **40.0 min continuous** (480 windows) | 6,190 | **27.96 fps** (light `31.19` / heavy `25.55`) | ~`112 fps` | 36.1 ms | **46.2 ms (21.65 fps)** | **5.9 ms** | 13,828 MB (`moved=0`, `level=0`) |
| **Tuned High · Heavy Downtown / Police Chase Load** (up to 10,890 draws/frame) | Balanced (`2224×1248` -> `4K`) | 3.4 min sustained peak (41 windows) | 8,788 | **24.58 fps** (heavy `23.79`) | ~`98 fps` | 41.3 ms | 53.2 ms (**18.80 fps**) | **5.8 ms** | 13,016 MB (`moved=0`, `level=0`) |

**VRAM safety notes:** Although RX 7900 XT has 20 GB of physical VRAM, Windows WDDM reports a ~16.5 GB DXGI budget. Crossing `card_mb` ~14.8 GB followed by XeFG's menu-return VRAM spike (~0.75–0.9 GB) triggers WDDM paging and drops framerate to ~9.9 fps. Keeping `LARP_CARD_BUDGET_MB=15200` (target ~14,725 MB) and `keptMipsMb=512` holds steady-state `card_mb` around **12.0–13.8 GB** with zero paging (`level=0`, `moved=0` on the longest runs).

**Initial world-entry warm-up (temporary low 1% Low):** Right after loading a save, entering the 3D world for the first time, or resuming from a menu, expect **the first ~10–30 seconds** to show lower and noisier **1% Low** framerates. During this warm-up window the engine streams in street geometry and high-resolution textures, submits newly recorded command lists for the first time, and the external frame generator (OptiScaler / XeFG 4x) re-establishes its pacing state. **Give it a short settling period (~30 seconds)** and 1% Low / frame-to-frame consistency will return to the steady-state levels shown above. Always judge 1% Low regressions from post-warm-up long sessions rather than the first few seconds after entering the world.

**Sanitized gameplay logs:** Curated raw telemetry lines (5-second FPS/draws/prep, frame-time `times between presents` percentiles, and `card memory summary` lines with `card_mb`, pool breakdowns, `moved`, and `level`) from the real long sessions behind the table above are archived in [`docs/logs/rx7900xt_4k_gameplay_sanitized.txt`](docs/logs/rx7900xt_4k_gameplay_sanitized.txt). All local paths, usernames, and third-party mod log lines have been stripped.

---

## What Changed vs. Upstream `vodka-rdna v1.33`

### 1. Original Work in This Repository (Own Contributions)
- **RDNA 3 Fine-Grained D3D12 Barriers & Per-Resource UAV Sync** (`c55bb0b`, `e552d1a`, `b4d7669`)
  - Added `state_sync_access` and `layout_sync_access` so legacy `ResourceBarrier` transitions and layout brackets emit exact `(sync, access)` masks instead of hardcoded `SYNC_ALL / ACCESS_COMMON` pipeline drains.
  - Replaced global `pResource=None` UAV barriers in prelude fills, readback uploads, constant uploads, and RT size compaction with scoped per-resource UAV barriers; eliminated hot-path allocations via `thread_local!` buffers.
- **Ray-Tracing Instance Lookup & Vertex Processing Rewrite** (`93ff716`)
  - Replaced `O(log N)` binary searches over live BLAS addresses in the `INSTANCES` / `INSTANCES_PTLAS` compute passes with a power-of-two open-addressing `O(1)` GPU hash table (load factor <= 0.5).
  - Vectorized the `TRIANGLES` vertex/index copy compute shader and merged scattered `PreludeSends` into a single open command list.
- **RX 7000 + External XeFG 4x Anti-Deadlock & Anti-Snowball Architecture** (`f2dee0a`, `fb9f83c`, `decac36`, `0638007`, `0e57b34`, `2233f85`)
  - `LARP_PRESENT_MAX_INFLIGHT=2` and `PRESENT_SLOW_MASK` (8-frame bitmask detecting 3x/4x/6x slow-frame snowballs).
  - **Bounded pre-Present queue drain (`should_drain_present`)**: handles both menu-to-3D transitions and mid-scene street surges (`scene_surge_spike`: `cur_draws >= 6500 && cur_draws >= prev_draws + 3000`, e.g. `2,737 -> 9,066` draws) with a 35 ms bounded drain — preventing Streamline `sl.dlss_g.dll` CPU-pacer fence timeouts and 30-second `CardWait` freezes without TDR.
  - Lock-free cross-queue stall snapshots (`fence_wait` > 5s / > 30s), TLS `VirtualQuery` `MEM_FREE` fallback scan (`2233f85`), and burning foliage pixel-shader kill workaround (`29972be`) to prevent `0x887A0006` TDRs.
- **WDDM 16.5 GB VRAM Budget Hardening** (`c301d53`, `e4b80c5`, `eebd279`)
  - Unified idle-heap trimming across all `Card` / `CardTilesFixed` / `CardRt` heap kinds so unused heaps never hoard >2 GB of free VRAM; added `LARP_CARD_BUDGET_MB` support; tuned `keptMipsMb=512` + `LARP_RT_LARGE_BLOCKS=0` to prevent long-session compaction storms.
- **CPU & Lock Contention Optimizations** (`b4fef6f`, `b2b92a3`, `b4d7669`)
  - Zen 4 compiler tuning, sharded `objdirect` locks without `blake3` on the hot path, 48-cycle spin before `Condvar` sleep in `list/thin.rs`, descriptor `FastSet` lock skipping, and opt-in `LARP_CREATE_NOT_ZEROED` / `LARP_VRS` (both default off — VRS causes heavy XeFG 4x jitter on RDNA 3).
- **Comprehensive RDNA 3 Engineering Log**: [`docs/RDNA3_PITFALLS_AND_OPTIMIZATIONS.md`](docs/RDNA3_PITFALLS_AND_OPTIMIZATIONS.md) documents every verified pitfall and A/B measurement.

### 2. Community Credits & Ported Commits (Attribution)

| Source | PRs / Commits Used | Notes |
| --- | --- | --- |
| **Upstream Bases** | [`LarpCity/larp`](https://github.com/larpcity/larp), `skuza-oss/vodka` (VODKA), `VGLALALA/vodka-rdna` (v1.33) | Core Xbox Series -> D3D12 translation layer, HLE modules, and launcher (`GPL-3.0-or-later`). Note: `VGLALALA/vodka-rdna` was later DMCA'd (HTTP 451); full provenance is preserved in git history. |
| **Upstream & `vodka-rdna` PRs** | `#26`, `#27`, `#28`, `#36`, `#48`, `#49` (safe subset only, no PTLAS), `#58`, `#62`, `#213`, `#452`, `#453`, `#454`, `#456`, `#459`, `#460`, `#461` | VRAM pressure hysteresis & elastic budgets, 16 MiB 8x8 GPU detile & mip barriers, batched DirectStorage & event-driven Condvar yield (`LARP_DSTORAGE_YIELD_MS=4`), RDNA 3 CardRt & BLAS compaction, async stderr logger (`larp-log`), demand-zero mip read buffers (`LARP_MIPS_DEMAND_ZERO=1`), multi-worker early mips, paging/TLS deadlock guards, TLAS visibility barriers. |
| **Upstream Commits** | `#2864`, `#3577`, `#4088`, `#4173`, `#4176`, `e8b3277` | Per-list draw heap table caching, 4 KiB striped `objdirect` dirty tracking, 64-way striped parallel heap feed, lock-free untracked texevent teardown, two-phase view slot retirement. |
| **[`xSavunBeyHD/redline`](https://github.com/xSavunBeyHD/redline)** & **[`Kosko4578/yotikz`](https://github.com/Kosko4578)** | `redline a8668af`<br>`redline b7d7695` (`yotikz c665af67`)<br>`redline b87905a` + `7192ce1` (`yotikz 270da16c`)<br>`redline 4e62136` | 1. Cold AMD `DxcCache` / `DxCache` working-set trimming + PSO `hit_rate` summary; 2. Batched legacy texture barriers per `ResourceBarrier` call (adapted here to keep our narrow `state_sync_access` and zero-allocation TLS buffers); 3. `RwLock` shared-read fast path for `VIEWS`; 4. Windows `CREATE_WAITABLE_TIMER_HIGH_RESOLUTION` frame pacing. |
| **External Runtime Projects (Not Bundled)** | [`optiscaler/OptiScaler`](https://github.com/optiscaler/OptiScaler)<br>[`FakeMichau/dlssg-to-xefg`](https://github.com/FakeMichau/dlssg-to-xefg)<br>[`zgauthier2000/fsr4-shader-performance-overrides`](https://github.com/zgauthier2000/fsr4-shader-performance-overrides) | Recommended upscaler/frame-gen stack. **No binaries from these projects are hosted here** — download them from their official repositories under their respective licenses. On RX 7900 XT we recommend `dlssg-to-xefg` **`build-29`** with `Fsr4GpuSupport=auto` and `WaveMatrices=2`. |

---

## Verified Pitfalls (Do Not Enable!)

1. **Keep `LARP_VRS=0` and `vrs_enabled = off`** — VRS Tier 2 on RDNA 3 with XeFG 4x increased 95th-percentile frame-to-frame jitter by +66% (`6.7 -> 11.1 ms`) and caused 1% Low collapses to ~10 fps.
2. **Keep `Fsr4GpuSupport=auto` in `OptiScaler.ini`** — setting a numeric value replaces `IAmdExtD3DDevice8` with OptiScaler's wrapper and drops XeFG off the hardware WMMA fast path (-40–50% FPS).
3. **Keep `LARP_PTLAS=0`** — persistent TLAS updates cause `0x887A0006` device removal on Windows AMD drivers.
4. **Prefer `dlssg-to-xefg` `build-29` over `build-30` / `build-31`** — `build-30` introduced lowered MV/depth passes and slow context rebuilds (`576 ms` kernel creation) that degrade P99 frame times.
5. **Keep `LARP_HEAP_DIRECT=0`, `LARP_TEXHEAP_FAST_PLACE=0`, `LARP_LARGE_TILE_HEAPS=0`.**

---

## Recommended Configuration (`customEnv`)

```json
{
  "LARP_AMD_FAST_FP": "1",
  "LARP_RT": "hardware",
  "LARP_RT_FAST_TRACE": "all",
  "LARP_RT_COMPACT_MOST": "12",
  "LARP_RT_CARD_HEAP_MB": "8",
  "LARP_RT_LARGE_BLOCKS": "0",
  "LARP_RT_SCOPED_BARRIERS": "1",
  "LARP_OPT_RT_KEPT_PLACE": "1",
  "LARP_RT_REHYDRATE_FAST_BUILD": "1",
  "LARP_ONE_QUEUE": "1",
  "LARP_ASYNC_COMPUTE": "0",
  "LARP_ASYNC_RESIDENT": "0",
  "LARP_COPY_QUEUE_TILES": "0",
  "LARP_CARD_BUDGET_MB": "15200",
  "LARP_KEPT_MIPS_MB": "512",
  "LARP_MIPS_DEMAND_ZERO": "1",
  "LARP_DSTORAGE_YIELD_MS": "4",
  "LARP_OBJECT_DIRECT": "1",
  "LARP_THIN_THREADS": "6",
  "LARP_SUBRENDER_WORKERS": "6",
  "LARP_PRESENT_MAX_INFLIGHT": "2",
  "LARP_SLOT_PACE": "1",
  "LARP_VRS": "0",
  "LARP_CREATE_NOT_ZEROED": "0",
  "LARP_PTLAS": "0"
}
```

---

## Building from Source

Requirements: Windows 10/11 x64, Visual Studio 2022 (MSVC C++ workload), Rust stable (`rust-toolchain.toml`).

```powershell
git clone https://github.com/lyx178238820-source/vodlka-7000series.git
cd vodlka-7000series
cargo build --release -p larp
```
The binary is produced under `target\release\` (`vodka.exe` / `larp.exe` depending on Cargo target config). Place it beside your runtimes (D3D12 Agility SDK, FidelityFX, and your own shaders — fetchable via upstream `scripts/get-runtimes.ps1`). First-run shader/pipeline compilation takes ~10–25 minutes; subsequent launches reuse the local PSO cache.

---

## License

`GPL-3.0-or-later` — see [LICENSE](LICENSE). All credits to the original authors of `larp`, `vodka`, `vodka-rdna`, `redline`, `yotikz`, and the open-source community contributors listed above.
