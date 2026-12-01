# 已知限制与未解决问题

English abstract: this file lists every limitation that a reader must apply when
interpreting the codebase. The research verdict is CONDITIONAL / NOT_READY. Real
model verification is authorization-bound. Phase 1.1 captured HTTP responses that
were rejected for invalid decision content. Model identity is
unverified. 17 tests are `#[ignore]`d behind an operator runbook. A few CLI
runbook paths still parse the pre-product provider wire. None of these is hidden
elsewhere; all of them are stated here with status and the action that would
clear them. One product-facing defect inherited from the pre-closeout binary (a
leading UTF-8 BOM in piped CLI input breaking command parsing) was reproduced,
fixed and regression-tested in this release: see L-07.

状态词：**FIXED**（本版本已修复并有回归测试）／**STILL OPEN**（未修复）／**BY DESIGN**（有意为之）／**NOT RUN**（无证据，不是失败）／**UNRESOLVED**（无定论）。

---

## L-01 研究裁决是 CONDITIONAL / NOT_READY

- 状态：STILL OPEN
- 事实：五门中 H、X 为 SCOPED_PASS，P、G4、E 为 BLOCKED（E0116）。60 项 case 矩阵为 SCOPED_PASS 6 / BLOCKED 15 / NOT_RUN 39（E0119）。回包状态机为 `claim=NOT_READY`、`new_live_authorized=false`、6 个 blocker（E0114）。
- 含义：**工程收官通过 ≠ R1 研究 GO。** 本仓库任何文档、任何构建产物都不得把裁决写成 GO。
- 解除动作：P 门需要新的 A3 计划与明确的 provider schema 契约；G4 门需要 A4 授权、第二模型、盲评与统计功效；E 门需要独立 oracle 签核人。

## L-02 六项 SCOPED_PASS 不等于通过

- 状态：BY DESIGN（记录性质）
- 事实：CLK-01、MIND-01、T0-01（当前工程测试范围）、REPLAY-01、KNOW-06（本地确定性 demo）、AUTO-01（mock autonomy）六项的矩阵 notes 均写明"不是真实模型证明 / 不是 G2 全门 / 不是完整研究确认"（E0119）。
- 含义：任何把 SCOPED_PASS 写成 PASS 的对外表述都等于篡改证据。本仓库统一写 "SCOPED_PASS 并附范围"。

## L-03 开放语义 SEM-01…05 全部无证据

- 状态：NOT RUN
- 事实：五项在权威矩阵中全部 BLOCKED（E0105、E0119）。代码实现了机制（提案、准入、归约、原子提交），但"模型能自由产生合法语义变更并产生可追溯后果"没有真实证据。
- 含义：本仓库演示与测试中的合法提案由夹具或 mock 提供，证明的是门禁在起作用，不是模型的语义质量。
- 解除动作：按 SEM 判据构造真实批次，逐项追溯。

## L-04 真实模型输出与缓存口径

- 状态：STILL OPEN。发布包需要操作者提供与当前材料和 provider profile 匹配的 A3/A4 批准及进程内凭据。默认以离线夹具运行。
- 2026-12-01 Phase 1.1 的授权运行记录了 22 份 HTTP 200 响应，合法 JSON 为 0 份。模型输出按协议拒绝。正式工程用相同授权接口再验证一轮，5 份响应均无合法 JSON，缓存 token 为 0 / 1,848。玩家显式交流、重启、恢复和重放有实测记录。
- 这批响应的 provider 上报缓存率为 24.37%。同一字节请求在前一轮得到合法 JSON 并上报显著不同的输入 token 数。各次运行的样本范围和输入计量详见[实验台账](../../research/experiments/README.md)。

## L-05 历史真实批次的失败边界：HTTP 200 但内容无效

