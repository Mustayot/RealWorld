# 模块地图

English abstract: a flat inventory of the crate's modules, binaries and test
targets, grouped by layer, with the one thing each file is responsible for. Use
this when you know what you want to change but not where it lives. Conceptual
flow is in [overview.md](overview.md).

本文件是"文件 → 职责"的索引。`src/` 共 87 个 `.rs` 文件，全部纳入编译期源码谱系指纹（`build.rs`，清单见 `SOURCE_LINEAGE.md`）。

## 1. 分层

```text
产品层      src/product_*.rs            玩家会话、世界内容、授权视图、有序 wire
开放语义层  src/open_*.rs               提案格式、准入、归约、存储、观察、分支
研究宿主层  src/research_*.rs, study_*  角色化调用、记录链、调度、G4 研究流程
授权纪律层  src/provider*.rs, g2_*.rs, g3_*.rs, trusted_single_send.rs
迁移层      src/authority_*.rs, bundle*.rs, open_registry.rs, open_migration.rs
旧世界核心  src/runtime.rs, storage.rs, domain.rs, action.rs, scheduler.rs, mind.rs,
            observation.rs, view.rs, summary.rs, retrieval.rs, wire.rs, mock*.rs, wp3_*.rs
自证层      build.rs, src/implementation_manifest.rs, src/evidence_verifier.rs
```

旧世界核心（WP1–WP3）与开放语义层（WP4 之后）并存：前者是早期"固定效果原语"世界，后者是当前路线。产品线走开放语义层；旧的 `Runtime` 路径仍被 CLI 与兼容测试使用，不能删。

## 2. 产品层

| 文件 | 职责 |
| --- | --- |
| `src/product_demo.rs` | 玩家会话与 `realworld_demo` CLI：`init_session_for_world`、`ProductSession`（`open` / `banner` / `dispatch` / `look` / `player_action_or_speech` / `player_speech` / `wait_round` / `pause` / `resume` / `quit` / `status` / `fork`）、`replay_session`、`provider_exchange`、`run_cli` |
| `src/product_world.rs` | 合成世界内容：5 NPC、3 地点、通路、种子事件、`PRODUCT_UNSUPPORTED` 清单 |
| `src/product_view.rs` | 授权视图：`read_product_player`、`read_product_actor`、`product_actor_sources`、`validate_product_communication` |
| `src/product_mind.rs` | NPC 心智结构、`product_actor_state` 注入、`actor_mind_source` |
| `src/product_wire.rs` | 有序 `model-context/2` 消息布局（`build_ordered_product_messages`）与缓存稳定前缀 |

## 3. 开放语义层

| 文件 | 职责 |
| --- | --- |
| `src/open_wire.rs` | 提案与变更的线上格式（`OpenProposal`、`OpenChange`、`OpenDisposition`） |
| `src/open_semantics.rs` | 准入校验：`OpenValidator::validate` → `AdmissionDecision` |
| `src/open_reducer.rs` | 确定性归约与离线重放（`DeterministicOpenReplay`） |
| `src/open_domain.rs` | 投影与领域类型（`OpenProjection`、`OpenEntity`、`OpenFact`、`OpenPrecedent`） |
| `src/open_storage.rs` | `open_v1_*` 存储与原子提交（`OpenCommitter::commit`、`OpenFaultPoint`） |
| `src/open_runtime.rs` | 世界运行时门面：提交、暂停/重开、epoch、分支派生、产品桥（`product_submit_*`、`commit_provider_open_proposal`） |
| `src/open_context.rs` / `open_context_envelope.rs` | 授权上下文与宿主上下文信封 |
| `src/open_observation.rs` / `open_narration.rs` | 观察屏障与叙述门 |
| `src/open_jobs.rs` / `open_trusted.rs` | 任务存储、受信派发集与依赖证书 |
| `src/open_pack.rs` | 世界包（规则、摘要、公开材料） |
| `src/open_execution*.rs` | 执行时钟、mock completion、执行策略与快照 |
| `src/open_study.rs` | 研究计划与轨迹包校验（G4 相关） |
| `src/open_registry.rs` / `open_migration.rs` | 分支注册与旧数据迁移 |

