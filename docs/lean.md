# komo 精简统一方案（lean 形态，定稿）

> **`komo …` 子命令已删除（2026-12-30）**，下文出现的都是当时的写法；对照表见 `docs/komo_bot.md` §3。

> 状态：设计定稿，待实施。2026-12-03；2026-12-05 目标修订（见"目标"一节）；同日工具形态修订（只留一个工具）；同日下午第二次修订（见"2026-12-05 第二次修订"一节）。
> 对象：`/Users/xyi/01-code/komo-bot` HEAD `e6034ad5`（与上一版报告同一提交，行号可互相对照）。
> 前置材料（调研稿，2026-12-30 起只在 Git 历史里，原路径 `docs/lean-research/`）：`komo-modes-report.md`、`komo-slim-report.md`（下称"上一版"，Q1–Q12 出自这里）、
> `freehand-harness-design.md`、`freehand-vs-hermes-loop-context.md`、`hermes-2026-09-to-12.md`。
> 行数全部 `wc -l` 实测；Rust 文件内联了 `#[cfg(test)]`，数字含单元测试。
> 放进仓库时建议路径 `docs/lean.md`，并在 `docs/komo_bot.md` §4、`docs/tasks.md` §4.4、`docs/memory.md` 附录 G、`docs/goals.md` 加指针（设计文档是权威，AGENTS.md）。

---

## 目标（2026-12-05 主人修订，与下文冲突时以本节为准）

**komo 只做一件事：24 小时在线的个人 bot，形态照 Orca bot。** 不为这个目标服务的功能，砍掉或推后。
NAS 上一个 Gateway，可以有几个 bot（Agent），彼此能交接任务（第二次修订）。

### 这个目标需要什么

| 能力 | 含义 | 对应章节 | 状态 |
|---|---|---|---|
| 一直在线 | Gateway 常驻；网页随时能找到它，Telegram 私聊作备用入口（飞书等渠道已在 redesign P17 删除） | 现有 | 不动 |
| 重启不丢事 | checkpoint、效果三明治、probe；请求键去重 | 3.1 | 保留 |
| 自己会醒 | worker 交回、监听事件、定时唤醒、主人答复、Cron | 第 6 节 | 定时与答复两种新增 |
| 能力都是命令 | 模型只有 codemode 一个工具（见第二次修订）；其余是 `komo <子命令>`，规则写进命令的报错 | 第二次修订、第 2 节、7.6 | 核心 |
| 工作挂在 Item 上 | 完成标准、评论、向主人提问、waiting 必须挂唤醒、worker 把结果写回 Item | 第 7 节 | 核心（原阶段 5c，提前） |
| 长期开着不失控 | meter、成本上限、短提示、输出截断、模型自管上下文、阈值压缩兜底、唤醒限额 | 第 4 节、6.4 | 核心 |
| 记得以前的事 | Hindsight：后台 retain，模型用 `komo memory recall` | 第 5 节 | 保留（已定） |
| 规则记得住、不变乱 | `SOUL.md`、`MEMORY.md` 进提示；forget / archive / 放回 / journal；每天 Tidy-up 自动合并、退休、下放（照 Orca，有上限、进归档、不动主人的决定） | 4.2、7.9 | **第一版**（主人 2026-12-05 定） |
| bot 之间交接 | `komo bot send --type question\|handoff`、`reply`；只在同一个 Gateway 内 | 7.7 | **第二版**（第二次修订加，主人 2026-12-05 定后放） |
| 主动看看 | 定时只读 Run，命令白名单，只出建议（照 Orca 的 Look around） | 7.8 | **第一版**（主人 2026-12-05 定） |
| 边界 | 每个 Agent 一个沙箱档位、凭证只在 Gateway 侧（第一版）；单独停一个 bot（第二版） | 2.3 | 新增（第二次修订） |

### 砍掉或推后的

| 项 | 原位置 | 处理 |
|---|---|---|
| classic 与 lean 的 A/B 对比 | 阶段 7 | 砍 |
| 回退开关（`shape = classic\|lean`，classic 与 lean 并存） | 阶段 0 | **砍**（主人 2026-12-05：不做回退）。每个阶段直接替换旧实现，旧代码随同一阶段删；回退只靠 git revert |
| 模型自管上下文 | 4.7 | **加回**（主人 2026-12-05 第二次修订）：用 `komo context` 命令，随阶段 B 做 |
| 确认即唤醒 | 4.1、阶段 4c | **审批保留，做法改为"无人值守时直接拒绝，先问主人"，随阶段 C 做**（主人 2026-12-05 定保留；第二次修订定做法）：被点名的工具在无人值守时不执行，报错让模型先 `komo item ask`；主人答复唤醒的那一轮算有人值守，可以直接调用。清单默认为空（D6），日常不触发 |
| 独立工作区 `--worktree` | 7.5 | **保留**（主人 2026-12-05 加回）：可选，默认关，随阶段 E 做 |
| 撤销这一轮 | 9.2 | 砍 |
| 图片被拒 / reasoning 签名失效的修复 | 3.3 | 推后，遇到再加 |
| `komo doc`、`komo attach` | 2.2 | 砍 |
| 记忆页扩展 | 9.3 | 只保留现有的 Hindsight 只读清单，不加搜索 |
| Orca 式扩展系统（插件、hooks、外部事件入口 `POST /v1/events/{名字}`） | — | **暂不做**（主人 2026-12-05：先简洁）。扩展仍靠 skills、MCP、`komo` 命令；hooks 见 Q12，外部事件以后需要时再议 |

### 相对原方案的四处更正

1. ~~**成本上限默认开启。**~~ **不做成本上限**（主人 2026-12-06 改）：删掉 `max_cost_usd`、`daily_cost_usd` 及其检查和设置；meter 只显示花了多少（`$cost`），不显示上限。失控靠唤醒限额（6.4）和模型自管上下文。
2. **不做回退（主人 2026-12-05 改）。** 原来这里是"删内置记忆排到 lean 成为默认之后"，前提是保留 classic 作回退。现在不留 classic，内置记忆随阶段 F 直接删。
3. **命令行的身份校验只防误用。** 身份来自环境变量，模型在脚本的 shell 里可以去掉它。"答复只能由主人给出"和"不能自选记忆作用域"按防误用理解，不当成安全边界；要做成边界，需要 Gateway 用别的方式区分调用来源（未核实现有连接方式能否区分）。
4. **脚本中断后的"← 对外"标记不再依赖审批清单。** 清单默认为空后这个标记会消失。改为按 MCP 工具自带的只读 / 破坏性声明标出有副作用的调用。

### 修订后的阶段

| 阶段 | 内容 | 原阶段 |
|---|---|---|
| A 用量 | meter、价格表、成本上限（默认开）；`[komo]` 附注统一 | 1 |
| B 短提示与上下文 | lean 提示（含 `MEMORY.md` 段）；输出中段截断加绝对路径；模型自管上下文（`komo context`）；阈值压缩兜底 | 2 |
| C 一个工具 | 工具表收成 codemode 一项（`description`、`code`、`timeout_s`），bash 降为脚本里的调用；超时上限按会话类型（home 10 分钟、worker 2 小时）；`monitor --on-exit`；放弃嵌套重放；被点名的工具在无人值守时拒绝；沙箱档位 | 3 |
| D 命令与唤醒 | 编排入口改命令；`komo automation`（一次性 + 重复，合并原 `goal\|area schedule` 与 `komo wake`）；唤醒限额 | 4a、4b、4c（审批已随阶段 C 做成"无人值守拒绝"） |
| E 工作模型 | 完成标准、评论、`item ask` 与答复唤醒、waiting 必挂唤醒、worker 与 Item 绑定并写回结果、`--worktree` 独立工作区；主动看看与建议列表 | 5c、5d |
| F 记忆 | 拆出 `komo-matters`；Hindsight retain 泵、`memory recall/retain`；迁移已有记忆；删内置记忆（komo-memory）；`MEMORY.md` / `SOUL.md`、`memory forget`、journal、Tidy-up | 5a、5b、5d |
| H bot 之间（**第二版**） | `komo bot list/send/reply`；`agent pause/resume` | 新（8） |
| G 收尾 | 清理各阶段没顺手删掉的旧实现：旧工具（task/monitor/komo）、旧规则段、rg/write/fusion/resources、嵌套重放、确认卡与 ExecutionPlan 审批 | 6 |

依赖：A→B→C→D→E 按顺序；F 可以与 B–D 并行，但 E 之前要完成 matters 拆分；G 最后。
**第一版 = A→F + G**：一个能 24 小时跑、自己会醒、工作挂在 Item 上、会主动看看、自己整理 MEMORY 的单 bot（主动看看与 Tidy-up 主人 2026-12-05 定挪进第一版）。**H 放第二版**，只剩 bot 之间交接和单停，等第一版在 homelab 跑稳后再做；它依赖的 Item 与答复唤醒都在 E 里，挪后不返工。
规模（2026-12-05 按第一版重算，见 8.3）：第一版删约 −31k、增约 +8.1k～+10.85k，净减约 −20k～−23k 行；第二版（H）再增约 +1.15k～+1.45k。

---

## 2026-12-05 第二次修订（主人定，与下文冲突时以本节为准）

同日上午的"工具形态修订"把脚本做成可转后台的运行单元，审批改成停在脚本里等。当天下午主人按 agy 定稿（"宏观持久，微观无状态"）和本 bot 的讨论把它收窄，并补上几项 Orca bot 有、komo 还缺的能力。
正文已按本节同步：工具表、2.1–2.3、3.1、3.4、4.1、4.2、4.6、4.7、6.1、6.4、6.5、第 7 节、第 8 节、第 9 节、第 10 节、11.1、11.3。

### 1. 工具：codemode 只是短命的执行壳

脚本不转后台、不挂起、不持久化；跨小时的事交给已有的唤醒机制。

- 模型看到的唯一工具：`codemode({description, code, timeout_s?})`。
  - `description` 必填，一句人话说明这段脚本要做什么。界面用它当步骤标题，代码默认折叠（照 FreeHand bash 工具的 `description`）。
  - `code`：TS/JS，顶层可 `await`，最后一个表达式是返回值。脚本里用 `` $`cmd` ``（即 `tools.bash`）、`read()`（能看图）、`edit()`、`tools.<服务>.*`，并发用 `Promise.all`。komo 自己的能力仍是命令（D1）：`` $`komo worker start …` ``。
  - `timeout_s`：默认 120 秒，上限按会话类型：home 会话 600 秒，worker 会话 7200 秒。到点先 SIGTERM、5 秒后 SIGKILL 整个进程组，返回到此为止的输出、`[killed after Ns]` 和"用 `monitor --on-exit` 重跑或交给 worker"的提示；不自动转后台或转 worker（2.1）。
- 长任务分三层，与 Orca bot 一致：

| 多长 | 用什么 | Orca bot 的对应 |
|---|---|---|
| 10 分钟内 | 脚本前台跑 | Claude Code 的 Bash 前台（上限 10 分钟） |
| 更久，跑完再说 | `komo monitor start --on-exit -- '<命令>'`：进程退出时唤醒一次，带退出码和输出末尾 | Bash `run_in_background`，退出时叫醒 |
| 派给别人做 / 到点再看 | `komo worker start`、`komo automation` | `orchestration worker-start`、automations |

- **worker 直接阻塞跑。** worker 没人在等，跑一小时测试就让这一轮等一小时；不转后台，交回逻辑不改（现有 worker 本来就不转后台）。插话照旧在下一次调模型时送到；`komo worker stop` 杀进程组。
  以后真有"一个 worker 要同时等几件事"，再照 Orca 做"有活着的唤醒就不交回"。
- **砍掉：** `background: true`、自动转后台（`detach_after_secs`）、脚本运行记录、`script.end` 唤醒、`komo script list/stop`、每会话 4 个后台脚本的上限、新加的 SSE 进度事件（子调用照现有 `nested_calls` 帧显示）。
- **恢复：** 不重放（D3）。Gateway 重启时给没有结果的 codemode 调用补一条"已中断"，附已完成的子调用清单（效果三明治本来就记着），有副作用的标 `← 对外`。
  **probe 保留：** worker 里命令最长 2 小时，重启时子进程还活着就等它结束再报，避免重复部署。

### 2. 审批：无人值守时直接拒绝，先问主人

清单默认为空（D6），日常不触发。对主人点名的工具：
- 有人值守的 Run：照常执行。
- 无人值守的 Run（唤醒、Cron、worker、bot 消息起的）：不执行，报错
  `<工具> 需要主人同意。先 komo item ask <item> --question "…" --option 同意 --option 不同意；答复会唤醒你，那一轮可以直接调用。`
- 主人答复（`item.answer`）唤醒的那一轮按有人值守处理，所以可以直接调用。
- 不挂起、不等，Gateway 不用记住"批准了哪份计划"，重启也不会丢审批。现有确认卡与 ExecutionPlan 审批（`tool.rs` confirm phase）不再使用，阶段 G 删除。

### 3. 上下文：模型自己管（借鉴 FreeHand）

FreeHand 让模型直接改 `transcript.json`。komo 的 entry 不可变，照抄要做上下文与文件的双向映射，所以改成命令：`komo context show / drop / replace`。
Gateway 在下一圈 `prepare` 里把编辑转成 `edits` + `head`，与 checkpoint 同一次提交。自动压缩退为兜底。详见 4.7。

### 4. bot 之间交接（照 Orca）

komo 的 Agent（`AgentProfile`）就是 bot：各有身份、模型、工作目录、记忆作用域和自己的主会话。
新增 `komo bot list / send / reply`，分 question 与 handoff 两种，只在同一个 Gateway（NAS）内。详见 7.7。

### 5. 主动看看与 MEMORY 的 Tidy-up（照 Orca，第一版）

- 主动看看：每个 Agent 一份设置，定时起一个只读 Run（命令白名单），只出建议进列表；主人点"采纳"就把建议里的那句话当主人的消息发进主会话。详见 7.8。
- `MEMORY.md` 与 `SOUL.md` 照 Orca bot 的文件规矩。每天一次 Tidy-up：没有工具，模型只回 merge / retire / demote 操作，Gateway 校验后自动应用（主人的决定不能动、一次最多移走 1/4、被移走的进 archive）；不逐条问主人（主人 2026-12-05 定）。SOUL 只有主人要求才改，Tidy-up 不碰。详见 7.9。

### 6. 边界（借鉴 OpenAI《Securing persistent agents like OpenClaw at OpenAI》）

只拿确定性的硬边界；不跟模型自动审查、远程 harness、受管代理白名单。
- 每个 Agent 一个沙箱档位：`full` / `workspace-write` / `read-only`（2.3）。
- `komo agent pause <id>`：单独停一个 bot（2.3）。
- 凭证只在 Gateway 侧用：外部服务一律走 `tools.<服务>`，不给脚本里的 shell 注入令牌。现有 `base_environment()` 已是白名单环境，这里写成规则。

### 7. 命名（照 Orca 三件套）

- **item**：要做完的事（原 `komo goal`）。**worker**：派出去做事的会话。**automation**：什么时候自动醒来，合并原 `goal|area schedule/run` 与 `komo wake`，一次性（`--after|--at`）和重复（`--every|--cron`）同一个命令；主动看看、Tidy-up 也列在 `automation list` 里。
- area 并进 automation（重复执行，标准写进 prompt）。`monitor` 不动。代码标识（`Matter`、`matters`、`wake`）阶段 6 再统一。详见 2.2 约定。

---

## 0. 结论