- 状态：STILL OPEN（作为证据缺口）
- 事实：
  - G3-C1R3 / 004：HTTP 200，content 为空，`finish_reason=length`，失败停止（E0062、E0129）。
  - G3-C1R4 / 005：HTTP 200，但 provider 响应 schema 无效 → `INVALID_PROVIDER_RESPONSE`，首槽即停（E0063、E0130）。
- 含义：这两次都没有重试、没有自动续跑。失败原件被保全但不得重放。因此 G3 的 H3 明确记为 `G3_REAL_H3_UNPROVEN`、`R1_GO_NOT_MET`（E0129）。
- 解除动作：重建 provider schema 契约后重新授权批次。

## L-06 模型身份未证：`LABEL_VARIANT_UNVERIFIED`

- 状态：STILL OPEN
- 事实：请求标签与 provider 回报标签不完全一致时，状态记为 `LABEL_VARIANT_UNVERIFIED`（E0219，批次记录见 E0208、E0212、E0131）。
- 含义：机制不受影响，但"这次结果是某个具体模型做的"这类结论不成立。任何以模型名称为前提的对比（G4 第二模型、C4D 对照）都必须先解决这一条。

## L-07 管道输入首行带 UTF-8 BOM 时命令不被识别（本版本已修复）

- 状态：**FIXED**（`v0.1.0-research`）
- 症状（修复前）：用脚本/管道喂入 `play` 的输入，若首行以 UTF-8 BOM（`U+FEFF`）开头，首行命令不被识别。例如 `/resume` 被当成玩家自然语言，先撞暂停守卫，返回 `{"error":"WRITER_NOT_ACTIVE"}`，看起来像"会话无法恢复"。
- 根因：`U+FEFF` 不是 Unicode 空白，`str::trim` 不去除它；`src/product_demo.rs` 的 `dispatch` 用 `strip_prefix('/')` 识别命令，于是该行落入 `player_action_or_speech`。此时世界确实处于暂停态，`ensure_running` 按设计拒绝写入——守卫的行为是对的，问题只在输入词法层。
- 修复：新增 `normalize_input_line()`（剥除 BOM 与前导空白），在 `handle_line`、`dispatch` 与 `run_cli` 的 `/quit` 判定三处调用。暂停守卫、`run_epoch` 推进、`REOPENED` 审计与 authority 校验一行未改。
- 回归测试：`byte_order_mark_prefixed_command_lines_still_run_as_commands`（含负向对照：退回旧写法即失败）与 `resume_after_pause_and_quit_reopens_both_writers_and_keeps_playing`。
- 与该缺陷伴生的既有语义（未改）：在**未暂停**的会话上执行 `/resume` 仍返回 `WRITER_NOT_ACTIVE`（幂等拒绝）。
- 证据：`program` 日志与实测链路见本地工作区 `workspace/probe_R/RESUME_FIX.md`、`workspace/logs/R_*.log`、`workspace/logs/G5_demo3_play2.log`。

## L-08 17 条 `#[ignore]`：人工授权与操作者材料

- 状态：BY DESIGN
- 事实：`--features r1-research-pilot,g2-admission-offline` 下有 17 条 ignore。分布：`--lib` 13 条、`--test g2_canary_admission` 1 条、`--test g2_offline_semantic_bridge` 2 条、`--test wp5b2a_export` 1 条。每条都带理由串；**没有一条是为了掩盖失败**。
- 清单（库内 13 条，全部为有界真实模型实验或已捕获响应的离线恢复）：

