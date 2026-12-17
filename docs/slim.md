# Komo 精简：Item / Automation / Worker 三分

> 状态：执行中（2026-12-17 起，分支 `feature/slim`）。与 `docs/goals.md`、`docs/monitor.md`、`docs/lean.md`、`docs/redesign-*.md` 冲突处以本文为准；P6 时把那些文档改成与代码一致。

## 0. 定位与原则

Komo 是长期记住用户、主动处理事务、追踪工作结果的个人 Agent，不是项目管理系统、监控平台或工作流引擎。参考 Orca Bot 的产品模型，保留自研 Agent 运行时，减少模型要理解和管理的业务概念。

模型只需要区分三个业务概念，各管一件事：

| 概念 | 回答的问题 |
|---|---|
| Item | 有什么事要追踪、做到哪了 |
| Automation | 什么时候再唤醒 Agent |
| Worker | 哪些活派给另一个 Agent |

不需要追踪的不建 Item；不需要模型决策的后台执行不建 Worker；不需要再次唤醒的不建 Automation。

## 1. 执行约束（必须遵守）

- 只在本 worktree（`~/personal/komo-bot-slim`，分支 `feature/slim`）里改。不碰 `~/personal/komo-bot` 主工作区、`~/.komo`、本机 Gateway。
- **不跑单元测试**（`cargo test` / `cargo nextest` / `pnpm test` / vitest 都不跑），**不运行程序**（不起 Gateway、不跑 `scripts/install-*.sh`、不调会写数据的 `komo` 命令）。
- 允许的检查只有编译类：`cargo check --workspace --all-targets`、`cargo clippy --workspace --all-targets`、前端 `tsc --noEmit`（或仓里等价的 typecheck 脚本）。唯一例外：协议类型改了以后，用 `KOMO_UPDATE_TS=1 cargo test -p komo-kernel --features ts <导出用例名>` 只为重新生成 `packages/protocol` 的 TS 绑定（这是代码生成，不当作测试验证）。
- 测试代码要跟着改到能编译：删掉的功能，对应测试一起删；改了行为的，断言改成新行为。只是不运行。
- 每个阶段完成就 commit 一次（可多次），中文、自然简洁的提交信息，不加 `Co-Authored-By`。**不 push。**
- 不夹带与本文无关的重构；注释写原因和约束，不复述代码。
- 先读仓库根 `AGENTS.md`，遵守其中的约定。
- 遇到本文没覆盖、且会明显改变行为的选择：选更保守、容易回退的做法，并记到本文末尾「§9 执行记录」里，不停下来问。

## 2. 阶段与顺序

| 阶段 | 内容 |
|---|---|
| P0 | 可靠性修复（§3） |
| P1 | Automation 补齐条件等待、一次触发、截止时间、短周期（§4） |
| P2 | 删除独立 Monitor，后台工具执行收进运行时；顺带拆 codemode 生命周期与 `generation.rs`（§5） |
| P3 | Item 精简：状态、字段、CLI，存量兼容（§6） |
| P4 | Activity、前端、HTTP 协议收拢（§7） |
| P5 | 大文件拆分（§8.1） |
| P6 | 文档、系统提示词、AGENTS.md 校准（§8.2） |

每个阶段结束时 `cargo check` 与前端 typecheck 通过，再进下一阶段。

## 3. P0 可靠性修复

