# 方法论：证据如何分级、如何引用

English abstract: evidence is graded by layer, not by "the last report". Four
layers exist — contract, offline determinism, real model, verdict — and a claim
may only be read at the layer that produced it. Every evidence row carries a
confidence value and a publication eligibility value; this file defines both, plus
the rules for what may be quoted.

## 1. 四层证据（最重要的方法论事实）

证据强度必须按**层次**读，不能按"最后一次报告"读：

| 层 | 内容 | 能证明什么 | 不能证明什么 |
| --- | --- | --- | --- |
| 合同层 | 收口合同 Rev2（00–08）、五门裁决、case 矩阵、blocker 清单 | 要求是什么、判据是什么 | 要求是否被满足 |
| 离线确定性层 | cargo 测试、GOLD-MOVE demo、mock autonomy、G3-C0 离线三支 | 机制存在、状态机自洽、重放确定 | 语义质量、模型行为 |
| 真实模型层 | 真实 provider 调用（C5S / C4D / C1R2 / C1R3-004 / C1R4-005 / Pilot08 / 缓存 live） | 在那批条件下实际发生了什么 | 可推广性、模型身份、语义正确性 |
| 裁决层 | 五门 + 60 case 矩阵 + blocker | 当前如何判定、还差什么 | 判定本身没有被"重跑证据"支撑的部分 |

历史文档里出现的 PASS / ACCEPTED，一律按其原文的限定范围引用，**不升格为已验证**。

## 2. 状态词与置信度

研究记录内部使用三段式置信度（与代码文档的五级能力词配合使用，不互相替代）：

| 置信度 | 含义 |
| --- | --- |
| `confirmed` | 本轮亲自核对过字节 / 哈希 / 原文措辞 |
| `provider-reported` | 由 provider 或模型自报，未独立验证 |
| `unverified` | 只有历史声称，本轮未复核 |

引用规则：

- **可直接引用**（字节级可复核）：文件 SHA-256、字节数、进程退出码、账本槽位状态、`credential_included=false` 一类布尔声明。
- **必须标注 provider-report 后引用**：token 用量、缓存命中率、模型自报标识。
- **只能当"历史声称"引用**：早期工作包的接受结论、分项通过结论、复核结论——本轮未重跑。
- **不可作为结论引用**：调研性质的分册判断、任何"PASS"字样本身。

## 3. 五级能力词在研究记录中的用法

研究记录与代码文档共用同一套五级词（已实现 / 已验证 / 实验性 / 不支持 / 未解决），定义见 [../../docs/development/terminology.md](../../docs/development/terminology.md)。

研究侧的特殊约定：

- **已验证** 只允许用于"工程与本地确定性"范围，且必须写明范围。
- 真实模型层的结论最高只能到 **实验性**。
- 被证据反证的主张写 **不支持**，并给出反证证据编号；证据不足写 **未解决**，并给出解除动作。

## 4. 复现方法与限制（必须同时陈述）

| 想验证什么 | 怎么复现 | 不能主张什么 |
| --- | --- | --- |
| 工程构建与测试 | `cargo check|test --all-targets`，两套 feature 组合 | 不能主张研究通过 |
| 产品行为（离线） | `realworld_demo init/play/replay`，对照 transcript 与 trace | 不能主张真实模型行为 |
| 受管迁移 | 按 E10 记录的命令重跑黑盒进程 | 不能扩展到全 WP5/WP6 |
| 真实批次 | **需要新授权**（A3/A4 当前未授予）并重建 provider schema 契约 | 历史批次不可重放 |
| 缓存 | 确定性请求集重跑诊断脚本（凭据仅内存读取） | 命中率口径随请求数变化，不能跨轮比较 |

## 5. 复现限制清单

1. 活动主线来自无 Git 元数据的归档交付，无法独立验证 branch / HEAD / clean tree（E0123）。
2. 005 的 post-stop 源码与可执行文件不是独立验证过的被执行构建（E0129 原文第 2 条）。
3. 部分历史执行环境原件不完整，只能以副本互证，不能证明"实时文件不可变"（E0129 原文第 5 条）。
4. 模型身份未证：状态为 `LABEL_VARIANT_UNVERIFIED`（E0219）。
5. 缓存计数为 provider 报告值，无上游 trace 或首 token 时延测量（E0180）。

## 6. 引用规范

- 研究结论挂 `E####`；能力挂 `CAP-###`；测试挂 `T####`；版本挂 `V##`。
- 只给编号与稳定链接，**不复制大段账本**。
- 引用一条证据时，同时说明它的置信度与公开资格（见 [../evidence/README.md](../evidence/README.md)）。
- 引用"某门通过"时必须同时写阻断项，否则读者会以为是全门通过。
