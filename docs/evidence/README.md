# 证据目录

本目录放**可公开**的、机器可读的核对产物。原始研究证据（请求/响应、ledger、SQLite、历史回包）体量大且含作者环境路径，保存在本地归档，不随仓库公开。

| 文件 | 内容 | 产生方式 |
|---|---|---|
| `dependency-licenses.jsonl` | 177 条 package 的 `name` / `version` / `license` | 从 `Cargo.lock` 与本机离线 registry 的 `Cargo.toml` 读出，未人工编辑 |

## 未随仓库公开的证据及其位置

下表的 `archive/`、`workspace/` 均为操作者保全档案或历史工作区中的位置，不是公开 Git 树内的路径。普通构建与离线测试不应依赖这些外部档案；特殊历史复核按资产号和哈希定位。

| 证据 | 为什么不公开 | 本地位置 |
|---|---|---|
| E11 依赖许可对账原件（`r1.e11.reconciliation/1`，2026-11-18） | 含作者机器的绝对路径（旧工作区绝对路径）与旧包名 | `archive/research-originals/`；本轮排除副本见 `workspace/closeout/publication_excluded/dependency-preflight.wp5b2a.json` |
| G1–G4 真实批次 request/response/ledger/SQLite | 体量大；含 provider 原始响应与运行期凭据引用位置 | `archive/large-binary-evidence/`、`archive/research-originals/` |
| 历史回包 zip（7 个正式包 + 输入包） | 体量大（约 732 MB）；含内部交接文本 | `archive/deliveries/` |
| 60 项 case 矩阵与五门裁决原件 | 属历史项目档案，语境依赖强 | `archive/research-originals/` |

每一条的公开资格（`public` / `pending-license` / `restricted` / `unknown`）与 SHA-256 记录在 `archive/MANIFEST.jsonl`；研究侧索引见本地 `workspace/closeout/evidence.jsonl`。

## 研究结论的引用方式

公开文档引用研究证据时使用稳定 ID（例如 `E0219` 指模型身份未证），不复制原始字节。ID 到文件的映射在本地 `workspace/closeout/evidence.jsonl`。这样做的代价是：**读者无法仅凭公开仓库逐字节复现历史结论**——这是有意取舍，见 `docs/limitations/known-limitations.md`。

## 从本地归档恢复原件

在正式仓库根目录运行以下命令。恢复脚本按 MANIFEST 的资产号定位文件，校验内容后写入指定的新路径。仓库单独检出时，可传入 `-ArchiveRoot` 指定保全档案目录。

    powershell -File scripts/resolve_archived_asset.ps1 -AssetId A041586 -Destination local-run/g4-protocol.json
    powershell -File scripts/resolve_archived_asset.ps1 -AssetId A041588 -Destination local-run/g4-parameters.json

Phase 1 与 Phase 1.1 的精确原版交付包分别为 A290520、A290521，最后真实模型验证包为 A290288。清单包含晚期离线存档、模型原始请求和响应，以及迁移和故障对照资产。archive_member 标明应从哪个包内路径恢复原始文件，无需访问旧工作区。
