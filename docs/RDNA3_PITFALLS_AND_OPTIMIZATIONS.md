# RDNA3 (RX 7900 XT) 踩坑记录与优化工程档案

> 适用环境：Windows 11 26200，RX 7900 XT（20 GB 物理显存，RDNA3，PCI 1002:744C，驱动 32.0.32031.5009），`vodka.exe`（基于 v1.33），OptiScaler `v10.0.0-dev` + `dlssg-to-xefg build-29`（XeFG 1.3.1，AMD intrinsics WMMA，4 倍插帧）+ Cyboman FSR 4.1.1 调优版超分。

## 一、硬件与显存边界事实

- **物理显存 ≠ WDDM 可用显存**：20 GB 物理显存在本机 WDDM DXGI 预算为 **16.5–16.7 GB**，Streamline（`sl.common`）报告的预算为 **17.00 GB（有效警戒线约 16.0 GB）**。
- **XeFG 4x 菜单返回突发显存**：Streamline 在菜单/切场景恢复时会瞬间分配 `global + 210 MB` 以及 Volatile Depth/MV 克隆，瞬时增量约 **0.75–0.9 GB**。
- **9.9 FPS WDDM 换页悬崖**：当层内 `card_mb` 超过 **14.8 GB** 且叠加 XeFG 菜单返回突发时，D3D12 堆跨过 WDDM 预算导致纹理换页到系统内存，画面锁死在 9.9 FPS。因此 **`LARP_CARD_BUDGET_MB` 固定 `15200`（目标 `target_mb=14725`），稳态 `card_mb` 保持在 `11.8–14.3 GB`**。
- 代码里严禁对 placed resource（`CreatePlacedResource` / D3D12MA 切片纹理）调用 `SetResidencyPriority`，否则跨阈值触发 `DXGI_ERROR_INVALID_CALL (0x887A0001)`。

## 二、已踩过的坑与根治方案（逐项溯源）

### 1. 无 TDR 跨队列死锁 / 锁死（12+ 次复现，`0xC0000005` 于 `larp-image+0x23cf683`）
- **表象**：画面突然锁死，30 秒无响应；启动器报 `30-Second Hang Watchdog (0xC0000005)`；系统事件日志无 Display/AMD 驱动 TDR。
- **铁证签名**（`stalls.log` / `launcher.log`）：
  - `larp-relay` 卡在 `CardWait`（等待图形队列 fence `target` 比 `done` 多 1）；
  - 层内 `cmp=0/0`、`copy=100%`、`tiles=100%` 全部完成；
  - 提交线程卡在 `LineWait at 0x8`（`WHY_MOST = 8`：飞行列表达到 `LATE_MOST` 上限）；
  - `sl.dlss_g.dll` 提前 20–30 秒报 `waitCPUFence Wait on gpu fence timed out after 500ms` 并打印 `CPU pacer is skipping the frame`。
- **根因**：Streamline `sl.dlss_g.dll` 共用 `queues[GRAPHICS]` 挂外部 GPU 围栏；在菜单切回 3D 的高负载跳变或 UI 插值图层切换时，CPU pacer 超时停摆，留下永不完成的 GPU-side `Wait` 围栏（GPU 空闲等待态不触发 TDR），进而卡死 `larp-relay` 并填满飞行列表上限。看门狗 `LARP_CARD_WAIT_BOUND_S`（默认 30s）最后主动写空指针崩溃退出。
- **已落地修复**：
  - `LARP_ONE_QUEUE=1`、`LARP_ASYNC_RESIDENT=0`、`LARP_COPY_QUEUE_TILES=0` 关掉层内多余跨队列死锁通道；
  - `OptiScaler.ini` 设 `UiInterpolation = false`；
  - 提交 `decac36` 新增 `should_drain_present`：检测到绘制量从 `<2500` 跳涨到 `>=4500`（退出菜单进 3D）时，即使处于冷却期，也在 `Present` 前做一次最长 20 ms 的有界队列排空，同时保留 `LARP_PRESENT_ADAPT`（8 帧内 ≥3 次 `present > 24ms` 触发，带 16 帧冷却）。

### 2. 持久化 TLAS（`LARP_PTLAS=1`）导致 GPU 掉卡
- PR #49 的 `PERFORM_UPDATE` 持久化 TLAS 在 Windows AMD 驱动上导致 `0x887A0006`（提交 15046 等 21 秒后设备移除）。**永久保持 `LARP_PTLAS=0`**。

### 3. 显存囤积悬崖（`c301d53` 修复）
- 旧版 `heaps.rs` 只在部分 kind 记录 `empty_since`，且 `tight_budget()`（>=10 GiB 卡）跳过 `trim_idle_card_spare`，导致囤积 **2.05 GB** 空闲堆，叠加菜单返回 XeFG 分配直接撞穿 WDDM 预算（9.9 FPS）。
- 修复：`Card` / `CardTilesFixed` / `CardRt` 统一 `empty_since` 与紧急裁剪；`COMPACT_MOST_TEXTURES=12`、`COMPACT_MOST_BYTES=16 MiB`；`LARP_LARGE_TILE_HEAPS=0`；支持 `LARP_CARD_BUDGET_MB` 环境变量。

