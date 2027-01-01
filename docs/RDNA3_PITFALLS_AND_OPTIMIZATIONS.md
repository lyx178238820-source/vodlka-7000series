# RDNA3 (RX 7900 XT) 踩坑记录与优化工程档案

> 适用环境：Windows 11 26200，RX 7900 XT（20 GB 物理显存，RDNA3，PCI 1002:744C，驱动 32.0.32031.5009），`vodka.exe`（基于 v1.33），OptiScaler `v10.0.0-dev` + `dlssg-to-xefg build-29`（XeFG 1.3.1，AMD intrinsics WMMA，4 倍插帧）+ Cyboman FSR 4.1.1 调优版超分。

## 一、硬件与显存边界事实

- **物理显存 ≠ WDDM 可用显存**：20 GB 物理显存在本机 WDDM DXGI 预算为 **16.5–16.7 GB**，Streamline（`sl.common`）报告的预算为 **17.00 GB（有效警戒线约 16.0 GB）**。
- **XeFG 4x 菜单返回突发显存**：Streamline 在菜单/切场景恢复时会瞬间分配 `global + 210 MB` 以及 Volatile Depth/MV 克隆，瞬时增量约 **0.75–0.9 GB**。
- **9.9 FPS WDDM 换页悬崖**：当层内 `card_mb` 超过 **14.8 GB** 且叠加 XeFG 菜单返回突发时，D3D12 堆跨过 WDDM 预算导致纹理换页到系统内存，画面锁死在 9.9 FPS。因此 **`LARP_CARD_BUDGET_MB` 固定 `15200`（目标 `target_mb=14725`），稳态 `card_mb` 保持在 `11.8–14.3 GB`**。
- 代码里严禁对 placed resource（`CreatePlacedResource` / D3D12MA 切片纹理）调用 `SetResidencyPriority`，否则跨阈值触发 `DXGI_ERROR_INVALID_CALL (0x887A0001)`。
- **刚进游戏预热期 1% Low 偏低属正常现象**：每次刚进世界、读档或从菜单切回 3D 后的最初 **10–30 秒**，游戏集中流式加载几何体/纹理、首批命令列表录制及 XeFG 插帧节奏重建会导致 1% Low 暂时偏低/波动（日志表现为偶发 `thin_wait_ms` 或首次 `Present` 尖峰），等待半分钟左右预热完成即恢复平稳。评估本分支 1% Low 表现必须以预热后的长局数据为准。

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

## 七、2026-12-28 下午 GPU/CPU 瓶颈深度排查与代码级重写（+15% 原生帧与 1% Low）

### 1. 堵塞点定量诊断
- **长时间实玩 `launcher.log`（`keptMipsMb=512`，130 个 3D 5 秒窗口，`draws` 均值 `6,688`）**：
  - 原生平均 `25.22 fps`（`40.34 ms`），其中 `prep=6.36 ms`、`gpu_wait=21.26 ms`（P90 达 `32.7 ms`，主要是 `LARP_PRESENT_MAX_INFLIGHT=2` 命中 `relay_wait(10)` 在等显卡）、未计入帧间隔约 `12.7 ms`。
  - 结论：重负载 3D 场景已是**显卡硬瓶颈（GPU-bound）**——CPU 侧提交准备与录制只花 ~19 ms 就完成，剩下 ~21 ms 在等 RX 7900 XT 跑完 1440p -> 4K Ultra + RT 的帧。显存侧 `card_mb` 最大 `14,422`、`moved` 最大 `216`、`level=0`，显存已不再是瓶颈。
- **短测与提交准备拆解（`prof_audit` 基线 + `LARP_PREP_BREAKDOWN=1`）**：
  - 基线（`prof_audit`）：`avg_base_fps=32.43`、`1%Low_base=25.66`、`avg_p99_ms=39.0`、稳态 P99 帧间隔约 `37–38 ms`。
  - 修正 `LARP_PREP_BREAKDOWN` 原先误用 1 秒 `frames` 除以 5 秒累计值的 bug（新增 `PREP_BREAKDOWN_FRAMES` 计数器）后发现，旧计时把 5 秒各阶段总和除以 1 秒帧数导致放大 ~5 倍；修正后 3 秒级提交准备主要开销为 `Send` ~`0.95 ms`、`Preludes` ~`0.8 ms`、`Steps` ~`0.2 ms`。
- **代码级根因（导致 GPU 管线频繁全排空与无效重复工作）**：
  1. `barriers.rs::title_transition` 对任何旧式 `ResourceBarrier` 纹理状态切换都硬编码 `sync=[SYNC_ALL,SYNC_ALL], access=[ACCESS_COMMON,ACCESS_COMMON]`，迫使 RDNA3 每次切换 RT/DS/SRV/COPY 都排空全部 3D/Compute/Copy 阶段并全量刷缓存；此外连续重复的 `FULL` 屏障（`sync_wait` 0x420 和 `title_groups` 的 `[FULL]`）不做去重。
  2. `host.rs` 三处高频路径（`record_prelude` 的 `Fills`、`readback_up_send`、`card_constants_at`）使用 `pResource=None` 的全局 UAV 屏障，在拷贝几 KB 常量或回读时让整个 GPU 上无关的 UAV 波次全部停摆。
  3. `draw.rs` 对 `bound_mesh`（`LARP_GUARD_MESH_INDIRECT=1`）和 `bound_guarded`（`LARP_GUARD_RT_DISPATCH=1`）在同一个 `list_id` 和 `indirect_epoch` 内反复执行同一参数缓冲区的间接调用时，每次都重新跑一遍钳制 Compute Dispatch + 屏障 + PSO/Root 重绑。
  4. `list/thin.rs` 等待翻译线程完成时无自旋直接进 `Condvar::wait_timeout(1ms)`，几十微秒即可完成的小块任务也触发内核睡眠/唤醒延迟。

### 2. 落地的代码重写（未动 `crates/larp-shader/`，83,565 PSO 缓存完好）
- `barriers.rs`：新增 `state_sync_access(state)`，精确映射 `RENDER_TARGET` / `UNORDERED_ACCESS` / `DEPTH_WRITE` / `DEPTH_READ` / `NON_PIXEL|PIXEL_SHADER_RESOURCE` / `COPY_DEST|SOURCE` / `RESOLVE` 的 `(sync, access)`；`COMMON` 与混合/未知状态安全回退 `(SYNC_ALL, ACCESS_COMMON)`；`title_transition` 接入该映射。
- `host.rs` + `barriers.rs`：`HostList` 新增 `full_synced` 原子标记，`note_gpu_commands` 与非 `FULL` 屏障清除标记，`sync_wait` 和 `title_groups` 中的连续重复 `FULL` 屏障直接跳过。
- `host.rs`：新增 `uav_barrier(&ID3D12Resource)`（借用指针 `transmute_copy`，与 `transition` 一致不泄漏 COM 引用），将 `record_prelude`（`Fills`）、`readback_up_send` 和 `card_constants_at`（屏障源 `shadow.buffer`）的全局 UAV 屏障改为**按资源去重的精确 UAV 屏障**。
- `draw.rs`：新增 `ClampIndirectCache`（按 `list_id, epoch, kind, stride, max, arguments, count` 匹配），并在 `State::clear` / `mark_replay_needed` / epoch 变化时与 `rect_indirect_cache` 同步清空，避免同一 epoch 内重复发射钳制 Compute Dispatch 和 PSO 重绑。
- `list/thin.rs`：进入 `Condvar::wait_timeout` 前先对 `target.done()` 做 48 次 `spin_loop()` 短自旋，消除微任务的线程切换开销。
- `launcher-config.json`：新增 `LARP_OPT_RT_KEPT_PLACE="1"` 和 `LARP_RT_REHYDRATE_FAST_BUILD="1"`（重水合 BLAS 采用 `PREFER_FAST_BUILD` 减少流式构建尖峰；均为 `manifest.rs` 已收录的 runtime-only 开关，不触发 PSO 重编）；`LARP_PRESENT_MAX_INFLIGHT` 保持 `"2"`。

### 3. 隐藏桌面 75 秒 A/B 对比结果

| 测试轮次 | 关键变化 | 原生平均 FPS | 原生 1% Low | 平均中位帧时间 | 平均 P99 | 稳态 P99 帧间隔 | 显存 / 稳定性 |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| `prof_audit`（重写前基线） | 旧屏障 / 全局 UAV / 无钳制缓存 | `32.43` | `25.66` | `30.4 ms` | `39.0 ms` | `36.7 – 38.1 ms` | `card_mb` ~`10.7 GB`，`moved=0`，`level=0` |
| `r50_gpu_opt_inflight2` | 全套重写 + `inflight=2` | **`37.26`（+14.9%）** | **`29.18`（+13.7%）** | `26.3 ms` | **`34.3 ms`** | **`29.8 – 30.2 ms`** | `card_mb` ~`10.7 GB`，`moved=0`，`level=0`，0 报错 |
| `r51_gpu_opt_inflight3` | 全套重写 + `inflight=3` | `36.66`（+13.0%） | `29.04`（+13.2%） | `26.8 ms` | `34.4 ms` | `30.9 – 33.9 ms` | 同上，0 报错，但稳态略逊于 `inflight=2` |
| `r52_final_verify`（最终部署版，源缓冲区 UAV 修正） | 全套重写 + `inflight=2`（后段绘制量涨至 `6,261–6,349` draws，+35%） | **`35.67`（+10.0%）** | **`28.4`（+10.7%）** | `27.4 ms` | **`35.2 ms`** | **`32.9 – 34.4 ms`** | `card_mb` ~`11.0 GB`，`moved=0`，`level=0`，3D 稳态 0 卡顿 |