1. **模型只看到一个工具 `codemode`，外加一段约 200 词的环境描述。** shell、文件、外部服务都在脚本里调用；komo 自己的状态和编排全部是 `komo <子命令>`，
   在脚本里用 `` $`komo …` `` 调用，由 Gateway 校验、落账、唤醒。规则不写进提示，写进命令的校验和报错（第 7 节 7.6）。
2. **"派出去、等事情发生再回来"不需要新机制，只缺一种唤醒。** worker 交回（`task.result`）、监听事件（`monitor.event`）、监听结束（`komo monitor start --on-exit`，见第二次修订）
   本来就会起新的一轮（`harness/orchestration/report.rs`）。新增的只有**一次性定时唤醒**（`komo automation create --after|--at`，与已有的重复定时合成一个命令），
   用 durable 现成的 `sleep_until`（`komo-runtime/src/durable/runtime.rs:125`）实现；再加一种**回答唤醒**（主人答复 needs-you 问题，第 7 节）。
3. **agent loop 不重写，按 Freehand 的单圈顺序重新排它的职责。** komo 的 checkpoint 状态机（`generation.rs` 1833 行）是多会话常驻服务的
   原子提交基础，保留；保留效果三明治和 probe；放弃 codemode 嵌套重放和 safe 重跑；出错修复统一成一条 `[komo]` 宿主附注。
4. **缓存纪律照搬 hermes：** 会话内系统提示字节不变，工具表不变；中途要给模型的东西（meter、修复附注、唤醒抬头、项目规范变更、目标块）
   只走 user 消息或 tool result；**只有压缩和模型自己的上下文编辑（4.7）可以破坏缓存**。**没有例外**：无人值守 Run 不再把 outward 工具提升进工具表，被点名的对外调用在无人值守时直接拒绝（D5，4.1）。
5. **记忆交给 Hindsight。** komo 里已有 Hindsight 适配器（`komo-gateway/src/hindsight.rs` 556 行），homelab 生产已是 `mode = "primary"`。
   本方案把它从"内置记忆的外部线索来源"变成"唯一记忆后端"：后台自动 retain（沿用现有的空闲窗口交付），模型用 `komo memory recall` 主动召回，
   不再每轮自动注入；komo-memory 的提取、整理、索引、确认整体下线（约 −13k 行），**目标（matters）先拆出来保留**并升级为 Orca 式 Item（第 7 节）。
6. **规模：** 删约 **−31k 行**、增约 **+9.7k～+12.6k 行**（都含测试和 UI），净 **−18.5k～−21.5k**。分 10 个阶段（0–8，另有 5c），每个阶段可以单独合并，UI 改动跟对应的后端阶段同一个 PR（第 9 节）。
   不做回退开关（主人 2026-12-05）：每个阶段直接替换旧实现，回退只靠 git revert。
7. **已定决策**（11.1）：改回 komo 命令行；home 主会话的脚本可以跑任意 shell 命令；放弃 codemode 嵌套重放，保留 probe；后台自动 retain，模型在脚本里用 `komo memory recall` 主动召回。不把工具临时加入工具表，被点名的对外调用在无人值守时直接拒绝、先 `komo item ask`（D5）。默认不审批，只对点名的工具审批（D6）。第二次修订再定 D7–D11（11.1）。
8. **借鉴 Orca bot 的工作模型**（第 7 节）：目标升级为 Item，加完成标准、评论日志、`item ask` 带选项提问、waiting 必须挂唤醒、worker 绑定一个 Item 并把交回结果写成 Item 评论。这些约束都做进命令校验，不写进提示。
9. **第二次修订加的能力**：模型自管上下文（4.7）、bot 之间交接（7.7）、主动看看（7.8）、`MEMORY.md` / `SOUL.md` 与每天的 Tidy-up（7.9）、沙箱档位与单停（2.3）。
10. **UI**（第 9 节）：只改后端逼出来的部分，净增约 +0.3k 行 TS。改动卡已经基于每轮 git 快照，脚本里用 shell 改文件仍能看到 diff，不用改；记忆页改成调 Hindsight 的薄页面；撤销默认不做。

---

## 1. 目标形态总览

```text
            ┌──────────────── 模型看到的 ────────────────┐
            │ system：~200 词环境描述 + 身份指令 + 项目规范  │  ← 会话内字节不变（头部切换/压缩时才换）
            │ tools ：codemode                             │  ← 会话内不变（无例外，D5）
            │ user  ：输入 / [唤醒 …] / [komo] 附注 / meter │  ← 所有中途注入都在这里
            │ tool  ：中段截断 + 完整输出的绝对路径          │
            └──────────────────────────────────────────────┘
                   │ 脚本里 $`komo worker|monitor|automation|item|memory|…` ▲ 新的一轮（唤醒）
                   ▼                                                    │
   ┌──────────────── komo 运行时（Gateway）────────────────────────────────────┐
   │ durable engine：checkpoint、效果三明治、probe、请求键去重                  │
   │ 编排：worker / monitor / automation / answer / bot 消息 → "登记 → 事件 → 唤醒"  │
   │ 上下文：投影/截断、模型自管、兜底压缩、meter、价格表、成本上限             │
   │ 记忆：空闲窗口 → Hindsight retain；recall 代理                             │
   │ 工作模型：Item（目标）状态、评论日志、问题/答复、waiting 必挂唤醒          │
   └────────────────────────────────────────────────────────────────────────────┘
                   ▲ 网页 / Telegram（备用）/ komo CLI（人）
   ┌──────────────── 人侧 ───────────────────────────────────────────────────┐
   │ needs-you 问题点选（含审批）· 建议列表（主动看看）· 介入清单（结果不明）  │
   │ 价格表与成本上限配置 · trace（durable entry + session export + run inspect） │
   │ Hindsight 服务运维 · 记忆页（只读看 Hindsight 条目）                       │
   └────────────────────────────────────────────────────────────────────────────┘
```

| 层 | 内容 | 现有代码 | 本方案 |
|---|---|---|---|
| 模型可见 | 系统提示 | `komo-agent/src/context/prompt.rs`（418）四段 `instructions/base/project/skills` | lean 下 `base` 换成 ~200 词描述，删 `skills` 段与按工具的规则；`project` 保留并钉住 |
| | 工具表 | `komo-gateway/src/service/mod.rs:372-416` 装配，`executor::definitions_for`（`komo-runtime/.../harness/hooks.rs:191`） | 只剩 `codemode` |
| | 每轮附注 | nudge（`generation.rs:336-349`）、`CONTINUE_PROMPT`（`:100`）、截断（`:90`） | 统一 `komo.note`：`[komo] …`，meter 也是它 |
| 运行时 | 编排 | `harness/orchestration/{mod,task,monitor,report}.rs`（602/650/645/526） | 入口从工具 `Cx` 改为 HTTP 处理函数里的一次 engine 提交；新增 `wake.rs` |
| | 恢复 | `harness/tool.rs`（1438）三明治 + probe；`nested.rs`（433）+ `harness/codemode.rs`（789）嵌套重放 | 保留三明治/probe，删嵌套重放；确认 phase lean 下不用 |
| | 上下文 | `komo-kernel/src/projection.rs`、`compaction/economics.rs`（728）、`harness/compaction/*` | 中段截断 + 绝对路径；经济账换阈值；衰减保留 |
| | 记忆 | `komo-memory`（12918）+ `hooks/recall.rs`（278）+ `hindsight.rs`（556） | 只留 Hindsight 适配 + retain 泵 + recall 代理 |
| 人侧 | 确认 | `docs/confirm.md`、`harness/confirm.rs` | 不再使用（被点名的工具无人值守时拒绝，走 `item ask`），阶段 6 删 |
| | 介入/问题 | `komo intervention`（`komo/src/main.rs:245`） | 并入"等你"清单，新增 Item 问题 |

---

## 2. 工具与命令

### 2.1 一个工具

**`codemode`**（`tools/codemode.rs` 225 + `codemode/` 2998）是模型唯一的工具，形态见第二次修订：
- 输入 `{description, code, timeout_s}`。`description` 必填，界面用它当步骤标题；`timeout_s` 默认 120，上限 home 会话 600、worker 会话 7200（`[execution] script_timeout_max_secs`，按会话类型），到点杀进程组并返回已有输出。
- **超过上限：到点停掉，不自动转后台或转 worker**（主人 2026-12-05 定）。先给进程组发 SIGTERM，5 秒后仍在就 SIGKILL；返回已有输出（按 4.4 截断）和下一步提示：
  `[killed after 600s] 这条命令超过 home 会话的上限。要跑完：komo monitor start --on-exit -- '<同一条命令>'，退出时会叫醒你；或交给 worker。`
  worker 超过 2 小时同样停掉，由 worker 拆小重跑或交回"受阻"。代价是前面跑的时间白费；常发生就调高上限，不做转后台。
- 脚本是短命的执行壳：不转后台、不挂起、不持久化。更久的事用 `komo monitor start --on-exit`、`komo worker`、`komo automation`。
- 脚本里可调：`` $`…` ``（即 `tools.bash`，含 `komo …`）、`read`（保留，看图通道，Q6）、`edit`（保留到阶段 6 看使用数据）、`tools.<mcp>.*`。
- `NOT_IN_SCRIPTS`（`codemode.rs:21`）只剩 `["codemode"]`。
- 子调用**不重放**：脚本被打断时记为已中断，附已完成子调用清单，有副作用的单独标出（3.3）。

**脚本里的 bash 调用**（`komo-tools/src/tools/bash.rs`，1114 行）：
- 参数 `command`、`timeout_secs`（脚本自定，上限 `call_timeout_secs`）。单条命令不转后台；超时由脚本的 `timeout_s` 统一管。
- 环境变量：现有 `KOMO_HOME`、`KOMO_SESSION`、`KOMO_RUN`（`bash.rs:531-540`）；**新增 `KOMO_CALL`**（这次子调用的 id）。CLI 用这三者向 Gateway 表明调用方。
- Linux 上 bwrap 只读挂载数据目录（`bash.rs:141-190`）；macOS 无写保护（Q10，接受）。
- 输出：完整写入 `tool-output/{conv}/{task}/{attempt}/`（`tool.rs:1385` `commit_output`），返回给脚本的正文按 4.4 中段截断并附**绝对路径**。

### 2.2 `komo` 子命令全表

约定：
- 命名照 Orca：bot 派出的后台会话叫 **worker**（命令 `komo worker …`）；要做完的事叫 **Item**（命令 `komo item …`，原 `komo goal`）；定时和到点唤醒合成 **automation**（命令 `komo automation …`，合并原 `goal|area schedule` 与 `komo wake`）。area（没有终点、要维持标准的职责）并进 automation：重复执行，标准写进 prompt；迁移时有定时的 area 转成 automation，没有的列给主人决定转 Item 还是丢弃。代码里的 `Matter` / `matters` / `wake` 标识先不改，阶段 6 统一。代码里现有的 task 标识（`task.result`、`orchestration/task.rs`、`komo.task` document、`/v1/tasks`）先不改名，阶段 6 删旧工具时再统一。
- 在脚本的 shell 调用里运行时，CLI 读 `KOMO_SESSION/KOMO_RUN/KOMO_CALL`，用 `connect`（不用 `connect_or_start`，`komo/src/connect.rs:50`）连本机 Gateway；不在 Run 里（终端）就是操作者身份。
- 长文本（prompt、评论）从 stdin 读；结构化参数读 JSON 文件。
- 输出两行：第一行人读回执，第二行 `handle=…` 机读。失败时退出码非 0，错误正文写明**为什么被拒和下一步怎么做**（7.6）。
- 写操作的幂等键 `cli:{run}:{sha256(规范化请求体)}`；`--again` 时把 `KOMO_CALL` 拼进键，强制新建。
- 新路由放 `komo-gateway/src/http/v2/`；业务函数与现有 HTTP 共用（提交 `a4b1981d` 已把 `komo` 工具与 HTTP 统一到 `service/{matters,memories,sessions}.rs`）。

| 子命令 | 参数 | 返回 | 落点 / 现有代码 | 状态 |
|---|---|---|---|---|
| `worker start` | `--title T [--item ID] [--model m] [--effort e] [--fork] [--worktree] [--contract f.json] [--again]` + stdin prompt；`--model`/`--effort` 不传就用这个 bot 自己的模型（主人 2026-12-06 定） | `已派出 #12「T」，做完会唤醒你，这一轮可以结束。` / `handle=12` | `POST /v1/tasks`；`orchestration/task.rs` `spawn`（`:142`）改签名为 `(tx, Caller, Request, Key)`；现工具 `tools/task.rs`（635） | 改 |
| `worker send <h>` | `[--contract f.json]` + stdin | `已追加给 #12` | `POST /v1/tasks/{h}/inputs`；`task.rs` `follow`（`:339`） | 改 |
| `worker status <h>` / `worker list [--all] [--item ID]` | | 状态行 | `GET /v1/tasks`（`http/v2/tasks.rs` 76，已有）；`task.rs` `status`（`:637`） | 已有路由，补 CLI |
| `worker stop <h>` | | | 已有（`komo/src/main.rs:204`） | 不变 |
| `monitor start` | `--title T [--timeout 30m] [--item ID] [--resume-after-restart] [--on-exit] -- '<script>'` | `已开始监听 #3f2a，每出一批 stdout 会唤醒你。`（`--on-exit`：`进程退出时唤醒你一次。`） | `POST /v1/monitors`；`orchestration/monitor.rs` `register_in_tx`（`:333`）；进程由 `background/monitor_runner.rs`（890）起；`--on-exit` 只发 `monitor.end`，正文带退出码和输出末尾 | 改 |
| `monitor stop/list` | | | 已有（`main.rs:189`；`http/v2/monitors.rs` 111） | 不变 |
| `automation create` | 一次：`--after 20m \| --at <RFC3339>`；重复：`--every 1h \| --cron "<表达式>"`；`[--item ID] [--title T]` + stdin prompt（一次性的可只写 `--note`） | `已登记 #a7（12-03 14:22）` | 一次性：新 `orchestration/wake.rs`（内部沿用 wake：`komo.wakes`、`wake.fire`）；重复：现有 Cron 调度器（原 `goal\|area schedule`） | 新（合并） |
| `automation list / show / remove / run / runs` | | 一次性与重复的一起列，主动看看、Tidy-up 这类内置的也在里面 | `GET/DELETE /v1/automations`；`run` 立即跑一次（原 `goal run`），`runs` 看历史 | 新（合并） |
| `context show` / `context drop <范围>` / `context replace <范围>` | replace 从 stdin 读摘要 | 条目清单 / `已登记，下一轮生效，约省 N token` | 会话级 document `komo.context_edits`；`prepare` 转 `edits` + `head`（4.7） | 新 |
| `item add` | `--title T --done-means "…" [--due D] [--next N]` | `id@rev` | `service/matters.rs`（393）；`MatterAddRequest` 加 `done_means` | 改（原 `goal add`，加字段） |
| `item next/resume/done/drop/park/reopen/edit/list/show` | 同现有 | | `komo/src/matters.rs`（623）、`komo-memory/src/matter.rs`（850，迁出） | 改名 |
| `item wait <id>` | `--for "等谁等什么" --wake <a#\|monitor#\|worker#>` | | `MatterVerb::Wait`；**新校验：必须挂唤醒** | 改 |
| `item note <id>` | stdin | `已记 #n3` | 新表 `matter_notes` | 新 |
| `item ask <id>` | `--question "一行" --option A --option B … [--recommend A]` | `已问主人 #q2，答复会唤醒你。` | `matter_notes` kind=question；进"等你"清单 | 新 |
| `item answer <id> <q#> <选项或文字>` | （人侧；Run 里调用被拒） | | 写 answer 评论 + 唤醒提问会话 | 新 |
| `item attach/detach <id>` | | | 已有（`docs/goals.md` §10） | 改名 |
| ~~`goal\|area schedule/unschedule/run`、`area …`~~ | | | 并进 `automation`；area 不再单独存在（见本节约定） | 删 |
| `memory recall <query>` | `[--limit 8] [--scope …]` | 每行 `hindsight:<id> 分数 正文` | `POST /v1/memory/recall` → `Hindsight::recall`（`hindsight.rs`） | 新 |
| `memory retain` | stdin（一句话或一段） | `已交给 Hindsight` | `Hindsight::ingest`，`document_id = manual:{run}:{hash}` | 新（取代 `memory add`） |
| `memory list` | `[--query q] [--limit]` | | 现 `GET /v1/memory-provider`（`http/memories.rs`） | 改为只读 Hindsight |
| `memory forget` | `--fact "<原文>"` | `已移到 memory/archive.md` | `{bot_dir}/MEMORY.md`（7.9） | 新 |
| `bot list` / `bot send <agent>` / `bot reply <m#>` | 见 7.7 | | 新表 `bot_messages`；`POST /v1/bot-messages` | 新 |
| `agent pause/resume <id>` | | `已暂停 research` | Agent 运行态；调度器与唤醒投递检查（2.3） | 新 |
| `look-around set` | 见 7.8 | | `AgentProfile.look_around` | 新 |
| `tidy-up set` | `--on\|--off`（默认开） | | `AgentProfile.tidy_up` | 新 |
| `suggest add` | `--title --why --ask [--link] [--item]`；只在主动看看的 Run 里可用 | `已提建议 #s4` | 新表 `suggestions` | 新 |
| `suggest add` / `suggest list` | `--item ID --text "…"` | `已提建议 #s4` | 新表 `suggestions`（7.8） | 新 |
| `session search/list/export/delete/purge` | 同现有 | | `main.rs:144` | 不变 |
| `intervention list/show/answer` | 同现有 | | `main.rs:245` | 不变（并入"等你"展示） |
| `attach <path>` | | `已附上图片 x.png` | 写 `KOMO_ATTACH_DIR`，bash 收成 `ToolOutput.images` | **不做**（Q6 默认保留 `tools.read`） |
| `doc <topic>` | `codemode` 等 | 文本 | 取代 `tool://codemode/doc`（`resources.rs`） | 新（小） |
| `run inspect/cancel`、`gateway …`、`config …`、`mcp …`、`skills …` | | | 已有 | 不变 |

