# 依赖与许可

本项目自有代码采用 MIT（见根目录 `LICENSE`）。**MIT 只覆盖我们有权授权的部分**；第三方依赖各自保留原许可。

## 结论

- `Cargo.lock` 共 **177** 条 package 记录，其中 1 条是本仓库自身（`realworld`）。
- 176 条第三方依赖里，**149 条在本机离线 registry 缓存中直接读到 `license` 字段**，全部是宽松许可（MIT / Apache-2.0 / ISC / Zlib / BSD-3-Clause / Unicode-3.0 / CC0-1.0 / Unlicense 的单项或组合）。
- **27 条在本地缓存中不可读**（未随离线缓存落地）。它们绝大多数是**其它目标平台**的依赖（`wasi`、`web-sys`、`wasm-bindgen-futures`、`windows_*` 系列预编译库、`jni*`、`security-framework*`、`schannel`、`core-foundation*`），以及 `syn`、`combine` 这类间接依赖。对这些条目本文件**不下许可结论**，只如实标注 `NOT-IN-LOCAL-CACHE`，见 `docs/evidence/dependency-licenses.jsonl`。
- 没有发现 copyleft（GPL / LGPL / AGPL）或需要额外再分发义务的许可项。
- 本仓库**不 vendor 第三方源码**，不含任何第三方版权头。因此再分发义务限于在文档中致谢与标明依赖许可，不需要附第三方源码副本。

## 许可分布（来自本机离线 registry 的 `license` 字段）

| 条数 | 许可表达式 |
|---:|---|
| 78 | `MIT OR Apache-2.0` |
| 27 | *本地不可读（见上）* |
| 25 | `MIT` |
| 18 | `Unicode-3.0` |
| 6 | `Apache-2.0 OR MIT` |
| 4 | `MIT/Apache-2.0` |
| 2 | `Apache-2.0 OR ISC OR MIT` |
| 2 | `Unlicense OR MIT` |
| 2 | `ISC` |
| 2 | `Unlicense/MIT` |
| 1 | `Apache-2.0` |
| 1 | `Apache-2.0 AND ISC`（`ring`） |
| 1 | `BSD-3-Clause` |
| 1 | `Zlib` |
| 1 | `MIT OR Apache-2.0 OR Zlib` |
| 1 | `Zlib OR Apache-2.0 OR MIT` |
| 1 | `CC0-1.0 OR MIT-0 OR Apache-2.0` |
| 1 | `ISC AND (Apache-2.0 OR ISC)`（`aws-lc-rs`） |
| 1 | 多许可组合（`aws-lc-sys`，全部为 ISC/Apache-2.0/MIT/BSD-3-Clause/MIT-0） |
| 1 | `(MIT OR Apache-2.0) AND Unicode-3.0`（`unicode-ident`） |
| 1 | `WORKSPACE (own code)` |

`Unicode-3.0` 集中在 `icu_*` / `unicode-*` 系列；`ring` 与 `aws-lc-*` 是 `rustls` 的加密后端。

## 直接依赖

| crate | 版本 | 用途 | 许可（读自本地缓存） |
|---|---|---|---|
| `rusqlite` | `=0.40.2`（`bundled`） | SQLite 绑定，随包编译 SQLite | `MIT` |
| `serde` | `=1.0.229` | 序列化派生 | `MIT OR Apache-2.0` |
| `serde_json` | `=1.0.151` | JSON | `MIT OR Apache-2.0` |
| `sha2` | `=0.10.9` | SHA-256 | `MIT OR Apache-2.0` |
| `ring` | `=0.17.14` | ED25519 与 HMAC | `Apache-2.0 AND ISC` |
| `reqwest` | `=0.13.5`（可选，`blocking`+`rustls`） | live 模型的 HTTP 传输 | `MIT OR Apache-2.0` |

版本全部用 `=` 精确锁定，`Cargo.lock` 已提交。

## 复算方式

```powershell
# 依赖树（离线，使用仓库自带的锁定文件）
cargo tree --locked --offline

# 重新生成许可清单（需要本机 registry 缓存里存在对应 crate）
#   docs/evidence/dependency-licenses.jsonl 的字段为 name / version / license
```

`docs/evidence/dependency-licenses.jsonl` 是本轮从 `Cargo.lock` + 本机 registry 的 `Cargo.toml` 直接读出生成的，177 行，未人工编辑。

## 已知边界

1. 27 条 `NOT-IN-LOCAL-CACHE` 的许可未在本机核实。它们的上线形态若是其它平台专用依赖，不进入 Windows 构建；但**如果你要在别的平台发布，请先补齐这部分的许可核对**。
2. 本文件不构成法律意见。
3. 历史上的 E11 依赖-许可对账原件（`r1.e11.reconciliation/1`，11-18）保存在本地归档 `archive/research-originals/`，**未随本仓库公开**：它含有作者机器的绝对路径。本文件与 `dependency-licenses.jsonl` 是对应本轮、可公开的替代证据。