| 用例 | 需要什么 |
| --- | --- |
| `research_multinpc::b03k_tests::b03k_user_authorized_next_c0_once_records_outcome` | 有界替代模型 C0 实验 |
| `research_multinpc::b03k_tests::b03k_user_authorized_real_c0_once_records_outcome` | 有界用户授权真实 C0 |
| `research_multinpc::b03k_tests::b03k_user_authorized_structured_c0_once_records_outcome` | 有界结构化决策 C0 |
| `research_multinpc::b03k_tests::b03k_user_authorized_secret_propagation_once_records_outcome` | 有界 G2 C1 实验 |
| `research_multinpc::b03k_tests::c2_user_authorized_current_state_correction_once_records_outcome` | 有界 G2 C2 |
| `research_multinpc::b03k_tests::c3_user_authorized_belief_correction_once_records_outcome` | 有界 G2 C3 |
| `research_multinpc::c4_user_authorized_model_belief_proposal_once_records_outcome` | 有界 C4 |
| `research_multinpc::c4b_neutral_counterfactual_behavior_once_records_outcome` | 有界 C4-B |
| `research_multinpc::c4c_matched_source_provenance_belief_once_records_outcome` | 有界 C4-C |
| `research_multinpc::c4d_scored_isomorphic_real_comparison_once_records_outcome` | 有界 C4-D |
| `research_multinpc::c5_new_session_mind_ablation_once_records_outcome` | 有界 C5 消融 |
| `research_multinpc::b03k_tests::c1_recover_captured_response_without_network` | 离线恢复已捕获响应 |
| `research_multinpc::c5r_recover_auth_stopped_campaign_evidence_without_transport` | 离线补全被中止的批次 |

集成测试侧 4 条：

| 用例 | 需要什么 |
| --- | --- |
| `g2_canary_admission::g2_canary_admission_offline_preparation` | `G2_ADMISSION_OUTPUT_ROOT`（必须尚不存在）、`G2_ADMISSION_NONCE`（32 位十六进制）、`G1_STATE_ROOT`（四份真实 G1 账本） |
| `g2_offline_semantic_bridge::g2_offline_hardening_b1_b3_evidence` | `G2_HARDENING_OUTPUT_ROOT`（必须尚不存在） |
| `g2_offline_semantic_bridge::g2_offline_semantic_bridge_and_g1_audit` | `G2_OUTPUT_ROOT`（必须尚不存在），可选 `G1_EXP04_OPEN_DB` |
| `wp5b2a_export::generate_sample_bundle_for_independent_verifier_when_requested` | 仅用于生成样本，不做断言 |

- 登记位置：源码树的 `docs/development/operator-runbook.md`（含每条的手工运行命令与理由串）。用 `cargo test ... -- --ignored --list` 可以列出全部理由串。
- 注意：`research_pilot_tests::*` 不在这 17 条里。它依赖的冻结材料已随包发布（`fixtures/FROZEN_MATERIALS/`），默认即真跑并通过，loader 逐项校验 pinned digest。

## L-09 证据包测试的目录由操作者提供

- 状态：BY DESIGN
- 事实：`WP5B4B_EVIDENCE_FIXTURES` 与 `WP5B4C1_EVIDENCE_FIXTURES` 是**可选**钩子：设置后把该次运行的证据复制到指定目录，未设置时静默跳过，不影响用例通过（`tests/wp5b4b_runtime_authority.rs`、`tests/wp5b4c1_managed_seal_pause.rs`，均为 `env::var_os`）。
- 差异记录：这两个变量在源码树的 `docs/development/operator-runbook.md` 中**未被登记**（runbook 登记的是 `G2_ADMISSION_OUTPUT_ROOT` / `G2_ADMISSION_NONCE` / `G1_STATE_ROOT` / `G2_OUTPUT_ROOT` / `G2_HARDENING_OUTPUT_ROOT` / `G1_EXP04_OPEN_DB` / `G123_FROZEN_MATERIAL_ROOT`）。需要产出可交付证据包的操作者应按这里的说明补充。
- 同类但必需变量的用例：`g2_canary_admission`、`g2_offline_semantic_bridge` 两族在没有对应根目录时会因 `expect(...)` 失败——它们已按 `#[ignore]` 处理，见 L-08。

## L-10 `wp5b2a_export` 需要 `.git`

