# vodlka-7000series

[English](README.md) · **简体中文**

面向 **AMD Radeon RX 7000 系列（RDNA 3，RX 7900 XT 深度实测）** 的 `vodka-rdna` 高性能兼容层优化分支。

本仓库基于 `VGLALALA/vodka-rdna`（v1.33）与 `skuza-oss/vodka`、`LarpCity/larp` 分支演化而来，专注于在 RDNA 3 显卡上解决：
1. 原版在 RX 7900 XT 上的 GPU 死锁（无 TDR 假死 / `0x887A0005` / `0x887A0006`）、高负载下 XeFG 4x 帧步调雪崩；
2. WDDM 显存预算触顶导致的纹理换页（9.9 fps 悬崖）与长时间游玩后 1% Low 帧崩盘；
3. 高 Draw 街区（8,000–11,000 draws/frame）下 CPU 录制争用、光追实例表二分查找与全局屏障停顿。

> [!IMPORTANT]
> - **开源协议与版权声明**：本仓库遵循上游 `GPL-3.0-or-later` 开源许可证（见 [LICENSE](LICENSE)）。
> - **不包含任何受版权保护的游戏内容**：本仓库不含游戏本体、游戏代码/资产、存档、着色器缓存（PSO/`.larp-cache`）或任何专有 SDK 二进制文件（OptiScaler、dlssg-to-xefg、Streamline、DLSS、FidelityFX 等均不内置）。
> - **完全剥离所有第三方游戏 Mod**：本项目**不包含**、也不捆绑任何第三方人物外观、剧情辅助、菜单或插件类 Mod（所有游戏侧插件与 Mod 目录均已完全剥离）。本项目仅包含底层的 Xbox Series -> Windows D3D12 兼容层源码与构建脚本。

---

## 目录

