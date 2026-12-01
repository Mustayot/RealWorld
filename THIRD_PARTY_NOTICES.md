# THIRD_PARTY_NOTICES

RealWorld 自有代码以 MIT 发布（见 `LICENSE`）。本仓库不包含、也不 vendor 任何第三方源代码；第三方代码仅以 crate 依赖的形式在构建时取得。

可读的完整许可清单见 [`docs/evidence/dependency-licenses.jsonl`](docs/evidence/dependency-licenses.jsonl)（177 行，从 `Cargo.lock` 与本机离线 registry 的 `Cargo.toml` 直接读出）。分许可分布与直接依赖表见 [`docs/development/dependencies-and-licenses.md`](docs/development/dependencies-and-licenses.md)。

## 主要依赖

| crate | 版本 | 许可表达式 |
|---|---|---|
| `rusqlite` | 0.40.2 (`bundled`) | MIT |
| `serde` | 1.0.229 | MIT OR Apache-2.0 |
| `serde_json` | 1.0.151 | MIT OR Apache-2.0 |
| `sha2` | 0.10.9 | MIT OR Apache-2.0 |
| `ring` | 0.17.14 | Apache-2.0 AND ISC |
| `reqwest` | 0.13.5 (可选) | MIT OR Apache-2.0 |

`rusqlite` 的 `bundled` 特性在编译时引入 SQLite 源码；SQLite 是 public domain。`reqwest` 仅在启用 `live-model` 特性时参与构建。

## 说明

- 各依赖的完整许可文本可从 <https://crates.io> 上对应版本取得，或在本机 cargo registry 缓存中查看。
- 若你在再分发本项目的二进制，请一并保留本文件与 `LICENSE`。
- 本项目不声称对上述第三方代码拥有版权，也不对其改用 MIT。