## 4. 研究宿主层

| 文件 | 职责 |
| --- | --- |
| `src/research_host.rs` | 宿主门面：`open`/`create`、`prepare_call_for_actor_*`、暂停/恢复/关闭、检查点与 `fork_at`、`run_until` |
| `src/research_store.rs` | `open_research_v2_*` 存储：记录、调用、票据、检查点、暂停与恢复的状态机 |
| `src/research_domain.rs` | `ResearchRecord`、`ResearchHead`、`ProviderCommitTicket`、角色与输出类型 |
| `src/research_mind.rs` / `research_context.rs` | 角色心智与上下文装配 |
| `src/research_scheduler.rs` | 研究侧确定性调度 |
| `src/research_multinpc.rs` | 多 NPC 实验与全部 runbook 入口（体量最大的模块） |
| `src/research_pilot.rs` | 有界真实批次（`r1-research-pilot` feature 下编译） |
| `src/study_runner.rs` / `study_analysis.rs` / `study_gate.rs` / `study_materials.rs` | G4 研究流程：材料、运行、分析、门禁 |

## 5. 授权纪律层

| 文件 | 职责 |
| --- | --- |
| `src/provider.rs` | `ProviderProfile`、`LiveApproval`、`ProviderPermit`、`ModelRequest`、`ProviderSendReservation` |
| `src/provider_http.rs` | 唯一的 HTTP 传输实现（`live-model` feature）；受控构造函数与诊断 |
| `src/provider_fake.rs` | 测试用假 transport |
| `src/g2_admission.rs` | G2 冻结传输账本：槽位身份、审批、围栏、权威见证 |
| `src/g2_live_admission.rs` | 真实入口的准入桥（从请求字节抽取公开源边界） |
| `src/g3_c0_offline.rs` / `g3_c1_offline.rs` | G3 离线门与真实批次账本 |
| `src/trusted_single_send.rs` | 单次发送的所有者授权与能力载荷 |

## 6. 迁移层

| 文件 | 职责 |
| --- | --- |
| `src/authority_registry.rs` | 源封存/目标激活状态机：`AuthorityState`、`WriterControl`、`TransferGrant`、`TransferPhase` |
| `src/authority_fence.rs` | 写权交接栅栏（`AuthorityFence`、`AuthorityToken`、`acquire_fences`） |
| `src/bundle.rs` | bundle 导出：目录、摘要清单、受管源导出与封存收尾 |
| `src/bundle_import.rs` | 严格预检、阶段导入、激活发布、源释放 |

## 7. 旧世界核心与兼容桥

| 文件 | 职责 |
| --- | --- |
| `src/runtime.rs` | WP1–WP3 世界运行时（`Runtime`、`ReadOnlyRuntime`、写权模式、事务） |
| `src/storage.rs` | 旧 schema（`meta`/`events`/`projection`/`control`/`registry_*`）与写事务 |
| `src/domain.rs` | 领域类型与 `WorldState` |
| `src/action.rs` | 动作、意图、步骤与重规划 |
| `src/scheduler.rs` | 旧侧确定性调度与暂停围栏 |
| `src/mind.rs` / `observation.rs` / `view.rs` / `summary.rs` / `retrieval.rs` | 心智、观察屏障、授权视图、摘要、检索 |
| `src/wire.rs` / `src/mock.rs` / `mock_runtime.rs` | 严格 JSON 与 mock 运行时 |
| `src/genesis.rs` / `fault.rs` / `wp3_b.rs` / `wp3_c.rs` | 创世记录、故障注入点、WP3 兼容类型 |

## 8. 可执行文件（15 个）

`Cargo.toml` 声明 `default-run = "realworld"`；`src/main.rs` 是主 bin，`src/bin/` 下另有 14 个。

