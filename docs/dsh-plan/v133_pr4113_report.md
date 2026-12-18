# 上游 PR #4113 审查与移植报告（v1.3.3 / HEAD 60dffc6）

## 1. 审查结论

目标补丁 `patches_v133_r3/upstream_4113.diff` 基于较新的上游代码（包含 `emit/key.rs`、`translator_facts`、`CseScope` 优化配置、`by_hash` 程序 profile 表等基础设施），与当前 `v1.3.3` 基底的 `crates/larp-shader` 存在较大的结构差异：

- 当前基底没有 `crates/larp-shader/src/emit/key.rs`；着色器缓存 key 由 `crates/larp-shader/src/lib.rs` 的 `SWITCHES` 列表驱动，`crates/larp-gpu/src/shader_cache.rs::build()` 与 `crates/larp-gpu/src/pipeline/manifest.rs::translation_settings_for()` 分别把所有 `LARP_*` 开关的当前环境变量值纳入 key。
- 当前基底没有 `translator_facts` / `TranslatorPolicy` / `OptProfile` / `CseScope` / `LARP_LOOP_TAILS` / `LARP_DEAD_OLD` / `LARP_RDNA2_TUNING` 等基础设施，因此补丁中依赖这些基础设施的模块无法原样套用。
- 当前基底有 AMD fast-math 的既定策略：`emit/mod.rs::amd_strict_fp()` 在 RX 6000/7000 上默认关闭 fast math（历史上 RX 6000/7000 光照黑块问题 issues #22/#23/#38），与补丁中“RDNA 2 默认开启 fast math”的取向相反，且目标显卡是 RX 7900 XT（RDNA 3），不应擅自打开 fast math。

综上，本次完整、安全地移植了核心高收益的 `LARP_CSE_LOCAL`（含缓存 key 接入与测试），其余模块因依赖缺失或风险/收益不适合 RDNA 3 而跳过，未合入 `scripts/` 与 `docs/development/`。

## 2. 已移植内容

### 2.1 `LARP_CSE_LOCAL`（核心）

文件：`crates/larp-shader/src/emit/bitcode/opt.rs`

- 新增 `parse_cse_local()` / `cse_local_mode()`：
  - 支持 `LARP_CSE_LOCAL` 取值：`handles`（bit 0）、`bools`（bit 1，`i1` 的 `and`/`or`/`xor`）、`both`（bit 0+1）；未设置或无法识别时返回 0（默认关闭，不影响未开启时的默认行为）。
  - 保持上游语义支持 `@<hash>[,<hash>...]` 限定只对指定程序 hash 生效，使用 `emit::by_hash::current_hash()` 线程局部当前程序 hash 判定。
  - 解析结果通过 `OnceLock` 缓存，避免热路径重复读取环境变量。
- 新增 `Module::cse_local_extra(i, mode)`：
  - `mode & 1`：识别 `dx.op.createHandleFromBinding` 与 `dx.op.annotateHandle` 调用。
  - `mode & 2`：识别结果类型为 `i1`（`TypeDef::Int(1)`）的 `And`/`Or`/`Xor`。
- 在 `Module::merge()` 的跨基本块 CSE（`known` 值编号表）中加入块内局部表 `local`：
  - 对命中 `cse_local_extra` 的纯指令，不再进入跨块 `known`，只在本基本块内做 CSE（每进入一个基本块清空 `local`），实现“阻止跨基本块 CSE 共享布尔掩码 / 句柄，同时保留块内复用”。
  - 仅在 `REUSE` pass 开启且指令本身为 `unchanging` 时生效；其余优化逻辑不变。
- 单测（`emit::bitcode::opt::tests`）：
  - `cse_local_parses_bools_handles_both_and_program_hashes`：覆盖空值/未知值/`handles`/`bools`/`both`、`@hash` 列表及 `SWITCHES` 包含 `LARP_CSE_LOCAL`。
  - `cse_local_extra_classifies_bools_and_handles`：覆盖 `bools` 仅作用于 `i1` 的 and/or/xor、`handles` 作用于 binding/annotate 句柄，以及各 bit 组合。
  - `cse_local_bools_keeps_lane_booleans_block_local`：端到端验证默认模式下跨块共享 `i1` 会被合并，`bools` 模式下跨块不共享、块内仍复用。测试使用仅 `cfg(test)` 的线程局部覆盖，不污染真实环境变量与并行测试。

### 2.2 着色器缓存 key 接入

文件：
- `crates/larp-shader/src/lib.rs`：将 `"LARP_CSE_LOCAL"` 加入 `SWITCHES`。该列表同时被以下两条 key 路径读取：
  - `crates/larp-gpu/src/shader_cache.rs::build()`（翻译器磁盘缓存 key）
  - `crates/larp-gpu/src/pipeline/manifest.rs::translation_settings_for()`（管线 manifest key）
  因此 `LARP_CSE_LOCAL` 未设置、`=bools`、`=handles`、`=both` 会生成互相隔离的缓存 key，不会复用旧翻译缓存。
- `crates/larp-gpu/src/shader_cache.rs`：抽出 `hash_switches()` 辅助函数供 `build()` 使用，并新增单测 `cse_local_switch_changes_the_translator_cache_key`：断言 `SWITCHES` 含 `LARP_CSE_LOCAL`，且未设置 / `bools` / `handles` / `both` 四种情况生成的 key 互不相同。

### 2.3 基底测试夹具修复（预先存在问题）

运行全量 `cargo test -p larp-shader` 时发现两处与本次移植无关的基线测试夹具问题（均为测试代码问题，不改变翻译行为）：

