# 背景：为什么做这个原型

English abstract: the project exists to test one architectural claim — that an
open-world role-play world can let a language model judge semantics while the
program keeps a trustable history. Five research questions (RQ1–RQ5) operationalise
that claim. This file states the questions, the product constraints fixed before
the research began, and the timeline of phases.

## 1. 要验证的主张

一句话：**世界语义由 LLM 判断，程序只维护可信历史**（ADR-0001，提交号 OPEN-2026-10-26，E0002、E0036）。

这条主张不是"做一个 RP 产品"，而是"这条分工在工程上可行、在语义上成立"。把它拆成可被反证的命题，就是下面五个研究问题。

## 2. 研究问题

| 编号 | 命题 | 反证条件（简述） | 对应实验组 |
| --- | --- | --- | --- |
| RQ1 可持续与可暂停 | 固定 5 NPC / 3 地点 / 1 权威世界的自主链能持续运行、暂停后重开、并保持单一有效 writer | 出现双 writer、重开后状态不可解释、自主链无法继续 | G1 |
| RQ2 认知隔离与传播 | NPC 私有认知真的隔离；合法传播与纠错可追溯；不可达反事实有出口 | 私有认知泄漏进他人视图；传播无法追溯；反事实无法表达 | G2 |
| RQ3 自由干预与因果 | 玩家/管理员干预能经真实模型产生可归因的世界因果，而非被固定动作表吸收 | 输入被压成既有动作；因果无法归因；批次无法完成 | G3 |
| RQ4 长期人格 | 人格有惯性、可演变，且变化能影响后续决策 | 人格漂移不可测；变化不影响决策；无第二模型/盲评 | G4 |
| RQ5 开放世界语义 | 世界语义真的由 LLM 判断、程序只维护可信历史 | 只能拆成固定动作或硬编码结果；分支不改变结果；留白不能成为先例 | SEM-01…05 |

问题原文见 E0001、E0002、E0026、E0036；SEM 判据原文见 E0105。

**注意**：RQ1–RQ4 是"这条路线能不能跑起来"的工程+行为问题；RQ5 才是"开放世界"这个说法的核心。RQ5 的五项判据全部 BLOCKED，因此开放世界主张目前**未被证实**（E0119）。

## 3. 研究开始前已固定的产品约束

R0 阶段先定了六项产品确认（M1-C / Q17-A / EDITING-B / OBSERVATION-B / PERSONALITY-B / R1-B）与技术偏好，并记下 D01–D10（E0001、E0010）。它们解决的是**需求**，不解决 RQ1–RQ5：

- 事实、认知、叙述三者分离存储。
- Windows 首发。
- 规模固定为 5 NPC / 3 地点 / 1 权威世界。
- 编辑分三级：展示前有限重判、展示后显式编辑、不得暗改历史。
- 技术栈是首选路线而非已冻结栈，最终采纳待 R1 验证。

这条区分很重要：产品需求成立不代表研究命题成立。

## 4. 时间线（只列有原件的时间点）

| 时间 | 事件 | 证据 |
| --- | --- | --- |
| 2026-10-24 | R0 收束：六项产品确认 + D01–D10；R1 技术验证规格修订版；WP0 参数/契约/门禁 | E0001、E0010、E0026、E0027 |
| 2026-10-25 | WP1 限定范围签署；WP2-A 独立审查；WP3-A1 限定验收 | E0041、E0044、E0047 |
| 2026-10-26 | OPEN-2026-10-26 + ADR-0001 accepted（架构主方向确立） | E0002、E0036 |
| 2026-10-29 | WP4 架构门 → `WP4_R1_PROTOTYPE_ACCEPTED_LOCAL` | E0051、E0052 |
| 2026-10-29…11-10 | WP4a 多轮复审（V9→V15_5 被接受，但明确不宣称 G1–G4 全通过） | E0053–E0057 |
| 2026-11-11…11-18 | WP5（bundle/authority/managed transfer）+ WP5C；许可复核 | E0173–E0177、E0133、E0134、E0169 |
| 2026-11-26…11-27 | G3-C0 离线门 → C1/C1R2/C1R3(004)/C1R4(005) 真实批次；005 以 schema 无效停止 | E0090–E0097、E0061–E0063、E0129、E0130 |
| 2026-11-27 | 收口合同 Rev2（新增 SEM-01…05）；回包判 `NOT_READY` | E0103–E0116 |
| 2026-11-28 | 多轮回件链（含复核轮，包内容字节未变） | E0239–E0244 |
| 2026-11-29 | G1 多 NPC Pilot08：真实 10/10 POST 完成 | E0206–E0208、E0212 |
| 2026-11-30 | 缓存专项三轮 + 产品交付 staging | E0180–E0201 |
| 2026-12-01 | 工程收官：能力考古、整合、验证、文档（本仓库） | — |

## 5. 从这里往下读什么

- 想知道证据怎么分级、哪些数字能引用 → [../methodology/README.md](../methodology/README.md)
- 想知道跑过哪些实验、结果口径 → [../experiments/README.md](../experiments/README.md)
- 想知道裁决与可信度 → [../results/README.md](../results/README.md)
- 想知道版本谱系与两条能力链为何从未共存 → [../history/README.md](../history/README.md)