### 4. `dlssg-to-xefg` 版本踩坑（`build-30` 实测掉 1% Low，已回滚）
- **`build-29`（`deab695`，16,573,952 B）**：当前最稳版本。在 RX 7900 XT 上实测初始化：
  - `Wave matrices: AMD intrinsics true`（RDNA3 16 KB/lane）；
  - 31 个网络核创建耗时 **`6 ms`**，sharp blend 3 个核创建 **`1–5 ms`**；
  - 夜间 20 分钟实玩 1% Low 稳定，99 百分位帧时间 `33.2–38.5 ms`（10,000 draws 场景）。
- **`build-30`（`8a280d9`，15,121,920 B）实测翻车**：4K 4x 下 kernel 创建涨到 **`576 ms`**，XeFG context 短时间内反复重建 5 次；10,000 draws 下 99 百分位掉到 `40.5–52.0 ms`（原生 1% Low 掉到 20 fps 左右）。用户实玩反馈 1% Low 变低后已立即回滚 `build-29`。
- **`build-31`（`39dcd73`）为何也不盲更**：虽然加入了新的 passes（RDNA2/RDNA3/RDNA4 减等待 pass），但其仍包含 `build-30` 引入的低分辨率运动向量/深度四分格 lowered MV/depth 改动（上游自测数据写明该改动本身在 4x 下增加 **3–6% GPU 时间**）。**为不再踩一次“优化反掉 1% Low”的坑，保持 `build-29` 不动，除非未来有去除 lowered MV/depth 膨胀或实测优于 `build-29` 的分支版本。**

### 5. 其他已验证翻车开关
- `LARP_HEAP_DIRECT=1`：RDNA3 GPU 耗时增加 6–10 ms，禁用。
- `LARP_TEXHEAP_FAST_PLACE=1`：绕过 `cardmem` 余量检查，越界吃满显存引发 GPU 挂死，禁用。
- `LARP_LARGE_TILE_HEAPS=1`：预扩张空闲大瓦片堆囤积显存，禁用。
- `Fsr4GpuSupport` 设为具体数字（如 `3`）：OptiScaler 会换用自定义 `IAmdExtD3DDevice8` 包装，导致 XeFG 掉到非 WMMA 慢速路径（掉 40–50% 帧率）。**必须保持 `auto`**。
- 关闭外挂 XeFG / 改原生插帧：用户明确要求使用 OptiScaler + XeFG，禁止以“修复卡顿”为由关掉帧生成。

## 三、已验证保留的有效优化基线

### 1. 编译与快路径配置（`launcher-config.json`）
- `LARP_AMD_FAST_FP = "1"`：`strict_fp=false`, `shader_opt=16383`，原生平均帧从 `23.66` 提升至 `28.2+`（+20%），`card_mb` 降低约 0.8 GB。**动 `crates/larp-shader/` 会导致 83,565 个已编译 PSO 全部作废重编，严禁改动！**
- 显存换速度：`keptMipsMb = 1024` / `LARP_KEPT_MIPS_MB = "1024"`、`LARP_RT_FAST_TRACE = "all"`、`LARP_RT_LARGE_BLOCKS = "1"`、`LARP_RT_CARD_HEAP_MB = "16"`、`LARP_RT_COMPACT_MOST = "12"`。
- 稳定性与 DirectStorage：`LARP_DSTORAGE_YIELD_MS = "4"`（PR #48 事件驱动 Condvar yield）、`LARP_ONE_QUEUE = "1"`、`LARP_THIN_THREADS = "6"`、`LARP_OBJECT_DIRECT = "1"`。

### 2. 代码层优化提交（Git 历史）
- `c301d53`：空闲显存堆统一裁剪 + mip 压缩批量上限 + `LARP_CARD_BUDGET_MB`。
- `1bfe3cc`：PR #48 DirectStorage 事件驱动让出。
- `b2b92a3`：descriptor `changed: Mutex<FastSet<u32>>` 跳过 `buffers` 全局锁、barriers/host `FastMap/FastSet`、PR #49 纯 `larp-gpu` RT 安全优化（`prebuild_memo` 等，不含 `PTLAS`）。
- `decac36`：菜单切 3D 绘制量突增时的有界 Present 队列预排空。
- `9e346ed`：移植 PR #58（`larp-core` 异步 `larp-log` 后台 stderr 写入器，消除磁盘卡顿直接卡死 Present 线程）+ PR #26（显存压力恢复防抖 `pool_pressed`、弹性预算在非零压力下暂停 calm 收缩、`grow_room()` 精确扩堆余量、`XLARGE_MOST` 32 MiB）。

