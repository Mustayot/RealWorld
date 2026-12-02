# 构建与测试

English abstract: historical measurements cover two feature combinations: the
empty (default) set and `r1-research-pilot,g2-admission-offline`. Fourteen
integration test files are compiled only under `g2-admission-offline`, two only
under `live-model`, and two files gate individual cases on `fault-injection`.
`test-authority` and `live-model` are mutually exclusive by a compile-time guard.
This document lists the real commands, the measured numbers, and how to run one
group of tests.

## 1. 工具链与环境

| 项 | 实测值 |
| --- | --- |
| rustc / cargo | 1.99.1 |
| rustfmt | 1.10.0 |
| MSVC 生成工具 | 17.14 |
| 平台 | Windows |
| 离线构建 | 可行，依赖本地 registry 缓存 |

配置了本地缓存时，所有 cargo 命令可以加 `--locked --offline`，这样依赖集与 `Cargo.lock` 都被锁死。以下验证命令使用 `--locked`；依赖缓存完备时额外使用 `--offline`。无缓存的干净检出可先下载锁定依赖；下载依赖不等于授权模型网络调用。

## 2. feature 集合

`Cargo.toml` 原文事实——**没有 `default = [...]`，默认 feature 集是空集**：

```toml
[features]
fault-injection = []
live-model = ["dep:reqwest"]
test-authority = []
r1-research-pilot = ["live-model"]
g2-admission-offline = []
```

依赖方向：

- `r1-research-pilot` → `live-model` → 可选依赖 `reqwest`（`blocking` + `rustls`）
- `g2-admission-offline` 独立
- `fault-injection`、`test-authority` 独立空 feature

**互斥约束（编译期强制）**：`test-authority` 与 `live-model` 不能同时启用。`src/lib.rs` 顶部有守卫：

```rust
#[cfg(all(feature = "test-authority", feature = "live-model"))]
compile_error!("test-authority cannot be combined with live-model");
```

所以 `r1-research-pilot,test-authority` 也不可用——因为 `r1-research-pilot` 会带出 `live-model`。

## 3. 历史实测矩阵

下表是历史全量测试基线 `df7b9e4`（Windows，工具链见第 1 节），不是当前维护分支的新实测。
早期 tag `v0.1.0-research` 指向 `5cdc19e`，该快照记录默认 574 passed / 0 failed / 4 ignored，
研究组合 697 passed / 0 failed / 17 ignored；后续 `df7b9e4` 记录如下。
`8de015c` 的文档另记录两组 all-targets 编译、38 项受影响产品/传输回归及 Windows 静态构建；
这不等于重新运行全部 597/719 项测试。原始日志未随公开仓库提供。

| # | `--features` | `cargo check --all-targets` | `cargo test` 结果 |
| --- | --- | --- | --- |
| 1 | （空，默认） | 0 error | 597 passed / 0 failed / 4 ignored |
| 2 | `r1-research-pilot,g2-admission-offline` | 0 error | 719 passed / 0 failed / 17 ignored |

读法：

- **默认 feature 集可以编译，也可以跑测试。** 这是硬要求：最常见的使用方式不能是坏的。
- **完整研究能力需要 `r1-research-pilot,g2-admission-offline`。** 本轮只实测了空集与这个二feature 组合；**只开 `r1-research-pilot` 的组合本轮未复测**（历史测量显示它不足以让 `--all-targets` 通过：部分 G2 代码路径依赖 `g2-admission-offline` 门控的 `G2AdmissionLedger::freeze_approval`）。需要研究能力时请直接用二feature 组合。
- 后续基线的 passed 数差为 122（719 − 597）；早期 tag 基线的差为 123（697 − 574）。两者不可混用。

历史 Windows release 构建记录均报告 15 个可执行文件，但二进制字节数因快照/构建条件不同而变化：

| 记录所在提交 | `realworld_demo.exe` 字节数 | 记录性质 |
| --- | --- | --- |
| `5cdc19e` | 11,014,656 | tag 快照 |
| `df7b9e4` | 11,262,464 | 后续构建 |
| `8de015c` | 11,278,848 | Windows 静态构建 |

上述是对应提交文档中的历史报告，未取得原始产物与完整链接参数，不作为新构建大小承诺。

两套测试可直接在正式仓库运行。G2 B03J 自动测试的拒绝场景使用测试临时目录。历史 B03J 真实研究入口仍使用编译时源码目录上两级的固定 state 目录，保留原有账本绑定。Demo 会话数据由 --session 路径指定。

## 4. 逐 target 的编译门控

### 4.1 在哪些 feature 下才会被编译