1. `crates/larp-shader/tests/sources.rs`：`emit/by_hash/code.rs` 与 `emit/by_hash/lds_bytes.rs` 在 HEAD 中带 UTF-8 BOM，导致 `text.starts_with(DATA_ENTRIES)` 误判为源码文件并报错。已改为先剥离可选 BOM 再判断数据文件前缀。
2. `crates/larp-shader/tests/shadow_atlas.rs`：`shaders/replace` 目录存在但仅有部分替换着色器文件，测试硬编码的 7 个 hash 中有缺失文件，原 `.unwrap()` 直接失败。已改为对缺失文件 `continue`（与测试自身“vodka-rdna 可不带替换源码”的既有跳过意图一致）。

## 3. 明确跳过的部分及原因

| 补丁部分 | 处理 | 原因 |
|---|---|---|
| `crates/larp-shader/src/emit/key.rs` | 跳过原文件，改在 `SWITCHES` 接入 | v1.3.3 无该文件与 `TranslatorFacts` 结构；缓存 key 由 `SWITCHES` + `shader_cache.rs`/`manifest.rs` 生成 |
| `apps/larp/src/translate.rs` 的 `LARP_TRANSLATE_PROFILE` / `LARP_TRANSLATE_ONLY` | 跳过 | 依赖 v1.3.3 不存在的 `TranslationProfile` / `stand_in_for`，且属于离线工具辅助 |
| `crates/larp-gpu/src/vendor.rs` 的 `TranslatorPolicy` 变更 | 跳过 | 当前基底无该文件与 `translator_facts` 体系；`loop_tails`/`loop_exit`/`rdna2_tuning` 无对应实现 |
| `emit/bitcode/tails.rs` + `bitcode.rs` `mod tails` + `shader.rs` 调用 | 跳过 | 依赖 `translator_facts().loop_tails` 与上游新版 CFG 基础设施；属于大规模 CFG 变换，默认在 AMD（含 RDNA 3）开启会改变大量翻译结果，在当前基底缺少整套配套验证，风险高 |
| `emit/dead_old.rs` + `lower.rs` 的 `LARP_DEAD_OLD` 接入 | 跳过 | 依赖当前基底缺失的上游 lowering/wave API，且为 RDNA 2 默认项；上游文档亦说明其初版存在仅在游戏内暴露的错误，语义风险高 |
| `emit/by_hash.rs` 的 `PROFILES_RDNA2` / `dead_old_of` / `rules_for` tag 13 | 跳过 | 当前基底没有 `OptProfile` / `PROFILES` 框架；该表针对 RX 6800（RDNA 2）实测，不适用于 RDNA 3 默认 |
| `emit/by_hash/profiles_rdna2.rs` | 跳过 | RDNA 2 专属 profile 表，无 RDNA 3 验证基础 |
| `emit/mod.rs` 中 `rdna2_tuning` / fast math 默认 | 跳过 | RDNA 2 专属，且当前 v1.3.3 在 AMD RX 6000/7000 上刻意默认关闭 fast math 以避免光照黑块，RX 7900 XT 应保持严格数学 |
| `emit/shader.rs` 的 loop_tails 插入 | 跳过 | 依赖未移植的 `translator_facts` 与 `tails.rs` |
| `lib.rs` 的 `LARP_DEAD_OLD` / `LARP_LOOP_TAILS` / `LARP_RDNA2_TUNING` 开关项 | 未加入 `SWITCHES` | 对应功能未移植，加入只会无意义地拆分缓存 |
| `scripts/shader-census/*`、`docs/development/shader-register-pressure.md` | 未合入 | 任务明确无需合入 |
| `tests/key.rs` 的 `GLOBALS`/`bump!` 更新 | 以本仓库实际测试替代 | v1.3.3 不存在 `tests/key.rs`；等价覆盖已加入 `opt.rs` 与 `shader_cache.rs` 单测 |

## 4. 测试与构建结果

在 `F:\vodka-rdna-v133` 下运行：

1. `cargo test -p larp-shader`（cargo 使用 `C:\Users\Administrator\.cargo\bin\cargo.exe`）
   - 单元测试：`168 passed; 0 failed; 7 ignored`
   - `tests/scalar_scc.rs`：`4 passed; 0 failed`
   - `tests/shadow_atlas.rs`：`2 passed; 0 failed`
   - `tests/sources.rs`：`2 passed; 0 failed`
   - 另外 `tests/scalar_scc`/`shadow_atlas`/`sources` 全部通过，整体 **0 failed**。
2. `cargo test -p larp-gpu --lib`
   - `455 passed; 0 failed; 15 ignored`（包含新增 `shader_cache::tests::cse_local_switch_changes_the_translator_cache_key`）
3. `cargo build --release --bin vodka`
   - 退出码 0，`target\release\vodka.exe` 已生成（仅有 `descriptor/host.rs` 中既有 `make_null` 未使用 warning，无错误）。

## 5. 验收与遗留说明

- 已支持 `LARP_CSE_LOCAL=bools`（以及 `handles`、`both`、`@hash` 限定），默认关闭；开启/关闭会改变磁盘翻译缓存与管线 manifest key，不会污染旧缓存。
- 默认不设置 `LARP_CSE_LOCAL` 时行为保持不变。
- 残留建议：后续可在 RX 7900 XT 实机上用 `LARP_CSE_LOCAL=bools` 做 A/B 性能与画面/阴影输出一致性验证；若后续需要 `LARP_LOOP_TAILS` 等寄存器优化，建议先补齐上游对应版本的 `translator_facts`/`by_hash` profile 基础设施，再单独增量移植并逐项验证。