- **最终选定**：`LARP_PRESENT_MAX_INFLIGHT="2"`（稳态 P99 更低、帧间隔更平滑，且平均帧与 1% Low 均略胜 `inflight=3`）。所有卡顿均只出现在开局菜单切换（`draws=1` 或首次进 3D 的 `thin_wait` / `present`），3D 稳态 0 卡顿。

## 八、2026-12-28 傍晚第二轮全链路优化（Bracket 精确屏障、RT 构建屏障按资源收窄、热路径零分配）

### 1. 本轮定位与修改
- `barriers::around()`（`bracket()` 的进出屏障，用于 Present、UI 叠加层、回读与 mip 拷贝）原先把所有非 `UNDEFINED` 布局统一当成 `SYNC_ALL / ACCESS_COMMON` 处理；新增 `layout_sync_access(layout)` 后，从 `RENDER_TARGET`、`UNORDERED_ACCESS`、`DEPTH_STENCIL_*`、`COPY_*`、`GENERIC_READ` 等确定布局进出的屏障只同步对应阶段与缓存。
- `rt::give_sizes()` 原本为了每次几字节的 BLAS/TLAS 压缩尺寸回写就发一次全局 `pResource=None` UAV 屏障，现改为对写入的目标缓冲区做 `scoped_uav_barriers` 精确屏障。
- `host.rs` 的 `card_before` 比较 pass 同样把最后的全局 UAV 屏障改为仅针对被比较缓冲区 `r.shadow.buffer` 的去重 UAV 屏障（至此 `host.rs` 热路径已无任何 `pResource=None` 的全局 UAV 停顿）。
- 热路径分配消除：`PreludeWork::Fills`、`readback_up_send`、`compare of card copies` 的 UAV 屏障数组与 `dedup_globals_with` 的合并缓冲全部改为 `thread_local!` 复用缓冲（用后立即 `.clear()`，绝不残留借用指针）。
- 开启 `LARP_RT_SCOPED_BARRIERS="1"`（已在 `manifest.rs` 的 `RUNTIME_ONLY` 列表内，不触发 PSO 重编）：把每批 BLAS/TLAS 构建之后的全局 UAV 等待收窄为构建目标、位置池与实例计数器的逐资源屏障。

### 2. A/B 验证与场景负载对照
- 单元测试：**644/644 通过**（新增 `layout_sync_access` 兼容性测试）；Release 二进制大小 `28,559,872 B`。

| 测试轮次 | 配置 | 后段街区绘制量 (`draws/frame`) | 原生平均 FPS | 原生 1% Low | 稳态 P99 帧间隔 | 稳定性 |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| `r52_final_verify` | 第一轮重写完成 | `6,261 – 6,349` | `35.67` | `28.40` | `32.9 – 34.4 ms` | `moved=0`，`level=0`，0 报错 |
| `r53_round2_opt` | 第二轮完成 + `LARP_RT_SCOPED_BARRIERS=1` | `6,108 – 6,555` | **`34.10`**（重街区段内 `32.6–33.7`） | `27.41` | `32.6 – 37.6 ms` | `moved=0`，`level=0`，Hitches 仅 `2`（全在开局菜单） |
| `r54_no_rt_scoped`（对照） | 第二轮完成 + `LARP_RT_SCOPED_BARRIERS=0` | `6,143 – 6,414` | `33.46`（重街区段内 `32.9–33.7`） | `27.44` | `33.0 – 34.3 ms` | `moved=0`，`level=0` |

- **重要测试方法经验（记录防误判）**：`Bench3D` 自动镜头在不同时刻漂移到的街区绘制负载不同——轻场景稳定在 `~4,500` draws（对应平均帧 `37+`），重街道段在 `~6,150–6,550` draws（对应平均帧 `32.5–35.7`）。因此**对比两次基准必须核对同一时段的 `draws/frame`**，不能只看全程平均值就把场景负载变化误当成代码退化。
- **最终保留配置**：`LARP_RT_SCOPED_BARRIERS="1"`（与 `=0` 在同负载重街区帧率一致，但平均帧略高、开局卡顿更少），其余 `keptMipsMb=512`、`inflight=2`、`LARP_OPT_RT_KEPT_PLACE=1`、`LARP_RT_REHYDRATE_FAST_BUILD=1` 保持不变。

## 九、2026-12-28 画质档位降 High 踩坑与真正生效的配置路径

### 1. 三个隐蔽坑（极易让人误以为已降画质）
1. **`launcher-config.json` 里的 `graphicsPreset` / `graphicsOverride` 是无人读取的死字段**：`vodka.exe` 与 `vodka-launcher.exe` 的代码/字符串中均不存在 `graphicsPreset` 或 `graphics_override`。只改这两个 JSON 字段，画质完全不会变。
2. **游戏真正读取的 `settings.ini` 路径是 `launcher-config.json` 里 `paths.dataDir` 指向的目录**：
   - 当前 `dataDir` 是 `D:\GTA6-PC\larp-amd\data`，因此实际生效文件是 `D:\GTA6-PC\larp-amd\data\7952987A\settings.ini`（不是 `D:\GTA6-PC\vodka-rdna\data\...`）。
   - 由 `larp-hle::settings` 解析，合法键列表在 `crates/larp-game/src/settings.rs` 的 `SETTINGS` 常量；软光追/光照/LOD 等细项位于 `[untested]` 节，`draw_scale` / `crowd_density` / `traffic_density` / `upscaler_mode` 位于 `[picture]` 节。
3. **游戏原生默认是“主机自定义档”，不是全 Ultra，且含 Special `4` 超档字段**：
   - 实测 `the title's first settings apply` 打印出的原生默认值：`rt_directional_shadows=low`、`rt_local_shadows=low`、`reflection_quality=low`、`global_illumination_quality=medium`、`lighting_quality=medium`、`tree_quality=medium`；而 **`volumetrics_quality` 和 `water_quality` 原生默认值是 `4`（枚举 Custom=4 / Special=5，超出 `ultra=3`）**！
   - 因此盲目把所有项设成 `high`（如 `r56`）反而会把原生的 `low` 光追/反射和 `medium` 光照拉高，导致 `card_mb` 多占 ~0.6 GB、1% Low 从 `27.41` 掉到 `25.82`。
   - 另外，`LARP_UPSCALER_SCALE` **环境变量**只接受纯数字比例（`0.33..=1.0`，如 `"0.58"`），写 `"balanced"` 会被拒绝并回退到 `settings.ini` 的 `upscaler_mode`；而 `settings.ini` 文本字段 `upscaler_mode` 接受 `quality` / `balanced` / `performance` 等名称。

### 2. 最终生效的 High 档组合（`D:\GTA6-PC\larp-amd\data\7952987A\settings.ini`）
- `[picture]`：`upscaler_mode = balanced`（2224x1248 -> 3840x2160）、`draw_scale = 80%`、`crowd_density = 75%`、`traffic_density = 75%`（`motion_blur = off` 保持关闭）。
- `[untested]` 关键项：`volumetrics_quality=high`、`water_quality=high`（把 Special 4 拉回 high）、`volumetrics_lighting_quality=medium`、`bvh_quality=medium`、`rt_directional_shadows=low`、`rt_local_shadows=low`、`rt_dynamic_shadows=off`、`reflection_quality=low`、`global_illumination_quality=medium`、`shadow_long_shadows=off`、`shadow_particle_shadows=off`、`small_cull_threshold=2`、`lod_scale=0.75`、`grass_lod=0.75`、`vrs_enabled=on` 等。

### 3. 隐藏桌面实测对比（75 秒）

| 轮次 | 画质与超分 | 原生平均 FPS | 原生 1% Low | 平均 P99 帧间隔 | 最差 P99 | 显存占用 `card_mb` | 总卡顿次数 |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| `r53_round2_opt` | 原生自定义默认 + `quality`（2560x1440） | `34.10` | `27.41` | `36.5 ms` | `60.9 ms` | ~`10.88 GB` | `2` |
| `r56`（错误的全 high） | 抬高原生 low 项 + `quality` | `33.95` | `25.82`（倒退） | `38.7 ms` | `72.4 ms` | ~`11.55 GB` | `3` |
| `r57_high_true_quality` | 真 High 档 + `quality`（2560x1440） | `34.10` | `27.77` | `36.0 ms` | `47.4 ms` | ~`10.75 GB` | `2` |
| **`r58_high_balanced_upscale`（定稿）** | **真 High 档 + `balanced`（2224x1248）** | **`35.74`** | **`29.98`（+9.4%）** | **`33.4 ms`** | **`38.0 ms`** | **`~10.28 GB`（-0.6 GB）** | **`1`（仅开局进世界 1 次）** |

