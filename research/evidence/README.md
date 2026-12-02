# 证据索引与公开资格

English abstract: the historical evidence index holds 247 entries (`E0001`–`E0247`). Each row
carries a byte count, a SHA-256, a date, a confidence value and a
`public_eligibility` value. Of the 247, 205 are public, 24 need a licence review
before publication, 18 must be redacted or excluded, and 0 are undetermined. This
file defines the scheme, the eligibility rules and what this repository does and
does not contain.

## 1. 索引口径

| 字段 | 口径 |
| --- | --- |
| `evidence_id` | 历史索引 `E0001`–`E0247`，稳定编号 |
| `bytes` | 本轮实测字节数 |
| `sha256` | 本轮实测小写十六进制；目录型证据只记大小并标注"目录包未逐文件哈希" |
| `date` | 优先取文件名日期；无日期时取本地文件 mtime |
| `confidence` | `confirmed` / `provider-reported` / `unverified` |
| `public_eligibility` | `public` / `pending-license` / `restricted` / `unknown` |

后续文档引用 E0248（有界产品运行），不属于上述 247 条历史索引统计。其完整元数据及原件未随公开仓库提供；不得从现有汇总推定其 SHA-256、公开资格或置信度。

关于 `date`：mtime 是**保全副本**的时间，不等于原始产出时间。涉及时间线判断时以文件名日期与文档内文为准。

关于索引 `status`：全量为 success 196 / partial 42 / failure 8 / unverified 1。注意 `status=success` 只表示"该证据文件完整可读且未被判为失败"，**不表示它支持的研究结论成立**。

## 2. 公开资格

| 判定 | 含义 | 条数 |
| --- | --- | --- |
| `public` | 可直接公开（必要时仅做最小格式化） | 205 |
| `pending-license` | 内容本身可谈，但含第三方权利或第三方模型输出，须先核许可/条款 | 24 |
| `restricted` | 含敏感字段、环境指纹或凭据线索，须脱敏或整体排除 | 18 |
| `unknown` | 权属无法判定 | 0 |

### 判定规则

1. **元数据优先可公开**：哈希、字节数、退出码、布尔声明、schema 字段名本身不含第三方权利。
2. **自有合同与裁决文本可公开**：收口合同、五门裁决、case 矩阵、实验台账、本目录下的文档。
3. **第三方代码副本一律 `pending-license`**：调研阶段采集的第三方 RP 前端源码与证据元数据，许可状态未逐项核实，不得作为可公开附件。
4. **模型输出原文一律 `pending-license`**：provider 响应正文、请求体里的世界书与提示词片段，涉及服务条款与第三方内容。
5. **凭据线索一律 `restricted`**：任何包含 token、key、认证 header、环境变量值、账号池状态、本地路径指纹的文件。
6. **体积阈值**：单件超过约 20 MB 或目录包超过约 100 MB → 外部附件，正文只留 SHA-256 索引与用途说明。
7. **不得因"已在内部流转"就推定可公开。**

### `restricted` 的脱敏规则

- 删除：账号/密钥/令牌/认证 header 值、进程标识、用户名、绝对路径中的用户目录、内部主机名。
- 保留：字段名、布尔声明、哈希、字节数、端口是否 loopback。
- **历史账本 sqlite 的字节一律不改**（合同明确禁止改动历史 schema/bytes）。因此账本只有两种处置：整体不公开，或整体公开，不允许局部改写。

### `pending-license` 的建议形态

模型输出一律以「digest + 字节数 + 结构化分类 + 结论」替代原文。这样既能被复核（哈希可比对），又不触发再分发问题。索引里所有 raw-request / raw-response 条目都按此规则处理。

## 3. 本仓库包含与不包含什么

**包含**：结论、判定、编号、哈希与字节数、复现命令、公开资格判定。

**不包含**：

- 任何 provider 请求或响应正文。
- 任何第三方代码副本。
- 任何凭据、令牌、账号池状态或环境指纹。
- 任何历史账本 sqlite。
- 任何超过阈值的附件包。

这意味着：本仓库的结论是**可追溯**的（按编号回到归档件），但**不是自证**的（不能只靠本仓库复核）。这条限制记录在 [../../docs/limitations/known-limitations.md](../../docs/limitations/known-limitations.md) 的 L-21。

## 4. 需要合同方决定的三件事（本工作面无权决定）

1. **模型输出能否再分发**：决定 SEM/G3/G4 的证据对外形态是"原文"还是"digest + 分类"。这一项直接决定 G3 的失败边界能否被外部复核。
2. **第三方代码副本是否保留在公开包内**：保留会带入许可风险，不保留会削弱调研阶段结论的可验证性。建议保留在受限档案，公开侧只给哈希与结论摘要。
3. **历史账本的"整体公开或整体不公开"**：因禁止改动字节，无法局部脱敏，需一次性决定。

## 5. 引用一条证据时的写法

```text
结论（E0119，confirmed，public）
```

三项都要有：编号、置信度、公开资格。缺任何一项，读者都无法判断这条引用能不能用、能不能转述。

## 6. 交叉一致性核对（示例，说明索引可信）

以下是本轮实际做过的字节级比对，可作为"编号不是橡皮图章"的证据：

- 005 账本三处副本字节一致（均同一摘要）：E0063、E0140。
- 005 原始响应原件被保全为 38,287 字节，与其记录中的 `raw_response_bytes` 与 digest 对应：E0127、E0130。
- 两个回包 zip 字节完全相同（复核轮没有改变包内容）：E0241、E0244。
- 两个输入包字节相同：E0247、E0128。
- Pilot08 的 `research.sqlite` 与提交后副本字节相同：E0228、E0230。
