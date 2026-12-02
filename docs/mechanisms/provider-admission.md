# ProviderPermit、G2 准入账本与失败即停

English abstract: every model send crosses one authorization boundary. A
`ProviderPermit` binds a call to an A3/A4 approval, a role, a material digest, a
job id, a request digest and an expiry. On the research path a G2 admission
ledger entry is frozen and reserved *before* the transport call, so an
interrupted send is recorded as uncertain instead of silently retried. Failure
stops the batch; nothing in this layer retries, falls back, or downgrades a
check.

## 1. 为什么要两层

一次真实调用的危险不在于"发不出去"，而在于三种失序：

1. 发出去但没记账，于是同一槽位可以被重复发送（费用与证据都失真）。
2. 发出去了但结果未知，重开后被当成"没发生过"重发，世界拿到两条互斥的事实。
3. 模型返回了 200，但内容不合 schema，被当成成功继续往下走。

因此本项目把发送拆成两层纪律：**许可**（能不能发这件事）与**账本**（这件事发到哪一步了）。

## 2. 许可：`ProviderPermit`

`src/provider.rs`。三个类型构成一条链：

- `ProviderProfile`：endpoint、请求模型、限值；`digest()` 与 `validate()` 给出稳定摘要与合法性。
- `LiveApproval`：approval id、stage、implementation/study manifest digest、provider profile digest、允许的 role 列表、允许的 material digest 列表、限值与有效期、用户授权证据引用、复核见证引用。
- `ProviderPermit`：单次调用的凭证。字段全部私有，构造只能经由 provider 核心。

`ProviderPermit::authorize` 的判据是硬性的：

```text
approval.stage 必须是 A3 或 A4                    否则 A3_A4_REQUIRED
approval.valid_until 必须晚于当前可信时钟          否则 A3_A4_REQUIRED
user_authorization_evidence_ref 不能为空           否则 A3_A4_REQUIRED
每个 review_attestation_ref 必须出现在复核目录中    否则 A3_A4_REQUIRED
approval.provider_profile_digest 必须与 profile 一致 否则 A3_A4_REQUIRED
allowed_roles 不能为空；限值不能为 0               否则 A3_A4_REQUIRED / LIMIT_REACHED
```

`authorize_for_call` 在此之上再加三重绑定，越界即拒绝：

| 检查 | 失败码 |
| --- | --- |
| material digest、job id、request digest 形状合法 | `PROVIDER_PERMIT_BINDING` |
| 本次 role 在 `allowed_roles` 内 | `PROVIDER_PERMIT_ROLE_MISMATCH` |
| 本次 material digest 在 `allowed_material_digests` 内 | `PROVIDER_PERMIT_MATERIAL_MISMATCH` |

`validate_for_call` / `validate_for_request` 在真正跨过信任边界前再核一次：调用方提供具体的请求绑定，permit 不暴露字段供人拼装。设计意图写在源码注释里：适配器不能通过检视或改写私有字段来伪造一个"看起来合法"的 permit。

`ProviderInvocationContext::from_trusted_clock` 把 profile 与 material digest 与可信时钟绑定，避免用调用方给的系统时间蒙过有效期。

## 3. 预留：`ProviderSendReservation`

`src/provider.rs`。一次发送在传输前先 `consume_for_request(request_digest)`：digest 对不上就拒绝；对上了就一次性消耗，第二次不可能成功。这把"发了两次"变成一个不可能状态，而不是一个靠自觉避免的错误。

## 4. 账本：G2 准入（`src/g2_admission.rs`）

版本常量 `g2.admission.frozen-transport-ledger/2`。核心事实：**每个槽位只有一条冻结身份**，没有 `expected == actual` 这种"你说是就是"的预约 API。

`G2AdmissionIdentity` 冻结的字段包括：approval id 与摘要、过期时间、batch、slot、call id、world、branch、actor、role、head digest、run epoch、context digest、material digest、source digest、request digest、provider alias、endpoint、model alias、nonce，以及可选的上一槽位与上一提交摘要。

状态推进（同名方法即入口）：

