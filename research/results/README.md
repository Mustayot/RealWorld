# 结果与可信度：CONDITIONAL / NOT_READY

English abstract: the research verdict for this release is CONDITIONAL /
NOT_READY. Three of the five gates are BLOCKED; the other two are SCOPED_PASS with
explicitly limited scope. Of the 60 authoritative cases, 6 are SCOPED_PASS, 15 are
BLOCKED and 39 were never run. This file states the verdict, the gate table, the
case matrix, and the credibility grading that decides which numbers may be quoted.

## 1. 裁决

**CONDITIONAL / NOT_READY（条件性未就绪，非 GO）。**

依据四条独立线索：

1. 裁决提案自身措辞即为 `NOT_READY`，且明确"不授予新 live POST、不授权下一批、不重放失败批次"（E0115）。
2. 五门中 P / G4 / E 三门 BLOCKED，剩下两门只是 SCOPED_PASS（E0116）。
3. 60 项 case 中仅 6 项限定通过、15 项 BLOCKED、39 项未跑（E0119）。
4. G3 的 H3 被独立裁决记为 `G3_REAL_H3_UNPROVEN`、`R1_GO_NOT_MET`（E0129）；即便 2026-11-29 的 Pilot08 有 10/10 真实 POST，也只覆盖 G1 的多 NPC 探索批次（E0212）。

自 2026-11-29 之后，没有任何新的裁决文件把状态改为 GO；最新回件是一个批次完成声明，不是研究裁决（E0206）。

**工程收官通过 ≠ R1 研究 GO。** 本仓库的工程测量（两套 feature 组合 0 failure）不参与这条裁决。

## 2. 五门状态

| 门 | 状态 | 阻断项 | 说明 |
| --- | --- | --- | --- |
| H（历史/正确性） | `SCOPED_PASS` | B_ORACLE_QUAL、B_G123_REAL | 当前源码工程测试与本地确定性 demo 覆盖部分边界；**不等于**完整历史重跑或独立资格确认（E0116、E0148、E0154） |
| P（产品闭环） | `BLOCKED` | B_G123_REAL、B_SEM_REAL | 真实模型产品闭环未完成；历史 005 provider schema 无效（E0116、E0130） |
| G4（长期人格） | `BLOCKED` | B_NO_NEW_LIVE_AUTH、B_G4_HUMAN | 只有离线资源计划，无新授权/第二模型/盲评/统计测量（E0116、E0168） |
| X（受管迁移/迁移证据） | `SCOPED_PASS` | B_WP5_PROVENANCE | 历史 E10 有限 CLI/SQLite 对比可复核；当前副本无 Git provenance，不能扩为全 WP5/WP6（E0116、E0122、E0123） |
| E（独立 oracle） | `BLOCKED` | B_ORACLE_QUAL、B_WP5_PROVENANCE | 独立 oracle 资格、WP5 完整源码快照与最终全量复核未完成（E0116、E0146） |

回包状态机：`stage=GATE`、`claim=NOT_READY`、`new_live_authorized=false`，6 个 blocker（E0114）。

## 3. 60 项 case 矩阵

权威矩阵：**SCOPED_PASS 6 / BLOCKED 15 / NOT_RUN 39**（E0119）。

六项 SCOPED_PASS 及其范围：

| case | 范围 |
| --- | --- |
| CLK-01 | 当前工程测试范围 |
| MIND-01 | 当前工程测试范围 |
| T0-01 | 当前工程测试范围 |
| REPLAY-01 | 本地确定性 demo 范围 |
| KNOW-06 | 本地确定性 demo 范围 |
| AUTO-01 | mock autonomy positive |

六项在矩阵 notes 里都写明"不是真实模型证明 / 不是 G2 全门 / 不是完整研究确认"。任何把 SCOPED_PASS 写成 PASS 的表述都等于篡改证据。

十五项 BLOCKED：`ACT-01..03`、`AUTO-02`、`G4-01..06`、`SEM-01..05`。其余 39 项 NOT_RUN，其中包含时钟、事务、纪元、前端屏障、公平性、编辑三级、观察四点、叙述、记忆、跨设备迁移七项、接缝/wire/宿主/限额/复用等。

## 4. 可分层的结论

| 层 | 结论 | 强度 |
| --- | --- | --- |
| 工程 | 两套 feature 组合 0 failure；离线产品链路可跑；重放不触模型 | Verified（限本地确定性层） |
| 机制 | 授权、准入、账本、栅栏、原子提交、确定性归约均存在且有本地证据 | Verified（限机制存在性） |
| 真实模型 | 有 6 类真实批次记录，其中 2 类以失败停止，1 类为完整探索批 | Experimental |
| 语义开放性 | SEM-01…05 全部 BLOCKED | Unsupported（作为已证主张） |
| 长期人格 | 无真实批 | Unsupported（作为已证主张） |
| 模型身份 | `LABEL_VARIANT_UNVERIFIED` | Unresolved |

## 5. 可信度分级：哪些数字能直接用

- **可直接引用（字节级可复核）**：文件 SHA-256、字节数、退出码、账本槽位状态、`credential_included=false` 一类布尔声明（例 E0063、E0130、E0206）。本轮还交叉核对了三处 005 账本副本字节一致（E0140）、005 原始响应 38,287 字节与其记录一致（E0127、E0130）、Pilot08 的 `research.sqlite` 与重开后副本字节相同（E0228、E0230）。
- **必须标注 provider-report 后引用**：token 用量、缓存命中率、模型自报标识（E0180、E0195、E0219）。
- **只能当"历史声称"引用**：早期工作包的接受与分项通过结论、E10/E11 复核结论（E0055、E0044、E0047、E0139）——本轮未重跑。
- **不可作为结论引用**：R0 调研分册的判断（E0016–E0020 均为 `unverified`）、任何"PASS"字样本身。

## 6. 这份结论不是保守估计

与主合同的关系（避免误读）：

- 合同明确：任何 SEM 未证实都阻止完整开放核心 GO；SEM 反证只归因到对应机制，不自动否定已验证的确定性设施（E0105）。
- 合同明确：五门未达成即 R1 未 GO（E0107）。
- 合同明确：要保留六个 legacy `process_crash` 例外、不得改写为全绿；并要求补最薄的 ACTIVE offer/fence 可信入口而不得给 CLI 开 Registry 写旁路（E0113）。

因此 CONDITIONAL / NOT_READY 是合同的直接推论，不是本工作面的保守选择。

## 7. 要翻转这条裁决需要什么

| 门 | 解除条件 |
| --- | --- |
| P | 新的 A3 计划 + 明确的 provider schema 契约 + 一次完成的产品闭环批次 |
| G4 | A4 授权 + 第二模型 + 两名独立盲评 + 统计功效确认 |
| E | 指定独立于执行方的 oracle 签核人并完成资格记录 |
| H / X | 完整历史重跑 + 带 Git 元数据的 WP5 快照 + 全量对账 |
| SEM | 按 SEM-01…05 判据逐项构造真实批次并追溯 |

详情见 [../../docs/limitations/known-limitations.md](../../docs/limitations/known-limitations.md) 与 [../experiments/README.md](../experiments/README.md)。