1. **停止让出的脚本后命令还在跑**（CI 失败用例 `stopping_a_yielded_script_stops_its_running_command`，`crates/komo-gateway/tests/detach/durable.rs:89`「进程组还在跑」）。现状：先把登记写成 `ended{stopped}` 并发结束消息，再异步取消脚本与子进程。改成：停止时先取消并**等子进程组确认退出**（有上限，超时升级 SIGKILL），再写 ended；排查取消时直接 drop future 导致进程组清理没走完的路径。不要靠加长测试等待时间。相关：`service/durable/sessions/lifecycle.rs:266`、`service/durable/background/monitor_runner/script.rs:118`、`komo-tools/src/tools/process.rs`。
2. **安装脚本把重启失败报成成功**（`scripts/install-and-restart.sh:307` 附近）：`systemctl restart` / launchctl 失败必须让结果失败；核对新进程版本时用 Gateway 返回的构建版本，而不是磁盘上二进制的版本。
3. **后台脚本重启恢复的子任务清理**（`komo-runtime/src/durable/harness/codemode.rs:1088` `interrupted_after_yield`）：先结算（等待或取消）未结束的子调用，再退役子调用记录，与前台恢复路径共用同一套逻辑。
4. **`monitor wait` 吞掉普通监听的结束通知**（`komo-gateway/src/http/v2/monitors.rs:45`）：P2 会删掉普通监听，这条随 P2 自然消失；P0 只需保证 wait 只接受转后台的记录（`record.is_detached()`），超时后清掉 waiter。
5. **codemode 正常结束时对全部子任务逐个 `abort_task`**（`codemode.rs:1033`）：只对未完成的子任务取消，已完成的复用结果记录。

## 4. P1 Automation

Automation 是唯一的唤醒机制。Cron、Wake 已是它的内部实现，保持不变。现有能力：`--after / --at`（一次性）、`--every / --cron`（重复）、`--precheck`（重复，退出码 0 才触发）、`--item`（可选关联）。

补齐：

- **条件等待（一次触发）**：重复调度 + `--precheck` + 新增 `--once`：precheck 第一次通过就触发一次，然后自动结束（状态写 done，不再调度）。用于「CI 跑完叫我」。
- **截止时间**：新增 `--until <时刻|时长>`（RFC 3339 或 `2h` / `1d`）。到截止还没触发过：带抬头「到截止时间仍未满足」触发一次，然后结束；已经 `--once` 触发过的不再触发。不带 `--once` 的周期 automation 带 `--until`：到点停止调度，不额外触发。
- **短周期**：`--every` 下限 10 分钟保持；带 `--precheck` 时允许到 1 分钟（precheck 不通过不叫模型，成本低）。报错文案里不再提 `komo monitor start`。
- **唤醒原会话**：一次性 automation 现在已经叫醒登记它的会话；新的 `--once` 条件等待同样默认叫醒登记它的会话（与一次性一致），不是 home chat。重复的保持现状。
- `--item` 关联语义保持：关联的 Item 结案后不再响（P3 后改成：Item 进入 done / canceled 时不再响；planned / waiting 照常）。
- 协议、CLI help、`automations` HTTP、前端 automation 页面跟上新字段（只加展示，不重做页面）。

存量：`automations.def` 是 JSON，新字段缺省即旧行为，不写迁移。

## 5. P2 删除独立 Monitor

**放弃「持续监听任意 shell 脚本 stdout、每出一行交回会话」的能力。** 业务场景改用 Automation + precheck（CI、发布单、灰度指标），日志 panic 一类交给 Grafana / Sentry。

删除：

- `komo monitor start` 及其参数、`--on-exit` 等；普通（非 detached）监听的 runner：逐行交回、事件合批、刷屏保护与背压、跨重启重挂。
- Item 与 Monitor 的关联：`ItemTrigger::Monitor`、`item link` 的 monitor、`item wait -- CMD`（P3 一起删）。
- 前端独立监听管理页面与 Activity 里的监听行。
- `docs/monitor.md` 在 P6 移到 `docs/archive/`，开头注明已被本文取代。

保留（运行时内部，不再是业务概念）：

- 转后台的 bash 与让出的 codemode 脚本所需的进程托管、停止、结果交回原会话、Gateway 重启对账。登记表 `komo.monitors` 的存储名不改（避免数据迁移），代码里的类型与模块改名为后台作业（如 `BackgroundJob` / `background::jobs`），只保留 detached 的那部分。
- 模型操作后台作业的 CLI 改为 `komo bg list | wait <短号> | stop <短号>`（行为同现在的 `komo monitor list/wait/stop`，只认后台作业）。**不保留** `komo monitor` 别名。codemode 提示词（`crates/komo-tools/src/codemode/doc.md`）、`scripts/install-and-restart.sh` 注释里的 `komo monitor ...` 一并改成新命令。
- 存量：Gateway 启动对账时，`komo.monitors` 里非 detached、仍为 running 的记录直接写成 ended（原因 `removed`），不重挂、不交回消息。不为正在跑的监听做其他过渡。

