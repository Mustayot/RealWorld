# Quick start

English abstract: build the product binaries, create one session, play the
offline world, and replay it with no model call. Every command below is a command
that has actually been run against this source tree; the numbers quoted are the
recorded measurements, not estimates.

本文是 RealWorld `v0.1.0-research` 的最短可执行路径。所有命令都在本仓库源码树上真跑过。

## 0. 前置条件

- Rust 工具链：实测 rustc / cargo 1.99.1，edition 2024。
- Windows 上需要 MSVC 生成工具（实测 17.14）。
- 离线构建需要本地 registry 缓存；缓存存在时可加 `--offline --locked`。

不要在 realworld 的会话目录里放源码或证据文件：`init` 要求目标目录为空，且该目录会被当作运行数据目录。

## 1. 构建

```powershell
cargo build --release --features r1-research-pilot,g2-admission-offline
```

实测产出 15 个可执行文件，其中 `target\release\realworld_demo.exe` 为 11,014,656 字节。

不加任何 feature 时，本轮实测的结论是 `cargo check --all-targets` 为 0 error（未单独跑 release 构建）。差别只在于 live 路径：未编译 `live-model` 时，`play --config` 指向 live 配置会以 `LIVE_MODEL_UNAVAILABLE` 失败即停，离线路径不受影响。

## 2. 新建会话

```powershell
target\release\realworld_demo.exe init --session local-run\session-1
```

输出是一个 JSON 对象，字段为 `status`（`initialized`）、`mode`（`SEED/NOT_LIVE`）、`world_id`、`branch_id`（`product-demo-main`）、`session_id`、`open_db`、`research_db`。

默认世界 `product-demo-archive-v1` 是合成档案题材：5 个 NPC（`npc-a`…`npc-e`）与 3 个地点（`loc-commons` 门厅、`loc-mirror` 阅览室、`loc-archive` 档案室）。另一个可用世界是 `product-demo-snowbound-mountain-inn-v1`：

```powershell
target\release\realworld_demo.exe init --session local-run\session-2 --world product-demo-snowbound-mountain-inn-v1
```

初始化后目录内会出现：

```text
session.json         会话身份、世界与分支、pack 摘要
cursor.json          下一步序号、暂停与干净停止标记
product_slots.json   发送槽位账本
product_live_ledger.json  同一账本的副本
world.json           世界公开材料与 UNSUPPORTED 清单
seed.json            种子事件
open.sqlite          开放世界存储
research.sqlite      研究宿主存储
evidence/            每次调用落盘的请求与响应
```

## 3. 交互游玩

```powershell
target\release\realworld_demo.exe play --session local-run\session-1
```

启动时先打印 banner，字段为 `mode`、`model`、`world_id`、`branch_id`、`player_identity`、`player_input`、`commands`、`notice`。离线模式下 `notice` 为 `OFFLINE_FIXTURE；没有真实 POST`。

可用命令：

| 命令 | 作用 |
| --- | --- |
| `/look` | 打印当前玩家的授权视图；私有 NPC 材料不在其中 |
| `/say <文本>` | 对同地点角色说话；受长度限制，交付前校验收件人可达 |
| `/wait` | 推进一轮：每个 NPC 各走一次心智调用并产生一条事件 |
| `/pause` | 同时暂停研究宿主与世界写入 |
| `/resume` | 重新打开写入（仅在暂停态有意义） |
| `/status` | 打印 open 序号、研究记录序号、epoch、已用槽位、暂停状态 |
| `/fork <目录>` | 从当前共同历史检查点派生一个可玩的子会话 |
| `/quit` | 暂停、关闭研究宿主、标记干净停止 |

直接输入自然语言也可以。明确、单一的动作走固定解析快速路径；复合计划或带条件的句子交给模型理解，再由权威系统裁决。

一次 `/wait` 的实测结果是 5 个 NPC 各产生一条事件（`wait_round` 按 `fixture.npc_ids()` 的顺序逐个推进）。

## 4. 重放

```powershell
target\release\realworld_demo.exe replay --session local-run\session-1
```

输出 JSON 的 `mode` 为 `REPLAY`、`live_posts` 为 `0`，`replayed_seq` 是归约后的序号，`notice` 为 `REPLAY；没有模型调用或真实 POST。`。这一步不读模型、不发网络请求，只按已提交事件重算投影。

## 5. 从脚本喂入输入的注意点

`play` 的命令识别在词法层做规范化：本版本会剥除每行开头的 UTF-8 BOM 与前导空白，所以用 Windows 文本管道（例如 `Set-Content -Encoding utf8`，会写 BOM）喂入 `/resume` 这类命令可以正常识别。

修复前的行为是：首行带 BOM 时该行不被当作命令，而是进入自然语言路径；若此时世界处于暂停态，会返回 `{"error":"WRITER_NOT_ACTIVE"}`，看起来像会话无法恢复。根因、修法与回归测试见 [../limitations/known-limitations.md](../limitations/known-limitations.md) 的 L-07。

两个仍然成立的既有语义：

- 在**未暂停**的会话上执行 `/resume` 会返回 `{"error":"WRITER_NOT_ACTIVE"}`（幂等拒绝，不是缺陷）。
- 第二行及以后的行如果本身以 BOM 开头，仍会被当作正文内容——那不是命令解析问题，而是那行文本本身携带了不可见字符。

## 6. 只想要工程验证

```powershell
cargo fmt --check
cargo check --all-targets
cargo test
cargo test --features r1-research-pilot,g2-admission-offline
```

预期：前两条无错误；`cargo test` 为 590 passed / 0 failed / 4 ignored；带 feature 的组合为 713 passed / 0 failed / 17 ignored。命令细节、feature 矩阵与单组测试的跑法见 [../development/build-and-test.md](../development/build-and-test.md)。
