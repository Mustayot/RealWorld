# 术语表

English abstract: fixed vocabulary for this repository. The five capability
words are normative; the domain terms below are used with exactly one meaning
each, and the "enforced in" column points at the code that makes the word true
rather than aspirational.

## 1. 五级能力词（规范用法）

中英一一对应，不得混用，不得用"支持"替代。

| 英文 | 中文 | 含义 | 判据 |
| --- | --- | --- | --- |
| Implemented | 已实现 | 代码存在、可构建、行为可被本地夹具触发 | 不涉及语义质量 |
| Verified | 已验证 | 有可复核证据，且证据范围覆盖结论用语 | 本项目仅限工程与本地确定性层 |
| Experimental | 实验性 | 有真实调用与记录，但覆盖不全、身份未证或有已登记缺陷 | 不得升格为已验证 |
| Unsupported | 不支持 | 现有证据反证，或代码明确拒绝 | 不是"还没做"，是"不成立" |
| Unresolved | 未解决 | 证据不足、尚无定论 | ≠ 被反证 |

使用规则：

- 一句话只能落在一个级别上。"部分支持"这种写法不合法，应改为"Experimental，且范围为 X"。
- `Unresolved` 必须附带"解除所需动作"，否则读者无法判断它离结论有多远。

## 2. 领域术语

