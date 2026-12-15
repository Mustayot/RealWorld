# RealWorld

[English](README.md) | **简体中文**

![version](https://img.shields.io/badge/version-v0.1.0--research-informational)
![license](https://img.shields.io/badge/license-MIT-blue)
![rust](https://img.shields.io/badge/rust-1.99.1%20%C2%B7%20edition%202024-orange)

RealWorld 是一个用 Rust 编写的 LLM 开放世界角色扮演（RP）研究原型：**世界语义由模型判断，程序只维护可信历史。** 权威记录是 SQLite 中的哈希链事件日志；模型提出的每一条语义提案都必须先经过校验、准入与确定性归约，才可能成为历史。

项目曾用名 AfunWorld。它是供研究与复核使用的原型，不是产品。

## 状态

| 项 | 值 |
| --- | --- |
| 阶段 | 研究原型，工程收官（CLOSEOUT） |
| 版本 | 研究快照名称 `v0.1.0-research`；Cargo 包 `0.1.0`，edition 2024；tag 指向 `5cdc19e`，不是当前 HEAD |
| 许可证 | MIT，仅覆盖自有代码 |
| 研究裁决 | **CONDITIONAL / NOT_READY**，不是 GO |
| 记录实测所用工具链 | rustc / cargo 1.99.1，rustfmt 1.10.0，MSVC 17.14（Windows） |

工程收官通过**不等于** R1 研究问题已回答。见[研究状态](#研究状态)。

## 概览

原型的研究基线运行一个权威世界，含 5 个 NPC 与 3 个地点。产品会话也可从[经审阅的数据](../getting-started/quickstart.md#reviewed-origins)加载不同规模的角色阵容和地图。每个独立存储使用自己的 SQLite 数据库或会话文件。模型只被要求给出*语义提案*（某个角色的意图、某个事实的含义、某个 NPC 的认知）；程序保留不能被猜测的部分：身份、数值字段、时间、顺序、幂等、写权归属与事件链。

三个存储彼此分离，各有独立文件：

| 存储 | 文件（产品会话内） | 内容 |
| --- | --- | --- |
| 开放世界存储 | `open.sqlite` | `open_v1_*` 事件、投影、准入、审计 |
| 研究宿主存储 | `research.sqlite` | `open_research_v2_*` 调用、票据、记录、心智条目 |
| 产品会话文件 | `session.json`、`cursor.json`、`product_slots.json`、`product_control.json`（状态转换期间）、`transcript.jsonl`、`trace.jsonl` | 会话身份、派生游标、发送槽位账本、生命周期操作意图、转录 |

## 能力分级

全仓库固定使用五个词，中英一一对应：Implemented / Verified / Experimental / Unsupported / Unresolved（已实现 / 已验证 / 实验性 / 不支持 / 未解决）。定义见 [docs/development/terminology.md](../development/terminology.md)。

### 已实现

| 能力 | 位置 |
| --- | --- |
| 权威持久化世界状态、哈希链事件、投影（CAP-001） | `src/legacy/storage.rs`、`src/legacy/domain.rs`、`src/open/storage/mod.rs` |
| 确定性归约与离线重放（CAP-002） | `src/open/reducer.rs`、`src/legacy/runtime/mod.rs` |
| 确定性调度器与暂停/重开围栏（CAP-003） | `src/legacy/scheduler.rs`、`src/research/scheduler.rs` |
| NPC 心智、检索与摘要（CAP-004） | `src/legacy/mind.rs`、`src/product/mind.rs`、`src/legacy/retrieval.rs` |
| 观察屏障与读取视图（CAP-005） | `src/legacy/observation.rs`、`src/legacy/view.rs`、`src/product/view.rs` |
| 开放世界语义层，语义由 LLM 判断（CAP-007） | `src/open/` |
| 唯一授权路径的模型传输（CAP-010） | `src/model/permit.rs`、`src/model/http.rs` |
| G2 冻结传输准入账本（CAP-011） | `src/model/admission_ledger.rs`、`src/model/live_admission.rs` |
| 受管迁移：权威栅栏/注册表、bundle 导出导入（CAP-014…CAP-018） | `src/migration/fence.rs`、`src/migration/authority_registry.rs`、`src/migration/export.rs`、`src/migration/import/mod.rs`、`src/bin/managed_transfer.rs` |
| 研究宿主与多 NPC 实验（CAP-006） | `src/research/` |
| 产品层与玩家 CLI（CAP-022） | `src/product/`、`src/bin/realworld_demo.rs` |
| 证据校验器（CAP-024） | `src/verification/evidence_verifier.rs` |

能力编号（`CAP-###`）来自能力考古账本，见 [research/history/README.md](../../research/history/README.md)。

### 已验证

以下为历史工程与本地确定性测量，不是当前 HEAD 的新实测。提交、平台及范围见构建文档。

已验证的范围严格限定在工程与本地确定性层，且只覆盖下列表述：

| 结论 | 实测 |
| --- | --- |
| 默认 feature 集可编译 | `cargo check --all-targets`，0 error |
| 离线测试全通过 | `cargo test`，597 passed / 0 failed / 4 ignored |
| 完整研究 feature 集可编译并通过 | `cargo test --features research-pilot,offline-admission`，719 passed / 0 failed / 17 ignored |
| 格式检查通过 | `cargo fmt --check` 通过 |
| 无 lint 错误 | `cargo clippy --all-targets --features research-pilot,offline-admission`，0 error，约 419 条既有 style warning |
| release 构建产出预期可执行文件 | `cargo build --release --features research-pilot,offline-admission`，历史 Windows 构建，15 个可执行文件；各快照尺寸见构建文档 |
| 产品离线链路可用 | `init` → `play`（`/look`、`/say`、`/wait`、`/status`、`/pause`、`/quit`）→ `replay`；一次 `/wait` 每 NPC 各产生一条事件（共 5 条） |

命令原文与复现条件见 [docs/development/build-and-test.md](../development/build-and-test.md)。

### 实验性

| 结论 | 限制 |
| --- | --- |
| 经 `ProviderPermit` 的真实模型调用存在且跑过 | 发布版在网关恢复后使用标准布局跑完三轮。33 份响应均为 JSON，提交 15 次 NPC 决策、15 次心智更新和 1 次玩家模型决策。 |
| G1 多 NPC 探索曾达成 10/10 真实 POST | 单个探索批次，不是研究裁决（E0206–E0208、E0212） |
| G2 认知四格与 C4D 同构对照跑过 | 覆盖不全，模型身份未证（E0070、E0098） |
| 提示缓存行为有测量 | 计数为 provider 自报，各轮口径不同（E0180、E0187、E0195） |

### 不支持

下列主张被证据反证，或被代码拒绝：

| 主张 | 为何不支持 |
| --- | --- |
| “R1 研究问题已通过” | P、G4、E 三门 BLOCKED；60 项 case 只有 6 项 SCOPED_PASS、39 项从未运行（E0116、E0119） |
| “G3 已有真实语义因果证据” | 两次真实 G3 批次都以失败停止：HTTP 200 + 空 content，随后 HTTP 200 + provider schema 无效（E0062、E0063、E0129、E0130） |
| “G4 长期人格效果已获得” | 无真实批次、无第二模型、无盲评（E0168） |
| “开放语义 SEM-01…05 已证” | 五项全部 BLOCKED（E0105、E0119） |
| 未启用 `live-model` 却跑真实模型 | 产品路径以 `LIVE_MODEL_UNAVAILABLE` 失败即停 |
| `test-authority` 与 `live-model` 并用 | 编译期被 `src/lib.rs` 的 `compile_error!` 守卫拒绝 |

### 未解决

上游模型身份（`LABEL_VARIANT_UNVERIFIED`，E0219）、WP5 ACTIVE 独立发起证据（E0122、E0176）以及五项 SEM（E0105）仍未解决。Issue #3 已协调工程侧账本统计差异（P0-2），并区分仅供输入的动作提示与角色输出 schema（P0-1）；历史提示词因果归因仍未解决（L-12）。产品夹具还明确列出了部分权威校验与观察能力缺口。剩余义务、证据及归属以[当前债务清单](../limitations/debt-inventory.md)为准，而非直接把历史限制列表当作现行待办。

## 快速开始

使用[当前固定的 Rust 工具链](../../rust-toolchain.toml)（本基线为 1.100.1），Windows 上另需 MSVC 生成工具。上文 1.99.1 为历史实测。存在本地 registry 缓存时构建可离线完成。

### 离线试玩：进入一个审阅过的世界

在仓库根目录构建并打开玩家菜单：

```powershell
cargo build --locked --bin realworld_demo
.\target\debug\realworld_demo.exe visit
```

在 Linux 或 macOS 上，改用 `./target/debug/realworld_demo visit`。

1. 选 `1 新生活`，输入带有可选角色的审阅开局文件，或已完成创作的输出目录，再输入一个新存档目录。路径不用加引号。想用公开虚构示例试玩，可以先按[渡口示例](../getting-started/quickstart.md#choosing-a-role)准备开局；如果已经拿到准备好的开局，不用做这一步。
2. 如果菜单要求选择起点，先选起点，再按序号选角色。进去时世界已暂停，先用 `/look` 看看周围，准备好再用 `/resume`。
3. 想从当前进度试另一种选择，先在运行中用 `/fork <新目录>` 另存分支；这不会把你切到分支。用 `/quit` 保存退出，再运行 `visit`，选 `2 继续存档或分支`，输入原存档或分支的目录。回来时仍是暂停状态，不必重选角色。

这条试玩不接入模型。可以检查进入、已支持的动作和存档接续，不能据此判断陌生行动或角色即兴回应。

### 直接使用离线夹具和重放

```powershell
# 1. 构建产品可执行文件
cargo build --release --features research-pilot,offline-admission

# 2. 新建会话（写入 open.sqlite、research.sqlite 与会话文件）
target\release\realworld_demo.exe init --session local-run\session-1

# 3. 在离线夹具模式下交互游玩
target\release\realworld_demo.exe play --session local-run\session-1

# 4. 完全无模型调用地重放已提交历史
target\release\realworld_demo.exe replay --session local-run\session-1
```

`play` 内可用命令：`/look`、`/say <文本>`、`/wait`、`/pause`、`/resume`、`/status`、`/quit`、`/fork <目录>`；其他输入按行动尝试处理。离线夹具只能处理已支持的行动；经授权的真实模型会话可以尝试理解陌生行动。`init` 另接受 `--world product-demo-snowbound-mountain-inn-v1`。

自动推进、`/step` 和 `/silent` 使用[共享世界时间](../decisions/adr-0010-world-opportunities.md)。NPC 可以同时等待，新收到的消息或物品可以打断计划。`/pace slow|normal|fast` 调整推进间隔，`/wait` 仍明确要求执行一轮固定调度。

预先排好的命令可通过 `command-stream --session <目录>` 从标准输入逐条执行。它不会在等待输入时自动推进；执行出错时先停止，不再调度下一个角色。[配对预检](../../research/experiments/matched-product-causal-loop.md)列出了对照条件和真实试验仍需的授权。

不加任何 feature 时同样可以构建，离线路径仍可用，但 live 会话会以 `LIVE_MODEL_UNAVAILABLE` 失败即停。离线预期输出与真实模式配置见 [docs/getting-started/quickstart.md](../getting-started/quickstart.md)。

## 架构入口

先读 [docs/architecture/overview.md](../architecture/overview.md)：内含一次真实产品会话的端到端追踪（含文件名与函数名）、SQLite schema 家族、安全与因果不变量，以及“按问题找代码”导航表。

| 主题 | 文档 |
| --- | --- |
| 模块清单与分层 | [docs/architecture/module-map.md](../architecture/module-map.md) |
| LLM 判断语义、程序维护历史 | [docs/mechanisms/open-semantics.md](../mechanisms/open-semantics.md) |
| ProviderPermit、G2 账本、失败即停 | [docs/mechanisms/provider-admission.md](../mechanisms/provider-admission.md) |
| 权威栅栏/注册表与 bundle 导出导入 | [docs/mechanisms/managed-transfer.md](../mechanisms/managed-transfer.md) |
| 持久化、幂等与重放 | [docs/mechanisms/persistence-and-replay.md](../mechanisms/persistence-and-replay.md) |
| 为何由模型决定世界语义 | [docs/decisions/adr-0001-llm-world-semantics.md](../decisions/adr-0001-llm-world-semantics.md) |

## 研究状态

本版本的研究裁决是 **CONDITIONAL / NOT_READY**，不是 GO；本仓库任何文档都不得把它写成 GO。

五门现状：

| 门 | 状态 | 阻断项 |
| --- | --- | --- |
| H | SCOPED_PASS | B_ORACLE_QUAL、B_G123_REAL |
| P | BLOCKED | B_G123_REAL、B_SEM_REAL |
| G4 | BLOCKED | B_NO_NEW_LIVE_AUTH、B_G4_HUMAN |
| X | SCOPED_PASS | B_WP5_PROVENANCE |
| E | BLOCKED | B_ORACLE_QUAL、B_WP5_PROVENANCE |

case 矩阵：60 项中 SCOPED_PASS 6 / BLOCKED 15 / NOT_RUN 39（E0119）。六项 SCOPED_PASS 的范围限定为当前工程测试与本地确定性 demo，没有任何一项是真实模型证明。

**工程收官通过 ≠ R1 研究 GO。** 这是两个分别记录的裁决，本版本只主张前者。

细节：[research/results/README.md](../../research/results/README.md)、[research/experiments/README.md](../../research/experiments/README.md)、[research/evidence/README.md](../../research/evidence/README.md)。

## 限制

请以[债务与能力缺口清单](../limitations/debt-inventory.md)为当前状态、优先级、
归属及依赖关系的统一入口；[已知限制](../limitations/known-limitations.md)
保留 L-01–L-21 的技术细节与历史证据。

R1 裁决仍为 **CONDITIONAL / NOT_READY**。Issue #3 已完成工程侧模型接入契约，
并记录两项限定范围内成功的 A3 产品案例，但不等于普遍的真实模型可靠性或研究资格确认。
上游模型身份仍未证实，历史 G3 失败记录予以保留。
新的真实调用必须取得新的批准并符合相应准入条件。既有 legacy 迁移链仍不支持产品世界；
统一清单记录混合语句前置依赖的限定修复、历史 C1 请求重建不兼容、独立验证与剩余研究案例。
#18 尚未完成的 agent 工作流评估在当前阶段明确延期。

## 开发与测试

```powershell
cargo fmt --check
cargo check --all-targets
cargo test
cargo test --features research-pilot,offline-admission
cargo clippy --all-targets --features research-pilot,offline-admission
```

feature 矩阵、每个 target 的编译门控表、以及如何单独跑一组测试，见 [docs/development/build-and-test.md](../development/build-and-test.md)。文档规范见 [docs/development/documentation-style.md](../development/documentation-style.md)。

## 许可证

MIT，见 [LICENSE](../../LICENSE)。该授权只覆盖本仓库中的自有代码，不延伸到第三方材料、模型输出，或研究证据采集时所依据的材料；相关资格规则见 [research/evidence/README.md](../../research/evidence/README.md)。

第三方 crate 各自保留原许可；审计结论与机器可读许可清单见 [docs/development/dependencies-and-licenses.md](../development/dependencies-and-licenses.md) 与 [THIRD_PARTY_NOTICES.md](../../THIRD_PARTY_NOTICES.md)。本仓库不 vendor 任何第三方源码。