顺带拆分（与本阶段改的是同一块代码）：

- codemode 生命周期（`komo-runtime/src/durable/harness/codemode.rs`）按「执行 / 让出与转后台 / 取消 / 重启恢复 / 结果交回」拆成子模块。
- `komo-runtime/src/durable/harness/generation.rs`（2,267 行）按职责拆分。纯移动为主，不改行为。

## 6. P3 Item 精简

### 6.1 目标模型

```text
Item
├── number / id
├── title
├── description
├── done_means   完成标准（可选）
├── status       planned | in_progress | waiting | needs_you | done | canceled
├── assignee     负责人（bot id，None = 用户）
├── comments     评论与问答（现有 note / ask / answer 的存储）
└── links        关联资源：worker、url、file
```

状态语义（照 Orca）：

| 状态 | 含义 |
|---|---|
| planned | 计划做，还没开始 |
| in_progress | 正在做，**包括派了 worker 在跑** |
| waiting | 等外部条件（CI、部署、别人回复）；进入时要带一句说明，记成一条评论 |
| needs_you | 等用户决定；`ask` 提问时自动进入，用户答复后回到 in_progress |
| done | 完成（对照 done_means 核对过） |
| canceled | 取消 |

派出 worker 不等于 waiting。

删除：`ItemKind`（goal / area）、`next`、`due`、`standard`、`waiting_for`、`triggers`、`waiting_wake`、`ItemTrigger`（Cron / Monitor / Wake）、Item 上的定时（`schedule` / `unschedule` / `run` 与 `features/goals/schedule.tsx`）、`park` / `resume` / `retire` / `reopen` / `next` / `wait` 等动词、`ItemDisplay::Stale` 等计算展示态。`evidence`（用户原话证据）保留现有规则不动。

定时一律走 `komo automation create --item <id>`；Item 详情只展示关联的 automation（按 `automations.item_id` 查），不再自己管。

### 6.2 CLI（16 → 9，另保留用户侧 answer）

```text
komo item add       --title --done-means? --description? --status? (默认 in_progress) --assignee?
komo item set <id>  --title? --description? --done-means? --status? --note?   # status=waiting 时 --note 必填；改已结案项的 status 即重开
komo item comment <id>   正文从 stdin；--ask "问题" --option A --option B …（2–5 个，可标推荐）即提问，item 进 needs_you
komo item done <id>
komo item cancel <id>
komo item link <id> (--worker <短号> | --url <url> | --file <path>) [--remove]
komo item reassign <id> <bot|user>
komo item list [--all]
komo item show <id>
```

`answer` 只给用户侧（网页 / HTTP，以及现有的用户侧 CLI 若有调用方就保留，komo 起的那一轮里照旧拒绝）；不进模型提示词。

现在「改承诺类操作要带用户原话、任务会话 / 定时会话被拒」的约束，按原来对应的动词迁到新动词上：`add`、改 `done_means`、`cancel` 照旧要原话。

### 6.3 存量兼容（不做一次性数据迁移）

本机实际数据是 0 个事项、0 个监听，只有内置 automation（look-around、tidy-up），所以不写批量迁移脚本，只保证旧行能读、读到后按新模型工作，被写一次就落成新格式：