| 术语 | 定义 | 代码位置 |
| --- | --- | --- |
| 世界包 world pack | 一个世界的规则、actor 集合、公开材料与摘要；世界身份由 `pack_digest` 固定 | `src/open_pack.rs`、`src/product_world.rs` |
| 事件 event | 已提交的历史条目，带 `event_id`、`event_digest` 与 `previous_event_digest` | `src/open_storage.rs`（`open_v1_events`） |
| 投影 projection | 由事件链确定性重算出的世界状态；是缓存，不是权威 | `src/open_domain.rs`（`OpenProjection`）、`src/open_reducer.rs` |
| 提案 proposal | 模型提出的语义草案；**不是历史** | `src/open_wire.rs`（`OpenProposal`） |
| 变更 change | 提案内一条可执行语义操作（`entity_create`、`fact_assert` 等） | `src/open_wire.rs`（`OpenChange`） |
| 准入 admission | 判定一个提案能否进入历史的过程与结论 | `src/open_semantics.rs`（`AdmissionDecision`） |
| 校验器 validator | 执行准入判据的组件 | `src/open_semantics.rs`（`OpenValidator`） |
| 归约器 reducer | 把已接受变更与既有投影合成新投影的确定性函数 | `src/open_reducer.rs`（`DeterministicOpenReplay`） |
| 提交器 committer | 在一个 SQLite 事务里写事件与全部派生面的组件 | `src/open_storage.rs`（`OpenCommitter`） |
| 故障点 fault point | 事务内的命名注入点，用于证明原子性 | `src/open_storage.rs`（`OpenFaultPoint`）、`src/lib.rs`（`FaultPoint`） |
| 许可 permit | 单次模型调用的授权凭证，绑定 role、material digest、job 与 request digest | `src/provider.rs`（`ProviderPermit`） |
| 批准 approval | 授权上限的来源（stage、角色白名单、材料白名单、额度、有效期） | `src/provider.rs`（`LiveApproval`） |
| 预留 reservation | 发送前的一次性消耗凭证，防止重复发送 | `src/provider.rs`（`ProviderSendReservation`） |
| 准入账本 admission ledger | 记录每个发送槽位从冻结到提交的持久账本 | `src/g2_admission.rs`（`G2AdmissionLedger`） |
| 槽位 slot | 一个 (batch, step/actor) 的发送位置；状态唯一，不可复用 | `src/g2_admission.rs`（`g2_admission_slots`） |
| 见证 witness | 提交后由运行时回读产生的权威证据，字段私有 | `src/g2_admission.rs`（`G2AuthorityCommitWitness`） |
| 提交票据 commit ticket | 把一次 provider 输出绑定到一次世界提交的凭证 | `src/research_domain.rs`（`ProviderCommitTicket`） |
| 记录链 record chain | 研究宿主侧的追加式记录与头摘要 | `src/research_store.rs`（`open_research_v2_records`） |
| 检查点 checkpoint | 可派生分支的共同历史位置 | `src/research_host.rs`、`src/research_store.rs` |
| 分支 branch | 从一个检查点派生的独立历史线 | `src/open_registry.rs`、`src/research_host.rs` |
| 纪元 epoch | 写权时钟；epoch 变更即旧写者失权 | `src/open_runtime.rs`、`src/runtime.rs` |
| 栅栏 fence | 在受管模式下强制"先拿写权再写"的机制 | `src/authority_fence.rs` |
| 受管迁移 managed transfer | 世界在封存源之后于目标激活的受控过程 | `src/authority_registry.rs`、`src/bundle*.rs` |
| 迁移阶段 transfer phase | 迁移状态机的命名阶段 | `src/authority_registry.rs`（`TransferPhase`） |
| 传输未决 TRANSFER_UNCERTAIN | 迁移中断后的显式不确定状态，不自动消解 | `src/authority_registry.rs` |
| bundle | 导出物：分节数据 + 摘要清单 + 根摘要 | `src/bundle.rs` |
| 幂等键 idempotency key | 让重复提交得到"已存在"答复而非第二条事件的键 | `src/open_storage.rs`（`open_v1_jobs`） |
| 心智 mind | 某个 actor 的私有认知状态（信念、目标、策略等） | `src/product_mind.rs`、`src/mind.rs` |
| 回执 receipt | 某个 actor 收到某件事的证据，用于追溯"它怎么知道的" | `src/open_domain.rs`、`src/research_store.rs` |
| 观察屏障 observation barrier | 决定某条事件在谁的视角里可见的机制 | `src/open_observation.rs`、`src/observation.rs` |
| 叙述门 narration gate | 展示前的过滤，展示后不得暗改历史 | `src/open_narration.rs`（`SafeNarrationGate`） |
| 授权视图 authorized view | 按 actor 裁剪后的只读视图 | `src/product_view.rs`、`src/view.rs` |
| material digest | 一次调用所依据材料集合的摘要，permit 与账本都绑定它 | `src/provider.rs`、`src/g2_admission.rs` |
| request digest | 请求字节的摘要，绑定 permit、预留与账本 | `src/provider.rs` |
| model-context/2 | 当前 provider wire 布局：有序多消息（契约、稳定前缀、历史头、动态状态、当前任务） | `src/product_wire.rs` |
| seed 模式 | 产品离线初始模式 `SEED/NOT_LIVE`，明确不是 live | `src/product_world.rs` |
| `LABEL_VARIANT_UNVERIFIED` | 请求模型标签与回报标签不一致时的状态；不阻断机制，阻断身份结论 | `src/research_pilot.rs` 等批次记录 |
| fail-closed | 不确定即停止并留痕；不重试、不降级检查 | 全仓库纪律，见 `docs/mechanisms/provider-admission.md` |

## 3. 易混词对照

| 不要写成 | 应写成 | 原因 |
| --- | --- | --- |
| 支持暂停/恢复 | 已暂停/重开可用（Verified，产品离线链路） | 五级词 |
| 通过研究评审 | 研究裁决 CONDITIONAL / NOT_READY | 结论越界 |
| 模型已认证 | 模型身份 `LABEL_VARIANT_UNVERIFIED` | 身份未证 |
| 生产可用 | 研究原型 | 阶段误标 |
| 事件与投影一致即正确 | 事件与投影一致即可重放；语义正确性未证 | 混淆工程与研究 |
| 重试后成功 | 失败即停，不重试 | 违反设计意图 |