## 十、2026-12-28 夜间模块级架构重写（RT O(1) 哈希表、向量化顶点解码、合并单列表 Preludes）

### 1. 光追 `INSTANCES` 实例表二分查找改 O(1) 开放寻址哈希表
- **原瓶颈**：每次 TLAS 构建前，光追位置/实例准备 pass（`rt.rs` 中的 `INSTANCES` 和 `rt/ptlas.rs` 中的 `INSTANCES_PTLAS` Compute Shader）要为场景中每一个实例在存活 BLAS 地址表里做 **O(log N) 二分查找**（几千个 BLAS 时每个实例约 12 次非连续显存 `Load2` + `Load4` 随机访问）。
- **重写方案**：
  - 在 CPU 侧 `live()` 构建 `Live` 快照时直接生成**2 次幂、装载因子 <= 0.5 的开放寻址哈希表**（`rt_hash_slot`：32 位整数混淆 `k.x ^ (k.y * 0x9E3779B9)` 异或右移 16、乘 `0x85EBCA6B`、异或右移 13；空槽 key=0），GPU 上传 `table` + `offsets` 两份数组，`constants[1]` 传入槽位数 `inst.live.slots`（`entries` 仍保留逻辑 BLAS 数量供统计）。
  - 同步改写 `INSTANCES` 与 `INSTANCES_PTLAS` 两个 HLSL 为 O(1) 平均 1 次 `Load4` 命中的线性探测哈希查找（PTLAS 的 stand-in 分支与 miss 计数语义严格保留）。
  - 单测覆盖 2,049 个含碰撞条目的全量寻址正确性及两个着色器的 `D3DCompile` 编译。

### 2. 光追 `TRIANGLES` 顶点/索引拷贝 Compute Shader 向量化重写
- **原瓶颈**：位置拷贝 pass 为每个三角形调用 3 次标量 `index_of`（每次 1 个标量 `ib.Load` + 移位掩码）和 9 次标量 `byte_at`/`half_at` 解码顶点，访存指令多、内存事务碎。
- **重写方案**：
  - 新增 `tri_indices(t)`：32 位索引直接 1 次 `ib.Load3` 取 3 个索引；16 位索引 1 次 `ib.Load2` 按 4 字节对齐解出 3 个 16 位索引（严格验证过 8 字节读取边界不超出 4 字节对齐的索引缓冲末尾）。
  - 新增 `load_u16x3` / `load_u16x2` / `load_u8x3` / `load_u8x2` 向量化解码助手，配合 `switch (format)` 替代 12 层 `if` 链，将每个三角形顶点的显存读取次数减少 2–3 倍。
  - 单测验证全部字节偏移 `0..3` 对齐下的解包结果与逐字节标量参考逐位一致。

### 3. `host.rs` 提交前辅助列表合并为单列表录制（`PreludeSends`）
- **原瓶颈**：`LARP_COALESCE_SENDS` 虽然把多个辅助小列表塞进同一个 `ExecuteCommandLists` 批次，但 `object_send`、`texture_drain`、`mips_send`、`readback_up_send` 各做各的，每个都单独开分配器、建/重置列表、写屏障、调 `list.Close()`，提交批次里仍挂着 4–6 个细碎列表。
- **重写方案**：
  - `PreludeSends` 新增共享打开列表状态 `open: Option<(u64, Small, Vec<Arc<Shadow>>)>`：连续的 `readback_up_send` 与 `texture_drain` 直接在同一命令列表上分段记录各自的 `cardzones::layer`/`layer_close` 计时区间，只在整批提交前统一 `close_open()` 一次（一次 `Close`、一次 `layer_prepend`、一次 `keep_small`）。
  - 遇到必须独立发送的段落（`heap_scatter`、`mips` 早期预录制 `prefixes`、`object_send`）时，`push()` 先触发 `close_open()` 把已累积的共享列表封口入队，**严格保证执行顺序不变**。
  - `texture_drain` 的 `seen`/`to_copy`/`to_read` 同时改为 `thread_local!` 零分配缓冲。

### 4. 验证与基准对比（`r59_rt_prelude_rewrite`）
- 单元测试：**645/645 通过**（含全部 RT 着色器 DXBC 编译验证与位运算精确性测试）。Release 二进制大小 `28,566,016 B`（0 代码告警）。
- 在 `r58` 同画质（真 High 档 + `balanced` 2224x1248 -> 3840x2160）下跑 75 秒隐藏桌面基准：

| 测试轮次 | 后段街区绘制量 | 原生平均 FPS | 原生 1% Low | 平均中位帧时间 | 稳态 P99 帧间隔 | 平均 P99 | 最差 P99 | `card_mb` |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| `r58_high_balanced_upscale`（重写前） | ~`6,120 – 6,400` | `35.74` | `29.98` | `28.1 ms` | `33.2 – 34.5 ms` | `33.4 ms` | `38.0 ms` | `10.28 GB` |
| **`r59_rt_prelude_rewrite`（本轮重写）** | ~`5,950 – 6,320` | **`35.95`（+0.6%）** | **`29.77`（同级）** | **`27.4 ms`（-0.7 ms）** | **`31.7 – 32.7 ms`（-1.5 ms）** | `33.6 ms` | `44.2 ms` | `10.31 GB` |

- **稳定性**：`moved=0`、`refused=0`、`level=0`、`DEFAULT_DESKTOP_LEAK_CHECK windows=0`，无任何 D3D12 设备移除或报错（光追画面/寻址正常）。相对第一轮重写的起点 `r53`（`upscaler_mode` 原为 quality 时平均帧 `34.10`、P99 `36.5 ms`），现在叠加 High 档 + `balanced` 与本轮模块级重写后平均帧已达 `35.95`、1% Low 从 `27.41` 提升到 **`29.77`（+8.6%）**、稳态 P99 帧间隔压进 **`31.7–32.7 ms`**。


---

## 十一、2026-12-28 夜间 AMD 官方 RDNA 3 文档核查与实测（VRS Tier 2、`D3D12_HEAP_FLAG_CREATE_NOT_ZEROED`）

### 1. `D3D12_HEAP_FLAG_CREATE_NOT_ZEROED`（`LARP_CREATE_NOT_ZEROED`，默认开启 `1`）
- **官方依据**：GPUOpen RDNA 3 内存管理指南与 DirectX 12 Agility SDK 建议，对保证“先写后读”（write-before-read）的缓冲/堆传入 `D3D12_HEAP_FLAG_CREATE_NOT_ZEROED`（`0x1000`），省去驱动在分配新堆/资源时的 GPU 清零开销。
- **代码落点**：
  - `heaps.rs:grow_sized()`：所有 `Kind::Card` / `CardTilesFixed` / `CardRt` / `Upload` / `ReadBack` / `Shared` 池堆（带失败自动回退无标志重试）。
  - `poolheap.rs`：Alias Pool 的 `CreateHeap`（带失败回退重试）。
  - `rt.rs`（约 L821）：RT scratch/AS committed buffer 分配回退路径。
  - `host.rs`：`readback_buffer` 与 `upload_buffer` 的 committed 回退路径。
- **严格禁止加 `CREATE_NOT_ZEROED` 的位置（依赖初始清零）**：
  - `ownedslab.rs`、`shadow.rs` 的 host copy 池；
  - `host.rs` 的 `uav_buffer_in_heap`、`uav_buffer_in_mapped_heap`、`uav_buffer`、`owned_title_buffer`、`card_mapped_buffer_as`、`shared_buffer`（注释与代码明确写明游戏依赖 committed buffer 初始为 0）；
  - `rt.rs` 约 L8451 的单元测试辅助 `make_buf`。
  - 注：`resource.rs` 的流式纹理经由 D3D12MA 分配，其 `shim.cpp` 早已默认开启 `ALLOCATOR_FLAG_DEFAULT_POOLS_NOT_ZEROED` 与 `D3D12MA_RECOMMENDED_HEAP_FLAGS`，无需重复叠加。

### 2. 硬件 Variable-Rate Shading（`LARP_VRS`，按需开启，**默认关闭 `0`**）
- **代码现状核查**：此前 `settings.ini` 虽有 `vrs_enabled=on`，但 `list.rs` 把 Xbox 命令列表 **slot 124**（`0x3e0`；newer list 为 `0x3f0`）映射到了 `ignored_state`，VRS 调用被完全丢弃。
- **实测 RX 7900 XT 能力（`D3D12_FEATURE_D3D12_OPTIONS6`）**：
  - `VariableShadingRateTier = 2`（Tier 2），`AdditionalShadingRatesSupported = false`（**不支持 2x4 / 4x2 / 4x4**，仅支持 `1x1=0`、`1x2=1`、`2x1=4`、`2x2=5`），`ShadingRateImageTileSize = 8`。