- **表与列**：表名仍是 `matters`、`matter_events`（不改名，免迁移）。旧列（`kind`、`next`、`waiting_for`、`due`、`standard`、`triggers`、`waiting_wake`、`schedule`、`schedule_status`、`next_run_at`、`last_error`、`migrated_from`）**不删**（Turso 删列不可靠），新代码不再读写它们；NOT NULL 的旧列写入时给默认值（`kind='goal'`、`triggers='[]'`、`schedule_status` 等照 `ColumnSpec` 默认）。新增 `links` 列（TEXT，JSON 数组，默认 `[]`），走现有的自动补列。
- **状态**：`state` 列写新值。读取时旧值映射：`active → in_progress`、`parked → planned`、`waiting → waiting`、`done → done`、`dropped → canceled`、`retired → canceled`。`FromStr` 同时认新旧值，序列化只出新值。`matter_events` 里历史事件的 `prev_state` / `to_state` 读取时同样映射。
- **旧文本字段折进 description**（读取时做，写回时落盘）：`description` 为空且 `standard` 非空 → 用 `standard`；`next` 非空 → 末尾追加「下一步：…」；`waiting_for` 非空 → 末尾追加「等待：…」。`due` 非空 → 末尾追加「截止：YYYY-MM-DD」。只折一次：写回后旧列清空（写 NULL）即可防止重复。
- **kind = area 的行**：按上面的状态映射当普通 Item（active area → in_progress）。不自动转 automation（已有的 `/v1/automations/area-migration` 若只服务于这一用途，随 P4 删除）。
- **triggers**：`Task { handle }` → `links` 里的 worker；`Cron` / `Wake` / `Monitor` 丢弃（automation 本身已有 `item_id` 关联）。读取时转换，写回落盘。
- **注入 / 召回**：注入行与 `id@revision` 去重规则不变；进注入行的字段改成 title、status、done_means（原来含 next / due 的去掉）。
- **needs_you**：持久化状态。存量里「有未答 ask」的 in_progress 项读取时显示为 needs_you（一次性兼容，答复后照新规则）。关联的未答 Intervention 不改 Item 状态，只在 Activity 的「等你处理」里出现。

## 7. P4 Activity、前端、协议

- `GET /v1/activity` 只做展示聚合，不做业务状态推导：

```text
等你处理   未答提问、需要介入的异常（intervention）、建议
进行中     未结案 Item（planned / in_progress / waiting / needs_you），没挂 Item 的 worker
已完成     done / canceled 的 Item，结束的独立 worker
```

  已经 link 到某个 Item 的 worker 不再单独列行，只在该 Item 行尾计数。Automation 不进 Activity，走自己的页面；后台作业（bg）只在所属对话里显示。
- 前端：删 `features/goals/schedule.tsx`、monitor 相关页面与组件（`features/activity/monitor*.ts(x)` 等）、next / park / due 等 UI；Item 详情改成新字段 + 关联的 automations 列表 + links。目录名 `features/goals` 可改为 `features/items`。
- HTTP / 协议（`komo-kernel/src/protocol/http.rs`、`protocol/item.rs`）：删除对应旧字段、旧动词与 monitor 接口，TS 绑定重新生成（见 §1 例外）。`ts(rename = "Matter…")` 这类历史名称改成 `Item…`，前端引用跟着改。
- 不保留旧接口兼容（调用方只有本仓的网页与 CLI）。

## 8. P5 / P6

### 8.1 大文件拆分

P2 已拆 codemode 生命周期与 `generation.rs`。P3、P4 之后重新量一遍，对仍超过约 1,500 行且职责混杂的非测试文件按职责拆：优先 `komo-kernel/src/protocol/http.rs`、`komo/src/main.rs`、`komo-kernel/src/types/item.rs`（若仍很大）。`komo-tools/src/mcp.rs`、`komo-llm/src/anthropic.rs`、`komo-tools/src/tools/bash.rs` 优先级最低，有余力再做。测试文件（`hooks/tests.rs`、`conformance.rs`、`*_tests.rs`）不拆。纯移动为主，不改行为，单独 commit。

### 8.2 文档与提示词

- 系统提示词、codemode 提示词、skills / 工具说明里所有 goal、area、matter、monitor、item next/park/wait/schedule 的说法改成新模型；目标是提示词变短。
- `AGENTS.md`：162 行附近「超限只保留开头 2 KiB」改成实际的首尾截取；其他与新模型冲突的段落更新。
- `docs/codemode.md:245`「重启后重放脚本」改成实际的不重放；`komo-gateway` `hooks.rs:144`「默认 120 秒」改成 45 秒。
- `docs/goals.md`、`docs/monitor.md`、`docs/lean.md`、`docs/redesign-product.md`、`docs/web.md`、`docs/komo_bot.md` 中与本文冲突的部分改成现状；整篇过时的移到 `docs/archive/` 并在开头注明被本文取代。
- 本文状态改为「已落地」，§9 补全。

## 9. 执行记录

（执行者在这里按阶段记：做了什么、偏离本文的地方和原因、留下没做的事。）