```text
freeze_approval(identity)          冻结该槽位的唯一身份
reserve_once(...)                  STABLE_ONCE 预留：重复或未决复用都被挡
mark_send_attempted(identity)      记"即将越过边界"
record_real_http_post(identity)    记一次真实 POST（计数真实外呼）
mark_outcome_unknown(identity)     结果未决 → 重开时必须失败即停
commit_success / commit_success_with_witness   世界确实提交了
commit_no_world_effect(identity)   合法地没有世界效果（例如 idle）
slot_state / slot_state_optional / real_http_post_count / state   只读查询
```

两条关键性质：

- **发送前落账**：`mark_send_attempted` 在传输之前写；因此"调用过但没记录"这个状态不存在。
- **未决即围栏**：`mark_outcome_unknown` 之后重开，该槽位不允许复用；产品会话在打开时把遗留的 `in_flight` 槽位降级为 `unknown` 并记 `OPEN_BLOCKED: prior provider outcome is unknown`。

`G2AuthorityCommitWitness` 是提交后由运行时**回读**持久化事件与投影头产生的见证，字段私有，用于证明"这条响应确实进了这条历史"，而不是让调用方自己声明成功。

## 5. 真实入口的桥：`src/g2_live_admission.rs`

真实入口需要从 provider 请求字节里确认公开源边界（哪些来源被允许进入这次上下文）。该模块负责这一步。注意它曾被写成解析"单信封 wire"，在 wire 迁移成有序 `model-context/2` 后已按新布局修正；少数 CLI runbook 路径仍留有旧读法（见 [../limitations/known-limitations.md](../limitations/known-limitations.md)）。

## 6. 失败即停的实际记录

这些不是假设，是两次真实批次的结局：

| 批次 | 结局 | 证据 |
| --- | --- | --- |
| G3-C1R3 / 004 | HTTP 200，content 为空，`finish_reason=length` → 失败停止 | E0062、E0129 |
| G3-C1R4 / 005 | HTTP 200，但 provider 响应 schema 无效 → `INVALID_PROVIDER_RESPONSE`，首槽即停 | E0063、E0130 |

两次都**没有**重试、**没有**自动续跑下一批。这正是设计意图：fail-closed 的代价是批次作废，收益是历史里不会出现"大概成功的"条目。

模型身份问题同样记录在案：请求标签与回报标签不一致时状态是 `LABEL_VARIANT_UNVERIFIED`（E0219）。它不阻断机制，但阻断"这是某个具体模型做的"这类结论。

## 7. 当前授权状态

**公开仓库不提供可供新调用使用的有效授权。** `LiveApproval` 需要 A3 或 A4 阶段，历史研究裁决中的 A3/A4/A5/A6 在门禁下均为 NOT_AUTHORIZED（E0027），最近一次回包明确 `new_live_authorized=false`（E0114）。历史授权不自动续期（E0125、E0234）；另有独立的历史产品 A4 有界验证记录，不构成对新调用或研究批次的授权。

因此本版本的 live 路径是"可编译、可拒绝、不可通过"：`provider_exchange` 在无 permit 时会以 `A3_A4_REQUIRED` 一侧的失败路径退出；未编译 `live-model` 时更早一步以 `LIVE_MODEL_UNAVAILABLE` 失败即停。

## 8. 想改动时看哪里

| 想改的东西 | 位置 |
| --- | --- |
| 许可判据 | `src/provider.rs` 的 `ProviderPermit::authorize` / `authorize_for_call` / `validate_for_request` |
| 传输实现（唯一出口） | `src/provider_http.rs` 的 `HttpModelTransport` |
| 账本状态机 | `src/g2_admission.rs`（`freeze_approval` → `reserve_once` → `mark_send_attempted` → `commit_*`） |
| 真实入口的源边界 | `src/g2_live_admission.rs` |
| 单次发送的所有者能力 | `src/trusted_single_send.rs` |
| 产品侧的授权配置入口 | `src/product_demo.rs` 的 `ProductRunMode::from_config` |

不允许的改动：新增第二个传输入口、给 CLI 加发送旁路、把有效期检查换成调用方提供的时间、把 `unknown` 槽位当作可重用。
