# 开放语义：模型判断语义，程序维护可信历史

English abstract: the model may only propose semantics. `OpenProposal`
(`r1.open/1.0`) carries a disposition and a list of typed changes
(`EntityCreate`, `FactAssert`, `FactRetire`, `UtteranceRecord`, `PrecedentAdd`,
`ActorActivate`, `ActionWait`). `OpenValidator` decides whether a proposal may
become history, and a deterministic reducer computes the projection from the
accepted event chain. Identity, ordering, time, source scope and write ownership
are never taken from model output.

## 1. 决策本身

ADR-0001（提交号 OPEN-2026-10-26）定下的分工：

| 谁 | 负责什么 |
| --- | --- |
| 模型 | 这句话是什么意思、这个行动是什么、某个冲突怎么判、某个 NPC 相信什么、某个设定留白处该怎么补 |
| 程序 | actor 身份、世界/分支身份、编号、时间、顺序、幂等、写权、事件链、投影、原子性 |

理由很简单：语义是开放的，无法穷举成固定动作表；而历史必须是可信的，不能交给一个会编造的组件。所以模型永远只产"提案"，提案要过一道明确的门才能落地。

历史上的旧路线（WP1–WP3）用的是固定效果原语：动作 → 预定义效果 → 状态变更。它现在仍在代码里（`src/action.rs`、`src/runtime.rs`），但产品线不再走它。开放语义层的入口是 `src/open_*.rs`。

## 2. 提案的形状

模型输出被解析成 `OpenProposal`（`src/open_wire.rs`，schema 版本 `r1.open/1.0`）：

- `disposition`：`propose` / `clarify` / `reject`。
- `changes`：一组带 `op_key` 与 `source_refs` 的变更。当前支持的操作是
  `entity_create`、`fact_assert`、`fact_retire`、`utterance_record`、
  `precedent_add`、`actor_activate`、`action_wait`。
- `evidence_refs`、`unknowns`：模型引用到的来源与它自己承认的不确定处。

`source_refs` 不是装饰：每一条变更都必须指明它依据哪些权威来源，校验阶段会逐条核对这些来源是否在本次调用的授权源集合内。

注意 `disposition` 是 `reject` 也是合法输出：模型可以拒绝执行，程序不得把拒绝解释成"那就执行一个空动作"。

## 3. 准入：`OpenValidator`

`OpenValidator`（`src/open_semantics.rs`）持有一个世界包快照、`run_epoch`、`writer_generation`、当前 head 与读集摘要，可选带一个投影。`validate` 返回 `AdmissionDecision`：

| 结论 | 含义 | 后续 |
| --- | --- | --- |
| `Ready(ValidatedOpenChanges)` | 变更集合法且来源已核对 | 进入归约与提交 |
| `NeedsClarification { question }` | 语义有歧义，需要问 | 变成对玩家/actor 的澄清，不写历史 |
| `Rejudge { reason }` | 展示前的有限重判 | 走一次重判流程，不是无限循环 |
| `Rejected { code, reason }` | 非法 | 稳定错误码，不写历史 |
| `Paused { code }` | 世界已暂停 | 调用方拿 `WRITER_NOT_ACTIVE` 之类的码失败即停 |

判据的骨架：

1. **绑定**：提案的 job / attempt / world / branch / pack digest 必须与本次授权一致，否则拒绝。
2. **基线**：提案声明的 `base_head` 必须等于校验时的 head；世界的 epoch 与 writer generation 必须匹配，否则是 `STALE_EPOCH` / `WRITER_NOT_ACTIVE` 一类失败。
3. **来源**：每条变更的 `source_refs` 必须落在授权源集合内，私有材料不得被上升为公开事实。
4. **结构**：`op_key` 唯一，引用指向本次批次内存在的对象，文字字段不超限。
5. **可见性**：一条事实进入谁的视图由程序决定，不由模型决定。

## 4. 归约与提交

准入通过不等于写入。顺序是：

```text
ValidatedOpenChanges
   │  src/open_reducer.rs  DeterministicOpenReplay
   ▼
新投影（同样的输入必然得到同样的 seq 与 head_digest）
   │  src/open_storage.rs  OpenCommitter::commit
   ▼
一个 SQLite 事务：事件 + 投影 + 回执 + 任务 + 幂等键 + outbox
```

- **归约是纯函数式的**：只读事件链与投影，不读时钟、不读环境、不调模型。同一事件链必须得到同一投影摘要，这是 replay 可信的前提。
- **提交是全或无**：`OpenFaultPoint` 枚举列出事务内的注入点（事件后、投影后、回执后、任务后、幂等后、outbox 后、分支阶段各点等），测试在这些点强制崩溃，验证重开后世界要么是旧状态要么是新状态，没有半条历史。
- **幂等**：`open_v1_jobs` 用 `idempotency_key` 与 `request_digest` 挡住重复提交；重复请求得到"已存在"的答复，而不是第二条事件。

## 5. 私有认知与叙述

- **视图裁剪**：actor 只能看到自己被授权的视图（`src/product_view.rs`、`src/view.rs`）。心智状态存在 `open_v1_mind_state` / `open_v1_mind_updates`，读取时按 actor 切分。
- **通讯可达性**：说话前先校验收件人与说话人是否在同一可达位置（`validate_product_communication`）；不可达的收件人不会被塞进事件。
- **叙述门**：`SafeNarrationGate`（`src/open_narration.rs`）在展示前过滤；展示后的错误只能通过新事件纠正，不得暗改历史。
- **观察屏障**：`src/open_observation.rs` 的授权观察与 `ObservationPointKind` 决定某条事件在谁的视角里可见。

## 6. 这套机制**没有**证明什么

必须同时说明，否则会误读代码：

- SEM-01…05 在权威 case 矩阵中全部 BLOCKED（E0105、E0119）。代码实现了机制，但没有"真实模型在开放语义上成立"的证据。
- 两次真实 G3 批次都以失败停止：一次 HTTP 200 + 空 content，一次 HTTP 200 但 provider schema 无效（E0062、E0063、E0129、E0130）。因此"模型能自由产生合法语义变更"这一条**没有**真实证据。
- 演示与测试里的合法提案由夹具或 mock 提供。它们证明的是**机制与门禁在起作用**，不是模型的语义质量。

换句话：本文件描述的是**程序这一侧的契约**，不是研究结论。

## 7. 想改动时看哪里

| 想改的东西 | 位置 |
| --- | --- |
| 提案能表达哪些操作 | `src/open_wire.rs` 的 `OpenChange` |
| 准入判据 | `src/open_semantics.rs` 的 `OpenValidator::validate` |
| 投影字段 | `src/open_domain.rs` 的 `OpenProjection` |
| 归约语义 | `src/open_reducer.rs` 的 `DeterministicOpenReplay` |
| 提交顺序与故障点 | `src/open_storage.rs` 的 `OpenCommitter::commit`、`OpenFaultPoint` |
| 谁看得见什么 | `src/open_observation.rs`、`src/product_view.rs` |
| 展示前过滤 | `src/open_narration.rs` 的 `SafeNarrationGate` |

改动这些地方会改变历史格式。任何历史格式变化都需要同时更新 replay 断言与决策记录（见 [../decisions/adr-0001-llm-world-semantics.md](../decisions/adr-0001-llm-world-semantics.md)）。
