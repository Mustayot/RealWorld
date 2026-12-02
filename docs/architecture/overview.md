# 架构总览

**English abstract.** RealWorld is an LLM-driven open-world role-play prototype.
The model proposes semantics; the program keeps identity, ordering, time, write
ownership and the event chain. A session is one authoritative world in three
separate stores (`open.sqlite`, `research.sqlite`, and the session files). Every
model call is authorized by a `ProviderPermit` and, on the research path, by a G2
admission ledger entry committed before the send. Model output is never history:
it is a proposal that must pass the open-semantics validator, a deterministic
reducer and an atomic SQLite commit. Replay recomputes the projection from the
committed event chain with no model call. This document is the human-readable
tour; mechanism detail lives in `docs/mechanisms/`.

本文是给人看的核心说明：RealWorld 为什么存在、现在能做什么与不能做什么、系统如何工作、以及按问题找代码的导航。

---

## 1. 为什么存在

角色扮演世界有一个反复出现的两难：

- 若世界语义写死在程序里（固定动作表、固定效果原语），世界就只能演程序已经想到的东西，玩家的自由输入会被吸收成有限动作，开放世界的说法不成立。
- 若把世界状态交给模型自由写入，就没有可信历史：同一件事可以被反复改写，事后无法复核，也无法判断某个后果是谁造成的。

RealWorld 的选择是**把两件事拆开**（ADR-0001，OPEN-2026-10-26）：

- **语义判断交给模型**：一句自然语言意味着什么、某个 NPC 相信什么、某个行动是否成立、冲突怎么判。
- **可信历史留给程序**：身份、编号、时间、顺序、幂等、写权、事件链与投影。

项目因此是一个**研究原型**，不是产品：它要验证的是"世界语义由 LLM 判断、程序只维护可信历史"这条路线是否成立（研究问题 RQ1–RQ5 与 SEM-01…05），而不是先做一款能上线的游戏。

## 2. 现在究竟能做什么、不能做什么

### 能做

- 在单个权威世界里跑 5 个 NPC、3 个地点，玩家以自然语言或命令行动（`src/product_world.rs` 定义世界与 actor 表）。
- 涉及模型的行动遵循授权视图、请求构建、适用的许可与准入、语义校验、确定性归约和 SQLite 提交边界；确定性快速路径无需模型请求（下文第 4 节）。
- 暂停、重开、干净停止、检查点派生（`/fork`），并保证任一时刻只有一个有效 writer epoch。
- 完全离线重放已提交历史，不触模型、不发网络请求。
- WP3C 受管存储可在无网络的情况下迁移；该能力不适用于当前 `realworld_demo` 产品世界（见 L-15）：源封存 → 导出 → 目标预检 → 阶段导入 → 激活 → 源释放（`src/authority_registry.rs`、`src/bundle.rs`、`src/bundle_import.rs`、`src/bin/r1_managed_transfer.rs`）。
- 历史 Windows 基线记录默认及正式研究 feature 组合均可编译且测试无失败（数字见 [../development/build-and-test.md](../development/build-and-test.md)）。

### 不能做

- **不能主张研究已通过。** 研究裁决是 CONDITIONAL / NOT_READY，五门中 P、G4、E 为 BLOCKED，60 项 case 中 39 项从未运行。工程收官通过 ≠ R1 研究 GO。见 [../limitations/known-limitations.md](../limitations/known-limitations.md)。
- **不能在无授权的情况下真实调用模型。** `ProviderPermit` 要求 A3 或 A4 批准，公开仓库不提供可供新调用使用的有效批准；历史 G3 研究批次（G3-C1R4-005）以 HTTP 200 + provider schema 无效停止。
- **不能验证模型身份。** 请求标签与回报标签不一致，状态为 `LABEL_VARIANT_UNVERIFIED`。
- **不是生产系统。** 没有多进程并发写、没有运维接口、没有向后兼容承诺；存储版本是 `open_v1` / `open_research_v2` 级别的研究期格式。

## 3. 系统怎么工作

一次玩家或 NPC 的行动，按下列顺序穿过系统。每一环都是独立可测的边界。