- 状态：STILL OPEN（结构性依赖）
- 事实：`tests/wp5b2a_export.rs` 的 `current_build_head()` 在工作目录执行 `git rev-parse HEAD`，并断言成功、长度 40、全十六进制。在没有 `.git` 的 tarball / 导出目录中该 target 失败。
- 含义：从 Git 仓库构建时正常；从源码归档构建时该集成测试 target 不可用。
- 解除动作：在归档中保留最小 Git 元数据，或把该断言改为可注入的构建标识（属于代码改动，本轮未做）。

## L-11 残余的 pre-product wire 解析点

- 状态：PARTIAL（Phase 1.1 已修 `src/research_multinpc.rs` 三处；`tests/g2_offline_semantic_bridge.rs` 两条证据用例内审计仍为旧形态）
- 事实：provider wire 已迁移为有序 `model-context/2` 布局（`src/product_wire.rs` 的 `build_ordered_product_messages`）。Phase 1.1（FH-02）已把 `causal_planned_kind`、`visible_source_report_from_provider`、`provider_contract_report` 改为读有序 wire 的 section/history 记录，并新增负向回归（畸形/缺失/非字符串内容 fail-closed，不再静默跳过）。`run_offline_vertical_slice` 实测 10 步全通、`private_source_violations == 0`。

| 位置 | 症状 | 状态 |
| --- | --- | --- |
| `src/research_multinpc.rs` 的 `causal_planned_kind` | 旧信封解析 | FIXED（读 `authorized_world_delta` 记录） |
| `src/research_multinpc.rs` 的 `visible_source_report_from_provider` | 同上 | FIXED（重建 wire 源面） |
| `src/research_multinpc.rs` 的 `provider_contract_report` | 只扫首个 user 消息 | FIXED（扫全部消息段） |
| `tests/g2_offline_semantic_bridge.rs` 的两条证据用例内审计 | 断言针对旧形态 | STILL OPEN（仅 `#[ignore]` 操作者工具，非生产路径，见 L-08） |

## L-12 两级账本语义不一致与输入字段命名污染

- 状态：UNRESOLVED（已登记，未修）
- 事实：P0-2「两级账本语义不一致」与 P0-1「输入字段命名污染输出协议」已登记（对应原件 E0130、E0063、E0222），本轮未修。
- 含义：不影响离线确定性层，但影响真实批次的账本解读。

## L-13 WP5 ACTIVE 发起入口无证据

- 状态：UNRESOLVED
- 事实：现有受管迁移证据从 `SOURCE_SEALING` 开始，"如何从 ACTIVE 合法进入 SEALING"缺入口证明（E0122、E0176）。这是 X 门只有 SCOPED_PASS 的原因之一。
- 含义：代码里状态机支持该阶段（`TransferPhase::SourceSealing`），但"最薄的 ACTIVE offer/fence 可信入口"没有独立证据。
- 约束：补这个入口时不得给 CLI 开 Registry 写旁路。

## L-14 bundle 资源闭包与类型化引用解析未闭合

- 状态：UNRESOLVED（CAP-033，verdict `UNRESOLVED`；Phase 1.1 FH-04 复核未发现错误闭包声明）
- 事实：`src/bundle_import.rs` 的资源闭包与类型化引用解析仍有遗留。导出侧用 `resource_closure_status` 如实报告：空 `resource_manifest` → `EMPTY_CLOSED` / `DATA_PORTABLE_CANDIDATE`，非空 → `UNRESOLVED` / `NOT_FULL_PORTABLE`；`validate_resource_paths` 拒绝绝对路径、`..`、盘符与源文件名字段。缺资源的包不会被声明为完全可移植。远端激活与客户端移交仍属未完成愿景。

## L-15 受管迁移 × 产品层没有联合证据