- **实测 GTA6 Xbox slot 124 ABI（与 PC `RSSetShadingRate` 完全兼容）**：
  - 签名为 `(this, base_rate: u32, combiners: *const [u32; 2])`。
  - 日志实测捕获：首次调用 `rate=0 combiners=Some([0, 0])`（`1x1`，combiner 全 `PASSTHROUGH`），城内粗粒度调用 `rate=4 combiners=Some([0, 0])`（`2x1`）；**未出现非指针 combiners 或非法枚举告警**。
- **安全与零开销设计**：
  - `list.rs` 与 `list/thin.rs` 顶部检查 `if !crate::host::vrs_enabled() { return; }`，默认关闭时零录制、零加锁、零回放开销。
  - 开启时经 `draw.rs` 的 `sanitize_shading_rate` 按 Tier 与 `additional` 白名单校验（Tier 1 忽略 combiners、非 `additional` 时将 `>2x2` 钳制到 `2x2`），通过已有的 `list.list7.RSSetShadingRate` 转发（无需 COM QueryInterface）。
  - **默认 1x1 冗余消除**：新/重置后的 D3D12 命令列表原生默认即为 `(1x1, [PASSTHROUGH, PASSTHROUGH])`。通过 `host_vrs_dirty` 标记，若列表从未设过非默认 rate，则**完全跳过冗余的 `RSSetShadingRate(1x1, [0,0])` D3D12 调用**；只有设过粗粒度 rate 后才在恢复 `1x1` 时下发一次复位。
  - 不在 slot 125/126/128 挂载盲猜回调（保持 `missing_table` 以便若游戏调用 SRI 相关槽位时能在日志中显式暴露）。

### 3. 踩坑警示：测试环境并发 ROCm GPU 负载污染基准结果
- 基线 `r59`（22:44 空闲 GPU）跑出了 `35.95 fps / 1%Low 29.77`；随后从 **22:51 起**系统后台自动启动了用户的 ROCm 字幕转录流水线（`Haas-ja-字幕工作台-ROCm\transcribe_srt.py --provider rocm` 及多个 `_audio_child_native.py` 进程），**在同一张 RX 7900 XT 上并发跑 ROCm GPU 推理**，使同场景耗时整体上升约 4 ms（`prep` 看似从 3.2 ms 涨到 4.0–4.8 ms，帧时从 28 ms 涨到 31–33 ms）。
- **切勿在用户后台有 ROCm GPU 任务时盲测 A/B，也不要为了跑分去杀用户业务进程。** 同一外部负载下的并排对照（同一二进制 `28,576,768 B`）如下：

| 测试轮次 | `LARP_VRS` | `LARP_CREATE_NOT_ZEROED` | 原生平均 FPS | 原生 1% Low | 平均 P99 | `moved` / 错误 |
| :--- | :---: | :---: | :---: | :---: | :---: | :---: |
| `r60_amd_vrs_notzeroed` | 1 | 1 | `31.51` | `24.22` | `41.3 ms` | `0` / `0` |
| `r61_vrs_off_nz_on` | 0 | 1 | `31.34` | `24.98` | `40.0 ms` | `0` / `0` |
| `r62_both_off` | 0 | 0 | `31.95` | `25.45` | `39.3 ms` | `0` / `0` |

- **结论**：在存在 ROCm 抢卡负载的对照中，`LARP_VRS=1` 相比 `both_off` 并未带来正收益（`-0.44 fps`），且游戏发来的 combiners 全为 `[0, 0]`（`PASSTHROUGH`）导致即便绑定 SRI 也难以充分发挥。因此 **`LARP_VRS` 设为默认关闭（`0`）的保留特性**；待 ROCm 转录完全结束、GPU 空闲后如需复测，只需在 `launcher-config.json` 的 `customEnv` 中加入 `"LARP_VRS": "1"` 即可免重编译开启。`LARP_CREATE_NOT_ZEROED=1` 保留默认开启。

### 4. 停止后台转录后的干净 GPU 复测结论（2026-12-28 23:28–23:36）
- 用户授权停止转录守护与推理进程（`transcribe_srt.py`、`_audio_child_native.py`、`_asr_prefetch_watchdog.py` 等全部清零）后，在同一部署二进制（`28,578,304 B`）上跑干净隐藏桌面 75 秒基准（下表统一取入世界后 `draws >= 4,500` 的稳定 3D 切片，避免加载过渡的 `draws=1–112` 帧污染统计）：

| 轮次 | `LARP_VRS` | `LARP_CREATE_NOT_ZEROED` | 稳定切片 draws | 平均 FPS | 平均帧时 | 平均 `prep` | 平均 P99 | 1% Low (`1000/P99`) |
| :--- | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :---: |
| `r65_idle_both_off` | 0 | 0 | `5,730` | `32.25` | `31.07 ms` | `3.55 ms` | `37.44 ms` | `26.71` |
| `r63_idle_nz_on_vrs_off` | 0 | 1 | `5,857` | `30.96` | `32.43 ms` | `3.75 ms` | `38.90 ms` | `25.71` |
| **`r64_idle_vrs_on_elided`** | **1** | **1** | `5,657` | **`33.18`** | **`30.22 ms`** | **`3.41 ms`** | **`36.23 ms`** | **`27.60`** |
| `r66_idle_vrs_on_nz_off` | 1 | 0 | `5,607` | `33.29` | `30.21 ms` | `3.46 ms` | `34.5–35.7 ms`（稳态尾段） | `26.17`（受单次过渡 65.7 ms 尖峰影响） |

- **最终生效结论**：
  1. **VRS Tier 2 确实有效**：同干净 GPU 负载下，`LARP_VRS=1` 相比 `VRS=0` 将平均帧从 `32.25` 提升到 `33.18–33.29`（约 `+1.0 fps`），`prep` 更低、稳态帧时从 `31.1 ms` 压到 `30.2 ms`、稳态 P99 从 `37.4 ms` 压到 `36.2 ms`（`r64` 的 1% Low 达 `27.60`）。生效的关键改进是 **`host_vrs_dirty` 默认 1x1 冗余调用消除**（未设粗粒度的列表不再空发 `RSSetShadingRate`）。
  2. **`CREATE_NOT_ZEROED` 在 `heaps.rs` 高频循环池堆上未见正收益**：在 `VRS=0` 对照组中，`NZ=1`（`r63` `30.96 fps`）反而略低于 `NZ=0`（`r65` `32.25 fps`），因此代码中保留 `LARP_CREATE_NOT_ZEROED` 开关与清零回退能力，但在 `launcher-config.json` 中显式设为 `"0"` 关闭以规避潜在开销。
  3. **已在 `D:\GTA6-PC\vodka-rdna\launcher-config.json` 的 `launch.customEnv` 中持久化**：
     `"LARP_VRS": "1"`、`"LARP_CREATE_NOT_ZEROED": "0"`（用户游戏即时生效，无需重编译二进制）。

### 5. 前台实机翻车修正：VRS 引发 XeFG 4x 帧节奏抖动与 1% Low 掉到 ~10 帧（2026-12-28 23:45 最终修正）
- **前台实机症状**：在 `launcher-config.json` 开启 `LARP_VRS=1` 且 `settings.ini` 为 `vrs_enabled=on`（游戏原生默认 `off`）后，用户前台跑 50 秒（`L#5`，23:37–23:38）1% Low 掉到约 `10 fps`。
- **`launcher.log` 实锤证据（对比此前 13:03 同量级 ~8,080 draws 的顺滑局 `L#3`）**：
  - 帧间时间变化的 **95 分位抖动（`change from one to the next: 95th percentile`）从 `L#3` 的 `6.7 ms` 暴涨到 `11.1 ms`（+66%）**，密集段（9,000–10,854 draws）尖峰达到 `20.1–20.4 ms`。
  - `99th` 帧间隔达到 **`59.8–64.9 ms`**（`longest` 达 `75.0 ms`，等效瞬时 `15.4 fps`），且 `present_ms` 出现 `69–88 ms` 阻塞，叠加 `sl.dlss_g`（`dlssg-to-xefg` 4x）在帧间隔超 100 ms 时的 `reset frame timer` 警告，XeFG 插帧节奏失步导致 1% Low 崩盘。
  - 隐藏桌面 `r65`（VRS=0）与 `r66`（VRS=1）同样印证了 VRS 的 P99 尾巴更长：`worst_p99` 从 `42.6 ms` 涨到 `65.7 ms`、卡顿次数从 `2` 变 `3`。
- **修复动作（最终生效配置）**：
  1. `launcher-config.json` -> `launch.customEnv`：`"LARP_VRS": "0"`、`"LARP_CREATE_NOT_ZEROED": "0"`（VRS 与 NZ 代码保留，但生产默认和实机配置一律关闭）。
  2. `D:\GTA6-PC\larp-amd\data\7952987A\settings.ini`：`vrs_enabled = off`（恢复游戏原生 `off`，不再生成 VRS 状态调用）。