```text
Agent 输入（自然语言或命令）
   │  src/product_demo.rs  ProductSession::dispatch
   ▼
入口函数（产品层）
   │  player_action_or_speech / player_speech / wait_round
   ▼
授权视图（只给该 actor 能看的东西）
   │  src/product_view.rs  read_product_player / product_actor_sources
   ▼
心智请求（角色 + job + material digest）
   │  src/research_host.rs  prepare_research_call_for_actor_*
   ▼
ProviderPermit 与准入 ledger（发送前先落账）
   │  src/provider.rs  ProviderPermit::authorize_for_call
   │  src/g2_admission.rs  G2AdmissionLedger（研究路径）
   ▼
模型传输（唯一出口；失败即停，不重试）
   │  src/provider_http.rs  HttpModelTransport::invoke_with_response_capture
   ▼
开放语义校验（语义合不合法，来源可不可达）
   │  src/open_semantics.rs  OpenValidator::validate -> AdmissionDecision
   ▼
确定性 reducer（同一事件序列必得同一投影）
   │  src/open_reducer.rs  DeterministicOpenReplay
   ▼
SQLite 原子提交（事件 + 投影 + 回执 + 任务 + 幂等 + outbox）
   │  src/open_storage.rs  OpenCommitter::commit
   ▼
视图与持久化（下一次 /look、/status、replay 读到的就是它）
```

三条读取面永远分开：**事件链**（追加即历史）、**投影**（可由事件链重算）、**视图**（按授权裁剪后再给 actor）。模型只看得到视图与打包好的公开材料，看不到别人的私有认知。

## 4. 一个真实可执行的最短场景，端到端追踪

下面每一步都对应源码里真实存在的文件与函数。命令见 [../getting-started/quickstart.md](../getting-started/quickstart.md)。

### 4.1 `realworld_demo init --session <dir>`

1. `src/bin/realworld_demo.rs` 的 `main` 调 `realworld::product_demo::run_cli`。
2. `run_cli` 的 `"init"` 分支调 `init_session_for_world`（`src/product_demo.rs`）。
3. `ProductWorldFixture::for_world_id`（`src/product_world.rs`）拿到世界包：5 个 NPC、3 个地点、4 条通路、封存档案的键盘与门。
4. `OpenRuntime::create_with_branch`（`src/open_runtime.rs`）建立 `open.sqlite`；`seed_open_runtime` 写入种子事件。
5. `ResearchHost::create`（`src/research_host.rs`）建立 `research.sqlite`。
6. 落盘 `session.json`（`SessionMeta`）、`cursor.json`（`CursorFile`）、`product_slots.json` 与 `product_live_ledger.json`（`SlotLedger`）、`world.json`、`seed.json`、`evidence/` 目录。

结果：一个空的、可玩的、两者 epoch 对齐的会话。

### 4.2 `play --session <dir>`：打开会话

1. `run_cli` 的 `"play"` 分支构造 `ProductSession::open`（`src/product_demo.rs`）。
2. 校验 `SessionMeta.schema_version` 与 `pack_digest`；不一致直接 `INVALID_REFERENCE`，不猜。
3. `OpenRuntime::open_with_branch` 打开 `open.sqlite`，`ResearchHost::open` 打开 `research.sqlite`。
4. `ProductRunMode::from_config` 决定运行模式：无配置即 `OFFLINE_FIXTURE`；带 `--config` 且编译了 `live-model` 才是 `LIVE`。
5. 上次若停在半途，`in_flight` 槽位被降级为 `unknown` 并记 `OPEN_BLOCKED`（未决发送不得被当作未发生）。
6. `synchronize_runtime_epoch` 把世界 epoch 对齐到研究宿主 epoch；两侧暂停状态不一致就 `OPEN_BLOCKED`。
7. 打印 banner（`ProductSession::banner`）：模式、模型标签、世界、分支、玩家身份、可用命令。

### 4.3 `/look`

`dispatch` → `look` → `read_product_player`（`src/product_view.rs`）。返回该玩家的授权视图：所在位置、可见 NPC、收到的消息与回执。banner 与 `/look` 的输出里都没有别人的私有认知字段。

### 4.4 一句自然语言

以 `检查随身纸条，然后去档案室` 为例（复合计划）：