被取代的模型侧入口：`task`、`monitor`、`monitor_stop`、`komo`（`tools/komo.rs` 1459）四个工具；`memory add/search/forget/confirm/classify/restore/sweep/consolidate/index` 这批内置记忆管理命令随 komo-memory 下线。


### 2.3 沙箱档位与单停

`[agents.<id>] sandbox = "full" | "workspace-write" | "read-only"`（默认 `full`）。只在 Linux（NAS）上用 bwrap 实现；macOS 无写保护（Q10，接受）。

| 档位 | 文件系统 | 给谁 |
|---|---|---|
| `full` | 现状：整棵树可写，数据目录只读挂载（`bash.rs:141-190`） | 主 bot（要 ssh 管 homelab、OpenWrt） |
| `workspace-write` | 根目录 `--ro-bind`；工作目录和 `/tmp` 可写；`~/.ssh` 挂空目录 | 调研、写代码这类 bot |
| `read-only` | 根目录 `--ro-bind`；只有 `/tmp` 可写；命令和应用另有名单，不靠 bwrap（`docs/confirm.md` §1.1） | Bot 设置里的「只读」、主动看看（7.8）。Tidy-up 不用沙箱：那个 Run 没有工具（7.9） |

- 写代码的 worker（`--cwd`）不看这个档位，另有每个任务一份的沙箱：`docs/sandbox.md`。
- 档位跟着 Agent 走：交接给别的 bot 的活，按接手那个 bot 的档位跑。
- 网络不分档：NAS 出网已经过 OpenWrt 的 mihomo，按 bot 做域名白名单成本大，不做。
- 凭证只在 Gateway 侧用：外部服务走 `tools.<服务>`；`base_environment()` 维持白名单环境，不往 shell 里注入令牌。
- `komo agent pause <id>` / `resume <id>`：暂停后这个 Agent 的唤醒、Cron、主动看看、bot 消息都只入账不起 Run，恢复时按顺序补；正在跑的 Run 取消。成本上限（`daily_cost_usd`）按 Agent 计。

---

## 3. Agent loop

### 3.1 单圈顺序（按 Freehand `run_turn` 的顺序重排，映射到 komo 的 checkpoint 阶段）

| # | Freehand | komo lean 对应 | 所在阶段 / 代码 | 变化 |
|---|---|---|---|---|
| 1 | 停止条件 | 轮数、token、**成本**上限；`max_cost_usd` 调模型前后各查一次 | `generation.rs` 预算检查现有 4 处（`:423-456`、`:792-808`、`:876-903`、`:1151-1188`）合并成 `fn over_budget` | 合并 + 加成本 |
| 2 | 采用模型对 transcript 的编辑 | 采用 `komo context drop/replace` 登记的编辑，转成 `edits` + `head`（4.7） | `prepare` | 新 |
| 3 | 合并积压的 harness notes | 本轮所有 `[komo]` 附注合并成**一条** user 消息 | `prepare`，现 nudge 追加点 `:336-349` | 统一 |
| 4 | 投递插话 | 现有 `submit_interjecting` / inbox：下一个工具边界并入 | `inbox.rs`（1036） | 不变 |
| 5 | 压缩 | 贴窗口或超长才压（4.6，兜底） | `prepare` 里 `compaction::plan` | 简化 |
| 6 | 调模型 | `request` 阶段（重启回到这里，部分回复转 `aborted`） | `:1647` `RequestCheckpoint` | 不变 |
| 7 | 出错修复阶梯 | 见 3.3 | `request` / `retry` | 统一附注 |
| 8 | 执行 tool calls | `tools` 阶段：跑脚本直到返回或超时；子调用各自三明治 | `tool.rs`、`harness/codemode.rs` | 改（第二次修订） |
| 9 | 再查上下文编辑 | 并入第 2 步（本圈脚本里登记的编辑，下一圈 `prepare` 统一采用） | — | — |
| 10 | 计量 | `komo.meter` 附注，作为下一圈第 3 步的一部分 | 新 | 新 |
| 11 | 落盘 | 每阶段 checkpoint + entry 原子提交 | durable | 不变 |
| 12 | 没有 tool call 就结束 | final boundary 收尾；截断（`length`）不算结束（现 `MAX_TRUNCATIONS = 2`，`:87`） | | 不变 |

**保留的 durable 部分（不能用 Freehand 的"每轮重写 + 补错误结果"替换）：**
- **checkpoint 推进**：多会话常驻、跨 conversation 原子提交（worker 交回、插话、监听、唤醒、Cron、确认都依赖它）。
- **效果三明治**（先提交意图 → 执行 → 提交结果）：意图前崩溃 = 一定没执行；之后崩溃 = `uncertain`，附 `.partial` 末尾各 2 KiB（`tool.rs:27-31`）。这就是 Freehand 的 `repair_tool_pairs` 在 durable 里的形状。
- **确认**（`tool.rs:624` confirm phase）：不再使用（被点名的工具无人值守时直接拒绝，见第二次修订），阶段 6 删。
- **probe**（`tool.rs:1033-1100`）：脚本里的长命令子进程活过 Gateway 重启时继续等它，避免重复部署（worker 里命令最长 2 小时，重启概率不小）。

**放弃的（D3，已定）：**
- codemode 嵌套重放（`nested.rs` 433、`harness/codemode.rs` 中重放部分、`komo.nested` document、`tests/codemode.rs` 重放用例）；
- safe 工具中断后自动重跑（read/rg 已不在顶层）。

### 3.2 停止条件

| 条件 | 结局 | 现状 |
|---|---|---|
| 回复不含 tool call | 正常收尾（final boundary） | 有 |
| `max_rounds` / `max_tokens` | `budget` | 有（`RunBudget`，`hooks.rs:101`） |
| ~~`max_cost_usd` / `daily_cost_usd`~~ | 不做（主人 2026-12-06） | 删 |
| 连续 3 次空回复超时 | `model_error`（`generation.rs:945`） | 有 |
| 超长且已压过一次 | `model_error`（不无限循环） | 有 |
| 取消 | `aborted` | 有 |

成本只按已提交 entry 里的 usage 算，重放确定。价格未配置的模型不显示成本、不做成本上限（不显示错的数）。

### 3.3 出错修复：统一一条宿主附注

entry kind `komo.note`，`Message::user`，带 `komoOrigin = host`，正文以 `[komo]` 开头。同一圈的多条合并为一条（Freehand `flush_notes`），避免多出 user 消息。

| 情况 | 宿主动作（只修协议） | 附注正文 |
|---|---|---|
| 同一调用连续 6 次（`NUDGE_AFTER_IDENTICAL_CALLS`，`:105`） | 无 | `[komo] 你已连续 6 次提交同一段脚本，结果没变。` |
| 回复超出输出上限 | 带调用的：每个调用补错误结果；不带的：续写 | 现 `TRUNCATED_CALL`（`:90`）/`CONTINUE_PROMPT`（`:100`）改写成附注 |
| 上下文超长 | 阻塞压缩 | `[komo] 上下文超出窗口，已压缩到 X token。` |
| **图片被拒**（新） | 剥掉上下文里的图片块（`edits` Replace） | `[komo] 模型拒收图片，已从上下文去掉 N 张。` |
| **reasoning 签名失效**（新，换模型时） | 剥 reasoning 块 | `[komo] 换了模型，已去掉旧的推理块。` |
| 工具结果不明（崩溃/重启） | 三明治记 `uncertain` | 结果正文（不变） |
| 脚本被打断 | 整段 `uncertain` | `[komo] 脚本在第 3 个调用后中断；已执行：devops.issue_transit(#123→done) ← 对外；未执行：…` |
| 成本接近上限（80%） | 无 | 并入 meter 行：`… $4.10 / $5.00` |

网络与限流重试沿用 `RetryPolicy`（2 s 起、封顶 60 s、10 次，`generation.rs` 文件头），不进附注。

### 3.4 卡死保护

不新增看门狗。现有四层已覆盖 hermes `turn_liveness` 的场景：
- 模型流：`komo-llm/src/transport.rs` 的流空闲超时；
- 工具：`call_timeout_secs`，脚本的 `timeout_s` 到点杀进程组，上限 home 10 分钟、worker 2 小时；
- 空回复：3 次后失败；
- 循环：identical-call 附注 + 轮数/成本上限。

新增的只针对唤醒自激（6.4 的限额）。阶段 7 若 meter 数据显示有"Run 跑很久但不推进"的情况，再加 Run 墙钟上限（`max_wall_mins`，+40 行）。

---

## 4. 上下文管理

### 4.1 缓存纪律（hermes 原则的 komo 版）

1. **系统提示在一个 head 内字节不变。** 现有机制已经做到大半：`komo.system` 是补丁，文字不变不写（`harness/system.rs` 文件头）；`project` 与 `skills` 钉住（`hooks/sections.rs` 文件头）。
   lean 下要补的：`base` 现在每次按当前事实重渲（含 MCP 服务器段 `prompt.rs:156`），MCP 重连会改它。lean 的环境描述**不含任何会变的事实**（不列 MCP 服务器、不列 skills），所以天然不变；`{cwd}` `{bot_dir}` 在 head 时定。
2. **工具表在一个 head 内不变。** 只有 `codemode` 一项，schema 固定。
   **不留例外（D5）**：现在无人值守 Run 会把 outward MCP 工具提升进工具表（`hooks.rs:191-210` `definitions_for(attended=false)`），home 会话里唤醒 Run 与人发起的 Run 交替时会改工具表、反复写缓存。lean 下取消这个提升：工具表始终是 {codemode}；被点名的 outward 调用在无人值守时直接拒绝，报错写"先 `komo item ask` 问主人，答复唤醒的那一轮可以直接调用"。**默认不审批（D6）**：outward 清单默认为空，日常不会遇到；只有主人在配置里点名的工具才走这条。
3. **中途注入只走 user 消息或 tool result**：meter、`[komo]` 附注、`[唤醒 …]` 抬头、项目规范变更（现 `project_update_block`，`submit.rs` 补进下一条输入，已是这种做法）、目标块（5.5）。
4. **压缩和模型自己的上下文编辑（4.7）是仅有的两种改前缀的操作。** 衰减（`komo.decay`，改的是旧 tool result 的视图）也会改前缀，归为"压缩的一种轻量形态"，只在压缩条件满足时与压缩一起考虑（4.6）。现有的 `komo.memory.revoke` 改写（召回失效时改旧块）随每轮召回一起删除，前缀不再因记忆失效被改。
5. **cache breakpoint 发送时打，不存。** 现状如此（`komo-llm`），不变。TTL 按 `[compaction] cache_ttl_secs = 3600`（magpie 强制 1h 写，见运维记录）。

### 4.2 系统提示（lean）

```text
你是 {bot 名}，常驻在 Komo 里的助手，跑在用户自己的机器上。工作目录 {cwd}。
工具只有一个：codemode，写 TS 脚本，description 用一句人话说明要做什么。$`命令` 跑 shell，read/edit 读写文件（read 能看图），tools.* 调已接入的外部服务（用 searchTools 找）。
脚本默认 120 秒超时（timeout_s 可调，有上限）；要跑更久的命令用 komo monitor start --on-exit，跑完会叫醒你，这一轮就可以结束。
komo 自己的状态和能力都是命令，`komo --help` 列出全部。常用：
  komo item …      你答应要做的事：状态、完成标准、评论、向主人提问
  komo worker start  派一个看不到这段对话的后台 worker；派完这一轮就可以结束
  komo automation create   到点或定时叫醒你（--after|--at 一次，--every|--cron 重复）
  komo monitor start       盯一个命令的输出，有输出或退出时叫醒你
  komo memory recall / retain   长期记忆（觉得以前聊过、或用户提到过往时先查）
  komo context show / drop / replace   看和精简你自己的上下文（meter 显示占用）
  komo bot list / send   别的 bot 和它们管什么；问它们，或把事交给它们
被叫醒时，开头会写明为什么叫你。不值得转告的唤醒只回 NO_REPLY。
命令被拒时，报错会告诉你下一步怎么做。
工具输出太长时中间会被截掉，完整内容在给出的路径里，需要就用 sed/rg 去读。
每轮之后 komo 追加一行用量：轮次、上下文、token、成本、耗时。
你的身份在 {bot_dir}/SOUL.md；主人的长期规则在下面的 MEMORY 段，新增直接写 {bot_dir}/MEMORY.md，删改用 komo memory forget；skills 在 {skills_dir}，需要时自己 ls、cat。
做完了就直接回复，不再调工具。
```

worker 会话额外一句（压缩自 `TASK_MODE_BLOCK`，`prompt.rs:257`；`report.rs` 按状态行决定交回标题和是否续跑，必须保留）：
`你是后台 worker，没人能回答你；需要主人决定的事用 komo item ask；最后一行写 状态：完成 / 受阻：原因。`

段的去留：新增 `memory_file` 段（`{bot_dir}/MEMORY.md`，7.9），与 `project` 一样钉住；`instructions`（Profile 身份指令）保留；`base` 换成上文；`project`（AGENTS.md 等）保留并钉住（Q4）；`skills` 段删除；`SELF_BLOCK`（`:301`）、`RESTART_NOTE`（`:325`）、`rules()`（`:24`）、`servers_block`（`:161`）lean 下不出。
验收：系统提示 < 400 token（中文按字符估）。