| 可执行文件 | 源文件 | 用途 | 编译门控 |
| --- | --- | --- | --- |
| `realworld.exe` | `src/main.rs` | 旧世界本机研究 CLI：`demo` / `status` / `events` / `replay` / `sqlite-info`；`demo` 固定跑 GOLD-MOVE | 无 |
| `realworld_demo.exe` | `src/bin/realworld_demo.rs` | 产品玩家 CLI：`init` / `play` / `replay` | 无 |
| `player_cli.exe` | `src/bin/player_cli.rs` | 早期玩家视图 CLI（`Runtime` + 授权查询） | 无 |
| `research_cli.exe` | `src/bin/research_cli.rs` | 早期研究者只读 CLI | 无 |
| `crash_probe.exe` | `src/bin/crash_probe.rs` | WP1 崩溃/恢复探针 | 未编译 `fault-injection` 时只打印提示并退出 2 |
| `wp4ab_crash_probe.exe` | `src/bin/wp4ab_crash_probe.rs` | 开放语义层的故障点探针 | 无 |
| `wp4ab_mock.exe` | `src/bin/wp4ab_mock.rs` | mock completion 实验与轨迹包 | 无 |
| `wp4ab_research.exe` | `src/bin/wp4ab_research.rs` | 研究 runbook 总入口（含 `research_pilot_tests`） | 大量函数由 `r1-research-pilot` / `g2-admission-offline` / `test-authority` 门控 |
| `wp4ab_g2_admission.exe` | `src/bin/wp4ab_g2_admission.rs` | G2 准入 runner | 未编译 `g2-admission-offline` 时打印 `G2_ADMISSION_STOP_NO_POST_FEATURE_REQUIRED` 并退出 2 |
| `g3_c0_offline.exe` | `src/bin/g3_c0_offline.rs` | G3-C0 离线门证据生成 | 无 |
| `r1_managed_transfer.exe` | `src/bin/r1_managed_transfer.rs` | 受管迁移全链 CLI（封存 → 授权 → 导出 → 预检 → 阶段 → 激活 → 释放） | 无 |
| `wp5b0_bundle_guard.exe` | `src/bin/wp5b0_bundle_guard.rs` | bundle 格式守卫（对 277 个冻结夹具逐例判定） | 无 |
| `wp5b1a_source_inventory.exe` | `src/bin/wp5b1a_source_inventory.rs` | 源码/数据库清点与摘要 | 无 |
| `wp5b2a_export.exe` | `src/bin/wp5b2a_export.rs` | 从既有数据库导出 bundle | 无 |
| `wp5b2b_stage_import.exe` | `src/bin/wp5b2b_stage_import.rs` | 目标侧阶段导入 | 无 |

## 9. 测试 target

- 42 个 `tests/*.rs` 集成测试文件。
- 库内 `#[cfg(test)]` 模块（`src/**`）与 `src/bin/wp4ab_research.rs` 内的 `research_pilot_tests`。
- 夹具：`tests/fixtures/wp5b0/**`（277 个文件，53 个目录，含 25 条冻结用例的 `oracle/EXPECTED_CASES.csv`）、`fixtures/FROZEN_MATERIALS/**`、`fixtures/` 下的 G2 合成审批与提案。
- feature 门控与逐 target 说明见 [../development/build-and-test.md](../development/build-and-test.md)。

## 10. 自证与文档产物

| 文件 | 作用 |
| --- | --- |
| `build.rs` | 编译期计算源码谱系指纹，写 `$OUT_DIR/source_lineage.rs`（域前缀 `realworld-source-lineage/1`） |
| `src/implementation_manifest.rs` | 暴露 `source_lineage_digest()` 与 `source_lineage_file_count()` |
| `src/evidence_verifier.rs` | 证据包校验器 |
| `SOURCE_LINEAGE.md` | 人类可读的指纹覆盖清单（代码不读它） |
| `scripts/gen_source_lineage.ps1` | 用同一算法重算并重写上面的清单 |
| `docs/development/operator-runbook.md` | 17 条 `#[ignore]` 的登记与理由 |