1. `dispatch` 发现不以 `/` 开头，转 `player_action_or_speech`。
2. `parse_bounded_player_intent`（`src/product_demo.rs`）先做有界意图解析，得到步骤与条件。
3. 步骤多于 1 或含条件时**不允许**只执行第一个可识别子句，转模型路径 `player_model_action`；单一明确动作才走 `player_typed_action` 快速路径。
4. 模型路径：`prepare_research_call_for_actor_with_material_and_authoritative_public_and_scoped_sources`（`src/research_host.rs`）生成待发调用，绑定 role、job、material digest。
5. 发送环节 `provider_exchange`（`src/product_demo.rs`）：live 模式先 `ProviderPermit::authorize_for_call`（`src/provider.rs`）再走 `HttpModelTransport`；离线模式用固定夹具决策并落盘 `evidence/step-*.request.json` / `.response.json`。
6. 模型输出被包装成 open 提案，经 `open_runtime` 的 `accept_candidate` → `OpenValidator::validate`（`src/open_semantics.rs`）得到 `AdmissionDecision`。
7. 通过后 `OpenCommitter::commit`（`src/open_storage.rs`）在一个 SQLite 事务里写事件、投影、回执、任务、幂等与 outbox；任一故障点回滚，历史不留半条。

### 4.5 `/wait`

`wait_round`（`src/product_demo.rs`）按 `fixture.npc_ids()` 顺序给每个 NPC 各准备一次调用：先取该 NPC 的授权视图与可达地点，收集同地点收件人并校验通讯可达性，再发心智请求。实测一轮产生 5 条事件，每个 NPC 一条。任一 actor 失败时走 `record_actor_failure`：记录失败类别、推进游标、不重发。

### 4.6 `/pause` 与 `/quit`

`pause` 先 `ResearchHost::pause("product_pause")` 再 `OpenRuntime::pause()`；后者会作废在途受信派发与暂存候选，然后置暂停位并写审计。`quit` 额外 `ResearchHost::close()` 并置 `clean_stop`。两者都写回 `cursor.json` 与槽位账本。

### 4.7 重开与 `replay`

重开走 4.2 的同一条 `ProductSession::open` 路径；`replay` 则完全不进 CLI 循环：`run_cli` 的 `"replay"` 分支调 `replay_session`，后者重新校验 `pack_digest`，`OpenRuntime::open_with_branch` + `replay_offline()` 从事件链重算投影，输出 `mode: REPLAY`、`live_posts: 0`。

> 历史缺陷：带 UTF-8 BOM 的 `/resume` 曾进入自然语言路径，导致暂停守卫返回 `WRITER_NOT_ACTIVE`。词法层修复及对应回归测试见 [L-07](../limitations/known-limitations.md)。这不是对所有 writer epoch 或重开场景的验证。

## 5. 关键数据结构

| 结构 | 位置 | 作用 |
| --- | --- | --- |
| `WorldState` | `src/domain.rs` | 旧世界层的状态聚合（WP1/WP2 世界：actor、位置、事实、任务）。产品线用的是下面两层的组合。 |
| `OpenProjection` | `src/open_domain.rs` | 开放世界的投影：`seq`、`head_digest`、实体、事实、先例、话语、可见性回执。可由事件链重算，是唯一被读取的世界视图来源。 |
| `OpenChange` / `OpenProposal` / `OpenDisposition` | `src/open_wire.rs` | 模型可提交的语义变更草案与处置（propose / idle 等）。`OPEN_SCHEMA_VERSION` 定义其 schema。 |
| `AdmissionDecision` / `ValidatedOpenChanges` | `src/open_semantics.rs` | 准入结论（接受 / 拒绝 / 澄清 / 暂停）与已校验变更集；拒绝原因是稳定错误码。 |
| `ResearchRecord` / `ResearchHead` / `ProviderCommitTicket` | `src/research_domain.rs` | 研究宿主侧的追加式记录、头摘要与提交票据；票据把一次 provider 输出绑定到一次世界提交。 |
| `G2AdmissionIdentity` / `G2AuthorityCommitWitness` | `src/g2_admission.rs` | 一个发送槽位的冻结身份（approval、batch、slot、head、epoch、context/material/source/request digest…）与提交后由运行时回读产生的权威见证。字段私有，调用方无法自造。 |
| `ProviderPermit` / `LiveApproval` | `src/provider.rs` | 单次调用的授权凭证，绑定 role、material digest、job、request digest 与有效期。 |
| `TransferGrant` / `WriterControl` / `DestinationOffer` / `TransferPhase` | `src/authority_registry.rs` | 受管迁移的授权、写权控制、目标 offer 与阶段状态机。 |
| `TrustedDispatchSetSeal` / `DependencyCertificate` | `src/open_trusted.rs` | 受信派发集的封条与依赖证书，用于证明"同一批候选按同一顺序处理"。 |

