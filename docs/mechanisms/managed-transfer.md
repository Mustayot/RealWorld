# 受管迁移：权威栅栏、注册表与 bundle 导出导入

English abstract: moving a world between two data roots is treated as authority
transfer, not file copying. The source is paused and sealed, a registry state
machine records every phase, a bundle carries the exported sections plus a
digest manifest, the destination is strictly pre-checked before staging, and
activation is only admitted after a verified grant. Uncertain states are named
(`TRANSFER_UNCERTAIN`) and are not auto-resolved.

## 1. 问题是什么

把一个世界从设备 A 搬到设备 B，看起来是复制数据库；实际上是**写权交接**。做错的方式都很安静：

- 两边同时能写，于是出现两条互不相干的历史，之后无法合并。
- 源已经封存，目标激活到一半崩了，重开时不知道该以哪边为准。
- 传输失败但没人知道是"没发出去"还是"发出去了没回来"。
- 拿到一份 bundle 就直接导入，事后发现摘要对不上却没有留下判定记录。

因此这条链的每一步都要有可复核的状态，而不是"复制完就算完成"。

## 2. 状态机：`src/authority_registry.rs`

版本常量 `r1.authority-registry/0.1`。表：`registry_meta`、`writer_control`、`transfer_operations`。

源的写者状态（`LocalWriterState`，别名 `AuthorityState`）：

```text
INACTIVE → ACTIVE → SEALING → SEALED → RELEASED
任意阶段异常 → TRANSFER_UNCERTAIN
```

目标的接收状态（`DestinationState`）：

```text
EMPTY → OFFERED → STAGED → ACTIVE_PAUSED
```

一次完整迁移的阶段（`TransferPhase`）：

```text
SOURCE_SEALING → SOURCE_SEALED → DESTINATION_OFFERED → DESTINATION_STAGED
→ ACTIVATION_PENDING → DESTINATION_ACTIVE_PAUSED      （源侧：SOURCE_RELEASED）
异常终止 → TRANSFER_UNCERTAIN
```

关键类型：

| 类型 | 作用 |
| --- | --- |
| `AuthorityKey` | 参与授权的实例标识与密钥材料 |
| `WriterControl` | 当前写权归属、generation 与状态 |
| `DestinationOffer` / `DestinationBootstrap` | 目标侧被授权的接收条件 |
| `TransferGrant` | 授权一次迁移的凭证（绑定 world/branch/两边实例） |
| `TransferBinding` / `TransferEvidence` | 传输绑定与证据 |
| `TransferOperationRecord` / `ActivationReceipt` / `TransitionReceipt` / `SourceSealReceipt` | 每一步操作的持久记录 |
| `SourcePauseProbe` / `ProbeImportRecord` / `ProbeImportReadback` | 封存前/导入后的探针：证明源确实停了、目标读回一致 |
| `FencePurpose` | 栅栏用途：`OrdinaryCommit` / `SealPause` / `Activation` / `Recovery` |

`TRANSFER_UNCERTAIN` 是显式状态，不是异常日志。进入该状态后系统不会自动"猜一个方向"，必须由操作者按 runbook 处理。

## 3. 栅栏：`src/authority_fence.rs`

`AuthorityFence`、`AuthorityToken`、`acquire_fences` 提供跨存储的写权栅栏：在受管模式下，普通提交必须先拿到对应用途的 token。`storage::require_legacy_writable` / `begin_legacy_write`（`src/storage.rs`）与 `RuntimeWriterMode`（`src/runtime.rs`）配合，使**旧式即时写入在受管存储上直接返回 `AUTHORITY_REQUIRED`**。

这条约束的意图：一旦世界进入受管迁移，任何"顺手写一下"的路径都必须先证明自己有写权，否则它会在源已封存后继续写，破坏交接。

## 4. 导出：`src/bundle.rs`

bundle 是一个目录，不是一个新数据库。导出会产出：

- 分节（section）化的数据与对象；
- 每个对象的摘要；
- 一份根摘要（`root_digest`）；
- 声明：`data_portability`、`resource_closure_status`、`section_count`、`object_count`、`publication_durability`。