### 4.3 meter

```text
[komo] turn 7 | context 48,210 / 200,000 | in 312,400 (cached 280,100, written 21,300) out 9,820 | $0.41 / $5.00 | 6.2 min
```

- 时机：每轮模型回复之后，下一轮 `prepare` 时作为本圈附注的第一行（与 3.3 的修复附注合并成一条 user 消息）；最终回复后不追加。
- 数据：`TokenUsage`（`komo-kernel/src/types/model.rs:356`）累计值放进 `komo.live.run` 的 `RunControl`（`live.rs:58-70`，与 `rounds`/`tokens` 同处，重启不重置）；context 取 `compaction/state.rs` 的 `last_context_tokens`。
- 价格表：`[models.<alias>] price = { input, cached_input, cache_write, output }`（USD/百万 token）。走 magpie 时 cache_write 按 1h 写入价配。未配价格不显示 `$`。
- ~~成本上限~~：不做（主人 2026-12-06），`[execution] max_cost_usd`、`daily_cost_usd` 删除。

### 4.4 tool 输出：落文件 + 中段截断 + 绝对路径

现状（`komo-kernel/src/projection.rs`）：放得下（30 KiB / 2000 行，`:82-84`）给全文；放不下只给**开头** 2 KiB 预览（`PREVIEW_BYTES`，`:86`），附 `tool-output://` 资源入口（`output_uri`，`:262`），模型要用 `read` 才能读回。

改为：
- full 视图放不下时给**头 12 KiB + 尾 12 KiB**（`excerpt(text, head, tail)` 已有，`:331`），中间一行 `… 省略 N 行 / X KiB …`；
- 引用改为**绝对路径**（`{data_dir}/sessions/…/tool-output/…/stdout`），脚本里的 shell 可直接 `sed -n`/`rg`（bwrap 下数据目录只读挂载可读）；`artifact://` 同样换成绝对路径；
- 只对新 entry 生效：投影在收尾时算一次存进 entry，老 entry 重放不变。
- 30 KiB 上限保留（`DEFAULT_MODEL_RESULT_BYTES` 的注释：magpie 把工具结果当 MCP 结果交给 Claude Code，超 25k token 会整条替换）。

### 4.5 衰减保留

`komo.decay`（`generation.rs:383-399`、`DecayPolicy` `projection.rs:62`）保留：等价于 hermes 压缩第 ① 阶段"旧 tool 输出换占位"，不调 LLM。
lean 下的触发改为**只在压缩条件成立时**（4.6）一起判断，不再按缓存账单独触发——衰减改前缀，归入"唯一允许破坏缓存的操作"。

### 4.6 高阈值兜底压缩（简化版 hermes 四阶段）

现状：`compaction/economics.rs`（728）按缓存账决定；文件头写明 2026-10-16 起 `horizon` 恒为 `None`，按账压的路径是死代码，实际只剩"缓存已冷"和"窗口保护"两条。

lean 规则（约 80 行，取代 economics；平时由模型自己管上下文，4.7，这里只兜底）：

| 触发 | 条件 | 动作 |
|---|---|---|
| 窗口保护 | context > 85% 窗口（hermes 卫生线） | 先衰减；不够则阻塞压缩 |
| 超长 | provider 报超长 | 阻塞压缩一次（现有 `start_overflow_compaction`，`:526`） |

压缩步骤（沿用现有 `harness/compaction/task.rs` 662 + `plan.rs` 587 的实现，只换触发）：
① 衰减（旧 tool 输出换短视图）→ ② 定边界：保护首条输入与最近 20% 窗口，不拆 tool 组 → ③ 摘要（在上次摘要上更新；不确定处标 `UNVERIFIED:`）→ ④ 写 `head` + 摘要 entry，清孤立 tool 配对。
后台预备摘要（hermes 可选项）不做。

### 4.7 模型自管上下文（借鉴 FreeHand，2026-12-05 加回）

FreeHand 每轮把发给 API 的 transcript 原样写成文件，模型用 bash 改，下一轮按哈希发现并采用，API 拒收就退回 `last_good`。
komo 的 entry 不可变、durable 是唯一权威，照抄要做上下文与文件的双向映射（含图片、tool 调用 id），所以改成命令：

```text
komo context show [--from N]        每行：#编号 类型 token 数 一行摘要（tool 结果写工具名和 description）
komo context drop 12-30             删掉 #12 到 #30
komo context replace 12-30 < 摘要   用一段摘要替换 #12 到 #30
```

- 落点：命令只登记编辑（会话级 document `komo.context_edits`），下一圈 `prepare` 里转成一条 write entry：`head` 指到新起点 + `Omit` / `Replace` edits，与 checkpoint 同一次提交。重启后不会重复采用，也不会丢。
- 校验，不合法就不采用并用附注说明原因：tool 调用和结果必须一起删；不能动系统提示、首条输入和最近 2 轮；范围必须存在。
- 模型 API 拒收编辑后的请求：退回上一个被接受的 head（对应 FreeHand 的 `last_good`），附注 `[komo] 上下文编辑被模型 API 拒绝，已退回：<错误>`。
- 改前缀会重写缓存：meter 行显示 `written`，让模型自己权衡；每次编辑记一条 `[komo]` 附注，写明省了多少 token。
- 与自动机制的关系：平时由模型自己管；衰减和阈值压缩退为兜底（4.6 只留窗口保护和超长两条）。
- 审计：被删的 entry 不物理删除，trace 里照常可见；模型自己看不回来（同 FreeHand 的 calltrace）。
- 规模 500–800 行（含测试），放阶段 2。

---

## 5. 记忆：Hindsight 接入

### 5.1 现状（实测）

- 适配器 `komo-gateway/src/hindsight.rs`（556）：召回 `POST …/memories/recall`、现状 `GET …/memories/{id}`、清单 `GET …/memories/list`、写入 `POST …/memories`（`document_id` 幂等，`async = true`）；作用域打标签 `scope:<作用域>`；重排下限 `KOMO_HINDSIGHT_MIN_RERANKER`（默认 0.3，`docs/memory.md` G.7）。
- 接缝 `komo-memory/src/provider.rs`（193）`MemoryProvider { name, recall, current, ingest, list }`。
- 生产（homelab）：`[memory.hindsight] url = "http://192.168.50.3:8888"`、`mode = "primary"`；Hindsight 跑在 homelab 主机 docker（`ghcr.io/vectorize-io/hindsight:latest` + `timescale/timescaledb-ha:pg18`，**不是内置 pg0**），LLM 走 magpie `claude/claude-sonnet-5-5`，embedding（Qwen3-Embedding-4B）和 reranker（qwen3-reranker-0.6b）都是本机 llama 服务。
- 内置记忆库：127 条（生效 107，其中 reference 84、未分类 23；**convention 0 条**）。目标：2 条，都是 parked。

### 5.2 部署

不变：继续用 homelab 主机上的 docker 部署（外部 Postgres）。komo 只认 `[memory.hindsight] url/bank`。
`mode` 字段删除（不再有 shadow/primary 之分，只有 Hindsight）；没配 `[memory.hindsight]` 时记忆功能关闭，`komo memory *` 返回"没配记忆服务"。
开发机（Mac）可选本地嵌入式部署（`uvx hindsight` + pg0），不进 komo 代码。

### 5.3 bank 划分

一个 bank `komo`，作用域用标签（沿用现状，不拆 bank）：

| 标签 | 来源 | 谁能召回 |
|---|---|---|
| `scope:personal` | `memory = shared` 的 Agent 的会话 | 所有 shared Agent |
| `scope:agent:<id>` | `memory = private` 的 Agent | 只有它自己 |
| `scope:project:<id>` | Profile `memory_scope = project:<id>` | 该 Profile + personal |

规则同 `hooks/sections.rs` `scopes_for`（迁到 gateway 的 memory 模块）。拆 bank 的唯一理由是不同 bank 不同 mission/提取配置；目前没有，不拆。

### 5.4 retain：时机与内容

**时机**：沿用现有"会话空闲 → 按游标取提取窗口 → 交给提供方"的路径（`runtime/durable/memory.rs` 的 `DurableMemoryWork` + `komo.memory_cursor` document；`background/memory.rs` 每 30 s 一拍）。去掉其后的内置提取。

**内容**：同一份窗口正文（`Transcript.rendered`），已排除 cron 会话、worker 会话、`memory = off` 的 Run、宿主注入（召回块、附注、meter、唤醒抬头）。
`document_id = <会话>:<窗口最后一个 Run>`（不变），`context`（Hindsight 字段）写会话标题与 Agent。
**新增排除**：`komo.note`、`komo.meter`、`[唤醒 …]` 抬头（kind 不同，按 kind 过滤即可）。
**已知差异**：窗口里有助手的话，Hindsight 会从中提取（G.6 已记录）。接受。

**手动**：`komo memory retain`（stdin），`document_id = manual:{run}:{sha256}`，标签同会话作用域。Run 里调用时 Gateway 在 `context` 里写"由 Agent 在 Run X 主动记下"。不做确认流程（内置的 candidate/confirm 下线）。

**不做**：hermes 的 `sync_turn` 每轮写入、`on_pre_compress`、`on_session_end`——空闲窗口已覆盖。

### 5.5 recall：入口

**已定（D4）**：模型在脚本里用命令主动召回。
- `komo memory recall "<query>" [--limit 8]` → `POST /v1/memory/recall` → `Hindsight::recall(text, scopes, limit)`，作用域由调用方会话的 Profile 决定（CLI 不能自选 scope，防越权）。
- 输出带 `hindsight:<id>`、重排分数、正文、事实日期；正文作为 tool result 进上下文，**带宿主标记**（现 `komo` 工具的 `memory.search` 已有此约束：`tools/komo.rs` 测试 `a_memory_search_result_carries_the_host_marker_so_it_is_not_new_evidence`），retain 窗口不把它当新证据。
- 为什么经 komo 代理而不是让脚本里的 shell 直接 `curl`/`hindsight` CLI：shell 跑在 incus 容器 `dev` 里，那里没有 hindsight CLI；代理同时管住作用域标签、重排下限和 URL 配置，只有一处。
- 提示里只有一句"觉得以前聊过、或用户提到过往时先查"。

**目标块（不是记忆，保留自动注入）**：现有召回块最前面的事项组（`komo-agent/src/context/memory.rs` `render_block`/`fit_matters`/`matter_line`，`:95-263`；`docs/goals.md` §5）**保留**，每个 Run 首条输入后追加一条 user 消息，只列进行中/等待/等你的 Item（标题 · 状态 · 下一步）。核对改写（`komo.memory.revoke`）一并删掉：Item 变了不改旧块，下一个 Run 的块自然是新的。

**备选（存档，hermes 式预取）**：每个 Run 首条输入到达时后台 `recall(输入文本)`，限时 2 s，结果作为 `komo.memory.recall` user 消息追加在输入之后；超时就不注入。
换这个选项时：保留 `hooks/recall.rs` 的"每 Run 召回一次"骨架（约 150 行）、删掉 revoke 部分；提示里那句召回说明删掉；5.6 的隐私面不变。代价是每个 Run 多 1–2 s 首字延迟和噪声注入（G.7 实测无关查询需重排下限才压得住）。

### 5.6 隐私：哪些数据出本机

| 数据 | 去向 | 是否出 homelab |
|---|---|---|
| retain 窗口正文（用户话、工具结果、助手话） | Hindsight 服务（homelab docker）→ 提取 LLM 经 magpie → Anthropic | **出**：与 komo 对话本身走同一个 LLM 提供方，不新增第三方 |
| embedding、rerank | homelab 本机 llama 服务 | 不出 |
| recall 查询文本 | Hindsight（本机）；recall 默认不调 LLM | 不出 |
| `reflect`（Hindsight 的 LLM 推理接口） | 不使用 | — |

约束：不配云端 Hindsight（vectorize 托管）；`looks_like_secret`（`komo-memory/src/lib.rs`）的凭证过滤迁到 retain 泵，窗口里疑似密钥的行在交出前遮掉。

### 5.7 komo-memory 下线与 matters 拆分

**拆出（保留）→ 新 crate `komo-matters`**（依赖 kernel，被 gateway 用）：
- `komo-memory/src/matter.rs`（850）整文件；
- 它依赖的 `MAX_CONTENT_CHARS`、`MemoryError` 中事项相关的变体、`SessionEvents`、`looks_like_secret`、`run_user_evidence`（从 `lib.rs` 搬出，约 150 行）；
- kernel `types/matter.rs`（1232）、store `repos/matter.rs`（464）、gateway `service/matters.rs`（393）、`http/matters.rs`（293）、CLI `komo/src/matters.rs`（623）原地不动。
- `belongs.rs`（74，事项结案归档记忆）删除：没有内置记忆可归档。

**下线**：`komo-memory` 其余全部（add/consolidate/extract/index/offline/rerank/stale/sweep/work/lib 与测试）；store `repos/memory/`（3717）；kernel `types/memory.rs`（816）中内置专用的类型；gateway `service/memories.rs`、`http/memories.rs` 的管理路由（只留 provider list + recall + retain）；`tests/memory/` 中除 `matters.rs`、`session_search.rs`、`startup.rs` 外的用例；`hooks/recall.rs` 的记忆部分；`komo-agent/src/context/memory.rs` 的记忆渲染（保留事项组）；CLI 的内置记忆子命令；网页记忆页内置分组（`apps/client/src/features/memory`，1201 行 TS，留 Hindsight 只读那组）。

**迁移已有记忆**（一次性，阶段 5 内）：
1. `komo memory export --state active,candidate --format jsonl`（下线前最后一版加的只读命令，或直接读 `aux.db`）；
2. 每条按 `{正文, 作用域, 种类, 来源, 创建时间}` 调 Hindsight `POST …/memories`，`document_id = builtin:<id>@<rev>`，标签 `scope:<作用域>`、`origin:builtin`，`timestamp` 用创建时间；
3. 抽查 10 条 recall 能召回；
4. `aux.db` 的记忆表不删，下线后保留 30 天再由 `komo doctor` 提示清理。

---

## 6. 唤醒机制（durable 层）

### 6.1 统一模型

一切"之后再回来"都是：**登记（一次 engine 提交）→ 事件发生 → 以内部输入 entry 提交到会话 → 起新一轮（忙时插话）**。

| 唤醒源 | 输入 entry kind | 登记 | 触发 | 现状 |
|---|---|---|---|---|
| worker 交回 | `task.result` | `komo worker start` | 子 Run 收尾，`report.rs` 原子交回 | 有 |
| 监听事件 / 结束 | `monitor.event` / `monitor.end` | `komo monitor start` | `GatewayMonitorRunner` 每批 stdout | 有 |
| 监听结束（`--on-exit`） | `monitor.end` | `komo monitor start --on-exit` | 进程退出；正文带退出码和输出末尾 | 有（`monitor.end`）；`--on-exit` 只发这一条 |
| **一次性定时** | `wake.fire` | `komo automation create --after\|--at` | `komo.wake` durable 任务 `sleep_until` 到点 | 新 |
| **主人答复** | `item.answer` | `komo item ask` | 人侧 `komo item answer` / 网页点选 | 新 |
| 重复定时（原 Cron） | `cron.input` | `komo automation create --every\|--cron` | 调度器 | 有（入口改名） |
| **bot 消息** | `bot.message` | 别的 bot `komo bot send` / `komo bot reply` | 投递提交 | 新（7.7） |
| 主动看看 / Tidy-up | `cron.input`（新会话；主动看看只读档 + 白名单，Tidy-up 没有工具） | `komo look-around set`、`komo tidy-up set` | 调度器 | 复用 Cron（7.8、7.9） |