- 状态：CONFIRMED UNSUPPORTED（Phase 1.1 FH-03 实测）
- 事实：Phase 1.1 用 release 二进制实测：`r1_managed_transfer status` 对产品 `open.sqlite` 返回 `AUTHORITY_MISSING`（产品层不初始化 authority registry）；`wp5b2a_export` 对产品 `open.sqlite` 返回 `UNSUPPORTED_SCHEMA_VERSION`（产品世界 schema 为 `r1.open/1.0` + `open_v1_*` 表族，迁移协议只支持 `wp3c.protocol/0.1` + `meta/control/branch_registry` 表族）。二者持久化契约本质不兼容，接入需重写数据模型或实现新的产品迁移桥，超出最小修复范围。
- 含义：`realworld_demo` 产生的世界目前不能走既有受管迁移链。迁移链自身在 wp3c 世界上是健康的（`tests/r1_managed_transfer_cli.rs` 黑盒测试全链通过）。本结论只限定"产品世界"，不得推广为"任意 wp3c 世界不可迁移"。

## L-16 G4 长期人格完全没有真实数据

- 状态：NOT RUN
- 事实：无真实批、无第二模型、无盲评、无统计测量（E0168）；协议要求第二模型 + 两名独立盲评员 + 第三方裁决（E0032、E0106）。
- 含义：`src/study_*.rs` 的流程是机制，不是研究结果。历史 `study_runner` fixture 曾出现 13 条 `INVALID_PROVIDER_RESPONSE` 失败（E0192、E0198），当前测量为 0 failed，但这只能说明工程状态，不能说明研究结论。

## L-17 两套世界层并存

- 状态：BY DESIGN
- 事实：旧世界核心（`src/runtime.rs`、`src/storage.rs`、`src/action.rs` 等）与开放语义层（`src/open_*.rs`）同时存在。旧路径承载早期的崩溃恢复、分支与兼容性证据，不能删除；产品线走开放语义层。
- 含义：读代码时先确认自己在看哪一层。两层的表名不同（`meta`/`events` vs `open_v1_*`），混用即 bug。

## L-18 旧 CLI 的观察命令有副作用

- 状态：BY DESIGN
- 事实：`realworld status|events|replay|sqlite-info --db <path>` 会调用 `Runtime::open`，把世界安全重开为 PAUSED 并让旧 `run_epoch` 失效。它们**不是**无副作用观察器。帮助文本里写明了这一点。
- 含义：对正在使用的数据库跑这些命令会改变其控制状态。产品侧的 `replay` 是另一条路径（`replay_session`），不经过旧 `Runtime::open`。

## L-19 成本与延迟随 NPC 数线性增长

- 状态：BY DESIGN
- 事实：一次 `/wait` 让 5 个 NPC 各走一次调用。live 模式下这意味着 5 次网络请求与 5 个槽位额度。
- 含义：讨论"性能"前必须先说明是离线夹具还是真实模型；离线夹具的耗时不能作为 live 性能的证据。

## L-20 静态质量基线：约 419 条既有 clippy style warning

- 状态：BY DESIGN（记录性质）
- 事实：`cargo clippy --all-targets --features r1-research-pilot,g2-admission-offline` 为 0 error、约 419 条已有 style warning。`cargo fmt --check` 通过。
- 含义：这些 warning 是基线状态，不是本轮引入。仓库不做"零 warning"承诺。

## L-21 可复现性边界：历史证据不可用 Git 自证

- 状态：STILL OPEN
- 事实：活动主线来自无 Git 元数据的归档交付，因此"branch / HEAD / clean tree"无法独立验证（E0123、E0126）。研究证据中的多数为保全副本，不能证明"实时文件不可变"（E0129 原文第 5 条）。
- 含义：本仓库新建的 Git 历史只能证明**本仓库**的内容，不能追溯为历史批次的来源证明。

---

## 一句话总结

代码这一侧的契约（fail-closed、唯一授权路径、写权栅栏、确定性重放、原子提交）是已实现且本地可验证的；**世界语义与研究结论这一侧是没有证据的**。把两者混为一谈，是本项目最容易犯的误读。
