# 收官决策记录（D-001 … D-004）

English abstract: four decisions governed the engineering closeout. All four are
still ACTIVE. They are recorded here so a reader can see why the tree looks the
way it does — in particular why one source tree was chosen as the single line,
why the toolchain is self-contained, why two orphaned capabilities were merged
back instead of archived, and why the baseline test configuration is the strict
one rather than the convenient one.

日期：2026-12-01。状态均为 ACTIVE。

## D-001 活动主线选择

**决策**：以产品交付线的那棵源码树（去 `target` 快照）作为唯一活动主线基线，复制进收官工作树；其余历史树只作为考古与归档来源，不再作为主干。

**理由**：它是唯一同时具备下列能力的版本——R1 核心不变量、`open_*` 开放语义、provider 传输、G2 准入账本、研究宿主、`product_*` 产品层与 `realworld_demo` CLI。对照之下，`R1/current` 没有 provider，WP4 树没有 bundle/authority，WP5 的两棵树缺 `open_*` 与 `research_*`。换句话说，选别的主线都需要先把缺的能力补回去，而选它只需要回接两块孤儿成果（见 D-003）。

**代价**：该树没有 Git 历史，只有打包产物与运行证据。因此本轮必须新建一个干净仓库，并在文档中明确"证据来自归档，不可用 Git 元数据自证"（这也是 X 门只能 SCOPED_PASS 的原因之一）。

**证据链**：能力矩阵显示 33 项能力中该线覆盖 21 项；两条能力链（受管迁移与产品层）在历史上从无交集。

## D-002 工具链自包含

**决策**：把所需 Rust 工具链（stable 1.99.1）与 cargo registry 缓存复制进新工作区，用工作区自己的引导脚本设置 `RUSTUP_HOME` / `CARGO_HOME` / `PATH`；新工作区的运行不依赖旧工作区路径。

**理由**：收官要求"冷启动可用"，即新目录下不引用旧工作区；同时离线构建是回归验证的前提，而离线构建依赖本地 registry 缓存。MSVC 复用本机已安装的生成工具，作为前提条件记录在案，不再打包。

**后果**：构建命令必须在引导后的环境里跑；文档中记录的工具链版本即为实测版本（rustc/cargo 1.99.1、rustfmt 1.10.0、MSVC 17.14）。

## D-003 孤儿成果处置方向

**决策**：把 `wp5b0` 的 bundle 格式守卫与 `wp5b2a` 的受管迁移按 MERGE 处理，回流活动主线——包括存储层权威栅栏、运行时写入栅栏、4 个库模块（`authority_fence`、`authority_registry`、`bundle`、`bundle_import`）、5 个 bin、18 个受管迁移集成测试与 277 个 bundle 守卫夹具。

**理由**：这两块能力在 WP5 的 E10/E11 复核中属于"范围化已验收实现"，但后继主线都没有吸收，属于未合并的有效成果。合同明确要求不得静默丢弃已验收的成果。归档隔离会丢掉"把世界从 A 设备搬到 B 设备并原子激活"这条已经黑盒验证过的能力。

**后果**：

- 主线同时拥有两条历史上从未共存的能力链，因此**没有联合场景的真实证据**（产品世界做受管迁移没有被真跑过）。这条限制写进了 [../limitations/known-limitations.md](../limitations/known-limitations.md)。
- 合并把 `RuntimeWriterMode` 与 `require_legacy_writable` 引入 `src/runtime.rs`、`src/action.rs`、`src/mock_runtime.rs`、`src/summary.rs`，使旧路径的写入也必须走写权栅栏。

## D-004 基线测试口径

**决策**：以 `--features r1-research-pilot,g2-admission-offline` 作为完整测试的 feature 组合；同时**不把默认 feature 组合排除出矩阵**——默认组合编译失败按真实缺陷处理并修复。

**理由**：合同禁止靠缩小功能集合取得 PASS。默认组合是最常见的使用者入口，它必须可用；把它从矩阵里删掉等于把最常见路径的坏掉藏起来。

**执行结果**：默认 feature 组合（空集）编译缺陷已修复，现为 `cargo check --all-targets` 0 error、`cargo test` 574 passed / 0 failed / 4 ignored；完整研究组合为 697 passed / 0 failed / 17 ignored。两组结论都保留在 [../development/build-and-test.md](../development/build-and-test.md) 中，不做择一引用。

**代价**：完整组合需要同时开两个 feature，因为 `G2AdmissionLedger::freeze_approval` 门控在 `g2-admission-offline` 上、而部分 G2 测试文件又依赖它。这个耦合是既有事实，本轮没有改动门控布局 —— 只把"默认组合必须能编"这条底线恢复。

## 与收官门禁的关系

这四条决策不改变研究裁决。研究裁决仍是 CONDITIONAL / NOT_READY；本记录只解释工程侧的取舍，不构成任何研究结论。
