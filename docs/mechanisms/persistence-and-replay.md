# 持久化与重放

English abstract: history is an append-only, hash-chained event table; the
projection is a cache that must be reproducible from that chain. Replay
recomputes the projection with no model call and no network. Idempotency keys,
send-slot ledgers and pause cursors live beside the history so an interrupted
process resumes into a defined state rather than an inferred one.

## 1. 三个存储，三个职责

| 存储 | 文件 | 谁写 | 说明 |
| --- | --- | --- | --- |
| 开放世界存储 | `open.sqlite` | `OpenRuntime` / `OpenCommitter` | 事件链、投影、审计、可见性、outbox、候选竞争 |
| 研究宿主存储 | `research.sqlite` | `ResearchHost` / 研究存储 | 记录链、调用与响应字节、提交票据、检查点、心智条目 |
| 产品会话文件 | 目录内 JSON/JSONL | `ProductSession` | 会话身份、游标、发送槽位账本、转录与 trace |

三者分离是刻意的：世界历史和研究记录的生命周期不同（研究记录可以作废、可以重放到另一个分支），混在一张表里会让"重放世界"变成"重放实验"。

## 2. 事件链

`open_v1_events` 的列就是为了让链可校验：

```text
seq                   序号（文本存储，避免精度问题）
event_id              事件身份，UNIQUE
event_digest          本事件摘要
previous_event_digest 上一事件摘要
json                  事件负载
```

链的完整性判据是"每条的 `previous_event_digest` 等于上一条的 `event_digest`，且 `seq` 连续"。任何缺口都是 `CORRUPT_STATE`，不做修复性猜测。

`open_v1_projections` 只有一行（`id = 0`），存 `json` 与 `state_digest`。它是**缓存**：可以从事件链重算。因此"投影坏了"和"历史坏了"是两种严重程度完全不同的事故。

## 3. 归约与重放

- `src/open_reducer.rs` 的 `DeterministicOpenReplay` 实现 `OpenReplay`：输入事件链，输出投影。它不读时钟、不读环境、不调模型。
- `src/open_runtime.rs` 的 `replay_offline()` 用已提交事件重算并返回 `OpenProjection`（含 `seq` 与 `head_digest`）。
- `src/product_demo.rs` 的 `replay_session` 是产品侧入口：先校验 `session.json` 里的 `branch_id` 与 `pack_digest` 与世界包一致（不一致即 `INVALID_REFERENCE`），再 `OpenRuntime::open_with_branch` + `replay_offline`，输出 `mode: REPLAY`、`live_posts: 0`。

重放的**强度**在于：它不给模型任何机会参与，因此"两个进程从同一事件链得到同一投影"是一个可以机器判定的命题，而不是叙事。

旧世界侧存在同名的 `replay` 能力（`src/runtime.rs`，`realworld replay --db`），语义一致：重算并比对，不修改历史。注意 `Runtime::open` 会把世界安全地重开为 PAUSED 并让旧 `run_epoch` 失效——旧 CLI 的 `status` / `events` / `replay` / `sqlite-info` **不是无副作用观察器**，这一点写在 `src/main.rs` 的帮助文本里。

## 4. 幂等

`open_v1_jobs` 以 `idempotency_key` 为主键，同时存 `request_digest`、`event_id`、`event_digest`、`seq`。同一个 key + 同一个 digest 的重放请求得到"已存在"答复（`Ack.idempotent_replay = true`），不会产生第二条事件；同一个 key + 不同 digest 是错误，不是覆盖。

这条规则让"客户端重试"变成安全操作，也正是为什么传输层自己**不允许**隐式重试：重试必须由上层用同一个幂等键显式发起。

## 5. 断点与未决状态

- `cursor.json`：`next_step`、`paused`、`clean_stop`。它回答"下一次从哪继续"，以及"上次是干净停止还是被打断"。
- `product_slots.json` / `product_live_ledger.json`：发送槽位账本，记录每个槽位的状态、job、call、请求/响应摘要与错误码。
- 打开会话时，遗留的 `in_flight` 槽位被降级为 `unknown` 并记 `OPEN_BLOCKED: prior provider outcome is unknown`：**未决不等于未发生**。
- `synchronize_runtime_epoch`：世界 epoch 落后则推进，世界 epoch 超过研究宿主即 `STALE_EPOCH`；两侧暂停状态不一致即 `OPEN_BLOCKED`。epoch 是"谁还有写权"的时钟，不允许两边各算各的。

## 6. 崩溃安全

`OpenFaultPoint`（`src/open_storage.rs`）枚举事务内的注入点，覆盖事件后、投影后、回执后、任务后、幂等后、outbox 后，以及分支阶段（创建后、已创建、已验证）、子纪元提交后、重命名前后、注册表发布前后、应答前后。`src/lib.rs` 的 `FaultPoint` 是旧世界侧的对应集合。

测试在这些点强制中断进程，然后重开并断言：世界要么是提交前状态，要么是提交后状态；没有"事件写了但投影没写"或相反的组合。这就是"原子提交"在本项目里的操作化定义。

旧世界侧的 `crash_probe` 需要 `--features fault-injection`，未编译该 feature 时它只打印提示并退出 2——故意如此，避免误以为故障注入随时可用。

## 7. 重放证明了什么、没证明什么

**证明**：给定这条事件链，投影可以确定性重算；重放过程没有模型、没有网络、没有外部时钟依赖；提交的原子性在注入点上成立。

**不证明**：世界内容"对不对"。语义是否正确由研究问题（SEM/G3）判定，而那些门是 BLOCKED。重放是工程性质，不是研究结论。

## 8. 想改动时看哪里

| 想改的东西 | 位置 |
| --- | --- |
| 事件与投影表结构 | `src/open_storage.rs` 的建表语句 |
| 归约规则 | `src/open_reducer.rs` |
| 提交顺序与故障点 | `src/open_storage.rs` 的 `OpenCommitter::commit`、`OpenFaultPoint` |
| 幂等语义 | `src/open_storage.rs`（`open_v1_jobs`）+ `src/lib.rs` 的 `Ack` |
| 游标与槽位 | `src/product_demo.rs` 的 `CursorFile` / `SlotLedger` / `persist_cursor_and_slots` |
| epoch 对齐 | `src/product_demo.rs` 的 `synchronize_runtime_epoch` |
| 产品重放入口 | `src/product_demo.rs` 的 `replay_session` |
| 旧世界重放 | `src/runtime.rs`、`src/main.rs` |