| 范围 | 门控方式 | 影响的 target |
| --- | --- | --- |
| 14 个集成测试文件 | 文件首行 `#![cfg(feature = "g2-admission-offline")]` | `g2_admission_runner`、`g2_b03c_ledger_atomic`、`g2_b03c_live_entry`、`g2_b03d_authority`、`g2_b03d_runtime_entry`、`g2_b03e_faults`、`g2_b03e_prefreeze`、`g2_b03f_faults`、`g2_b03f_prior_binding`、`g2_b03g_candidate`、`g2_b03g_recovery`、`g2_b03h_execution`、`g2_b03i_entry`、`g2_b03j_live_entry` |
| 2 个集成测试文件 | 文件首行 `#![cfg(feature = "live-model")]` | `product_configured_provider`、`wp4ab_live_provider` |
| 2 个集成测试文件 | 条目级 `#[cfg(feature = "fault-injection")]` | `wp5b4b_runtime_authority`（13 处）、`wp5b4c1_managed_seal_pause`（15 处）；文件本身始终编译，只是相关用例在无该 feature 时不进入编译 |
| `src/bin/crash_probe.rs` | `#[cfg(feature = "fault-injection")]` | 未启用时只有一段提示并 `exit(2)` 的 `main` |
| `src/bin/wp4ab_g2_admission.rs` | `#[cfg(feature = "g2-admission-offline")]` | 未启用时打印 `G2_ADMISSION_STOP_NO_POST_FEATURE_REQUIRED` 并 `exit(2)` |
| `src/bin/wp4ab_research.rs` | 大量条目级门控 | `r1-research-pilot`、`g2-admission-offline`、`test-authority` 各自门控不同函数 |
| `src/product_demo.rs` 的 live 分支 | `#[cfg(feature = "live-model")]` 与 `#[cfg(not(...))]` 两臂 | 未编译 `live-model` 时 live 会话返回 `LIVE_MODEL_UNAVAILABLE` |

### 4.2 需要外部材料或授权的 target

这些 target 在默认的 `cargo test` 下**能编译**，但其中部分用例需要操作者提供的目录或授权才会真正执行，否则以 `#[ignore]` 跳过、提前返回，或（`wp5b2a_export`）直接失败：

| target | 需要什么 |
| --- | --- |
| `g2_canary_admission` | `G2_ADMISSION_OUTPUT_ROOT`（必须尚不存在）、`G2_ADMISSION_NONCE`（32 位十六进制）、`G1_STATE_ROOT` |
| `g2_offline_semantic_bridge` | `G2_OUTPUT_ROOT` / `G2_HARDENING_OUTPUT_ROOT`，位置审计另需 `G1_EXP04_OPEN_DB` |
| `wp4ab_research`（`research_pilot_tests`） | 默认读包内 `fixtures/FROZEN_MATERIALS`；操作者可用 `G123_FROZEN_MATERIAL_ROOT` 指向外部复核副本 |
| `wp5b4b_runtime_authority` / `wp5b4c1_managed_seal_pause` | 可选 `WP5B4B_EVIDENCE_FIXTURES` / `WP5B4C1_EVIDENCE_FIXTURES`：设置后把证据复制到该目录；**未设置时静默跳过，不影响通过** |
| `wp5b2a_export` | 需要 `.git`：`current_build_head()` 会执行 `git rev-parse HEAD` 并断言成功 |

依赖注入类变量（`WP5B3B_CHILD_MODE`、`WP5B4C2C*_FAULT_GATE` 等）由测试自己设置给子进程，操作者不需要手工准备。

## 5. 验证矩阵与常用命令

| 变更 | 最低验证 |
| --- | --- |
| 仅文档 | 文档格式、链接、锚点及语义核查；源码谱系检查 |
| Rust 源码、测试、Cargo/build 输入、CI 或检查脚本 | 上述检查、Rust 格式、两个正式 feature 组合的 all-targets check 和 test |
| 源码谱系相关 | 生成器检查与脚本回归；源文件变更时先重新生成 |
| 授权/故障注入路径 | 对应合法 feature 的离线正负例；不自动运行 ignored 或真实模型实验 |

`--all-features` 非法。额外 `fault-injection`、`test-authority` 仅按实际门控与受影响测试运行；
不能用未验证的组合替代两套正式矩阵。测试记录分开统计 passed、failed、ignored、filtered out；
记录平台、工具链、commit、命令及退出码。历史 Clippy warning 不自动升级为错误。

```powershell
# 格式
cargo fmt --all --check

# 默认组合
cargo check --locked --all-targets
cargo test --locked

# 完整研究组合（普通离线测试，不运行 ignored）
cargo check --locked --all-targets --features r1-research-pilot,g2-admission-offline
cargo test --locked --features r1-research-pilot,g2-admission-offline

# lint（0 error；约 419 条既有 style warning 属基线，不是本次引入）
cargo clippy --all-targets --features r1-research-pilot,g2-admission-offline

# release 构建
cargo build --release --features r1-research-pilot,g2-admission-offline
```

## 6. 只跑一组测试