**状态变化不唤醒**（Orca 原则 5）：Item 状态改、评论、worker 状态变化都不起 Run；只有上表的事件起 Run。

### 6.2 定时唤醒

- conversation 级 document `komo.wakes`：`{id, due_ms, note, item?, created: {run, call, at, command}, state: pending|fired|cancelled}`。
- 登记提交里同时建一个 background 所有权的 durable 任务 `komo.wake`（同锚任务一类，不挡 idle），只做 `rt.sleep_until(due_ms)`，然后一次提交：核对 state 仍是 pending → 标 `fired` → submit `wake.fire`（请求键 `wake:{id}`）。
- `automation remove`（一次性的）：同一次提交写 `cancelled` 并 abort 任务。
- 重启：durable 任务从 checkpoint 恢复，重新 `sleep_until`；已过期立即触发；请求键保证只交回一次。无需对账代码。
- 删会话：同一次提交把 pending 全标 `cancelled` 并 abort（与监听删除规则一致）。

### 6.3 唤醒 entry 的正文

```text
[唤醒 · automation #a7 到点] 登记于 12-03 14:02（Run 88：komo automation create --after 20m --item i-3）
备注：看发布是否完成
Item i-3「owl 发布观察」· waiting · 等：CI 跑完 · 完成标准：线上 5xx < 0.1% 持续 1h
（不值得转告就整段只回 NO_REPLY）

[唤醒 · worker #12「排查 X」已完成 · 6 轮 · 4m12s · $0.83]
<worker 最后的回复>

[唤醒 · 主人答复 i-3 #q2] 问：要不要现在回滚？ 答：B. 先观察 30 分钟（推荐项）

[唤醒 · 监听 #3f2a「CI」 · 3 行]
<行…>
```

抬头写明"登记于哪个 Run、哪条命令"，挂了 `--item` 的附上 Item 摘要（标题、状态、等什么、完成标准、最近 1 条评论）——被唤醒时可能已隔多轮甚至压缩过，模型需要知道当初为什么登记。

### 6.4 无人值守与防自激

- `wake.fire`、`bot.message` 加进 `confirm.rs:22` 的 `UNATTENDED_INPUTS`；`item.answer` **不加**（是人的答复，按有人值守处理：被点名的工具在这一轮可以直接调用）。
- bot 之间：同一条消息链往返 ≤ 6 次，每对 bot 每天 ≤ 50 条；超限不唤醒，消息照存，`komo bot send` 报错写明。Agent 暂停时只入账不起 Run（2.3）。
- 限额（Q5 默认）：每会话 pending ≤ 20；最短延迟 60 s；`--at` 最远 30 天；由 `wake.fire` 起的 Run 里再登记唤醒，每会话每天 ≤ 48 次。超限拒绝，报错写明当前数量和最早一个 pending 的 id（"先 `komo automation remove a3` 或等它触发"）。
- worker 会话、Cron 会话里登记的唤醒，被唤醒那一轮的回复按现规则交回（NO_REPLY 不交回）。

### 6.5 与 checkpoint 的配合

| 窗口 | 新形态 |
|---|---|
| 派发/登记提交前崩溃 | 那次 shell 子调用记 uncertain，脚本记已中断；模型重跑命令，请求键去重 |
| 提交后、命令返回前崩溃 | 重跑命中同键，返回同一句柄 |
| worker 收尾和交回 | `report.rs` 不变 |
| worker 里长命令运行中 Gateway 重启 | 子进程还活着由 probe 等到结束再报；已经没了则记 uncertain，脚本记已中断并列出已完成的子调用 |

调用方校验（同一次提交）：`KOMO_RUN` 必须是该会话 `komo.live.run` 的当前 Run（`harness/live.rs`），否则拒绝"调用方 Run 已结束"；worker 里不许再派 worker（`orchestration/mod.rs` 现规则）。

---

## 7. 工作模型：借鉴 Orca bot

对照 komo 现有设计，Orca 的六条大多已有对应物，缺的是**完成标准、评论日志、向主人提问、waiting 必挂唤醒、worker 与 Item 的绑定**。全部做成 `komo` 子命令的校验和报错，不进提示。

### 7.1 映射总表

| Orca | komo 现有 | lean 做法 | 新增规模 |
|---|---|---|---|
| Item（承诺条目，跨会话持久） | 目标 `Matter{kind=goal}`（`types/matter.rs:278`），store `matters` 表，独立于会话 | 沿用；加 `done_means`、评论日志 | +350 |
| 状态 planned / in-progress / waiting / needs-you / done / canceled | `MatterState`：active / waiting / parked / done / dropped（`:147`） | 存储状态不加新值；**展示状态读出来**（同 `docs/tasks.md` §3.2 的做法）：planned = active 且无活着的任务/Run 带它；in-progress = active 且有；needs-you = 有未答问题；canceled = dropped | +80 |
| Needs you（一行问题 + 选项 + 推荐） | 介入清单（`komo intervention`）、确认卡、worker"受阻" | `komo item ask`；答复写评论并以 `item.answer` 唤醒提问会话 | +450 |
| Waiting 必须挂唤醒 | `item wait --waiting-for`，`SELF_BLOCK` 一句"顺手挂 monitor"（未验证有效，`goals.md` §8 末） | `item wait` **校验**必须带 `--wake`，否则拒绝 | +120 |
| 协调者 / worker | home 派 `task`，worker 会话做事，`report.rs` 交回 | `komo worker start --item`；交回结果自动写 Item 评论；可选独立 worktree | +500 |
| 状态不唤醒，只有事件唤醒 | 已是（触发器只有 task/monitor/cron） | 不变；明确写进 6.1 | 0 |
| 约束靠 CLI | `komo` 工具的 `prepare` 报错列字段（`tools/komo.rs:693` `wrong`） | 7.6 的校验表 | 计入各项 |

### 7.2 Item

**数据落点**：
- `matters` 表加列 `done_means TEXT`（附加列，旧行读空；kernel `Matter` 加 `Option<String>`，进注入行，变了升版）。`item add` 必填 `--done-means`。
- 新表 `matter_notes(id, matter_id, seq, kind, author, body, options_json, recommend, answer_of, created_at)`：`kind ∈ note | question | answer | report`；`author ∈ operator | agent:<id> | task:<handle>`；只追加。放 `komo-store/src/repos/matter.rs` 旁（+120）。
- "工作状态放 Item，不放记忆"：Item 的 `next` / `waiting_for` / 评论就是工作状态；retain 窗口里的 `komo item …` 调用结果带宿主标记，不被当成记忆证据。

**命令**：`item add/show/list/note`；`item show` 输出标题、展示状态、完成标准、下一步/等什么、挂着的唤醒与 worker、最近 10 条评论。

### 7.3 Needs you

```text
komo item ask i-3 --question "要不要现在回滚？" --option "A. 立即回滚" --option "B. 先观察 30 分钟" --recommend B
→ 已问主人 #q2（i-3）。答复会唤醒你，这一轮可以结束。
```

- 落点：`matter_notes` 一条 `question`，记下提问的会话与 Run（唤醒目标）。
- 展示：并进现有"等你"清单（`docs/tasks.md` §3.2；网页按钮）。主动找你走网页推送（`docs/web.md` §18）和 Telegram 备用入口（`docs/telegram.md`），Telegram 上按钮即选项。
- 答复：`komo item answer i-3 q2 B`（终端/网页/卡片回调）→ 一次提交：写 `answer` 评论 → submit `item.answer` 到提问会话。
- 与现有机制的关系：**确认卡**在 lean 下不再出现（被点名的工具改为无人值守时拒绝，先 `item ask`，见第二次修订）；**介入**（结果不明的工具调用）保持原样，它是运行时发起的，`item ask` 是模型发起的。两者在"等你"清单里合并展示。
- worker 会话里 `item ask`：允许；答复唤醒的是 worker 会话。worker 的"状态：受阻"交回照旧，但报错引导优先用 `item ask`（7.6）。
- 不加 `ask_user` 工具（`docs/tasks.md` §4.4 结论不变）：这是命令，不阻塞，问完结束本轮。

### 7.4 Waiting 必挂唤醒

`komo item wait i-3 --for "CI 跑完" --wake a7`（或 `--wake monitor:#3f2a` / `--wake worker:#12`）。
- 校验：`--wake` 必须指向本会话一个待触发的 automation、活着的 monitor 或未交回的 worker；否则拒绝：
  `不能只标 waiting 而不挂唤醒：没有东西会叫醒你。先 komo automation create --after 30m --item i-3（或 komo monitor start --item i-3 …），再用返回的句柄重试。`
- 落点：现有 `Matter.triggers`（`MatterTrigger::Monitor`）扩一种 `Wake { session, wake }`、`Task { handle }`（+80）。
- 唤醒触发后 Item 仍是 waiting，由模型决定 `item resume` 或再挂一次。被挂的唤醒取消/监听结束而 Item 仍 waiting 时，`item list` 标 `⚠ 无唤醒`。

### 7.5 协调者 / worker

- `komo worker start --item i-3 --title …`：worker 带上目标键（现有 `komo.task.goals`，`goals.md` §10）；**交回时 `report.rs` 同一次提交往 Item 写一条 `report` 评论**（标题、状态行、最后回复前 500 字、轮数、成本）。父会话照常被 `task.result` 唤醒。
- 派完即结束本轮：回执里写"这一轮可以结束"，不进提示。
- 一个 worker 只为一个 Item 工作：`worker send #12 --item i-5` 而 #12 已带 i-3 时拒绝：
  `#12 已经在为 i-3 工作，不能再派 i-5 的活。新开一个：komo worker start --item i-5 --title …（要沿用 #12 的上下文加 --fork）。`
- **改指定仓库的代码**（2026-12-28）：`komo worker start --cwd <仓库> [--worktree]`。`--cwd` 定 worker 的工作目录（`komo.task.workdir`），那里的 `AGENTS.md` / `CLAUDE.md` 照常进提示；沙箱受限的 bot 只能指到自己工作目录里面。给了任一个，任务说明后面接一段【工作区】：在哪干活、改完跑检查、没让推送就不推送、交回写清改动和检查结果。`komo worker status` 按起点提交现算提交数、改了哪些文件和没提交的，重启后照样有。同日起给了 `--cwd` 就在一份副本、一个沙箱里跑，见 `docs/sandbox.md`。实现在 `komo-app/src/worker/workspace.rs`。
- **独立工作区**（评估结论：做成可选，默认关）：`--worktree` 在 worker 会话的 `workspace` 是 git 仓库时，于 `{data_dir}/worktrees/<task>` 建一份副本、分支 `komo/<task>`（原先是 `git worktree`，2026-12-28 起按 `docs/sandbox.md` §3），任务 `cwd` 指向它；worker 会话删除时提示清理，不自动删分支。理由：komo 的任务多是查询和运维，不是代码；需要并行改代码时才值得。+200。
- **worker 负责它开的 PR 直到可合并**：不加专门机制。worker 的契约（`--contract`，现有）里写"交回前 PR 必须 CI 绿"；worker 自己 `komo monitor start -- 'gh pr checks --watch'` 等 CI，监听事件唤醒 worker 自己（worker 会话里也能挂，`docs/monitor.md` §2）。父会话只收最终交回。
- home 的 shell（D2，已定）：脚本里可以跑任意命令。主会话要能跑 `komo worker start`；"home 不亲自做代码活"不靠限制 shell，靠 Item 的展示状态和 `worker start` 回执引导。

### 7.6 约束进 CLI：校验表

| 命令 | 校验 | 拒绝时的报错（含下一步） |
|---|---|---|
| `item add` | 必须有 `--done-means` | `Item 要写完成标准：--done-means "怎样算做完"` |
| `item wait` | 必须 `--wake` 且有效 | 见 7.4 |
| `item done` | 有未交回的 worker 带着它时警告（不拒） | `i-3 还有 worker #12 在跑，确定完成？加 --force` |
| `item ask` | 选项 2–5 个；`--recommend` 必须是其一；同一 Item 未答问题 ≤ 1 | `i-3 已有未答的 #q1，先等答复或 komo item ask --replace q1` |
| `item answer` | Run 里（有 `KOMO_RUN`）调用拒绝 | `答复只能由主人给出` |
| `worker start` | worker 里不能再派 worker（现规则）；`--item` 必须是未结案的 Item | `worker 里不能再派 worker；需要并行就在脚本里用 Promise.all` |
| `worker send` | worker 绑定的 Item 不变 | 见 7.5 |
| `automation create` | 6.4 限额；`--at` 不能在过去；`--every` 不短于 10 分钟 | 写当前数量与可删除的 id |
| `memory retain` | 长度 ≤ 2000 字；疑似密钥拒绝 | `看起来含密钥，去掉后再记` |
| `memory forget` | `--fact` 必须逐字匹配 `MEMORY.md` 里的一行 | `MEMORY.md 里没有这一行，先 cat {bot_dir}/MEMORY.md 复制原文` |
| `context drop/replace` | 范围存在；tool 调用与结果一起删；不碰系统提示、首条输入、最近 2 轮 | `#14 是 tool 调用，它的结果 #15 也要一起删：komo context drop 12-15` |
| `bot send` | 对方 Agent 存在且未暂停；`--type` 必填；6.4 限额 | `research 已暂停，komo agent resume research 后再发` |
| 主动看看里不在白名单的命令，或用了管道、`$(...)`、重定向 | 只允许 7.8 的白名单和 `suggest add` | `这是只读的主动看看，这条命令不能跑，不要重试；需要就写成建议（komo suggest add）` |
| Tidy-up 的操作 | 7.9 的逐条校验 | 跳过并记原因，不报给模型（这个 Run 只有一轮） |

每条都有单元测试断言报错正文包含下一步命令（防止报错退化成"参数错误"）。

### 7.7 bot 之间交接（照 Orca）

komo 的 Agent 就是 bot。和 worker 的区别：worker 是同一个 bot 派出去的后台会话，看不到原对话，做完交回；交接是交给另一个 bot，它有自己的身份、记忆和 Item，事情从此归它。

| 命令 | 做什么 |
|---|---|
| `komo bot list` | 每个 Agent 的 id、用途（`AgentProfile` 加 `purpose`，一句话）、是否暂停 |
| `komo bot send <agent> --type question\|handoff [--new-chat] [--item ID]` + stdin | 投进对方的主会话（`--new-chat` 另开一个会话）并唤醒：`[唤醒 · 来自 bot assistant 的问题 #m3]` |
| `komo bot reply <m#>` + stdin | 回复，唤醒提问方：`[唤醒 · bot research 答复 #m3]` |

- question：Item 留在提问方，等答复；答复在 24 小时内或 Item 关闭前有效。
- handoff：接手方自己 `item add` 建 Item；发送方的 Item 记一条 `report` 评论"已交给 research #m3"，按需 `item done` 或 `item wait --wake`。
- 状态不唤醒：进度写在各自 Item 的评论里；对方要看就 `komo item show`（跨 Agent 只读）。
- 落点：新表 `bot_messages(id, from_agent, from_session, from_run, to_agent, to_session, kind, body, reply_to, created_at, delivered_at)`；投递走 6.1 的统一唤醒（输入 kind `bot.message`），请求键 `bot:{id}`。
- 防互相叫醒：6.4 的限额；出问题时 `komo agent pause`（2.3）。
- 只在同一个 Gateway 内（主人 2026-12-05 定，跨机器不做）。
- 规模约 1.0–1.2k（CLI、路由、表、唤醒、测试）。

