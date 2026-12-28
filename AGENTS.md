# VODKA-RDNA (v1.33 base, `F:\vodka-rdna-v133`) — Mandatory Rules & Pitfalls

This repo builds `vodka.exe` (`cargo build --release -p larp --bin vodka`, package `larp`, binary `vodka`) for **RX 7900 XT (RDNA3, 20 GB)** on **Windows 11** using **OptiScaler + `dlssg-to-xefg` (4x XeFG, AMD intrinsics WMMA)**.

## Hard Red Lines (NEVER Violate)

1. **NEVER touch `crates/larp-shader/`** without explicit user approval.
   - Protects the **83,565+ compiled `fast_fp` PSO cache entries** in `D:\GTA6-PC\vodka-rdna\cache\pipelines\blobs\warm-manifest-v1.bin` (`LARP_AMD_FAST_FP=1`, `strict_fp=false`, `shader_opt=16383`).
2. **NEVER call DeepSeek / `deepseek-co-op_dsh` MCP** for edits or builds — do all work directly.
3. **NEVER run `vodka.exe` on the user's visible desktop** for automated tests.
   - Always use the Win32 hidden desktop script: `scratch\vodka_bench_hidden.ps1 -Mode Bench3D -BenchSec 75 -Tag <tag> -MoveCamera` (`WinSta0\LarpHiddenBench`).
4. **Every new `LARP_*` runtime env knob MUST be added to `crates/larp-gpu/src/pipeline/manifest.rs` `RUNTIME_ONLY`** (and its unit test list), otherwise changing the knob invalidates/rebuilds PSOs or mismatches warm-manifest.
5. **Keep `dlssg-to-xefg` on `build-29`** (`16,573,952 B` at `D:\GTA6-PC\vodka-rdna\OptiScaler\custom\dlssg-to-xefg\dlssg\dlssg_to_xefg_intel_is_better.dll`). Do NOT upgrade to `build-30` or `build-31` (measured 4K 4x 1% Low regression on RX 7900 XT).

## OptiScaler / XeFG WMMA Fast-Path Invariants (`OptiScaler.ini`)

- `Dx12Upscaler = ffx`, `Fsr4GpuSupport = auto` (**never** set a forced number — it swaps in `Custom IAmdExtD3DDevice8` and breaks XeFG WMMA).
- `WaveMatrices = 2`, `Tweaks = true`, `InterpolationCount = 3`, `FGInput = upscaler`, `FGOutput = dlssg`, `FGNvngxReplacement = dlssg-to-xefg`.
- `UiInterpolation = false` (prevents menu-transition HUD layer churn deadlocks; still interpolates 4x frames).
- `[Spoofing] Dxgi = false`.

## Forbidden Env / Config Switches (Each Caused a Verified Bug)

| Switch | Pitfall / Symptom on RX 7900 XT |
| :--- | :--- |
| `LARP_PTLAS=1` | Persistent TLAS `PERFORM_UPDATE` triggers `0x887A0006` GPU hang/device removal on Windows AMD. Keep `0`. |
| `LARP_HEAP_DIRECT=1` | Regressed GPU time by +6–10 ms on RDNA3. Keep off. |
| `LARP_TEXHEAP_FAST_PLACE=1` | Bypasses `cardmem` budget checks -> over-commit GPU hang. Keep default `0`. |
| `LARP_LARGE_TILE_HEAPS=1` | Hoards >2 GB `Priority::Critical` idle tile heaps -> 9.9 FPS WDDM paging cliff on menu return. Keep `0`. |
| `keptMipsMb=1024` + `LARP_RT_LARGE_BLOCKS=1` + `LARP_RT_CARD_HEAP_MB=16` | Looks fine in 75s benchmarks (~12.8 GB), but after 8–12 min of live play (`Textures ~4.17 GB`) pushes `card_mb` past `target_mb=14725` (`14.4–14.6+ GB`) and triggers texture compaction storms (`moved=1515`, `level=1`, `p99=132 ms`). Keep `keptMipsMb=512`, `LARP_RT_LARGE_BLOCKS=0`, `LARP_RT_CARD_HEAP_MB=8` so steady `card_mb` keeps ~600 MB headroom below `target_mb`. |
| `LARP_CARD_BUDGET_MB > 15200` | WDDM DXGI budget is ~16.5 GB (Streamline 16.0 GB) and XeFG 4x bursts ~0.75–0.9 GB on menu return. Keep `15200` and steady `card_mb <= 14.5 GB`. |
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
