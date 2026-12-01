# 版本谱系与能力考古

English abstract: 389 candidate trees collapsed into 173 independent content
fingerprints; with 12 git version rows the ledger holds 185 deduplicated versions,
each with a file index. The capability ledger holds 33 entries (`CAP-001`–`CAP-033`)
with a verdict and a verification status. The most important finding: the managed
transfer capability chain and the product layer never coexisted in any of the 185
versions, which is why the closeout had to merge them, and why no joint evidence
exists.

## 1. 版本编号

`V##` 是版本谱系里的稳定编号。表内为关键行，完整 185 行在归档的 `versions.jsonl` 中。

| 编号 | 版本 | 说明 |
| --- | --- | --- |
| V01 | wp1-final | 进程崩溃 / 调度 / 持久化证据 |
| V02 | wp2-final | 视图·认知·观察·知识 |
| V03–V06 | WP3 三根与 A1/A2 | 兼容与重放、中断终态围栏修复 |
| V07 | r1-integrated（wp3-a3） | 主线整合头 |
| V08 | wp4 架构（wp4ab） | 开放世界 `open_*` 全套 |
| V09 | wp5b0-format-only | bundle 格式守卫 + 277 夹具 |
| V10 | wp5b1a-source-inventory | 源清单 CLI |
| V11 | wp5b2a-root-bundle-export | bundle/authority/受管迁移全链 + E10 CLI |
| V12 | realworld-main | WP4 分出后三父合并的合并视图（**不是最新**） |
| V17 | 产品交付线快照 | 唯一同时具备可运行产品 + 真实 LIVE 证据 + 失败隔离会话的一棵 |
| V19 | G3-C1R4 线 | 开放语义 + provider transport（无产品层） |
| V31…V185 | 其余独立指纹 | 归档交付轮次、实验构建、补丁级包 |

## 2. 方法

- 对全工作区逐文件 SHA-256 建索引（排除第三方 registry 与构建产物）。
- 按"目录内 rs + `Cargo.toml` + 夹具的相对路径 + 尺寸 + SHA-256 集合"做内容指纹去重：389 个含 `Cargo.toml` 的树 → 173 个独立指纹 → 173 个非 git 版本行 + 12 个 git 版本行 = **185**。
- 工作树与 git 提交的等价性用 git blob SHA1 逐文件比对证明。

## 3. 能力账本

33 条能力，每条有 verdict（`KEEP` / `MERGE` / `FIX` / `ARCHIVE_ONLY` / `UNRESOLVED`）与验证状态（`executed_verified` / `reachable` / `implemented_only`）。摘要：

| 编号区间 | 内容 | 典型落点 |
| --- | --- | --- |
| CAP-001…005 | 权威持久化、确定性归约、调度、心智、观察视图 | `src/storage.rs`、`src/open_reducer.rs`、`src/scheduler.rs`、`src/mind.rs`、`src/view.rs` |
| CAP-006…009 | 研究宿主、开放语义、开放执行、分支迁移 | `src/research_*.rs`、`src/open_*.rs` |
| CAP-010…013 | provider 授权路径、G2 账本、G3 账本、单次发送 | `src/provider*.rs`、`src/g2_*.rs`、`src/g3_*.rs` |
| CAP-014…018 | bundle 导出、严格导入、权威栅栏、权威注册表、受管迁移 CLI | `src/authority_*.rs`、`src/bundle*.rs` |
| CAP-019 | bundle 格式守卫 + 277 冻结夹具 | `tests/fixtures/wp5b0/**` |
| CAP-020 | 源清单 CLI | `src/bin/wp5b1a_source_inventory.rs` |
| CAP-021 | G4 研究流程 | `src/study_*.rs` |
| CAP-022…024 | 产品层、缓存稳定前缀、证据校验器 | `src/product_*.rs`、`src/evidence_verifier.rs` |
| CAP-025…026 | CLI 入口族、实现清单与预检证据 | `src/bin/*.rs`、`build.rs` |
| CAP-027…031 | 全状态延续、跨存储崩溃探针、反事实门、多 NPC 桥、WP3 兼容桥 | `tests/*`、`src/wp3_*.rs` |
| CAP-032 | 缓存收口证据会话（归档专用） | 归档 |
| CAP-033 | bundle 资源闭包与类型化引用解析 | `src/bundle_import.rs`，verdict `UNRESOLVED` |

## 4. 三条硬结论

1. **两处能力断层是事实，不是覆盖不足**：`research_*` / `provider` / `g2_*` / `g3_*` 首次出现在 G2/G3 线（V19 及之后），WP1–WP5 的 12 个 git 版本里一个都没有；`bundle` / `bundle_import` / `authority_*` / 受管迁移 CLI 只出现在 WP5 侧，产品线 V17 与 V12 命中 0。
2. **两条能力链没有任何版本同时拥有**：受管迁移（CAP-014…018、033）与产品层（CAP-022/023）在 185 个版本里零交集。这是收官最大的结构性缺口，也解释了为什么"产品世界做受管迁移"没有联合证据（见 [../experiments/README.md](../experiments/README.md) 第 9 节）。
3. **V12 不是最新而是合并视图**：它比 V08 只多 1 个文件、删 644 个（把生成物移出主视图），rs 从 75 跳到 150 是子树带进来的，不代表能力新增。

## 5. 活动主线的选择

结论：以产品交付线（V17）为基线，回接 WP5 的两块孤儿成果（`wp5b0` 格式守卫、`wp5b2a` 受管迁移），并修复其测试基线。决策记录见 [../../docs/decisions/closeout-decisions.md](../../docs/decisions/closeout-decisions.md) 的 D-001 与 D-003。

支持它的三条最硬理由：

1. 它是唯一同时具备"可发布二进制 + 真实 LIVE 证据 + 失败隔离会话"的版本。
2. 它对 G3 线只做加法（+6 改 9，0 删除），迁移成本最低、回归面最小。
3. 它带有全部版本里唯一有量化收益的能力增量（缓存稳定前缀）。

反对"直接以它收官"的两条理由（已被 D-003 处理，但后果仍在）：

1. 受管迁移/权威交接在它里面一行都没有。
2. 它带着红色测试开局（`study_runner` fixture 失败），本轮修复后测量为 0 failed。

## 6. 使用这份谱系时注意

- `V##` 表达的是**内容指纹等价类**，不是时间顺序。V12 与 V17 之间的先后关系要看具体交付轮次，不要按编号推断。
- 同名目录在不同轮次可能是不同内容；引用时必须给 `V##` 而不是路径。
- 能力"出现"只表示该版本含对应实现文件族，**不等于**该版本可运行或有证据。

## 7. 2026-12-02 收尾复核

全盘重新定位 377 个非构建源码根，按源码、测试、夹具及构建描述的路径和 SHA-256 得到 170 组内容。原有 WP3 Git 对象库可恢复 124 个涉及核心源码的提交与 119 棵不同的核心源码树。源快照及归档 ZIP 按散列交叉核对，最终补齐三个近期候选的 8 个独有历史源码内容及 7 个同内容位置（A290505–A290519）。

G1 跨库崩溃后整理测试回接正式测试。C1R4/C4D/C5S、Phase 1/1.1 及缓存交付的有效生产实现已核对到正式源码。受管迁移适用于原有 wp3c 数据库，产品存档通过本地分支继续使用。候选分组与路径索引保存在本地 RealWorld 工作区的 closeout/source-families-final-recheck.jsonl。