### 7.8 主动看看（照 Orca 的 Look around，第一版）

- 设置：`komo look-around set [--agent id] --on|--off --every 4h|2h|twice-daily|mornings [--weekdays-only] --focus "…"`，存 `AgentProfile.look_around`，**默认开**（主人 2026-12-05 定），默认频率 `twice-daily`、每天都跑，focus 为空。在 `automation list` 里显示为内置项。
- 运行：到点给这个 Agent 起一个新会话，**只读**：
  - 命令白名单：`komo item list|show`、`komo worker list|status`、`komo automation list|show`、`komo monitor list`、`git log|show|diff|status`、`gh pr view|list|checks|diff`、`gh issue|run view|list`。可以用 `;`、`&&`、`||` 串起来；管道、`$(...)`、重定向一律拒绝。别的命令拒绝，提示里写"不要重试，改成建议"。
  - Gateway 在 shell 子调用的 `prepare` 里按 `;` `&&` `||` 切段、逐段比对命令词，不解析整段 shell。不能改文件（沙箱 `read-only`，2.3）。
- 找什么：`--focus` 为空时默认找"等主人的事：请他评审的、他的工作上挂了的检查、问他的问题、他答应过的跟进"；另看闲置的 Item（in-progress 但没有 worker 或唤醒）。
- 产出：每条用 `komo suggest add --title "…" --why "…" --ask "…" [--link URL] [--item ID]` 提，每次最多 3 条：
  - `title`：做什么，短；`why`：一句话说为什么是现在；`ask`：主人会发给 bot 的那句话，用主人的口吻；`link`：相关的帖子、issue、PR。
  - 主人点"采纳"：把 `ask` 当成主人发的消息送进主会话；点"忽略"：记为否掉。
- 历史随提示带上：仍在列表里的（情况仍成立才用同一标题再提）、主人采纳过的类型、**主人否掉的（换任何措辞都不再提）**。
- 没有建议就直接结束，不打扰。
- 规模：后端 300–500，"建议"列表 UI 200–250。

### 7.9 MEMORY.md、SOUL.md 与 Tidy-up（照 Orca，第一版）

与 Hindsight 分工：`MEMORY.md` 放主人的规则、偏好、决定和长期事实，**每轮都在提示里**；Hindsight 放长尾，按需 `komo memory recall`。

文件（每个 Agent 一份，在 `{bot_dir}`）：
- `SOUL.md`：身份和做事方式。只有主人要求才改；Tidy-up 不碰。
- `MEMORY.md`：一行一事，带日期，新的在前；细节放 `memory/<主题>.md`。模型在正常对话里直接写新行；删除或替换用 `komo memory forget --fact "<原文>"`，被删的行移到 `memory/archive.md` 并记日期。用别的方式删掉的行，Gateway 在下一次装配提示时放回去（以 archive 判断是否 forget 过）。
- `memory/journal/YYYY-MM.md`：Item 关闭（done / canceled）时 Gateway 自动记一行：日期、Item、结局、标题。
- 注入：`MEMORY.md` 作为提示里的一段，与 `project` 一样钉住；文件变了在下一次换 head（压缩、新会话）时生效，不每轮重写前缀。
- 主会话与 worker 的区别（主人 2026-12-06 定）：主会话的提示带 `SOUL.md` 正文和 `MEMORY.md` 正文；worker 只带 `MEMORY.md` 正文且**只读**，不带 SOUL。worker 写 `{bot_dir}`、调用 `komo memory forget` 一律拒绝，报错提示"记忆归 bot，要记的写进交回结果"。记忆只由 bot 自己写，和 Orca 一致。

**Tidy-up**（主人 2026-12-05 定：照 Orca 自动执行，不逐条问）：
- 时机：每天一次，在 Agent 空闲（没有在跑的 Run）时；`komo tidy-up set --on|--off`，默认开；也列在 `automation list` 里。
- **这个 Run 没有工具。** Gateway 把材料都放进输入：带引用号的 `MEMORY.md`（每行形如 `L12#a3f9`，由行号和内容哈希组成）、主题文件、archive 的最后若干行、上次整理以来主人的话和 bot 的回复（按会话、最新在前、有字数上限）。
- 模型只回一个 JSON 数组，只有三种操作；没有要改的就回 `[]`：
  - `{"op":"merge","lines":["L3#…","L9#…"],"keep":"L9#…"}`：说同一件事的 2–8 行，`keep` 那行原文保留，其余进 archive；
  - `{"op":"retire","line":"L7#…","reason":"stale|done|wrong|not-a-lesson"}`：不再成立，或算不上经验，进 archive；
  - `{"op":"demote","lines":[…]}` 或 `{"op":"demote","range":["L20#…","L45#…"],"topic":"…"}`：不是每次对话都要的细节，原文挪到 `memory/<topic>.md`（主题名是小写词，用 `-` 连接）。
  - 没有新增或改写措辞的操作：新行只来自主人和 bot 自己的正常对话。
- Gateway 逐条校验，不合规的跳过并记下原因：
  - 主人的规则、偏好、决定，带"总是 / 永远不 / 从现在起"这类长期用语的行，没有日期的行：不能动；
  - 疑似密钥的行：不能动；
  - 引用号对不上当前文件（行已变）、同一行被两个操作点名、同一句话在文件里出现多次：跳过；
  - 一次最多移走 1/4 的行（merge 与 retire 合计）；demote 不限；
  - 看起来是工作状态的行（PR 号、SHA、worker id、"第 N 轮"、pending / merged 之类）：提示里要求 retire 或 demote，工作状态放 Item 和 journal。
- 应用：一次提交写 `MEMORY.md`、主题文件、archive（带日期和原因），并记一行 journal。
- 连续 10 次失败（回的不是合法 JSON，或全部被跳过且带错误）就自动关掉，在主会话里提示一句。
- 规模约 400–500（含 MEMORY 基础：forget、archive、放回、journal）。

---

## 8. 删减与新增清单（实测行数）

### 8.1 删减

| 模块 | 位置 | 现行数 | 预计净删 | 阶段 |
|---|---|---|---|---|
| rg / write / then_run | `komo-tools/src/tools/{rg,write,fusion}.rs` | 1518+590+511 | −2600 | 6 |
| 资源入口 | `tools/resources.rs` + kernel/hooks 挂载 | 876 | −600 | 6 |
| task / monitor / komo 工具 | `tools/{task,monitor,komo}.rs` | 635+365+1459 | −2459 | 6 |
| 编排的工具三明治 | `harness/orchestration/{mod,task,monitor}.rs` | 602+650+645 | −600 | 4 |
| 编排测试改写 | `harness/tests/orchestration.rs` | 2256 | −800 | 4 |
| 提示规则段 | `komo-agent/src/context/prompt.rs` | 418 | −300 | 6 |
| 压缩经济账 | `komo-kernel/src/compaction/economics.rs` + 接线 | 728 | −600 | 3 |
| codemode 嵌套重放 | `nested.rs` + `harness/codemode.rs` 部分 + `tests/codemode.rs` 部分 | 433+789+1265 | −900～−1200 | 6 |
| 预算检查合并 | `generation.rs` 4 处 | — | −150 | 1 |
| komo-memory（除 matter.rs 与搬出的 helper） | `crates/komo-memory/src` | 12918 | −11900 | 5 |
| 内置记忆存储 | `komo-store/src/repos/memory/` | 3717 | −3700 | 5 |
| 记忆类型 | `komo-kernel/src/types/memory.rs`、`durable/recall.rs` 一部分 | 816+85 | −600 | 5 |
| 记忆服务与路由 | gateway `service/memories.rs`、`http/memories.rs` | 204+333 | −380 | 5 |
| 召回钩子与渲染 | `hooks/recall.rs`（278）、`komo-agent/context/memory.rs`（911）记忆部分 | 1189 | −750 | 5 |
| runtime 记忆注入投影 | `runtime/durable/memory.rs` 的 `inject_memory_events` 等 | 668 | −250 | 5 |
| 记忆测试 | gateway `tests/memory/`（除 matters/session_search/startup）、runtime `tests/memory.rs` | 3414+185 | −2800 | 5 |
| CLI 内置记忆命令 | `komo/src/{main,commands}.rs` | — | −450 | 5 |
| UI 删除（第 9 节：记忆页内置部分、召回入口、记忆设置） | `apps/client/src/features/{memory,conversation,settings,goals}` | 1201+… TS | −1000～−1100 | 5 |
| **合计** | | | **≈ −30.8k～−31.2k** | |

注：read/edit（971+894）**不删**（降为 codemode 内，Q6 默认保留看图通道）；阶段 7 看使用数据再定，若删再 −1.8k。

### 8.2 新增

| 项 | 位置 | 估计 |
|---|---|---|
| CLI：worker/monitor/automation/item 新动词/memory recall/retain/doc | `komo/src/orchestrate.rs`（新）、`matters.rs` | 800–1000 |
| HTTP 路由与调用方校验、请求键 | gateway `http/v2/{tasks,monitors,wakes}.rs`、kernel `protocol/http.rs` | 450–550 |
| 定时唤醒 | `harness/orchestration/wake.rs`（新） | 300–400 |
| 唤醒测试 | `harness/tests/wake.rs`、gateway `tests/wake/` | 500–700 |
| meter + 价格表 + 成本上限 | `generation.rs`、`live.rs`、`komo-config`、`types/model.rs`、`hooks.rs` | 300–400 |
| meter / 价格测试 | `harness/tests/generation.rs` | 200–250 |
| `komo.note` 统一 + 图片/reasoning 修复 | `generation.rs`、`entries.rs` | 150–200 |
| 中段截断 + 绝对路径 | `projection.rs` | 80–120 |
| 阈值压缩规则 | `compaction/` | 80–120 |
| lean 提示与段装配开关 | `prompt.rs`、`hooks/sections.rs` | 80–100 |
| Hindsight retain 泵 + recall/retain 路由（从 MemoryManager 剥出） | gateway `memory/`（新） | 300–400 |
| `komo-matters` crate 搬迁胶水 | | 150–200 |
| 记忆迁移命令 | `komo memory export` + 脚本 | 120–150 |
| Item：done_means、notes 表、ask/answer、wait 校验、triggers 扩展、展示状态、report 评论 | kernel/store/gateway/CLI | 900–1100 |
| `--worktree` | gateway task spawn | 150–200 |
| codemode 收窄：`description`、按会话类型的超时上限、无人值守拒绝与"答复轮算在场" | `tools/codemode.rs`、`harness/codemode.rs`、`confirm.rs` | 150–250 |
| `monitor start --on-exit` | `orchestration/monitor.rs`、`monitor_runner.rs` | 50–100 |
| 模型自管上下文 `komo context`：登记、`prepare` 采用、校验、退回 | CLI、`generation.rs`、kernel 校验纯函数、测试 | 500–800 |
| 沙箱档位 | `bash.rs` Sandbox、`komo-config` | 200–350 |
| `agent pause/resume`（第二版） | 调度器与唤醒投递 | 100–150 |
| bot 之间交接（第二版） | CLI、`http/v2/bot_messages.rs`、store、唤醒、测试 | 1000–1200 |
| 主动看看、建议（第一版） | 调度器、白名单校验、CLI、store、测试 | 300–500 |
| `SOUL.md` / `MEMORY.md` 进提示 | `prompt.rs` 段 | 80–120 |
| forget、archive、放回、journal、Tidy-up（第一版） | gateway 新模块 `bot_files`、测试 | 400–500 |
| Item 测试 | | 400–500 |
| UI 新增（第 9 节：步骤渲染、嵌套子调用、Item/Needs you/Waiting、唤醒列表、meter、价格设置、automation 列表、建议列表；第二版另有 bot 消息 +50～100） | `apps/client/src` | 1550–2000（TS，含第二版） |
| **合计** | | **≈ 9.4k～12.4k（第一版 ≈ 8.1k～10.85k，第二版 ≈ 1.15k～1.45k）** |

### 8.3 合计

第一版（A→F + G，含主动看看与 Tidy-up）：删约 −30.8k～−31.2k，增约 +8.1k～+10.85k，净 **−20k～−23k 行**（TS 净约 +0.4k～+0.9k）。第二版（H）再增约 +1.15k～+1.45k。不做回退开关后，确认卡与 ExecutionPlan 审批代码、`shape` 两套路径都不用写或可直接删，未计入（只会更少）。不算 komo-memory 下线约 −6k 的说法作废（F 在第一版内）。

---

## 9. UI 影响

范围：只做后端改动逼出来的 UI 改动，不做整体重设计。每项跟对应的后端阶段同一个 PR 合并（见第 10 节），合并前跑 `pnpm -C apps/client typecheck test`。
文件路径相对 `apps/client/src`；行数是 `wc -l` 实测；规模按 TS/TSX 行数估算。

### 9.1 对话步骤渲染

**现状（已核实）：**
- 分类表 `features/conversation/process.ts:8-16` 按工具名分：`bash→commands`、`read`、`rg→search`、`write`、`edit`、`codemode→code`、`task→subagents`，其余都归 `tools`。`monitor`、`komo` 没有专门分类，落进 `tools`。
- 一行详情 `callDetail`（`process.ts:24-35`）按固定字段顺序取参数。bash 调用取的是 `command`，所以 `komo worker start …` 会原样显示成一条命令。
- 图标与文案在 `features/conversation/steps.tsx:12-60` 的 `CATEGORY_ICON`、`LIVE`、`DONE`；展开卡 `CallCard`（`steps.tsx:145-150`）只给 bash 和 codemode 显示原文，其他工具显示 JSON 参数。
- 图标在 `components/icon.tsx`（166）。
- codemode 的嵌套子调用：协议里已有 SSE 帧 `nested_calls`（`packages/protocol/src/generated/SseFrame.ts:15`），`packages/api/src/sse.ts:15` 也收了这个帧，但 `apps/client` 没有任何地方渲染它。今天一个脚本在界面上只是一个长时间没有进度的步骤（`komo-modes-report.md` 也记过这个缺口）。

**改动：**
- `categoryOf(name)` 改成 `categoryOf(call)`。脚本里的 shell 子调用按命令前缀再分一层，识别 `komo worker start|send`（归 subagents）、`komo automation`、`komo monitor start`（新类别"等待"）、`komo item`（新类别"事项"）、`komo memory recall|retain`（新类别"记忆"），其余仍是 commands。只认行首的 `komo `（允许前面有 `cd … &&`），不去解析整段 shell。
- read / rg / write / edit / task / monitor 的旧条目保留，因为老会话还要能正常显示。
- 新类别各补一套图标和文案：`icon.tsx` 加 2 个图标；`messages/*.json` 每个类别 3 条 × 2 种语言。
- codemode 嵌套子调用：`features/conversation/model.ts`（244）接 `nested_calls` 帧，把子调用挂到父调用下；`CallCard` 在脚本原文下面列出子调用（名字、详情、状态），子调用的分类同样走 `categoryOf`。
- 步骤标题用 codemode 的 `description`，脚本原文默认折叠（照 FreeHand）。
- 打断后的结果正文已经列出已执行的子调用，并标了 `← 对外`（3.3），界面直接显示正文，不另做解析。

**规模：** +250～350 行。**阶段：** 嵌套子调用放阶段 3（工具表只剩 codemode 之后，脚本是唯一的调用形态）；komo 前缀识别放阶段 4（这时才有这些命令）。

### 9.2 改动卡与撤销