- **修复后隐藏桌面验证（`r67_vrs_fully_off`）**：
  - 日志确认 0 条 `VRS:` 转发，稳态段帧时中位数恢复至 **`27.3–29.5 ms`**（相比 VRS 开启时的 `30–32 ms` 明显下降），多数窗口 `P99` 回到 **`39.6–40.7 ms`**。
  - 脚本里显示的 16 样本 `avg_p99=48.0 ms` 仍是因为检测器在进世界后第 8–11 秒（`draws` 突增到 9,895 的首次世界流式加载点）捕获了 3 次一次性构建尖峰（`thin_wait_ms=304 ms` + `present_ms=123.6 ms`，`present_ms` 是游戏首次进街区 `Present` 阻塞而非层内 D3D12 错误）；10 秒后完全平稳。
  - 顺带记录：若前台已打开启动器窗口 `VODKA-RDNA`（`vodka-launcher`），脚本的 `DEFAULT_DESKTOP_LEAK_CHECK` 正则匹配 `vodka` 会将其误计为 `windows=1`；游戏进程退出后 Default 桌面实际残留窗口为 0。

## 十二、2026-12-29 00:15 实机锁死修复（`2,737 -> 9,066` Draw 陡增漏检 + 冗余 `full_synced` 移除）

- **故障签名**（`launcher.log` 00:15:33）：
  - 无 Windows TDR（系统事件日志无 Display/AMD 驱动重置），但 `larp-relay` 卡在图形队列 `CardWait target=514262 done=514261` 超过 30s，触发 `LARP_CARD_WAIT_BOUND_S` 主动退出 `0x887A0005`。
  - 崩溃前 30 秒 `sl.dlss_g.dll`（`dlssg-to-xefg`）持续报 `waitCPUFence Wait on gpu fence timed out after 500ms` 与 `CPU pacer is skipping the frame`，`thread 17988` 卡 `LineWait at 0x8`（飞行列表满）。
- **根因**：
  1. `host.rs` 的 `should_drain_present` 原先只匹配 `prev_draws < 2500 && cur_draws >= 4500`（菜单直接回主街区）。本次锁死前 5 秒 draws 从 **`2,737`（室内/中负载）涨到 `9,066`（重型街景）**，`2,737` 比 `2500` 高了 237，未触发排空，直接砸进 Streamline 导致 GPU 围栏死锁。
  2. `barriers.rs` 的 `HostList::full_synced` 标记在 `title_groups` 分支逻辑有误，且 `sync_wait` 跳过时漏掉了 `bump_indirect_epoch()`（若某 GPU 辅助调用未调 `note_gpu_work()`，可能复用脏的 `ClampIndirectCache` 导致 `[mesh ...]` 间接绘制参数竞争挂起 GPU）。
- **修复**：
  - `should_drain_present` 新增 `scene_surge_spike`：`cur_draws >= 6500 && cur_draws >= prev_draws + 3000`（冷却期亦生效），遇到 Draw 陡增时执行 **35ms** 有界队列预排空（普通慢帧保持 20ms，稳态不受影响）。
  - 完全移除 `HostList::full_synced` 去重跳过逻辑，`title_groups` / `sync_wait` 每次均完整下发屏障并递增 `indirect_epoch`。

## 十三、2026-12-30 屏障合并 + 描述符读锁 + 高精度定时器优化（零 PSO 失效）

- **针对瓶颈**：实机长时间街区重负载（`8,000–10,800` draws/frame）时 CPU 录制准备耗时 `prep_ms` 偏高（约 `4.6–8.8 ms`），描述符 `VIEWS` 全局 `Mutex` 在翻译/录制多线程间互斥，旧式 `ResourceBarrier` 逐条纹理调 `title_groups` 重复扫描。
- **落地三项优化**（不碰 `crates/larp-shader/`，全部保留 83,565 个已编译 PSO）：
  1. **旧式纹理屏障单次调用批量化**（`barriers.rs` / `list.rs`，融合 `redline b7d7695`）：
     - 新增 `barriers::title_transitions`，`list.rs::barrier` 用 `thread_local!` 缓冲 `MOVED` 收集一次 `ResourceBarrier` 调用内的所有纹理状态切换，一次性走 `title_groups`（`title_groups` 的 `READ` 缓冲同样复用，零额外堆分配，twin/state tracking/`Record` 每批只做一次）。
     - 与 `redline` 原版不同，**保留本地 `state_sync_access` 精确 `(sync, access)` 映射**，绝不退回 `SYNC_ALL / ACCESS_COMMON` 全局停顿。
  2. **描述符 `VIEWS` 表 `Mutex` -> `RwLock` + 共享读快路径**（`descriptor.rs` / `descriptor/stage.rs`，移植 `redline b87905a` + `7192ce1`）：
     - `words_for` 先走 `VIEWS.read()` 查 `index` 命中即返回，仅新条目插入走 `.write()`；`view_at` / `views_kept` 改 `.read()`，`shape_number` / `forget` 改 `.write()`，消除多录制线程查表互斥。
  3. **帧步调接入 Windows 高精度可等待定时器**（`frame.rs`，移植 `redline 4e62136`）：
     - `CREATE_WAITABLE_TIMER_HIGH_RESOLUTION` 线程局部定时器替代粗粒度 `std::thread::sleep`（精度抖动从 `0.5–1.5 ms` 降到 `~0.1 ms`），自旋尾 `SPIN_MARGIN` 从 `1500 us` 缩至 `250 us`，省下 CPU 忙等让给其他录制/翻译线程；不可用时自动降级回 `1500 us` + `std::thread::sleep`。
- **验证与隐藏桌面实测（`r70_barriers_rwlock_hires`，75 秒）**：
  - 单测：`larp-gpu` **650 passed / 0 failed**；Release 部署 `vodka.exe`（`28,575,744 B`）。
  - 隐藏桌面隔离：默认桌面残留窗口 `0`，进程退出后无残留 `vodka.exe`（`vodka-launcher` 未受影响）。
  - PSO 缓存：`hit_rate=100.0%`（`loaded_with_blob=14363 made_without=0`），0 重编、0 损坏。
  - 8,100–8,400 draws 稳态街区段：`prep_ms` 降至 **`3.0–3.5 ms`**（约 `28.7 fps` 原生），帧间变化 95 分位抖动稳定在 **`1.9–2.4 ms`**（P99 帧间隔 `38.4–40.6 ms`）；显存 `card_mb` `11.9–12.0 GB`，`moved=0`，`level=0`。
  - `check_wmma_health.ps1` 全部 `[PASS]`。

## 十四、2026-12-30 PengVIn 源码调研与本地 CPU 补丁 A/B 实测（结论：默认保持关闭，opt-in 保留）

### 1. PengVIn 项目结构与平台边界
- **获取渠道**：不在 GitHub（DMCA 风险），托管在 Radicle `rad:z2K8fticzSEZb5PF9YDFk2GHY3V3b`（HTTP 元数据接口 `https://oak.radicle.garden/api/v1/repos/...` 可免客户端只读拉取源码，最新 `main` = `868b0c82` / PengVIn 0.3.3 hotfix）。
- **架构差异**：PengVIn 是**纯 Linux + Vulkan / RADV 原生层**（README 明确 “Windows is not and will not be supported”），其高帧率主要来自魔改 Mesa/RADV 驱动、VK 内存/队列直映射与 Linux 调度，这部分**无法直接移植到 Windows D3D12**（也不能在 Windows 上运行它的二进制）。
- **跨平台可借鉴点**：其 `crates/pengvin-game/src/` 下有一批针对同一零售版 `1.0.2.1` 的纯 x86-64 原地补丁（`tupdate.rs`、`spin_fixes.rs`（引自 `larp-more-better`）、`job_workers.rs` 等）。

### 2. 本地测试移植的 4 个原地补丁（`apps/larp/src/pengvin_opts.rs`）
1. `vic_MarkStreamingBitRaw`（`+0x4D9_EDF0`）：读先于锁（`test` 已置位则跳过 `lock or`）。
2. `tupdate_prefetch`（`+0x4EE_A9A0`）：预渲染桶领取循环去掉冗余 `mov eax, eax` 改为 `prefetcht0 [rax+0x40]`。
3. 2048 槽 MPMC 任务队列出队（`+0x4D9_DA60`）：重试路径插入 `pause`。
4. 任务工作线程空闲标记顺序（`+0x221_C381`）：`xchg idle` 提到两次队列检查之前。

### 3. 隐藏桌面 75 秒严格同镜头 A/B 结果
> 注意：镜像哈希参数为完整 64 位十六进制 `b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93`（不是 16 位前缀，首测写成短哈希导致安全门未生效；`r71` 恰好成为完美的“同二进制未开补丁”基线）。

| 轮次 | 补丁状态 | 同负载 7,800–9,200 draws 窗口均值 | 稳态中位帧时间（`med < 38 ms`） | 稳态 P99 | 稳态 95% 帧间抖动 (`j95`) | 峰值显存 `card_mb` / 换页 | PSO 缓存 |
| --- | --- | --- | --- | --- | --- | --- | --- |
| `r71_pengvin_cpu_opts` | 基线（4/4 未生效） | **30.19 fps**（均值 8,360 draws，13 窗口） | 27.3 ms | 42.4 ms | **4.33 ms** | **12,223 MB**（`moved=0`, `level=0`） | `hit_rate=100.0%`（14,363/14,363） |
| `r72_pengvin_cpu_opts_active` | 4/4 全部命中并生效 | **29.72 fps**（均值 8,233 draws，13 窗口；更低负载反而更慢） | **26.7 ms**（略好 0.6 ms） | **40.6 ms**（略好 1.8 ms） | **5.59 ms**（变差 +1.26 ms） | **12,183 MB**（`moved=0`, `level=0`） | `hit_rate=100.0%` |