```powershell
# 只跑库内测试
cargo test --features r1-research-pilot,g2-admission-offline --lib

# 只跑某一个集成测试 target
cargo test --features r1-research-pilot,g2-admission-offline --test wp5b4a_writer_ingress

# 只跑某一个 bin 的单测（含 research_pilot_tests）
cargo test --features r1-research-pilot,g2-admission-offline --bin wp4ab_research

# 按名字过滤（模块前缀或函数名片段）
cargo test --features r1-research-pilot,g2-admission-offline --lib product_demo::
cargo test --features r1-research-pilot,g2-admission-offline --test g2_b03i_entry -- --nocapture

# 列出全部用例名，不做编译之外的工作
cargo test --features r1-research-pilot,g2-admission-offline -- --list

# 列出被 ignore 的用例名（理由见源码及 runbook）
cargo test --features r1-research-pilot,g2-admission-offline -- --ignored --list
```

产品层的单元测试在 `src/product_demo.rs` 内（`player_identity_is_stable_and_separate_from_npcs`、`natural_language_keeps_original_goal_conditions_and_composite_steps`、`composite_execution_reports_completed_and_unfinished_steps`、`forked_common_history_can_prepare_actor_context`，测试账本编号 T0138–T0141），用 `--lib product_demo::` 即可单独跑。

## 7. 17 条 `#[ignore]`

完整登记（需要什么材料、为什么不能自动跑、怎么手工跑）在 `docs/development/operator-runbook.md`。分布：`--lib` 13 条、`--test g2_canary_admission` 1 条、`--test g2_offline_semantic_bridge` 2 条、`--test wp5b2a_export` 1 条。

原则：**没有一条 ignore 是为了掩盖失败。** 能离线跑的一律离线跑；ignore 只用于需要操作者材料或真实授权的用例，且必须带理由串。

## 源码清单脚本回归

运行 `pwsh -File scripts/test_source_lineage.ps1`，验证 LF、CRLF、内容差异拒绝和摘要一致性。`gen_source_lineage.ps1 -Check` 可直接用于干净的 Git 检出。

## 8. 构建注意

- `build.rs` 会遍历 `src/**/*.rs` 计算源码谱系指纹并写 `$OUT_DIR/source_lineage.rs`；对每个文件发 `cargo:rerun-if-changed`。因此**改动任何源文件都会触发重建**，这是设计而非噪声。
- 指纹算法与常量必须自洽：库内单测 `implementation_manifest::tests::embedded_source_lineage_matches_a_runtime_recomputation` 会在运行期用 `sha2` 独立重算并比对，`scripts/gen_source_lineage.ps1` 给出第三方实现。三者不同值即视为构建异常。
- `--locked` 与 `build.rs` 相容：指纹的 SHA-256 是 `build.rs` 内自带的实现，不引入构建期依赖，因此不会改写 `Cargo.lock`。
- 运行产物（`*.sqlite`、转录、日志、`local-run/`）不进版本库；`.gitignore` 已覆盖。

## 自动化质量检查

在正常 Git 检出中运行（Python 3.12）：

```powershell
python -m pip install -r scripts/requirements-docs.txt
python -m unittest discover -s scripts -p test_repository_checks.py -v
python scripts/check_repository.py
python scripts/check_repository.py --base <base-commit>
pwsh -File scripts/gen_source_lineage.ps1 -Check
pwsh -File scripts/test_source_lineage.ps1
```

文档检查覆盖全部 Git 跟踪 Markdown，检查 UTF-8/LF、标题、代码围栏、
相对链接、大小写及 Markdown 锚点。根 README、生成文档、第三方声明及冻结夹具
有分类格式豁免；外部 URL 列出但不自动访问，需另行核查其可用性。
检查退出码为 0（通过）、1（发现问题）、2（无法完成）。
提交检查只核查指定基线之后的非 merge 提交标题，不声称能自动判断正文语义或英语质量。

[GitHub Actions 工作流](../../.github/workflows/quality.yml) 对所有 main PR
运行文档与源码谱系检查。仅 Markdown 变更（不含冻结夹具）跳过 Rust；
其他变更运行 Windows 默认及研究 feature 矩阵，另外执行 fault-injection
指定回归、合法的 test-authority 编译检查、Clippy 及研究组合 release 构建。
先拉取锁定依赖，再使用 `--offline` 运行 Cargo；没有操作者配置、真实模型凭据或
`--ignored`。默认不使用构建产物缓存。最终 Quality gate 汇总适用任务，
不能将未运行的任务记为通过。Linux 文档检查不代表 Linux 产品构建经过验证。

构建后可运行 `python scripts/smoke_offline_demo.py target/release/realworld_demo.exe`：
使用独立临时会话验证 init、离线回合、暂停、重开、BOM 命令、零 POST 和 replay。
CI 的实际结论以对应提交的 Actions 日志为准。