**现状（已核实）：** 改动卡 `features/changes/changes-card.tsx`（63）、改动页 `changes-page.tsx`（175）和 `diff.ts`（76）消费的是 `RunChanges`。后端 `komo-gateway/src/service/changes/mod.rs`（653）有两种来源：
1. **每个 Run 的 git 快照**：第一次执行工具前给工作目录所在的 git 工作树拍一次快照，Run 进终态时再拍一次，两者对比，shell 改的文件也在里面；
2. **write / edit 计划里的写目标**：改之前、收尾后各复制一份整文件，用来覆盖快照管不到的文件（被忽略的、仓库外的、没有 git 的）。

快照和副本都只存在进程内存和 `runtime/changes/<session>/` 里，Gateway 重启时清掉。

**结论：UI 不用改。** 来源 1 本来就是 Freehand 那种每轮快照的做法，脚本里用 shell 改 git 仓库里的文件照样有 diff。真正受影响的只是"git 管不到的文件"：顶层 write / edit 没有了，这些文件就看不到改动。脚本里的 `edit` 是否还走来源 2，没有核实（嵌套调用有没有经过 changes 的包装），阶段 3 写测试确认。

**撤销**（借 Freehand 的 `/undo`）：后端已经有 Run 开始前的快照树，要做撤销需要三件事：
- 快照落盘，重启后仍在；
- 新增 `POST /v1/runs/{id}/revert`，把这个 Run 改过的文件恢复到快照内容；如果文件在这之后又被别的 Run 改过，拒绝；
- 改动卡加一个"撤销这一轮"按钮。

规模：后端 +250～300，UI +60～80。这不是后端改动逼出来的，**默认不做**，放到阶段 7 按需求决定。

### 9.3 记忆页

**现状：** `features/memory/`（1201 行：`memory-page.tsx` 492、`detail.tsx` 407、`chart.tsx` 122、`model.ts` 103、`view-state.ts` 37、`mote.tsx` 22、`writes.ts` 18），路由在 `routes/_app/memory/{index,$id}.tsx`。
页面主体是内置记忆的分组、详情、确认、分类、遗忘和图表；最下面一组是 Hindsight 的只读清单（`GET /v1/memory-provider`，`docs/memory.md` G.9、`docs/web.md` §11）。
homelab 上 Hindsight 容器暴露了 8888（API）和 9999（它自带的控制台）。

**改为：** 保留并扩展"外部提供方那一组"，做成一个薄页面：
- 搜索框调 `komo memory recall` 用的同一个接口（`POST /v1/memory/recall`，按操作者身份查全部作用域）；
- 列表沿用 `GET /v1/memory-provider`，翻页、显示分类和发生时刻；
- 每条附一个"在 Hindsight 中打开"的外链（:9999）。删除、编辑都交给 Hindsight 控制台，komo 不重做。
- 删除内置记忆专用的部分：`detail.tsx`、`chart.tsx`、`writes.ts`、`mote.tsx`、`view-state.ts`，以及 `memory-page.tsx` 里内置分组的部分。

不直接跳转 :9999 作为唯一入口，原因是它不经过 komo 的登录（`[auth.oidc]`），远程访问要另做反代鉴权；薄页面走 komo 自己的鉴权，并且只读。

**连带改动：**
- 回复下方的"用上了 N 条记忆"（`features/conversation/tools.tsx:33-40`、`recall.tsx` 81）：不再每轮自动注入记忆，这个入口删除。召回会作为脚本里的一个子调用出现在过程里（9.1 的"记忆"类别）。老会话的 `memory.injected` 事件仍然显示为一行，不可点。
- 轨迹 `features/trace/model.ts:230-238` 的 `memory.injected` 分支：保留，只用于读老数据；`MemoryBrief` 的查表改成直接用事件里带的 `text`（G.8 已记下正文）。
- 目标详情 `features/goals/goal-detail.tsx:343` 一带的"归属这件事的记忆"列表（`MemoryMote`）：没有内置记忆了，删除。

**规模：** −900～−1000，+150。**阶段：** 5（5a 先加薄页面的搜索；5b 删除内置部分）。

### 9.4 新增：Item、Needs you、Waiting、唤醒、meter

| 功能 | 文件 | 改动 | 规模 | 阶段 |
|---|---|---|---|---|
| Item 详情 | `features/goals/goal-detail.tsx`（572）、`parts.tsx`（160）、`model.ts`（120） | 加完成标准字段；展示状态徽标（planned / in-progress / waiting / needs-you / done / canceled，按 7.1 的规则读出来）；评论日志（note / question / answer / report 四种样式，report 链到 worker 会话）；操作者加评论的输入框 | +250～300 | 5c |
| 新建 Item | `features/goals/goal-new.tsx`（86） | 目标必填完成标准 | +20 | 5c |
| Needs you | `goal-detail.tsx`；"等你"清单所在的会话列表 / 首页（复用 `features/sessions` 已有的状态显示，`docs/tasks.md` §3.2） | 问题卡：一行问题 + 选项按钮，推荐项高亮，可另填文字；提交调 `POST /v1/matters/{id}/answer`；"等你"清单加入未答问题。Telegram 备用入口上用按钮投递，在后端完成；网页另有推送通知 | +150～200 | 5c |
| Waiting | `goal-detail.tsx:511` 附近已有挂 monitor 的显示 | 触发器列表加 automation 和 worker 两种；waiting 但没有有效唤醒时标 `⚠ 无唤醒` | +60 | 5c |
| 唤醒列表 | 会话页 `features/session/session-page.tsx`（会话头附近；`:75` 已有活着的子任务列表） | 会话头加一个"等待中"弹层：待触发的 automation（到点时刻、备注、关联的 Item）、活着的 monitor、未交回的任务；automation 可以删除 | +120～150 | 4 |
| meter | `features/trace/overview.tsx`（125）、`trace/model.ts`（已经按轮累计 `Tokens`，`:201-251`） | 轨迹概览加成本列和 cache_write；会话头加一枚小标签 `48k/200k · $0.41 / $5.00`，接近上限变色。`komo.note` 里的 meter 行在对话里**不显示**（它是给模型看的），在轨迹里作为宿主附注显示 | +120～150 | 1 |
| 建议列表 | 首页 / 会话列表旁新面板 | 主动看看的建议：标题、为什么、关联链接或 Item；采纳（把 ask 当主人消息发进主会话）/ 忽略 | +200～250 | 5d |
| bot 消息 | `features/conversation/model.ts` | `[唤醒 · 来自 bot …]` 显示成一行系统提示，点开看全文与回复链 | +50～100 | 8 |
| 宿主附注 | `features/conversation/model.ts`、`events.ts` | `komo.note` 和 `[唤醒 …]` 这类输入在对话里显示成一行淡字系统提示（唤醒）或隐藏（meter、修复附注），轨迹里全部显示 | +60～80 | 1、4 |

### 9.5 设置、目标、轨迹里与被删功能相关的部分

| 位置 | 现状 | 改动 | 规模 | 阶段 |
|---|---|---|---|---|
| `features/settings/sections/general-section.tsx:21,84-93` | `memory.enabled` 开关、记忆索引状态和重建 | 删索引状态和重建；`memory.enabled` 改成显示 Hindsight 连接状态（地址、是否连得上），地址只读（来自 `config.toml`） | −60 / +30 | 5b |
| `features/settings/sections/models-section.tsx:83,151,199,258,306-307` | `memory.model`、`memory.embedding` 两个选择，embedding 被占用的标记 | 删除（Hindsight 用它自己的模型配置） | −50 | 5b |
| `models-section.tsx` 的模型条目 | 没有价格 | 每个模型加价格（input / cached_input / cache_write / output，USD/百万 token）；新增成本上限设置（Run 级、会话每日） | +100～130 | 1 |
| `features/settings/settings-dialog.tsx:30-31` | 搜索索引里列着记忆相关的设置项 | 同步删除和新增 | ±10 | 1、5b |
| `features/goals/*` | 目标的定时（`schedule.tsx` 459）、触发器 | 定时挪到新的 automation 列表（复用 `schedule.tsx`，area 页并进去）；其余只加 9.4 的部分 | +100～150 | 4 |
| `features/trace/*` | 按工具名显示 | 跟 9.1 共用 `categoryOf(call)`；`memory.injected` 只读 | +20 | 3、4 |
| `features/settings/sections/connect-section.tsx:23` | MCP 的 exposure 选项（codemode / direct / hidden） | 不变。lean 下没有提升，direct 不再进工具表，选项文案加一句说明 | +5 | 3 |

### 9.6 UI 合计

新增约 +1.45k～1.85k，删除约 −1.0k～−1.1k，净 +0.45k～+0.75k（TS/TSX，不含 `messages/*.json` 的文案条目）。

### 9.7 主页 = bot（照 Orca，主人 2026-12-06 定）

- 导航里"对话"改名为 **Bots**。左侧是 bot 列表，一个 Agent 就是一个 bot。排序：需要主人的排前面，其余按最近活动。每行显示名字和一行状态：needs-you / 等你回答 / 运行中 / 空闲。列表顶部有"新建 bot"，建 bot 时填名字、用途、模型、沙箱档位。
- **一个 bot 默认只有一个会话**，也就是它的主会话（Home Chat）。点 bot 直接进这个会话；不显示多 chat 列表，也没有"新建 chat"。worker 会话不算 chat，在活动面板里显示。
- 路由：`/bots/:id` 打开这个 bot 的主会话；`/` 跳到默认 bot。原来的 `/chats*` 不再作为入口。
- 聊天旁边是活动面板，从上到下：
  - Needs you（问题卡，可以直接点选）；
  - Items；
  - 建议（主动看看提的）；
  - Automations（含主动看看、Tidy-up；带"现在看""立即跑"）；
  - Workers。
  每块点"全部"进完整视图，复用现有的 goals / automations 页面。
- **记忆归 bot**：`MEMORY.md`、`SOUL.md`、Hindsight 搜索都按 bot 显示。原来顶层的"记忆"入口去掉，挪进 bot 设置（查看、编辑 SOUL.md / MEMORY.md，搜索这个 bot 的 Hindsight）。bot 设置里还有：名字、用途、模型、沙箱档位、主动看看和 Tidy-up 的设置。
- 顶栏：bot 名、状态、下一次 automation 的时间。暂停和 bot 之间交接属于第二版，不画。
- 规模：TS 600～900；后端 100～200（按 bot 列状态、新建 bot 接口）。

### 9.8 bot 的 id、名字与目录（照 Orca，主人 2026-12-06 定）

- **id 与名字分开**：每个 bot 有一个固定的 uuid（v7）作为 id，会话归属、automation、建议、成本记账、Hindsight 作用域（`agent:<uuid>`）、路由 `/bots/:id` 都认它。名字只用来显示，**可以改**，允许中文和空格。
- **目录**：`~/.komo/bots/<目录名>/`。目录名在建 bot 时由名字生成英文 slug，重名就加后缀；改名后目录名不变。目录里放：
  - `bot.toml`：照 Orca 的 `bot.json`，尽量短（主人 2026-12-06 定）。必写的只有 `id`、`name`、`model`，`avatar` 可选：
    ```toml
    id = "0193f2c1-7a4e-7b9d-9c1a-3f5e2d8b6a10"
    name = "Main Bot"
    model = "sonnet"
    avatar = "mascot:K2"
    ```
    其余设置（用途、effort、沙箱档位、主动看看、Tidy-up）**只在和内置默认值不同时才写**，写法用同名的键或小表，例如 `sandbox = "workspace-write"`、`[look_around] every = "work-hours"`。网页和 CLI 改回默认值时，就把那个键删掉。
  - `SOUL.md`、`MEMORY.md`、`memory/`：主题文件、`archive.md`、`journal/`、`.seen`。
- **去掉 `instructions` 字段**（主人 2026-12-06 定）：bot 的身份和做事方式只写在 `SOUL.md`。迁移时，原 `instructions` 写进 `SOUL.md`；如果 `SOUL.md` 已有内容，就把它追加到末尾，并加一行说明来源。`bot.toml` 和代码里都不再有这个字段。
- **没有全局默认值**（主人 2026-12-06 定）：bot 的设置只有两个来源，`bot.toml` 里写了的，和代码里的内置默认值（沙箱 `full`、主动看看开且 `mornings`、Tidy-up 开、effort 用模型自己的默认）。`config.toml` 不再写 `[agents.*]`，也不放任何 bot 级的默认值，只留 Gateway 级的东西：监听地址、模型与 provider 目录、Hindsight、MCP 服务器、脚本超时上限，以及 `default_bot`。`model` 没有默认值，每个 bot 必须写。默认 bot 在 `config.toml` 里用 `default_bot = "<uuid>"` 指定。
- **迁移**：Gateway 启动时一次性完成，可重入。
  - 给现有的每个 Agent 生成一个 uuid；原来的 id 变成名字，建好目录。
  - 把 `[agents.<id>]` 写进 `bot.toml`（和内置默认相同的值不写；原来 `config.toml` 里 bot 级的全局默认值，比如全局模型，要先合并进每个 bot，再按"和内置默认不同才写"落盘），然后从 `config.toml` 删掉 `[agents.*]` 和这些 bot 级默认值，`[execution] max_cost_usd`、`daily_cost_usd` 直接删除；原来 `{data}/agents/<id>/` 下的 SOUL、MEMORY、memory 搬过来。
  - 就地改写所有引用旧 id 的数据：会话、automation、建议、成本、Hindsight 作用域，以及 Hindsight 里已有条目的作用域标签。
  - 改写前备份 `config.toml` 和受影响的数据库，迁移结果写进启动日志。
- 网页：bot 设置里名字可以编辑；新建 bot 时只填名字，目录名自动生成。CLI 里接受 bot 参数的地方，uuid、uuid 前缀和名字都认，名字重了就要求写 uuid。

## 10. 分阶段实施

通用验证：每阶段 `cargo test --workspace`（约 10 分钟）+ `cargo fmt --check` + `cargo clippy --workspace`；协议变了加 `cargo test -p komo-kernel --features ts`；网页改了 `pnpm -C apps/client typecheck test`。每阶段先改设计文档。
端到端统一在 homelab（`homelab-komo-deploy` 流程）部署后，用一个测试 Agent 跑。不做回退开关：每阶段直接替换，回退靠 git revert。