- **分析**：开启后平均帧时间与 P99 微幅改善（中位 27.3->26.7 ms），但**同 Draw 负载下平均帧率略降（-1.6%）、CPU 准备耗时 `prep_ms` 上升（`3.9 ms -> 4.92 ms`）且稳态帧间抖动 `j95` 从 `4.33 ms` 升至 `5.59 ms`（+29%）**——结合此前用户多次反馈的“宁可平均帧略稳，也不要 1% Low / 抖动尖峰变差”的红线，**决定将 `LARP_TITLE_CPU_OPTS` 设为默认关闭（opt-in，传 `1` 才开启）**，代码保留并附带字节+BLAKE3 校验，供后续特定场景单独组合验证（例如单开 `MPMC pause` 或单开 `prefetch`）。
- 当前已重新部署默认关闭该模块的 `vodka.exe` 到 `D:\GTA6-PC\vodka-rdna\vodka.exe`（表现与 `r71` 基线完全一致）。

## 十五、2026-12-30 深挖 PengVIn Linux/Vulkan 机制向 Windows D3D12 重写迁移评估

### 1. 为什么 PengVIn 在 Linux 上快，哪些机制在 Windows 物理上无法复刻？
PengVIn 在 Linux 上的性能主要来自三项 Linux/开源驱动专属能力：
1. **魔改 Mesa/RADV 驱动补丁**：直接修改内核驱动与编译器（Windows 的 `amdxc64.dll` 闭源且受签名保护）；
2. **统一主机虚拟内存直通（`um::map_gpu_only_keep_cpu`）**：在 Linux AMDGPU + Vulkan 下把同一物理页同时映射为 GPU 本地窗口（窗口 B）与 CPU 可读窗口（窗口 A，如 `pager_vram.rs`），消除 CPU->GPU 拷贝税；Windows WDDM D3D12 不支持为 `CreatePlacedResource` 指定固定 GPU VA，无法复刻该映射；
3. **RADV GFX12 专用 SPIR-V 着色器**：PengVIn 的 `pengvin-gpu/src/d3d12x/` 下大量 `.mesh` / `.comp` / `.glsl` 是针对 RADV 驱动手写的 SPIR-V，与 D3D12 PSO/DXIL 管线不兼容（且替换会作废本地已缓存的 83,565 个 PSO）。

### 2. 尝试跨平台重写的核心机制：`g_frameheap` 每线程 8 KiB 无锁分配器
- **移植内容**：将 `spin_fixes.rs::frameheap`（`+0x3_1E30`）重写迁移到 Windows `vodka`（[pengvin_opts.rs](../apps/larp/src/pengvin_opts.rs) `mod frameheap`）：
  - 去掉原版每次分配中的两次 64 位 `div`（2 次幂与 `0x30` 直接位运算/乘 3）；
  - 对 `<= 1 KiB` 的小块分配采用**每线程、每堆 8 KiB 无锁切片**（`thread_local! PIECES`），只在耗尽时通过一次 `lock cmpxchg` 批量补货 8 KiB；
  - **解决 Hook 冲突**：`frameheap_flip`（`+0x267_84B0`）原本已被 `heap_events.rs` Hook，直接复用现有 `flipping()` 回调里新增 `crate::pengvin_opts::frameheap_on_flip()` 递增 `EPOCH` 失效旧切片，**不重复安装 flip Hook**；溢出时安全回退原版分配函数。
- **隐藏桌面实测（`r74_pengvin_frameheap_real` vs 两组未生效基线 `r71` / `r73`）**：

| 轮次 | `g_frameheap` 分配器 | 同负载均值 FPS（均值 draws） | 稳态中位帧时间 | 稳态 P99 | 稳态 95% 抖动 (`j95`) | 峰值显存 `card_mb` / 换页 | PSO 缓存 |
| --- | --- | --- | --- | --- | --- | --- | --- |
| `r71` | 关闭（原版） | 30.19 fps（8,360 draws） | 27.3 ms | 42.4 ms | 4.33 ms | **12,223 MB**（`moved=0`, `level=0`） | `100.0%` |
| `r73` | 关闭（同二进制基线） | 30.52 fps（8,090 draws） | 26.6 ms | 41.1 ms | **4.17 ms** | **12,244 MB**（`moved=0`, `level=0`） | `100.0%` |
| `r74` | **开启（已确认 placed）** | 30.28 fps（8,061 draws） | 26.6 ms | **40.5 ms** | **4.46 ms** | **12,146 MB**（`moved=0`, `level=0`） | `100.0%` |

- **结论**：移植代码在 Windows 上运行完全稳定、0 崩溃、0 丢绘制，中位帧时/P99 与最佳基线持平（均在 0.3 ms 噪声范围内），但**同 Draw 负载下帧率与 95% 抖动均无实质性提升**（`j95` 4.17–4.33 ms -> 4.46 ms）。这说明 7800X3D 的 3D V-Cache 与原生堆锁在 30 fps 重 GPU 瓶颈场景下，`g_frameheap` 锁争用本身已不构成主要瓶颈。
- **处理**：保留完整移植代码与单测，`LARP_FRAMEHEAP_FAST` 设为默认关闭（传 `1` 开启），当前 `D:\GTA6-PC\vodka-rdna\vodka.exe` 已重新编译部署为默认关闭的干净基线版本。

## 全极高画质（Full Ultra，66 项默认 Ultra 不降画质）引擎层与提交链优化（r79–r91）

### 铁律：不改用户画质、不锁 settings.ini
- 用户明确要求在其自选的完整 `ultra` 预设上通过引擎/运行时层提升 1% Low。严禁为拉高帧数回退或只读锁定 `D:\GTA6-PC\larp-amd\data\7952987A\settings.ini`。

### 踩坑与实测淘汰项（切勿重复开启）
1. **`LARP_PRESENT_MAX_INFLIGHT="4"` 负优化**：`r88` 实测平均 29.14 fps、1% Low 13.54 fps、卡顿 46 次（`INFLIGHT=2` 太紧、`INFLIGHT=3` 在配合 `SUBMIT_AHEAD=1` 时最优）。
2. **`LARP_COPY_QUEUE_TILES="1"` + `LARP_THIN_THREADS="8"` 负优化**：`r86` 实测 1% Low 跌到 13.82 fps、卡顿 28 次（跨队列 fence 乒乓）。保持 `LARP_COPY_QUEUE_TILES="0"`、`LARP_THIN_THREADS="6"`。
3. **DirectStorage 工作线程提权至 `THREAD_PRIORITY_HIGHEST`（移植自 yotikz e877354）在 8C/16T 7800X3D 上负优化**：`r84` 实测 4 个高优先级解压线程在流式突发时抢占主渲染线程，稳态卡顿由 2 次升至 9 次、稳态 1% Low 由 22.83 跌至 19.36 fps。保持 `dstorage` 工作线程 `THREAD_PRIORITY_NORMAL`（`LARP_DSTORAGE_YIELD_MS="4"`）。
4. **`LARP_SEND_AS_PREPARED="1"`（`PARTS=2`）无收益**：`r85` 实测 1% Low 低于关闭时；保持 `LARP_SEND_AS_PREPARED="0"`。

### 本轮有效代码与运行时改动（零画质损失、PSO hit_rate=100.0%）
1. **`crates/larp-gpu/src/descriptor/stage.rs`**：为 `Page` 增加 `held: [AtomicU64; 64]` 占位位图，`sweep()` 只遍历置位槽位而不再扫描整页 4096 项（移植思路自 yotikz `a7499da`），消除长时游戏后提交锁内的 3–45 ms 扫描尖峰。
2. **`crates/larp-gpu/src/copyback/readbacks.rs` + `host.rs`**：回读拷贝尾部原先每帧约 6 次发出全局 `pResource=None` UAV 屏障，改为按源缓冲区去重的精确 `uav_barrier`（`thread_local!` 复用数组，用完立即清空）。
3. **`crates/larp-gpu/src/host/fence_wait.rs`**：`after_signal` 注册内核事件前增加 128 次有界微自旋快路径，信号已就绪时直接跳过 `SetEventOnCompletion`/`WaitForSingleObject` 内核唤醒抖动。
4. **`crates/larp-gpu/src/host.rs` + `fence.rs` 精确 `settle_for_fence(this, value)`**：原先 `SetEventOnCompletion(fence, NULL)` 会拿 `host.submitted` 锁并死等 relay line 里所有新旧 flight 全部落地；改为不拿提交锁，只要目标 `fence` 的值达到 `value` 即提前返回，不再被排在后面的无关 flight 阻塞。
5. **`launcher-config.json` 开启 `"LARP_SUBMIT_AHEAD": "1"`**（位于 `manifest.rs` `RUNTIME_ONLY`，不触发 PSO 重编）+ `"LARP_PRESENT_MAX_INFLIGHT": "3"`：把标题约 40–48 次/帧的 `ExecuteCommandLists`（原在主提交线程花 10–11.7 ms）offload 到独立线程 `larp-submit-ahead`（优先级 HIGHEST），主线程 `ExecuteCommandLists` 只做 list detach（约 2.6 ms）。

