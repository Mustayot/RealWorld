# 研究记录

English abstract: this directory is the research record that ships with the
prototype: why the project exists, how evidence was graded, what experiments ran
and with what result caliber, the current verdict, how evidence may be cited or
published, and how the many historical versions relate. The verdict is
**CONDITIONAL / NOT_READY**. Nothing here is a GO.

本目录记录"研究这一侧"的事实，与代码文档分开存放。读代码得到的结论（机制存在、可编译、可重放）不能替代这里的结论（语义是否成立、人格是否有效、开放世界主张是否被证实）。

## 1. 结构

| 目录 | 回答什么 |
| --- | --- |
| [background/](background/README.md) | 项目为什么存在；要验证的研究问题 RQ1–RQ5；历史时间线 |
| [methodology/](methodology/README.md) | 证据如何分级、如何引用、哪些数字可以直接用 |
| [experiments/](experiments/README.md) | 跑过哪些实验、结果口径、哪些失败 |
| [results/](results/README.md) | 当前裁决、五门状态、60 项 case 矩阵、可信度分级 |
| [evidence/](evidence/README.md) | 证据编号体系、公开资格（public_eligibility）与脱敏规则 |
| [history/](history/README.md) | 版本谱系（185 个去重版本）与能力考古结论 |

## 2. 编号体系

研究记录内部用四种稳定编号互相引用。本目录只给编号与结论，**不复制账本本体**。

| 前缀 | 含义 | 规模 | 例子 |
| --- | --- | --- | --- |
| `E####` | 证据条目（一份文件或一个目录包） | 历史索引 247 条，`E0001`–`E0247`；后续 E0248 见下文 | E0116 五门裁决 |
| `CAP-###` | 能力考古条目（实现文件族 + verdict） | 33 条，`CAP-001`–`CAP-033` | CAP-010 provider 授权路径 |
| `T####` | 测试条目（测试账本） | 290 条，`T0001`–`T0290` | T0138 product demo 身份测试 |
| `V##` | 去重版本 | 185 个版本行 | V17 产品线快照 |

补充编号：`RX-EXP-nn` 是实验台账内的实验编号，`OQ-nn` 是未解决问题编号，`D-00n` 是收官决策编号。

## 3. 一句话裁决

在本轮可取得的证据范围内，RealWorld R1 的研究裁决是 **CONDITIONAL / NOT_READY**：工程层与本地确定性层有可复核的通过记录；真实模型产品路径有后续三轮有界运行记录（E0248；属于历史索引之后的引用，原始条目未随公开仓库提供），研究场景仍只有部分取证；开放语义（SEM-01…05）与长期人格（G4）没有任何真实证据（E0114、E0115、E0116、E0119、E0124）。

**工程收官的通过 ≠ R1 研究 GO。** 这两个结论在本项目里被反复混用，必须显式拆开：

| 维度 | 可确认的事实 | 不能推出什么 |
| --- | --- | --- |
| 工程（构建/测试/演示） | `df7b9e4` 历史全量基线两套测试组合均无失败（597 / 719 通过；见 [构建与测试](../docs/development/build-and-test.md)），离线产品、授权真实产品与零模型调用重放均已实测 | 不能推出 G1–G4 通过，也不能推出开放语义成立 |
| 研究（G1–G4 / SEM） | G1 有一次 10/10 真实 POST 的探索批；G2 有四 cell 与 C4D 对照；G3 两次真实批次均失败停止；G4 无真实批 | 不能推出 R1 GO；G3 的 H3 明确 UNPROVEN |
| 授权 | 历史研究门禁记录为 NOT_AUTHORIZED，收尾产品实测使用单独 A4 授权 | 任何"下一批真实调用"都需要新授权，历史授权不自动续期 |

## 4. 研究记录与代码文档的边界

- **代码文档**（`docs/`）说明系统做什么、怎么做、边界在哪。它的结论上限是"机制成立"。
- **研究记录**（本目录）说明这些机制在多大程度上被证据支持。它的结论上限是"某条研究命题被某批证据支持到某一步"。
- 两个上限不能互换。把 `cargo test` 的绿写成"开放语义成立"，是本项目最容易犯的错误。

## 5. 公开资格

并非所有证据都可以公开。历史 247 条索引的 `public_eligibility` 字段分布为：`public`（205 条）、`pending-license`（24 条）、`restricted`（18 条）、`unknown`（0 条）。规则见 [evidence/README.md](evidence/README.md)。

本仓库**不包含**任何原始 provider 请求/响应正文、任何第三方代码副本、任何凭据线索。需要复核时按证据编号回到归档件。