## 6. SQLite schema 家族

三族 schema 各自独立演进，表名带前缀，混用即 bug。

### `open_v1_*`（开放世界存储，`open.sqlite`）

由 `src/open_storage.rs` 建立：

- 元信息与链：`open_v1_meta`、`open_v1_events`（`seq`、`event_id`、`event_digest`、`previous_event_digest`）、`open_v1_projections`。
- 幂等与在途：`open_v1_jobs`、`open_v1_pending_jobs`。
- 派生面：`open_v1_audit`、`open_v1_narration`、`open_v1_visibility`、`open_v1_outbox`。
- 研究方向：`open_v1_research_records`、`open_v1_mind_updates`、`open_v1_mind_state`、`open_v1_experience_memories`、`open_v1_pending_mind_intents`、`open_v1_action_intents`。
- 候选竞争：`open_v1_candidate_groups`、`open_v1_settlement_journal`，以及 `open_v2_dispatch_sets`、`open_v2_candidates`、`open_v2_settlement_journal`、`open_v2_actor_fairness`。

### `open_research_v2_*`（研究宿主存储，`research.sqlite`）

由 `src/research_store.rs` 建立：`meta`、`records`、`jobs`、`calls`（含请求/响应字节与 digest）、`commit_tickets`、`checkpoints`、`mind_items`、`receipts`、`workflows`、`tasks`、`observations`、`outbox`、`projection`、`branch_origins`、`audit`、`trusted_single_sends`。

### 受管迁移与权威注册表

- `src/authority_registry.rs`（版本常量 `r1.authority-registry/0.1`）：`registry_meta`、`writer_control`、`transfer_operations`。
- `src/bundle.rs` / `src/bundle_import.rs`：bundle 是导出物（目录 + 摘要清单），不是新数据库；导入侧做严格预检后再阶段化。
- `src/open_registry.rs`：`open_registry_meta`、`open_registry_operations`、`open_registry_writer_leases`（分支注册与写租约）。
- 迁移期并存：`src/storage.rs` 的旧 `meta` / `events` / `projection` / `control` 一族，以及 `src/g2_admission.rs` 的 `g2_admission_*` 表（`meta` / `approvals` / `slots` / `fences`）。

## 7. 安全与因果不变量

1. **Fail-closed。** 未知、未绑定、过期、歧义都停下并给稳定错误码；没有隐式重试，没有 best-effort 兜底。
2. **无隐式重试。** 结果未决（`unknown`）的发送槽位在重开后被标记，不会被当作"没发生过"而重发；G2 账本用 `STABLE_ONCE` 语义挡住重复与未决复用。
3. **Provider 唯一授权路径。** 每个出网调用都必须持 `ProviderPermit`；permit 字段私有，绑定在 provider 核心内部生成，适配器无法伪造。
4. **发送前落账。** 研究路径在传输之前把发送意图写入 G2 账本；凭证与传输失败都留痕，不留"调用过但没记录"的空隙。
5. **写权栅栏。** 一个世界只有一个有效 writer epoch；受管存储拒绝旧式即时写（`AUTHORITY_REQUIRED`）；迁移必须在源封存后才允许目标激活。
6. **确定性 replay。** 同一事件链必须得到同一投影摘要；replay 不调模型、不发网络请求。归约器只读事件，不读环境。
7. **模型不写历史。** 模型输出只能是提案；提案必须通过 validator、reducer 与原子提交才能进入历史。程序不允许调用方提交 SQL。
8. **私有认知不越界。** 视图按 actor 裁剪；泄漏测试存在且不得放宽。