`wp5b2a_export` CLI 的输出明确区分"这套机制能做什么"和"它不承诺什么"：`process_resumability` 为 `NOT_CLAIMED`，`writer_ownership` 为 `NOT_GRANTED`。导出成功不等于目标拿到写权。

受管源导出走 `export_managed_source`，封存收尾走 `finalize_managed_source_seal`，授权签发走 `issue_managed_transfer_grant_verified`；三者都在 `src/bundle.rs`，都由 `r1_managed_transfer` CLI 调用。

## 5. 导入：`src/bundle_import.rs`

导入分三步，每步都可以拒绝：

1. **严格预检**（`import`）：逐文件校验摘要、路径合法性与资源闭包。任何不一致直接拒绝，不产出目录。
2. **阶段导入**（`bind_managed_destination_stage_verified`）：把内容落到目标侧的 STAGED 状态，此时目标仍未激活。
3. **激活发布**（`publish_managed_destination_activation_verified` / `admit_managed_destination_activation_verified`）：在授权校验通过后才允许目标进入 `ACTIVE_PAUSED`，随后源侧 `release_managed_source_verified` 释放。

已知未完成项：bundle 的**资源闭包与类型化引用解析**仍有遗留（记录为 CAP-033，verdict `UNRESOLVED`），因此 `resource_closure_status` 必须如实报告，不能当作已闭合。

## 6. 格式守卫与冻结夹具

`wp5b0_bundle_guard`（`src/bin/wp5b0_bundle_guard.rs`）对 bundle 的每一类畸形输入逐例判定，夹具在 `tests/fixtures/wp5b0/**`：277 个文件、53 个目录、23 个负例、2 个正例，以及 `oracle/EXPECTED_CASES.csv` 里 25 条冻结用例。`tests/wp5b0_bundle_guard.rs` 逐例比对判定结果。

这条能力的价值在于：它把"bundle 校验"从"读过代码觉得应该会拒绝"变成"25 条冻结用例逐条有期望结果"。

## 7. 已知的证据边界

- 受管迁移全链在历史上做过黑盒进程验证：六个环节退出码 0，一个负例按预期失败（E0133，即 E10 实验）。
- 但 WP5 的 **ACTIVE → SEALING 发起入口**没有独立证据（E0122、E0176）：现有记录从 `SOURCE_SEALING` 开始。这是 X 门 SCOPED_PASS 而非 PASS 的原因之一。
- 受管迁移（CAP-014…018）与产品层（CAP-022/023）在全部 185 个历史版本里**没有任何一个版本同时拥有**（能力考古结论），二者是在收官阶段才合并进同一棵树的。后续针对产品世界的验证已确认既有受管迁移链不适用，不能将两个能力的独立存在表述为已集成的产品功能。见 [已知限制](../limitations/known-limitations.md) L-15。
- 历史 E10 结论属于"范围化验收"，不得扩写为全 WP5/WP6 通过（E0116、E0122、E0123）。

## 8. 想改动时看哪里

| 想改的东西 | 位置 |
| --- | --- |
| 状态机与授权 | `src/authority_registry.rs` |
| 写权栅栏 | `src/authority_fence.rs` |
| 导出分节与摘要 | `src/bundle.rs` |
| 预检、阶段、激活、释放 | `src/bundle_import.rs` |
| 全链 CLI | `src/bin/r1_managed_transfer.rs` |
| 格式守卫与冻结用例 | `src/bin/wp5b0_bundle_guard.rs`、`tests/fixtures/wp5b0/**`、`tests/wp5b0_bundle_guard.rs` |
| 旧库写权限制 | `src/storage.rs`（`require_legacy_writable`）、`src/runtime.rs`（`RuntimeWriterMode`） |

不允许的改动：让源在封存后仍能写、让目标在无 grant 下激活、把 `TRANSFER_UNCERTAIN` 自动降级为某个确定状态、跳过预检直接落盘。
