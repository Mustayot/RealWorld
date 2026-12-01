# 实验台账

English abstract: index of every experiment run for this project, grouped by
research question, with the result caliber for each. Five experiment classes
failed and four of those were never root-caused. The full ledger (per-experiment
records, slots, digests) is in the archived `experiment_ledger.md`; this file is
the durable index, not a copy.

本文件是实验台账的索引。每条只给：实验做什么、结果口径、证据编号。**不做账本复制**；需要逐槽位记录时按编号回到归档件。

## 1. G1 · 持续、暂停、自主链（对应 RQ1）

| 实验 | 类型 | 结果口径 | 证据 |
| --- | --- | --- | --- |
| RX-EXP-01 G1 多 NPC 真实探索 EXP01–EXP04 | 真实 | 部分：模拟时钟、多步因果链、多 NPC 合法贡献三项未证 | E0064–E0067 |
| RX-EXP-02 Pilot08（10/10 真实 POST） | 真实 | 10/10 POST、0 retry、0 redirect、10 次 authority commit、pause/reopen 通过、双链重放通过 | E0206–E0208、E0212、E0214 |
| RX-EXP-03 Pilot08 canary | 真实（未计入） | 1 步即停，`INVALID_SCHEMA`，`real_model_calls=0`、`external_requests=0` | E0226 |

口径说明：Pilot08 是本项目唯一一次完整跑完的真实多 NPC 批次，但它**只覆盖 G1 的多 NPC 探索**，且其因果敏感性记录里有 `npc_b_tick0_used_actual_request_state=false`，不足以翻转 G3 的 H3 结论（E0212、E0129）。

## 2. G2 · 认知隔离与传播（对应 RQ2）

| 实验 | 类型 | 结果口径 | 证据 |
| --- | --- | --- | --- |
| RX-EXP-04 C5S 四 cell（archive/mirror × mind on/off） | 真实 | 四 cell 均有请求/响应/决策/账本/世界库；仅有限 cell 可用 | E0070–E0089 |
| RX-EXP-05 C4D 同构评分对照（REPAIRED2） | 真实 | 双路请求 + 评分对照；探索性，未按 SEM-02 要求构造 | E0098–E0102 |
| RX-EXP-06 G2 语义桥其它批次 | 清点级 | 未逐文件取证 | — |

## 3. G3 · 自由干预与因果（对应 RQ3）

| 实验 | 类型 | 结果口径 | 证据 |
| --- | --- | --- | --- |
| RX-EXP-07 G3-C0 离线门（help / block / control 三支） | 离线 | 零 POST 见证 + 期望/实际对照 | E0090–E0095 |
| RX-EXP-08 G3-C1R2 真实批次 | 真实 | 失败边界：HTTP 200 + 空 content + `finish_reason=length` | E0061、E0062 |
| RX-EXP-09 G3-C1R3 / 004 真实批次 | 真实 | 同上，fail-closed 停止 | E0129 |
| RX-EXP-10 G3-C1R4 / 005 真实批次 | 真实 | 失败边界：HTTP 200 但 provider response schema 无效 → `INVALID_PROVIDER_RESPONSE` | E0063、E0130、E0127 |

口径说明：G3 的 H3 被独立裁决记为 `G3_REAL_H3_UNPROVEN`、`R1_GO_NOT_MET`（E0129）。两次失败都**没有**重试，也**没有**自动续跑下一批——这正是 fail-closed 的预期表现。

## 4. 许可与受管迁移（E10 / E11 / WP5）

| 实验 | 类型 | 结果口径 | 证据 |
| --- | --- | --- | --- |
| RX-EXP-11 E10 受管迁移 CLI 黑盒进程 | 本地真实进程 | 六个环节退出码 0，一个负例按预期失败 | E0133 |
| RX-EXP-12 E11 许可复核 | 静态 | 47 COVERED / 1 wasm-only / 0 未解析 | E0134、E0139 |
| RX-EXP-13 WP5C 故障注入 all-target | 本地 | 6 项 legacy `process_crash` 返回 101（按合同保留，未定位） | E0169、E0171 |

## 5. 工程测试基线

| 实验 | 类型 | 结果口径 | 证据 |
| --- | --- | --- | --- |
| RX-EXP-14 产品库测试基线 | 本地 | 历史轮次记录 13 条 `study_runner` fixture 失败；本轮收官测量为 0 failed | E0192、E0198 |

口径说明：历史数字不可作为现状基线。本轮实测的两套 feature 组合见 [../../docs/development/build-and-test.md](../../docs/development/build-and-test.md)。

## 6. 缓存专项（2026-11-30，三轮）

| 实验 | 类型 | 结果口径 | 证据 |
| --- | --- | --- | --- |
| RX-EXP-15 缓存诊断（9 个确定性请求） | 真实 | 稳定前缀复用可复现 | E0182、E0186 |
| RX-EXP-16 缓存优化 after-run（首轮） | 真实 | 命中率 71.25%（125 请求口径） | E0180、E0187 |
| RX-EXP-17 缓存收口 live | 真实 | 同上口径的收口记录 | E0187 |
| RX-EXP-18 缓存二次修复 live（127 请求口径） | 真实 | 命中率 75.48% | E0195、E0199–E0201 |

口径说明：71.25% 与 75.48% 的分母不同（125 vs 127 请求），不能直接比较；计数为 provider 报告值，缺少上游 trace 与首 token 时延测量（E0180 Limitations）。

## 7. G4 · 长期人格（对应 RQ4）

| 实验 | 类型 | 结果口径 | 证据 |
| --- | --- | --- | --- |
| RX-EXP-19 G4 人格研究 | **未执行** | 无真实批、无第二模型、无盲评、无统计测量 | E0032、E0168 |

代码里有完整流程（材料、运行、分析、门禁），但没有一批真实数据。**机制存在 ≠ 研究结论存在。**

## 8. 失败实验汇总

台账记录的失败共五类，其中四类未定位根因：

1. G3-C1R2 / C1R3：HTTP 200 + 空 content（provider 侧截断）。
2. G3-C1R4：HTTP 200 + schema 无效。
3. Pilot08 canary：`INVALID_SCHEMA`，零外呼。
4. `study_runner` fixture：`INVALID_PROVIDER_RESPONSE`（历史轮次）。
5. 6 项 legacy `process_crash`：`SOURCE_FILE_FAMILY_UNCERTAIN`（按合同保留）。

这些失败都没有被"重跑一次看能不能过"掩盖。

## 9. 未登记 / 待补的实验面

- SEM-01…05：全部未执行（E0119）。
- G4 全部门类：未执行。
- 受管迁移与产品层的联合场景：未执行（两条能力链历史上从未共存，见 [../history/README.md](../history/README.md)）。
- 多设备并发写：没有实验，也没有承诺。