### 隐藏桌面全极高画质 A/B 实测对比（`-MoveCamera`）
| 轮次 | 配置/版本 | 原生平均 FPS | 原生整体 1% Low | 平均中位帧时间 | 最差 P99 窗口 | 总卡顿数 | 稳态 1% Low | 显存 / PSO |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| `r79_ultra_baseline` | 初始基线（`INFLIGHT=2`、旧 exe） | `29.66` | `13.75` | `34.1 ms` | `201.9 ms` | `27` | `17.83` | ~11.1 GB，`moved=0` |
| `r83_ultra_code_opt` | `INFLIGHT=3` + `VRS=0` + `ASYNC=0` | `31.46` | `18.05` | `32.3 ms` | `177.2 ms` | `10` | `22.83` | ~11.2–11.5 GB，`hit_rate=100%` |
| `r90_ultra_submit_ahead` | 上述代码重写 + `SUBMIT_AHEAD=1`（80s） | `30.92` | `19.60` | `32.4 ms` | `183.4 ms` | `6` | `22.54`（0 卡顿） | ~11.3 GB，`hit_rate=100%` |
| `r91_ultra_final_confirm` | 同上最终配置（**120s 长稳态**） | **`32.03`** | **`20.85`（较基线 +51.6%）** | **`31.6 ms`** | **`142.4 ms`** | 14（集中于 70–100s 镜头甩动区间） | `22.41` | ~11.0–11.2 GB，`moved=0`，`hit_rate=100%` |

## LSKiller/rdna-input-vram VRAM / RT / Scratch 补丁移植（r93，2027-01-01）