## 8. 已知限制与未解决问题

完整清单（含每一条的状态与解除条件）见 [../limitations/known-limitations.md](../limitations/known-limitations.md)。要点：

- 研究裁决 CONDITIONAL / NOT_READY；SEM-01…05 与 G4 无真实证据。
- 真实模型验证受授权限制，公开仓库不提供可供新调用使用的 A3/A4 批准；历史产品 A4 批准不授予新的研究调用。
- 模型身份 `LABEL_VARIANT_UNVERIFIED`。
- L-07 的 BOM 命令解析缺陷已修复；暂停态非法写入仍应返回 `WRITER_NOT_ACTIVE`，其他重开/写权场景不由该修复证明。
- 17 条 `#[ignore]` 依赖操作者提供的目录或授权；`tests/wp5b2a_export.rs` 需要 `.git`。
- 旧 provider 消息读取器已有回归修复（L-11）；历史捕获材料的精确恢复仍受其原始 wire 契约及外部证据约束，见 operator runbook。
- 受管迁移与产品层是在收官阶段才合并到一起的两条能力链；历史实测确认产品世界不支持既有 WP3C 受管迁移链（L-15）。

## 9. 按问题找代码

| 我想知道 / 想改 | 去这里 |
| --- | --- |
| NPC 如何决定行动 | `src/product_demo.rs` 的 `wait_round` → `src/research_host.rs` 的 `prepare_research_call_for_actor_*` → `src/research_mind.rs`；心智状态存 `open_v1_mind_state` |
| 玩家的一句自然语言怎么变成事件 | `src/product_demo.rs` 的 `player_action_or_speech` → `player_typed_action` / `player_model_action` → `src/open_runtime.rs` 的 `product_submit_actor_action` |
| 如何暂停 / 恢复 / 重开 | `src/product_demo.rs` 的 `pause` / `resume` / `quit`；世界侧 `src/open_runtime.rs` 的 `pause` / `reopen`；研究侧 `src/research_host.rs` 的 `pause` / `resume` / `close` |
| 会话如何派生子世界 | `ProductSession::fork`（`src/product_demo.rs`）→ `ResearchHost::fork_at` + `OpenRuntime::create_fork_from_projection` |
| 如何配置与授权模型 | `src/provider.rs`（`ProviderProfile`、`LiveApproval`、`ProviderPermit`）；产品侧 `ProductRunMode::from_config`（`src/product_demo.rs`） |
| 发送准入账本在哪 | `src/g2_admission.rs`、`src/g2_live_admission.rs`；表 `g2_admission_slots` |
| 语义校验的判据在哪 | `src/open_semantics.rs`（`OpenValidator::validate`、`AdmissionDecision`） |
| 事件如何归约成投影 | `src/open_reducer.rs`（`DeterministicOpenReplay`） |
| 世界数据如何原子提交 | `src/open_storage.rs`（`OpenCommitter::commit`、`OpenFaultPoint`） |
| 世界与 NPC 的内容定义在哪 | `src/product_world.rs`（`PRODUCT_NPC_IDS`、`PRODUCT_LOCATION_IDS`、`ROUTES`、`ACTORS`、`PRODUCT_UNSUPPORTED`） |
| 受管迁移怎么做 | `src/authority_registry.rs`、`src/authority_fence.rs`、`src/bundle.rs`、`src/bundle_import.rs`、`src/bin/r1_managed_transfer.rs`；说明见 [../mechanisms/managed-transfer.md](../mechanisms/managed-transfer.md) |
| 如何运行测试、feature 怎么配 | [../development/build-and-test.md](../development/build-and-test.md) |
| 证据与门禁在哪 | 本仓库 `research/` 目录；离线产物与操作者所需的目录见 [../limitations/known-limitations.md](../limitations/known-limitations.md) |
| 实现身份指纹怎么算 | `build.rs` + `src/implementation_manifest.rs`；人类可读清单 `SOURCE_LINEAGE.md` |
| 错误码从哪来 | `src/lib.rs` 的 `Error`（只含 `&'static str` 稳定码）；各模块 `Error::new("CODE")` |