| 阶段 | 内容 | 测试 | 端到端 | 回退 |
|---|---|---|---|---|
| ~~**0 开关**~~ | 不做（主人 2026-12-05：不做回退） | — | — | — |
| **1 meter / 价格 / 成本 / 附注** | `komo.live.run` 累计 usage；`komo.note` 统一（meter、nudge、截断、续写合并为一条）；价格表；`max_cost_usd`/`daily_cost_usd`；预算检查合并（图片 / reasoning 修复推后，见目标一节） | harness：两轮后 meter 文本与累计值；重启不重置（`tests/recovery.rs`）；超成本以 `budget` 收尾；同圈多附注合并为一条；请求体快照里附注在 tool_result 之后 | 3 轮任务，对照 `komo run inspect` 与 magpie `usage.jsonl` 的 token/成本 | git revert（不做 meter 开关） |
| **2 lean 提示 + 输出截断 + 上下文** | lean 段装配；`project` 钉住；中段截断 + 绝对路径；经济账换阈值（只留窗口保护和超长），衰减并入压缩条件；模型自管上下文 `komo context`（4.7） | `context/tests.rs` 段快照 < 400 token；lean 下一个 head 内连续 20 轮系统提示字节不变；projection 头尾截断与路径；compaction 两个触发；context：配对校验、范围、最近 2 轮保护、重启后只采用一次、API 拒收退回 | lean Agent 读一份 200 KiB 日志，看它是否用路径 `sed`；长会话里看模型是否自己 drop 大输出、meter 的 context 是否下降，以及 cache_write | git revert |
| **3 工具表 = codemode** | bash/read/edit 按 Codemode 暴露，脚本内加 `$`、`read`、`edit` 入口；rg/write 不挂；输入 `{description, code, timeout_s}`，超时上限按会话类型（home 600 s、worker 7200 s）；`monitor start --on-exit`；无人值守提升取消，被点名的对外调用无人值守时拒绝（D5）；沙箱档位（2.3）；不重放，打断 → 已中断 + 已执行清单 | `executor/tests.rs`：lean 下 `definitions_for(true)` 与 `(false)` 都 = {codemode}；`tests/codemode.rs`：`tools.read` 读 png 带图、缺 `description` 被拒、超时杀进程组并返回已有输出、home 与 worker 上限不同；打断断言清单含 `← 对外`；`tests/cron/confirm.rs` 改写为无人值守拒绝；`--on-exit` 只唤醒一次；bwrap 三档的可写路径 | 脚本第 2 个子调用时 kill Gateway，重启看结果正文与模型下一步；Cron 里同样操作，确认无自动重跑；worker 里跑一次约 10 分钟的全量测试，期间重启 Gateway，看 probe 等到结束再报 | git revert |
| **4 编排改命令 + 唤醒** | 4a 编排入口去 `Cx`（行为不变）；4b HTTP + CLI + `KOMO_CALL` + 请求键；4c `komo automation`（一次性 + 重复，`wake.fire`） | 4a：`tests/orchestration.rs` 不改断言全绿；4b：派 worker 与交回、同键去重、非当前 Run 拒、任务里不许派；`tests/monitor/` 用 CLI 跑；4c：`tests/wake.rs` 到点、取消、重启后过期即发、只交回一次、限额、删会话级联、唤醒 Run 无人值守 | "20 分钟后看一下 CI"；"派个任务排查 X"；期间重启 Gateway 一次 | git revert |
| **5 记忆切到 Hindsight** | **5a**：`komo-matters` 拆出；retain 泵从 MemoryManager 剥出；`memory recall/retain`；lean 下目标块保留、记忆块与 revoke 不再出；迁移 107+13 条内置记忆。**5b**：komo-memory 下线（紧接 5a，不再等 lean 成为默认） | retain：cron/worker 会话/附注不交；幂等键；密钥遮掉；recall：作用域由会话决定、CLI 传 scope 被拒；matters 全部现有测试（`tests/memory/matters.rs` 479）搬迁后全绿；迁移脚本对假服务的请求快照 | 问"我 homelab 上跑了哪些服务"，模型应调 `komo memory recall`；迁移后抽查 10 条；关掉 Hindsight 时命令报"连不上"而 Run 不受影响 | git revert（`aux.db` 留 30 天，迁移可按幂等键重跑） |
| **5c 工作模型** | done_means、notes、ask/answer/`item.answer` 唤醒、wait 必挂唤醒、worker–Item 绑定与 report 评论、`--worktree`、展示状态、网页评论与点选 | 7.6 每条校验的报错文本断言；answer 唤醒提问会话且是有人值守（被点名的工具在这一轮放行）；交回写 report 评论与 `task.result` 同一次提交；worker 改绑被拒 | "帮我盯 owl 发布，CI 绿了告诉我"：应 `item add`→`monitor start --item`→`item wait --wake`→唤醒→`item done`；"要不要回滚"类问题走 `item ask` 并在网页或 Telegram 点选后被唤醒 | 新列/新表附加式，命令可整体 revert |
| **5d 自维护** | 主动看看（设置、白名单、`suggest add`、建议列表）；`MEMORY.md` / `SOUL.md` 进提示、`memory forget`、archive、放回、journal；Tidy-up | 主动看看：白名单外命令、管道、`$(...)`、重定向被拒，`suggest add` 只在这个 Run 里可用，否掉的建议进历史；MEMORY：别的方式删掉的行被放回、forget 进 archive、Item 关闭记 journal、文件变了下一个 head 才生效；Tidy-up：主人决定 / 长期用语 / 无日期 / 疑似密钥的行不动，过期引用号与重复点名跳过，merge+retire 超过 1/4 截断，demote 原文挪到主题文件，连续 10 次失败自动关 | 开主动看看跑一天看建议质量；在 MEMORY.md 里放两条说同一件事的行和一条过期的工作状态行，看 Tidy-up 是否合并、退休，主人的规则是否原样留下 | 新表新列附加式，命令可整体 revert |
| **8 bot 之间（第二版）** | `komo bot list/send/reply`、`bot.message` 唤醒、`purpose`；`agent pause/resume` | 交接：question 答复唤醒提问方、handoff 后状态不唤醒、请求键去重、限额、暂停时只入账不起 Run | 两个 Agent：主 bot 把"调研 X"handoff 给调研 bot，调研 bot 问一个问题再交回 | 新表新列附加式，命令可整体 revert |
| **6 删除** | 清理各阶段没顺手删掉的旧实现：task/monitor/monitor_stop/komo 工具、旧规则段、rg/write/fusion/resources、嵌套重放代码、确认卡与 ExecutionPlan 审批。没有 classic 要保留，不必等 2 周 | 全量；`cargo tree -d`；端到端回归（对话、派任务、监听、唤醒、Cron、确认卡、MCP、看图、needs-you） | 同左 | git revert |
| ~~**7 A/B**~~ | 砍（目标一节）。read/edit 去留按 homelab 实际使用再定 | — | — | — |

**各阶段随同一个 PR 合并的 UI 改动（第 9 节）：**

| 阶段 | UI |
|---|---|
| 1 | meter：轨迹概览加成本列、会话头的用量标签；模型价格和成本上限设置；`komo.note` 在对话里隐藏、在轨迹里显示（9.4、9.5） |
| 2 | 无 |
| 3 | codemode 嵌套子调用的渲染（接 `nested_calls` 帧），步骤标题用 `description`；MCP exposure 文案（9.1、9.5） |
| 4 | 按 shell 子调用的命令前缀识别 `komo worker / automation / monitor / item / memory`；会话头的"等待中"弹层；唤醒抬头显示成一行系统提示（9.1、9.4） |
| 5a | 记忆页的 Hindsight 搜索（9.3） |
| 5b | 删记忆页内置部分、回复下方的"用上了 N 条记忆"、目标详情里的记忆列表、记忆模型 / embedding / 索引设置（9.3、9.5） |
| 5c | Item 完成标准、展示状态、评论日志、问题卡点选、"等你"清单、waiting 的唤醒标记（9.4） |
| 5d | 建议列表（9.4） |
| 6 | 无新增；回归走查老会话的旧工具步骤仍能正常显示 |
| 7 | 可选：撤销这一轮（9.2） |
| 8 | bot 消息的一行显示（9.4） |

依赖：1→2→3→4 按顺序；5a、5b 可以与 2–4 并行；5c 依赖 4（唤醒）和 5a（matters 拆出）；5d 依赖 5c（Item、journal）和 4（定时）；6 依赖 0–5d；8 放第二版，依赖 5c。

---

## 11. 已定决策、默认假设与风险

### 11.1 已定决策

除第 0 节开头列出的五条（两工具、komo 子命令 + 唤醒、短提示 + meter + 成本上限、记忆交给 Hindsight、Freehand loop + hermes 缓存纪律）外，主人 2026-12-03～04 另定六条（D1–D6），2026-12-05 第二次修订再定五条（D7–D11）：

| # | 决策 | 本方案的落点 | 备选（仅存档） |
|---|---|---|---|
| D1（原 Q1） | 改回 `komo` 命令行；脚本里的 shell 在 Gateway 本机（incus `dev` 容器内同机），CLI 用 `connect` 连本机 | 2.2、6.5 | 将来上远程/容器执行环境（`roadmap-muse.md` P5）时，给 CLI 下发会话令牌连回 Gateway（复用 `komo login` 的设备令牌机制），身份从环境变量换成令牌。多机器的具体做法见 [`nodes.md`](nodes.md)（草案）：不拆执行面，其他机器作为节点在本机跑完整任务 |
| D2（原 Q8） | home 主会话的脚本可以跑任意 shell 命令 | 7.5 | 只许 `komo …` 的受限 shell（+80 行） |
| D3（原 Q11） | 放弃 codemode 嵌套重放和 safe 重跑；保留效果三明治和 probe；脚本被打断时列出已执行子调用并标出对外的 | 3.1、3.3、阶段 3 | 保留重放（少删约 1k 行） |
| D4（召回） | komo 后台自动 retain；模型在脚本里用命令主动召回 | 5.4、5.5 | hermes 式"每 Run 首条输入后预取、作为 user 消息注入"（保留 `hooks/recall.rs` 约 150 行，每 Run +1–2 s） |
| D5（原 Q3） | 不把工具临时加入工具表，保证会话内工具表和提示稳定；被点名的对外调用在无人值守时直接拒绝，先 `komo item ask`，答复唤醒的那一轮算有人值守（原为确认即唤醒，同日改为脚本里等批准，第二次修订定为拒绝） | 4.1、第二次修订、阶段 3 | 保留无人值守 outward 提升（零改动，但每次有人/无人切换都破坏缓存） |
| D6（审批范围） | 默认不审批：MCP `outward` 清单默认为空，内置工具都不算对外；只有主人点名的工具在无人值守时被拒绝并引导先问主人 | 4.1、阶段 3 | 完全取消审批 |
| D7（工具收窄） | codemode 是短命的执行壳：`{description, code, timeout_s}`，超时上限 home 10 分钟、worker 2 小时；worker 直接阻塞跑；更久的事走 `monitor --on-exit` / worker / automation；保留 probe | 第二次修订、2.1、阶段 3 | 脚本做成可转后台的运行单元（同日上午的工具形态修订；规模未估，阶段 C 风险最大） |
| D8（上下文） | 模型自管上下文，用命令 `komo context`；自动压缩只兜底 | 4.7、阶段 2 | FreeHand 文件式：直接改 transcript 文件，要做双向映射，工作量中到大 |
| D9（bot 交接） | bot 之间 question / handoff，只在同一个 Gateway 内 | 7.7、阶段 8 | 跨机器（已定不做） |
| D10（边界） | 借鉴 OpenAI 那篇：沙箱档位、单停一个 bot、凭证只在 Gateway 侧用 | 2.3、阶段 3、8 | 模型自动审查、远程 harness、受管代理白名单（不跟） |
| D11（自维护） | 主动看看与 Tidy-up 进第一版，都照 Orca；Tidy-up 自动合并 / 退休 / 下放，不逐条问（主人 2026-12-05 定）；SOUL 只有主人要求才改 | 7.8、7.9、阶段 5d | 整理全部先问 |

D4 的实现说明：脚本里的 shell 跑在 `dev` 容器里，容器内没有 `hindsight` CLI，所以命令是 `komo memory recall`（Gateway 代理到 Hindsight 的 recall 接口），用它统一作用域标签、重排下限和服务地址。要直接用 `hindsight` CLI，需要在容器里装好它，并把作用域约束写进提示，不推荐。

### 11.2 默认假设（尚未拍板，按推荐写入）

| # | 默认 | 换另一选项时要改哪里 |
|---|---|---|
| Q4 项目规范注入 | 保留并钉住；规范变更走下一条输入 | 不注入：删 `project` 段，提示里加一句"仓库里有 AGENTS.md 就先读" |
| Q5 唤醒限额 | pending ≤ 20、最短 60 s、最远 30 天、唤醒起的 Run 里登记 ≤ 48/天 | 只改常量与测试 |
| Q6 看图 | 保留 codemode `tools.read` | `komo attach`：bash 收集 `KOMO_ATTACH_DIR`（+120 行），之后可删 read |
| Q7 回复方式 | 最终文本即回复；唤醒轮回 NO_REPLY 保持静默 | `komo reply`：要新增命令和"漏回 / 重复回复"检测 |
| ~~Q9 classic 长期保留~~ | 已定不保留，也不做回退开关（主人 2026-12-05） | — |
| Q10 macOS 写保护 | 接受脚本里的 shell 能改 komo 状态（AGENTS.md 已承认） | 加 `pre_bash` hook（Q12），或配 macOS sandbox-exec |
| Q12 `pre_bash` hook | 不做 | +150～200 行；会改变 AGENTS.md"无 Policy"这条结构规则 |
| Item 状态 | 存储状态不加新值，展示状态读出来 | 显式存 needs-you / in-progress：`MatterState` 加两个值，改状态机并做迁移（+200 行），CLI 校验更直接 |
| 独立工作区 | `--worktree` 可选，默认关 | 默认开：派代码 worker 时自动建 worktree，需要判断"是不是代码任务"，建议由 `--contract` 声明 |
| Hindsight bank | 单 bank + 作用域标签 | 多 bank：retain / recall 按作用域选 bank，去掉标签过滤；迁移按作用域分流 |
| 撤销（UI） | 不做（9.2） | 做：快照落盘、`POST /v1/runs/{id}/revert`，+300 后端 / +80 UI |
| 记忆页 | 薄页面调 Gateway 代理（9.3） | 直接跳 Hindsight 自带 UI（:9999）：记忆页只剩一个链接，−1.2k TS；但 :9999 不经 komo 的登录，远程访问要另做反代鉴权 |

### 11.3 风险

| 风险 | 影响 | 缓解 |
|---|---|---|
| 模型不主动查记忆 | 失去"以前说过的"连续性（内置约定 0 条，影响主要在 reference 线索） | 阶段 5 端到端专测；A/B 对比；不行就切预取备选 |
| 短提示后模型行为退化（规则背后有实测依据，如整份打印日志） | 轮数/成本上升 | meter 让模型看到成本；中段截断兜住大输出；A/B 数据，lean 明显更差就停在阶段 6 前 |
| 无人值守时被点名的工具被拒 | 对外动作要等主人答复后的那一轮才做 | 报错写明下一步 `komo item ask`；答复唤醒的那一轮直接调用，不用再审一次 |
| 交互 Run 里脚本中断后模型重跑导致重复外发 | 重复消息 | 已执行清单标 `← 对外`；被点名的 outward 调用无人值守时不执行 |
| 唤醒自激（含 bot 之间互相叫醒） | 成本失控 | 6.4 限额 + `komo agent pause`（不做成本上限） |
| 模型自己编辑上下文删错 | 丢掉还要用的信息，或请求被 API 拒 | 校验配对、保护最近 2 轮；API 拒收退回上一个 head；trace 里原文还在 |
| Tidy-up 误删 MEMORY | 丢掉主人的规则 | 主人的决定、长期用语、无日期的行不能动；一次最多移走 1/4；被移走的进 archive 并记原因，可恢复；连续失败自动关 |
| Hindsight 不可用 | recall 失败、retain 积压 | retain 失败游标不前进（下一拍重试）；recall 报"连不上"不拦 Run |
| Hindsight 提取用 sonnet 经 magpie | 1h 缓存写溢价（运维记录：主人 12-02 决定保留） | 不改 |
| 删 komo-memory 后发现缺能力 | 回不去 | 5a/5b 拆开；5b 前 `aux.db` 保留 30 天；迁移可重跑（幂等键） |
| CLI 前提（D1）将来不成立 | 远程执行时 komo 命令不可用 | 见 11.1 D1 备选 |

### 11.4 未核实

- Hindsight `reflect` 接口与 `context`/`timestamp` 字段名按 1.2.1 文档记忆，适配器里未用过，实施时用 `against_a_real_server` 测试确认；
- 内置记忆条数取自 homelab `komo memory list --full`（2026-12-03），迁移前重查；
- `subagent_prompt` / `InvocationContext::Delegated`（`prompt.rs:376`）是否还有调用方未追查；
- 新增行数参照同类文件估算，误差 ±30%。