## 四、新 PR 采纳评审标准

1. 涉及 `crates/larp-shader/` 默认不采纳（除非用户明确同意全量重编数万个 PSO）。
2. 标注 `RDNA 4+` 的功能（如 PR #50 Ray Regeneration `SIGNAL_INDIRECT_SPECULAR`）在 RDNA3 上直接跳过。
3. 新增运行时环境变量必须同步加入 `crates/larp-gpu/src/pipeline/manifest.rs` 的 `RUNTIME_ONLY` 数组及对应单测列表。
4. 每次修改 `vodka.exe` 或帧生成 DLL 后，**必须先在隐藏桌面（`WinSta0\LarpHiddenBench`）跑 75 秒 `Bench3D` 对比基线**（`avg_base_fps`、`1%Low_base`、`avg_p99_ms`、`card_mb`、`Hitches`、`level=0`、`refused=0`），确认无退化后再部署给用户实玩；任何用户实玩反馈退化的外部组件立即回滚备份。

## 五、2026-12-28 实测补充（PR #62 与 `LARP_THIN_THREADS`）

- **采纳 PR #62（`LARP_MIPS_DEMAND_ZERO=1`，提交 `943b6c9`）**：
  - 对 `>=256 KiB` 的流式 mip 读缓冲区池未命中分配改用 `VirtualAlloc(MEM_RESERVE | MEM_COMMIT)`，Windows 按需调零页（demand-zero），省掉 `alloc_zeroed` 在渲染/流式线程上的大块 memset 物理页清零。
  - 上游 4 组实测平均 1% Low 从 `16.04 fps` 提升到 `20.24 fps`（+26%），渲染线程分配累计耗时从 `~670 ms` 降到 `~42 ms`（-94%）。
- **A/B 对比 `LARP_THIN_THREADS`（隐藏桌面 75 秒）**：
  - `thin=6`（`r47_pr62_demand_zero`）：原生平均 `40.41 fps`、原生 **1% Low `27.06 fps`**、P99 `37.0 ms`、最差 P99 `44.9 ms`、Hitches `2`、`card_mb` `11.7 GB`、0 报错。
  - `thin=8`（`r48_pr62_thin8`）：原生平均 `39.43 fps`、1% Low `26.77 fps`、P99 `37.4 ms`、最差 P99 `58.5 ms`（尖峰明显更差）、`card_mb` `11.9 GB`。
  - **结论**：本机 16 逻辑核（含核显/后台占用）在 `thin=6, subrenderWorkers=6` 最优，`thin=8` 反而增加线程争用与尖峰延迟，已回退为 `6`。

## 六、2026-12-28 长时间实玩 1% Low 掉帧查证与修正（`keptMipsMb=1024` 累积膨胀）

- **现象**：`05:03` 实玩 12 分钟会话原生平均帧 `27.0 fps`，但原生 1% Low 只有 **`19.6 fps`**（`AvgP99=51.0 ms`，最差 5 秒窗口 `p99=132.2 ms`，共 `64` 次卡顿、`18` 次 `>100ms` 尖峰），`maxCard` 飙升至 **`14,555+ MB`**（超过 `target_mb=14,725`），`moved` 纹理压缩迁移暴增至 **`1,515`**，`kept_mb` 从 `1,023` 被挤掉到 **`12 MB`** 并触发 `level=1` 流式压力。
- **对照 6 局实玩记录**（`LARP_KEPT_MIPS_MB` 对比 `LARP_MIPS_DEMAND_ZERO`）：
  - `demand-zero=1` 本身有效：在 `maxCard=14,147 MB` 的 `04:57` 会话中，1% Low 提升到 `19.8 fps` 且 `>100ms` 尖峰减半（`12 -> 5`）。
  - 元凶是之前“显存换速度”把 `keptMipsMb` 设为 `1024` 并叠加 `LARP_RT_LARGE_BLOCKS=1`（256 KiB 大块页映射降低碎片整理灵活性）和 `LARP_RT_CARD_HEAP_MB=16`：75 秒测试只跑到 `12.8 GB` 掩盖了累积效应，长时间实玩后 `Textures` 池涨到 `4.17 GB` 直接顶满目标线。
- **修正方案**（保留 `demand-zero=1` 与 `LARP_RT_FAST_TRACE=all`）：
  - `keptMipsMb` / `LARP_KEPT_MIPS_MB`：`1024` -> `512`（折中保留 2 倍原始纹理缓存，同时留出约 600 MB 峰值显存余量，避免 384 过度收缩或 1024 累积顶线）；
  - `LARP_RT_LARGE_BLOCKS`：`"1"` -> `"0"`（恢复 64 KiB 细粒度映射，减少碎片与压缩迁移搬不动的问题）；
  - `LARP_RT_CARD_HEAP_MB`：`"16"` -> `"8"`。