移植自 [`LSKiller/rdna-input-vram`](https://github.com/LSKiller/rdna-input-vram)（均在运行时层，`larp-shader/` 零改动，PSO `hit_rate=100.0%`）：
1. **Patch 31 — DXR 构建层内 Scratch 按录制列表复用**：`Deferred::rt_scratch` 缓存当前列表经 UAV 屏障排序过的 scratch；`record_prepared_chunk_on` 先尝试 `take_rt_scratch(alloc_scratch)`，用毕经 `ordered_rt_scratch(capacity, scratch)` 归还并保持 `keep`，避免同列表多次 BLAS/TLAS 构建重复开辟大块显存。
2. **Patch 28 — 列表 Scratch 双端相向紧凑打包**：`Scratch` 改为 `free: Range<u64>` + `scratch_cut`（256B 对齐常量自前端增长，16B 对齐表字自后端回退），消除常量与 16B 表交错时 4 MiB 块内大量尾部空洞（对照测试 `scratch_streams_meet_exactly_and_preserve_alignment`）。
3. **Patch 29 — 稀疏瓦片分配保持堆顺序**：`Sparse::span` 由 `spares.pop()`（逆序）改为 `spares.into_iter().next()`（正序），并在 `spares` 为空时直接接收 `tiles` 而非 `extend`，使连续块落在同一堆相邻偏移、`coalesce_runs` 合并为单个映射区域。
4. **Patch 25 — 光追实时表 Slab 用满即脱手**：`take_live_slice` 在剩余尾部不足一张最小表时立即把 `LIVE_SLAB` 置为 `None`，使整块 Slab 只随最后引用它的列表结束而释放，不被静态游标持续钉在显存里。

### 与 r92 同口径对比（全极高画质，隐藏桌面 `-MoveCamera`）
- 同取进入大世界后的 **后 10 个非菜单 5 秒窗口**（避开菜单 60 fps 污染）：
  - `r92`：平均 `26.80 fps`，平均 P99 `49.2 ms`（1% Low `20.33 fps`）。
  - `r93`：平均 `26.69 fps`（持平），平均 P99 **`46.1 ms`（1% Low `21.71 fps`，+6.8%）**。
- 帧间平滑度：后段多个窗口 `P99` 降到 `40.4–42.2 ms`、`change from one to the next` 中位 `0.5–0.9 ms`、95% 变化 `2.5–4.2 ms`（极平滑）。
- 显存：`card_mb` 稳定在 `12,552–12,623 MB`，`level=0`、`moved=0`、`kept_mb` 稳定在 `505 MB`，PSO 命中率 `100.0%`。

### r94 (`r94_ultra_cache_reuse`) — 跨帧 RT Buffer 池化实验（负收益，已回滚至 r93）
- **实验内容**：在 `host.rs` 新增跨命令列表/跨帧的 `RT_SCRATCH_SPARE`（上限 16 MiB）与 `rt_uav_recycle`，并将 `rt_scratch`、解码输入缓冲（`decoded inputs`）和实例缓冲（`ray tracing instances`）统一放入该池复用，外加 `PostBuildSpare`（1 MiB 系统内存池）与 64/256 KiB 尺寸对齐桶。
- **隐藏桌面极高画质实测结果（RX 7900 XT，90s `-MoveCamera`）**：
  1. `RayTracing` 显存池占用从 `r93` 的 **448 MB 暴增至 857 MB（+409 MB）**：跨帧缓存 `placed ID3D12Resource` 钉住了十余个 `Kind::CardRt`（每个 32 MiB）堆无法释放归还 Windows，导致 `free_in_layer_heaps_mb` 从 `979 MB` 跌至 `373 MB`，`card_free_mb` 从 `177 MB` 跌至 `32 MB`。
  2. 1% Low / P99 明显变差：`times between presents` 末尾稳态窗口 P99 从 `r93` 的 `40.4–41.5 ms`（极个别 46–59 ms）恶化为连续的 **`62.9 / 71.9 / 72.6 ms`**，帧间抖动 `change median` 从 `0.6–0.7 ms` 升至 `1.1–2.3 ms`，65–73 ms 微卡顿密集出现。
  3. 测试后段发生 **GPU 图形队列停顿（fence=18708, sub=17880，`[mesh ...]` 管线列表）**：卡在等待 `done=18707 / target=18708` 超过 30 秒触发 `LARP_CARD_WAIT_BOUND_S` 超时（未触发 TDR 但画面冻结）。
- **根因与铁律**：
  - **严禁跨帧/跨命令列表池化 `Kind::CardRt` 的 placed `ID3D12Resource`**。`CardRt` 小堆（32 MiB）的回收依赖“整堆所有 piece 同时空闲”才能归还系统；池里随便留一个几 KB–几 MB 的旧缓冲就会永久钉住整块 32 MiB 堆，造成显存碎片化与堆保留量倍增。
  - 跨列表/跨队列复用 UAV 缓冲还会破坏原有基于单列表录制局部性（recording-local）建立的屏障与生命周期假设。
  - **保留 `r93` 的录制局部 `Deferred::rt_scratch`（LSKiller Patch 31）+ 双端 Scratch 打包（Patch 28）** 是安全且有收益的边界。

### r95–r97 CPU 提交与延迟列表（Deferred Lists / Thin Lists）排查与优化（正收益已部署）
- **`LARP_PREP_BREAKDOWN=1` 7 阶段剖析结论**：`submit-ahead` 线程每帧提交准备耗时 5–7 ms，其中 `Execute`（真正调用 D3D12 `ExecuteCommandLists`）仅 `0.40–0.50 ms`，绝大部分在 `Send`（`pieces_send`/`texture_send`/`small_send`/`heap_send` 与各列表遍历，1.6–3.8 ms）和 `Preludes`（0.9–1.1 ms）。即便关闭 `LARP_SUBMIT_AHEAD`（`r96b_no_submitahead`），1% Low 反而更差（`19.75 fps` vs `r93` `21.71 fps`，`mean_thin` 从 `6.42` 升至 `7.33 ms`），证明 **`LARP_SUBMIT_AHEAD=1` 必须保持开启**。
- **严禁开启的参数（负收益 / 已证实踩坑）**：
  - `LARP_OPT_RELEASE_HELD=1` + `LARP_VIEW_STRIPES=1`（`r96a`）：非阻塞 `RELEASING` 锁反复 RECHECK 重跑 + 64 分片开销导致 P99 暴涨至 `60.3 ms`（`1%Low` 跌至 `16.58 fps`）。
  - `LARP_DEFER_LISTS=auto`（`r98`）：自适应控制器在 7800X3D 上几乎判定 `ours=false`（`score_ours_over_titles=0.992`），且在测试末尾触发图形队列 30s 停顿（`target=23371, done=23370`）。
- **保留的 `r95` 干净无显存风险优化（已合入代码）**：
  1. `list/thin.rs`：列表完成时立即 `notify_all()`（先于 COM `Release()` 清理，并行释放引用）+ 有界自旋 `48 -> 256`。
  2. `host.rs`：`DIRTY_OPEN_USES` 脏标记，`take_open_uses` 在无 open-lock 缓冲时免 `deferred` 锁；`run_deferred` 在无 `copies` 时跳过二次加锁。
  3. `texevents.rs`：`QUEUE_NONEMPTY` 原子标记，`texevents::take()` 空队列零加锁直接返回。
  4. `mips.rs` + `host/mip_early.rs`：`OPS_NONEMPTY` 原子标记，`mips::take()` 空队列零加锁直接返回。
- **关键突破：`LARP_DEFER_LISTS` 默认改为关闭（`r97`）**：
  - 原默认开启会拉起 `LARP_THIN_THREADS=6` 个 `ABOVE_NORMAL` 优先级的 `larp-list-*` 翻译线程，与 8 个 `subrender` 渲染线程在 8C/16T（7800X3D）上争抢 SMT 逻辑核，导致每次提交在 `thin_submitted()` 中阻塞等待 `6–12 ms` 的 `thin_wait_ms`。
  - 默认关闭（可通过 `LARP_DEFER_LISTS=1` 显式开启，`auto` 不推荐）并在 `launcher-config.json` 同步 `"LARP_DEFER_LISTS": "0"` 后实测（`r96c` / `r97`，Full Ultra 极高画质，`LarpHiddenBench` 90s `-MoveCamera`）：
    - `thin_wait_ms` 恒为 **`0.0 ms`**（彻底消除 6–12 ms 等待）；
    - `r97` 中位帧时间降至 **`32.24 ms`（中位 31.0 FPS）**，整段平均帧率升至 **`29.71 fps`**（`r93` 为 `36.69 ms` / ~27.5 FPS）；
    - 显存占用 `card_mb` 从 `12,552–12,587 MB` 下降至 **`12,075–12,270 MB`（减少约 350–500 MB）**，`moved=0`，`level=0`，`pipelines=14428`（PSO 命中率 100%），`r96c` 无停顿且全程仅 4 次世界内卡顿（`P99 47.2 ms`）。


## `r99` — 4× XeFG 下每秒 1 次卡顿（1% Low 掉到 9–12 fps）的根因修复（保留 4×，不改 OptiScaler.ini）

- **现象**：前台开启 OptiScaler `dlssg-to-xefg` `InterpolationCount = 3`（4×）后，局内每 ~1.01s 固定出现一次 `dt_ms = 67–116 ms` 尖峰，1% Low 跌到 9–12 fps；而隐藏桌面测试因窗口非聚焦触发 `DLSS-G disabled: window not focused`，此前完全测不到帧生成开启时的卡顿。
- **根因与修复（全部在 `vodka.exe` 本体，不动 `OptiScaler.ini`）**：
  1. `crates/larp-gpu/src/heaps.rs`：`heaps::second()` 原先每 1s 在 Present 线程调 `QueryVideoMemoryInfo` 并锁 `POOLS` 清扫上传堆，且 `retire_uploads` 在 1 槽 channel 满时会在 Present 线程同步 `ID3D12Heap::Release()` 128 MiB 堆。修复：清扫周期改为 5s（`HEAP_SWEEP_MS = 5000`），channel 扩至 4 槽，`Full` 时放入 `OVERFLOW` 由后台 reaper 释放，`Disconnected`/`None` 也走独立后台线程释放，**Present 线程永不阻塞在释放 D3D12 堆上**。
  2. `crates/larp-gpu/src/host.rs`：把 `object_direct_line` / `mip_early::line` / `first_retry::line` 从每 1s 写 stderr 管道移入 5s 块；`should_drain_present` 的 `scene_surge_spike` 收紧为 `prev_draws < 3500 && cur_draws >= 8500`（日常转视角 6500→10220 draws 不再误触 20–35 ms Present 排空）。
  3. 补齐卡顿盲区计时 `inflight_wait_ms` / `adapt_wait_ms` / `submit_wait_ms`，并将 `launcher-config.json` 的 `LARP_PRESENT_MAX_INFLIGHT` 设为 `"4"` 对齐 Streamline 4× 的 `SetMaximumFrameLatency = 4`。
- **隐藏桌面验证（`LarpHiddenBench`，`r99`）**：入世界过渡结束后连续 45s **0 次 hitch**，P99 稳定在 `42.6–51.0 ms`（均值 `45.1 ms`，基础 1% Low 约 `22.2 fps`），中位 `34.1–36.6 ms`，PSO `100.0%`，`moved=0`、`level=0`，主桌面泄漏窗口 `0`。

## 真实桌面 4× XeFG（OptiScaler `InterpolationCount=3`）1% Low 专项排查与最终验收（2027-01-02）

### 1. 根因定位（真实桌面 4× 开启下三线程时间轴归因）
- **排除 GPU / Present / 渲染线程瓶颈**：稳态卡顿帧 `present_ms=0.3–0.4 ms`、`gpu_wait_ms=0.0 ms`、`prep_ms=5.5–6.2 ms`、`land_max_ms=37–38 ms`、`run_phases_ms=26.7–30.4 ms` 全部正常；卡顿帧 `dt_ms=67–76 ms`（约 `12.8–14.5 fps` 原生帧间隔）的唯一来源是**主线程 `frame_game_state_ingame_tick_q`（`game!0x812620`）单帧耗时尖峰 `tick_ms=74.0–82.3 ms`**，渲染线程 `render_gap_ms` 与提交线程 `first_exec_gap_ms` 均只是在等同一段主线程 tick。
- **双快照安全栈采样（`SuspendThread` + `ReadProcessMemory` 2048B ×2，禁用跨恢复 `RtlVirtualUnwind`）**：尖峰发生在游戏原生物理/任务图同步门 `0x5098940`（`0x21b6ca0 -> 0x54267a0 -> ...` 的 `WaitForSingleObject`）及随后的 `0x23cf6a0` Main->Render 握手处，属于游戏自身模拟/流式加载边界的 CPU 尖峰，非 `vodka` 锁、提交或显存换页导致。测试用临时堆栈采集探针已全部移除。
- **两个持久化配置负优化回退（关键修复）**：`docs/RDNA3_PITFALLS_AND_OPTIMIZATIONS.md` 早已记录 `LARP_PRESENT_MAX_INFLIGHT="4"` 与 `LARP_COPY_QUEUE_TILES="1"` 会恶化 1% Low，但用户 `launcher-config.json` 中仍被设为 `"4"` 和 `"1"`。改回 `"3"` 和 `"0"`（并保持 `subrenderWorkers=8`、`LARP_SUBMIT_AHEAD="1"`）后卡顿大幅减少。
- **`LARP_EVEN_PACING=1`（偶数节拍对齐）A/B 实测正收益**：开启后 `LAST_BEGIN` pacing 避免 60Hz 固定 tick 栅格在 36ms 帧时间边界产生的相位滑动，已写入 `launcher-config.json` `customEnv`。

### 2. 真实桌面 4× XeFG 实测对比（`subrenderWorkers=8`、`OptiScaler.ini` `InterpolationCount=3` & `Tweaks=true` 全程不变）
| 测试轮次 | 关键配置 | 稳态原生平均 FPS | 中位帧时间 | 平均 P99（原生基础帧 1% Low） | 最大 P99 | 稳态卡顿数 | 4× XeFG 验证 |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| `STACK4_4x` / `STACK5_4x`（优化前） | `INFLIGHT=4`、`COPY_QUEUE_TILES=1` | ~26 fps | 37–39 ms | `47.1–55.3 ms`（`18.07–21.25 fps`） | `73.2–120.9 ms` | `4–12` | 开启（3） |
| `AB_INFL3_CQT0_4x` | `INFLIGHT=3`、`COPY_QUEUE_TILES=0` | `26.85` | `37.2 ms` | `45.1 ms`（`22.17 fps`） | `61.7 ms` | `1` | `DLSSG_4X_EVENTS=2` |
| `AB_EVEN_PACING_4x` | 上述 + `LARP_EVEN_PACING=1` | **`27.79`** | **`36.0 ms`** | `41.0 ms`（`24.36 fps`） | `55.3 ms` | `1` | `DLSSG_4X_EVENTS=2` |
| **`FINAL_CLEAN_4x`（最终干净版验收）** | 持久化配置、无临时诊断代码、无任何环境变量覆盖 | **`27.17`** | **`36.8 ms`** | **`40.1 ms`（`24.94 fps`，折合 4× 输出约 100 fps）** | **`46.6 ms`** | **`0`** | `DLSSG_4X_EVENTS=2` |

- **铁律再次确认**：`subrenderWorkers=8` 不可改为 `6`（`AB_SUB6_4x` 实测 `run_phases_ms` 由 `28 ms` 升至 `34–40 ms`、稳态卡顿增至 `7` 次）；`LARP_PRESENT_MAX_INFLIGHT` 保持 `"3"`、`LARP_COPY_QUEUE_TILES` 保持 `"0"`；显存 `card_mb` 峰值约 `12.2 GB`（`moved=0`、`level=0`、PSO `hit_rate=100.0%`），全程 0 掉驱动/0 TDR，用户画质 `settings.ini` 未锁只读且未降档。