- [实机长时间游戏帧率表现（非短测数据）](#实机长时间游戏帧率表现非短测数据)
- [相比原版 `vodka-rdna v1.33` 的主要改动](#相比原版-vodka-rdna-v133-的主要改动)
- [社区引用、PR 移植与致谢](#社区引用pr-移植与致谢)
- [已验证踩坑记录（重要！）](#已验证踩坑记录重要)
- [推荐配置参数](#推荐配置参数)
- [从源码编译](#从源码编译)

---

## 实机长时间游戏帧率表现（非短测数据）

> **数据来源声明**：以下所有数据均直接提取自本机真实游玩时的 `logs/launcher.log` 与 `logs/launcher.log.1`（每条 FPS 行代表连续 5 秒窗口的实测统计，帧间隔中位数 / P99 / 抖动来自 `times between presents over N frames`），**不使用自动化几十秒短测基准数据**。

### 测试平台与公共环境
- **显卡**：AMD Radeon RX 7900 XT（20 GB GDDR6，RDNA 3）
- **处理器 / 内存**：AMD Ryzen 7 7800X3D（8 核 16 线程）/ 48 GB DDR5
- **系统 / 驱动**：Windows 11 26200 / Adrenalin 显卡驱动 `32.0.32031.5009`
- **输出与插帧**：输出分辨率 **`3840×2160`（4K）**，硬件光追开启（`LARP_RT=hardware`，`rt_directional_shadows=low` / `rt_local_shadows=low`），外部插帧栈为 **OptiScaler + `dlssg-to-xefg` `build-29`（XeFG 1.3.1，RDNA 3 硬件 WMMA 路径）4 倍插帧（4x）**，超分器为 Cyboman FSR 4 调优版。
- **帧数说明**：
  - **原生帧（Base FPS）**：游戏引擎实际渲染的逻辑帧率（不含插帧）。
  - **4x 估算输出帧（Output FPS）**：开启 XeFG 4x 后显示器实际看到的近似帧率（约为原生 Base FPS 的 3.8–4.0 倍，实际输出由 `sl.dlss_g` / XeFG Present 统计）。
  - **原生 1% Low（换算自 P99）**：按 5 秒窗口的帧间隔第 99 百分位（`P99 ms`）换算 `1000 / P99_ms`。

| 场景与画质档位 | 超分模式（内部渲染分辨率） | 实玩时长 / 采样窗口 | 平均 Draws | 原生平均 FPS | 4x 估算输出 FPS | 中位帧时间 | 平均 P99（原生 1% Low） | 帧间 95% 抖动 | 峰值 `card_mb` / 换页情况 |
| --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | --- |
| **主机默认自定义档**（类 Ultra + RT，含原生 Special-4 水体/体积雾） | Quality（`2560×1440` -> `4K`） | **11.8 分钟**（142 个窗口） | 6,271 | **25.99 fps**（轻载 `29.66` / 重载 `22.89`） | ~`104 fps` | 37.4 ms | 51.8 ms（**19.31 fps**） | 8.4 ms | 14,422 MB（`moved=216`，`level=0`） |
| **调优 High 档**（`volumetrics`/`water` 拉回 `high`、LOD/裁剪收紧，VRS 关） | Balanced（`2224×1248` -> `4K`） | **26.3 分钟**（316 个窗口） | 6,798 | **29.00 fps**（轻载 `33.90` / 重载 `26.80`） | ~`116 fps` | 34.9 ms | 48.6 ms（**20.58 fps**） | 9.0 ms | 13,775 MB（`moved=0`，`level=0`） |
| **调优 High 档 + 全套死锁修复与屏障优化后**（DxcCache 裁剪已启用） | Balanced（`2224×1248` -> `4K`） | **40.0 分钟连续游玩**（480 个窗口） | 6,190 | **27.96 fps**（轻载 `31.19` / 重载 `25.55`） | ~`112 fps` | 36.1 ms | **46.2 ms（21.65 fps）** | **5.9 ms**（极稳） | 13,828 MB（`moved=0`，`level=0`） |
| **同上调优 High 档 · 高密度重型街区 / 警匪追逐段**（峰值 10,890 draws/frame） | Balanced（`2224×1248` -> `4K`） | 连续 3.4 分钟重负载段（41 个窗口） | 8,788 | **24.58 fps**（重载均值 `23.79`） | ~`98 fps` | 41.3 ms | 53.2 ms（**18.80 fps**） | **5.8 ms** | 13,016 MB（`moved=0`，`level=0`） |

**补充说明：**
1. **为什么 40 分钟连续游玩的 P99 和抖动最好？** 因为这一局开启了我们最新的 `scene_surge_spike` 陡增预排空、精确窄同步屏障、DxcCache 工作集裁剪（`redline a8668af`）与批量化屏障/`RwLock` 优化。95% 帧间变化只有 `5.9 ms`，没有开 VRS 时的 `11.1 ms` 抖动尖峰。
2. **显存安全线**：RX 7900 XT 物理显存 20 GB，但在 Windows WDDM 下的 DXGI 可用显存预算仅约 **16.5 GB**。一旦层内 `card_mb` 逼近 `14,800 MB` 再叠加 XeFG 切回游戏时的突发显存分配（约 `0.75–0.9 GB`），就会触发 WDDM 换页掉到 9.9 fps。本分支默认将 `LARP_CARD_BUDGET_MB` 固定在 `15200`（目标线 `14,725 MB`），长局稳态 `card_mb` 保持在 `12.0–13.8 GB`，全程 `level=0`（0 显存压力降级）。
3. **刚进游戏的预热期（1% Low 短暂波动属正常现象）**：每次刚加载存档、刚进入 3D 游戏世界（或从主菜单/暂停菜单切回大世界）的最初 **10–30 秒** 内，引擎正在集中流式加载街区几何体与高精度纹理、首次提交一批尚未录制的命令列表，同时外部插帧（OptiScaler / XeFG 4x）也在重新同步 CPU/GPU 帧节奏。此阶段日志里的 **1% Low 帧率会暂时偏低或忽高忽低**（常伴随几次 `thin_wait_ms` / 首次 `Present` 尖峰），**等待一小段预热时间（约半分钟）后就会自行恢复平稳**。上表中的 1% Low 均取自跑稳后的长局统计；判断本分支是否退化也请以预热完成后的长局数据为准，不要用刚进门前几秒的瞬时值。
4. **脱敏实测日志存档**：上表对应的真实长时间游玩原始遥测行（含每 5 秒 `draws/frame`、CPU 准备耗时、`times between presents` 帧间隔中位/P99、以及 `card memory summary` 的 `card_mb` 显存占用与各池分布、`moved`/`level` 换页指标）已脱敏精选存档在 [`docs/logs/rx7900xt_4k_gameplay_sanitized.txt`](docs/logs/rx7900xt_4k_gameplay_sanitized.txt)（已去除全部本地路径、用户名与任何第三方 Mod 日志行，方便核验与复测对照）。

### 全极高画质（Full Ultra，零画质降级）引擎级重写（`v1.33-rdna3.1` 新增）

针对玩家**自由选择完整 66 项 `ultra`（极高）画质**（不修改、也不只读锁定用户的 `settings.ini`，仅在兼容层用 `LARP_VRS=0`、`LARP_ASYNC_COMPUTE=0` 屏蔽引发抖动的子项）的场景，本轮新增了四项底层重写：
1. **免锁精确 Fence 唤醒 `settle_for_fence(fence, value)`**（`host.rs` + `fence.rs`）：原版在 `SetEventOnCompletion(fence, NULL)` 时会拿全局提交锁并死等 relay 队列里**所有**新旧 flight 排空，导致 fence 从 GPU Signal 到 CPU 侧可见延迟高达 `20–53 ms`、每帧 8 次触发主线程 `Sleep(13–16 ms)` 轮询。现改为不拿提交锁、目标 fence 一达到期望值立即返回。
2. **提交预取线程 `"LARP_SUBMIT_AHEAD": "1"` + `"LARP_PRESENT_MAX_INFLIGHT": "3"`**：将每帧约 `40–48` 次 `ExecuteCommandLists`（主提交线程原耗时 `10–11.7 ms`）交给独立高优先级线程 `larp-submit-ahead`，游戏线程仅做列表摘取（约 `2.6 ms`）。该项位于 `manifest.rs` 的 `RUNTIME_ONLY`，**不会使 PSO 缓存失效（命中率 100%）**。
3. **描述符页占用位图清扫**（`descriptor/stage.rs`，思路参考 `Kosko4578/yotikz` `a7499da`）：`sweep()` 通过每页 64 位占位掩码只遍历已占用槽位，不再遍历每个非空页的全部 4,096 个表项，消除长时间游玩后提交锁内 `15–45 ms` 的清扫尖峰。
4. **回读尾部精确 UAV 屏障**（`copyback/readbacks.rs`）与 **Fence 有界微自旋**（`fence_wait.rs`）：去掉每帧约 6 次全局 `pResource=None` UAV 屏障，并将中继线程 `after_signal` 进内核事件等待前加 128 次有界自旋快路径。

**全极高画质隔离隐藏桌面 A/B 验证**（`3840×2160`、不锁画质，80–120 秒自动转动镜头 `-MoveCamera` 测试；脱敏遥测日志见 [`docs/logs/rx7900xtx_4k_ultra_r91_sanitized.txt`](docs/logs/rx7900xtx_4k_ultra_r91_sanitized.txt)）：

| 测试轮次 | 引擎 / 运行参数（全部为全极高画质） | 原生平均 FPS | 原生整体 1% Low | 中位帧时间 | 最差窗口 P99 | 总卡顿数 | 稳态 1% Low | 峰值 `card_mb` / PSO 命中率 |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | --- |
| `r79` 基线 | `INFLIGHT=2`、旧二进制 | `29.66` | `13.75 fps` | `34.1 ms` | `201.9 ms` | `27` | `17.83 fps` | 11,191 MB（`moved=0`） |
| `r83` 运行参数 | `INFLIGHT=3`、`RT_COMPACT=4`、`VRS=0`、`ASYNC=0` | `31.46` | `18.05 fps` | `32.3 ms` | `177.2 ms` | `10` | `22.83 fps` | 11,512 MB（`hit_rate=100%`） |
| `r90` 本轮重写 | 上述代码重写 + `SUBMIT_AHEAD=1`（80 秒） | `30.92` | `19.60 fps` | `32.4 ms` | `183.4 ms` | `6` | `22.54 fps`（**稳态 0 卡顿**） | 11,363 MB（`hit_rate=100%`） |
| **`r91` 最终确认（120 秒）** | 最终版代码 + `SUBMIT_AHEAD=1` | **`32.03`** | **`20.85 fps`（较基线 +51.6%）** | **`31.6 ms`** | **`142.4 ms`** | `14`（甩镜头峰值段） | `22.41 fps` | 11,245 MB（`moved=0`，`hit_rate=100%`） |

---

## 相比原版 `vodka-rdna v1.33` 的主要改动

以下为在本仓库提交历史中落地的工作。我们严格区分**本项目自主重写/原创工作**与**社区 PR / 兄弟分支引用移植**。

### 一、本项目自主重写与原创优化（自研工作）
1. **RDNA 3 D3D12 屏障与 UAV 精确化重写**（提交 `c55bb0b`, `e552d1a`, `b4d7669`）
   - 原版 `title_transition` 对所有旧式纹理状态切换硬编码 `SYNC_ALL / ACCESS_COMMON`，迫使 GPU 每次切换 RT/DS/SRV/COPY 都排空全部管线阶段并刷全缓存。
   - 新增 `state_sync_access` 与 `layout_sync_access` 精确映射各资源状态的 `(sync, access)`（混合/未知状态安全回退 `COMMON`）；将 `Prelude` 填充、回读上传、常量池写入与 RT 尺寸压缩回写处的全局 `pResource=None` UAV 屏障改为**逐资源精确 UAV 屏障**；所有临时屏障数组改用 `thread_local!` 零堆分配复用。
2. **光追 `INSTANCES` 实例表 O(1) GPU 哈希表与顶点向量化重写**（提交 `93ff716`）
   - 原版 TLAS 构建前的 `INSTANCES` 与 `INSTANCES_PTLAS` 计算着色器要在存活 BLAS 表里做 `O(log N)` 二分查找（数千 BLAS 时产生大量随机显存访问）。
   - 改为 CPU 侧生成 2 次幂开放寻址哈希表（装载因子 <= 0.5），GPU 端单次 `Load4` 平均命中；将 `TRIANGLES` 顶点/索引拷贝着色器重写为向量化指令；将多次 `PreludeSends` 合并进单个开启的命令列表。
3. **RX 7000 + 外部 XeFG 4x 防死锁与防帧步调雪崩体系**（提交 `f2dee0a`, `fb9f83c`, `decac36`, `0638007`, `0e57b34`, `2233f85`）
   - **`LARP_PRESENT_MAX_INFLIGHT=2`** 与 **`PRESENT_SLOW_MASK`**（8 帧位掩码捕获 3x/4x/6x 慢帧雪崩），解决 XeFG 外部帧生成共用图形队列时提交队列无限堆积。
   - **`should_drain_present` 分级有界预排空**：不仅识别菜单回 3D（`<2500 -> >=4500` draws），更针对任务室内转街区的 **`scene_surge_spike`**（`cur_draws >= 6500 && cur_draws >= prev_draws + 3000`）执行最长 35 ms 的有界排空，避免 Streamline `sl.dlss_g.dll` 的 GPU 围栏 `Wait` 超时卡死（解决了 `2,737 -> 9,066` draws 导致的 30 秒 `CardWait` 假死锁死）。
   - 跨队列死锁免锁快照（>5s / >30s `fence_wait` 时记录各队列卡点）、TLS 分配 `VirtualQuery` `MEM_FREE` 回退扫描（`2233f85`）、燃烧植被像素着色器 `AMD_UNSAFE_KILLS_GO_ON` 防 `0x887A0006` TDR（`29972be`）。
4. **WDDM 16.5 GB 显存边界与长时间稳定性加固**（提交 `c301d53`, `e4b80c5`, `eebd279`）
   - 修复原版只裁剪部分显存堆类型的问题，对 `Card`、`CardTilesFixed`、`CardRt` 统一记录 `empty_since` 并在压力下统一紧急裁剪空闲堆（防止囤出 2 GB 空闲堆把 XeFG 挤到换页悬崖）。
   - 支持 `LARP_CARD_BUDGET_MB` 环境变量，并通过长局实测推翻 `keptMipsMb=1024` 的虚假高收益，定稿 `keptMipsMb=512` + `LARP_RT_LARGE_BLOCKS=0` + `LARP_RT_CARD_HEAP_MB=8` 防长时间显存碎片压缩风暴。
5. **CPU 编译与多线程热路径优化**（提交 `b4fef6f`, `b2b92a3`, `b4d7669`）
   - Zen 4 编译参数调优；`objdirect`（`LARP_OBJECT_DIRECT=1`）锁拆分并移除热路径 `blake3` 哈希计算；`list/thin.rs` 进入 `Condvar` 睡眠前增加 48 次短自旋消除微任务内核切换；`descriptor.rs` 中描述符缓冲修改集合使用 `FastSet` 跳过全局 `buffers` 锁。
   - 可选 RDNA 3 特性（默认关闭以免误触）：`LARP_CREATE_NOT_ZEROED`（写前读堆跳过零初始化）与 `LARP_VRS`（硬件 VRS Tier 2 转发，实测与 XeFG 4x 叠加会增大抖动，故默认 `0`）。
6. **工程级踩坑与回归测试档案**（`docs/RDNA3_PITFALLS_AND_OPTIMIZATIONS.md`）
   - 记录了十多项在 RX 7900 XT 上实测验证过的坑与解决方案（如 `Fsr4GpuSupport` 设为具体数值导致失去 WMMA 路径、`build-30` XeFG 内核退化、`keptMipsMb=1024` 显存囤积风暴、`thin=8` 线程争用等），供社区继续维护参考。

### 二、社区 PR、兄弟分支与参考项目引用（明确致谢）

| 来源 | 引用的 PR / 提交 | 在本分支中的作用与备注 |
| --- | --- | --- |
| **上游基线** | `LarpCity/larp`、`skuza-oss/vodka`、`VGLALALA/vodka-rdna`（v1.33） | 兼容层、HLE、D3D12 翻译层与启动器的主体代码基础（GPL-3.0-or-later）。注：原版 `VGLALALA/vodka-rdna` 仓库后续被 DMCA 下架（HTTP 451），本分支保留完整源码溯源。 |
| **`VGLALALA/vodka-rdna` / `LarpCity` PR** | `#26`、`#27`、`#28`、`#36`、`#48`、`#49`（仅安全部分）、`#58`、`#62`、`#213`、`#452`、`#453`、`#454`、`#456`、`#459`、`#460`、`#461` | 显存压力恢复防抖与弹性预算、16 MiB 8x8 GPU detile 与 mip 屏障、DirectStorage 批量读取及事件驱动 Condvar 让出（`LARP_DSTORAGE_YIELD_MS=4`）、RDNA 3 CardRt 与预构建 BLAS 压缩、异步 `larp-log` 后台 stderr 写入、PR #62 demand-zero mip 读缓冲（`LARP_MIPS_DEMAND_ZERO=1`）、多 worker early mip、TLAS 可见性屏障与分页死锁防护等。 |
| **`LarpCity` 上游补丁与提交** | `#2864`、`#3577`、`#4088`、`#4173`、`#4176`、`e8b3277` | 按列表缓存 draw 堆表、小上传散射/分片脏追踪 `objdirect`、64 路条带锁并行堆供给（512B 标记）、跨 Present 队列的两阶段视图槽位回收等。 |
| **[`xSavunBeyHD/redline`](https://github.com/xSavunBeyHD/redline) 与 [`Kosko4578/yotikz`](https://github.com/Kosko4578)** | `redline a8668af`<br>`redline b7d7695`（源自 `yotikz c665af67`）<br>`redline b87905a` + `7192ce1`（源自 `yotikz 270da16c`）<br>`redline 4e62136`<br>`yotikz a7499da` | 1. AMD `DxcCache` / `DxCache` 冷着色器缓存工作集裁剪（默认开启，可用 `LARP_DRIVER_CACHE_TRIM=0` 关闭）与 PSO `hit_rate` 汇总日志；<br>2. 旧式纹理屏障按 `ResourceBarrier` 调用合并批处理（**由本项目二次改写为兼容本地窄同步范围 `state_sync_access` 且零 `Vec` 分配**）；<br>3. 描述符 `VIEWS` 表 `Mutex` -> `RwLock` 共享读快路径；<br>4. `frame.rs` 接入 Windows `CREATE_WAITABLE_TIMER_HIGH_RESOLUTION`（250 µs 自旋尾，降级 1500 µs）；<br>5. 描述符页占用位图思想（由本项目基于自有 `Page::live` 机制独立改写实现）。 |
| **未内置的外部运行时组件（仅搭配推荐）** | [`optiscaler/OptiScaler`](https://github.com/optiscaler/OptiScaler)<br>[`FakeMichau/dlssg-to-xefg`](https://github.com/FakeMichau/dlssg-to-xefg)<br>[`zgauthier2000/fsr4-shader-performance-overrides`](https://github.com/zgauthier2000/fsr4-shader-performance-overrides) | 本分支使用的外部超分/插帧方案。**这些二进制文件不包含在本仓库中**，请前往各自官方仓库按各自许可证下载。在 RX 7900 XT 上推荐使用 `dlssg-to-xefg` **`build-29`** 搭配 Cyboman FSR 4 调优版与 OptiScaler。 |

---

## 已验证踩坑记录（重要！）

以下选项**千万不要乱开**（均已在 RX 7900 XT 上复现过翻车并写进工程档案）：

1. **`LARP_VRS` / `vrs_enabled` 必须保持关闭（`0` / `off`）**
   实测 VRS Tier 2 开启后叠加 XeFG 4x，帧间抖动 95 分位从 `6.7 ms` 暴涨至 `11.1 ms`（+66%），重载下 P99 达到 `65 ms`，直接导致 1% Low 掉到 10 fps 左右。
2. **`Fsr4GpuSupport` 必须保持 `auto`（OptiScaler.ini）**
   不要手动写 `3` 或任何数字！否则 OptiScaler 会改用自定义 `IAmdExtD3DDevice8` 包装器，导致 XeFG 从 AMD 硬件 WMMA（`WaveMatrices=2` / `AmdIntrinsics`）掉到慢速通用路径，帧率掉 40–50%。
3. **`LARP_PTLAS=0`（严禁开启持久化 TLAS）**
   PR #49 的 `PERFORM_UPDATE` 持久化 TLAS 在 Windows AMD 驱动上会触发 `0x887A0006` 设备移除。
4. **`dlssg-to-xefg` 不要盲目追新到 `build-30` / `build-31`**
   `build-30` 引入的低分辨率 MV/深度四分格与上下文重建在 RX 7900 XT 4K 4x 下会让 kernel 创建时间从 `6 ms` 暴涨到 `576 ms`，P99 恶化至 `40–52 ms`。实测最稳仍是 **`build-29`**。
5. **不要开启 `LARP_HEAP_DIRECT=1`、`LARP_TEXHEAP_FAST_PLACE=1`、`LARP_LARGE_TILE_HEAPS=1`**
   前两个分别导致 RDNA 3 GPU 耗时增加 6–10 ms 和绕过显存余量检查导致爆显存挂死；最后一个会预扩张空闲大瓦片堆囤积显存。
6. **配合 `SUBMIT_AHEAD=1` 时保持 `LARP_PRESENT_MAX_INFLIGHT="3"`，不要开 `"4"` 或 `COPY_QUEUE_TILES="1"` / `THIN_THREADS="8"`**
   全极高画质 A/B 实测：`INFLIGHT=4`（`r88`）卡顿暴增至 46 次、1% Low 跌到 13.54 fps；`COPY_QUEUE_TILES=1` + `THIN_THREADS=8`（`r86`）引发跨队列 fence 乒乓（卡顿 28 次、1% Low 13.82 fps）。另外把 DirectStorage 解压线程提到 `THREAD_PRIORITY_HIGHEST` 会在 8C/16T（7800X3D）上抢占主渲染线程导致稳态卡顿增加（`r84` 实测回滚）。

---

## 推荐配置参数

### 1. 关键环境变量（参考 `launcher-config.json` 的 `customEnv`）
```json
{
  "LARP_AMD_FAST_FP": "1",
  "LARP_RT": "hardware",
  "LARP_RT_FAST_TRACE": "all",
  "LARP_RT_COMPACT_MOST": "4",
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
  "LARP_MIPS_FRAME_MAX": "8",
  "LARP_MIPS_DEMAND_ZERO": "1",
  "LARP_DSTORAGE_YIELD_MS": "4",
  "LARP_OBJECT_DIRECT": "1",
  "LARP_THIN_THREADS": "6",
  "LARP_SUBRENDER_WORKERS": "6",
  "LARP_SUBMIT_AHEAD": "1",
  "LARP_SEND_AS_PREPARED": "0",
  "LARP_PRESENT_MAX_INFLIGHT": "3",
  "LARP_SLOT_PACE": "1",
  "LARP_VRS": "0",
  "LARP_CREATE_NOT_ZEROED": "0",
  "LARP_PTLAS": "0"
}
```

### 2. `settings.ini` 推荐画质项（4K 输出 + Balanced 超分）
- `[picture]`：
  - `upscaler = fsr`
  - `upscaler_mode = balanced`（内部渲染 `2224×1248` -> 4K；追求更锐画面可用 `quality`）
  - `draw_scale = 80%`、`traffic_density = 75%`、`crowd_density = 75%`
  - `motion_blur = off`、`frame_generation = off`（原生插帧关闭，交由外部 XeFG 4x）
  - `vrs_enabled` 不设置（或确保 `[untested]` 中 `vrs_enabled = off`）
- `[untested]`：
  - `volumetrics_quality = high`、`water_quality = high`（把主机原生的 Special `4` 拉回 `high`，省显存且减少水面开销）
  - `reflection_quality = low`、`rt_directional_shadows = low`、`rt_local_shadows = low`、`rt_dynamic_shadows = off`
  - `mirror_quality = high`

---

## 从源码编译

环境要求：
- Windows 10/11 x64，安装 Visual Studio 2022 C++ 桌面开发工具链（MSVC）。
- 安装 Rust stable 工具链（仓库含 `rust-toolchain.toml`）。

构建命令（PowerShell）：
```powershell
git clone https://github.com/lyx178238820-source/vodlka-7000series.git
cd vodlka-7000series
cargo build --release -p larp
```
编译完成后，主程序生成在 `target\release\vodka.exe`（或 `larp.exe`，取决于 Cargo target 名称）。

运行前你需要准备**你自己的**游戏目录以及对应运行库（Agility SDK、FSR DLL 等，可通过上游 `scripts/get-runtimes.ps1` 下载校验），并把编译出的 `vodka.exe` 放到运行目录中。首次运行 PSO 编译耗时较长（取决于 CPU 性能约 10–25 分钟），编译完成的管线会缓存在本地，后续启动通常在 1 分钟内进入。

---

## License & Credits

- 本项目基于 **GPL-3.0-or-later** 许可发布，完整条款见 [LICENSE](LICENSE)。
- 再次感谢所有上游作者与社区贡献者：`LarpCity/larp` 团队、`skuza-oss`（VODKA）、`VGLALALA`（vodka-rdna）、`xSavunBeyHD`（redline）、`Kosko4578`（yotikz）、以及所有提交过 PR 与测试反馈的社区成员。
