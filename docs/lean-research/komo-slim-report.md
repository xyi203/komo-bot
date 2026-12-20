# komo 精简方案：bash + codemode 两工具形态

对象：`/Users/xyi/01-code/komo-bot`，HEAD `e6034ad5`（2026-12-02）。只读调研，未改代码。
背景：`docs/lean-research/komo-modes-report.md`（上一份 Code/Shell 模式评估）。
行数都用 `wc -l` 实测，本机没有 tokei；Rust 文件内联了 `#[cfg(test)]`，所以数字里包含单元测试。

---

## 结论

1. **"等某件事完成再继续"的机制在 komo 里已经有了，不用新造。** `task` 和 `monitor` 本来就不阻塞：
   工具立即返回，之后 runtime 把结果或事件作为一条内部输入交回会话（`task.result`、`monitor.event`），
   并起新的一轮（`harness/orchestration/report.rs:1-30`、`docs/monitor.md` §2）。后台 bash 结束时的附注
   也走这条路。所以"改成命令 + 唤醒"要做的是两件事：
   - **调用入口**从"工具任务里的编排分支"（`harness/tool.rs` → `orchestration::{task,monitor}::run/start`，
     需要 `Cx`）搬到"Gateway HTTP 处理函数里的一次 engine 提交"；
   - **新增唯一缺的一种唤醒：定时唤醒**（`komo wake --at/--after`）。durable runtime 已有
     `sleep_until`（`durable/runtime.rs:125`），可以直接实现。
   交回格式统一成一个 `[唤醒 …]` 抬头即可。工作量中等，主要花在把编排逻辑从 `Cx` 上剥下来和重写测试。
2. **工具去向：** read、rg、write、edit 在模型的工具表里消失。其中 `read` / `edit` **先降为
   codemode 内的 `tools.*`**（exposure 改成 Codemode，零删除、可回退）；`rg`、`write`、`then_run` 删除。
   `task`、`monitor`、`monitor_stop`、`komo` 四个工具删除，改成 `komo <子命令>`。
   MCP 不变，仍然只在 codemode 里调。
   保留 `read` 的原因：codemode 的嵌套结果能带图片（`harness/codemode.rs:219-260`），这是两工具形态下
   模型看图唯一不用新造的通道。
3. **提示从现在约 1.5–2k 字的规则（`context/prompt.rs` 的 `rules` + `SELF_BLOCK` + `RESTART_NOTE` +
   `TASK_MODE_BLOCK`）换成一段约 200 词的环境描述**。meter 作为每轮的宿主附注 entry，复用 nudge 的
   追加点（`generation.rs:340-349`）。
4. **规模估计**：可删 ≈ **9–10k 行**（含内联测试；若记忆改为文件，komo-memory 还能再删约 13k 行，这项要主人决定），
   另有约 3–4k 行测试需要改写；新增 ≈ **2.3–3k 行**（含测试）。
5. **最大的风险与待决点**（详见第七节）：
   - 2026-11-10 主人曾因"命令执行处不一定有 komo、不一定连得到 Gateway"否决过 CLI 方案
     （`docs/tasks.md` §4.4），这次方向相反，需要确认那个前提已不成立；
   - 外发确认在 bash 面前本来就不设防（`docs/confirm.md` §1），只能继续保证 MCP 这一侧不漏；
   - 记忆是保留 komo-memory，还是改成 MEMORY.md 文件。

6. **Freehand 式 loop（第八节）**：单循环和每轮重写 transcript 不适合 komo，因为 komo 是多会话常驻服务，
   靠 durable 做跨会话原子提交。可以借鉴的有四点，合计约 −1.5～−2k 行：
   - unsafe 工具的"补错误结果"komo 其实已经在做；
   - 可删 codemode 嵌套重放；
   - 工具输出改成中段截断，并附上 bash 能直接读的路径；
   - 出错修复统一成 `[komo]` 附注。

   **建议保留效果三明治、确认和 probe**。放弃嵌套重放的代价是交互会话里可能重复外发，需要主人拍板（Q11）。

---

## 一、现有工具的去向

工具在 `crates/komo-gateway/src/service/mod.rs:372-416` 装配，实现在 `crates/komo-tools/src/tools/`。

| 现工具 | 文件（行） | 去向 | 理由 |
|---|---|---|---|
| `bash` | `bash.rs`（1114） | **保留（顶层工具之一）** | 已满足 Freehand 的要求：模型自定 `timeout_secs`、长命令自动转后台、bwrap 只读挂载数据目录。新增两个环境变量：`KOMO_CALL`（工具调用 id，供 CLI 生成请求键）和 `KOMO_ATTACH_DIR`（可选，见第七节 Q6） |
| `codemode` | `codemode.rs`（225）+ `codemode/`（2998） | **保留（顶层工具之二）** | 已有沙箱、嵌套持久化和重放，定位见第三节 |
| `read` | `read.rs`（971） | **codemode `tools.read`**（第 1 阶段）；第 5 阶段按使用数据决定是否删除 | 能读图片（`read.rs:205`），嵌套结果会带回图片；带版本的读取供 `edit` 核对。纯文本读取在 bash 里用 `sed -n`/`cat` 即可 |
| `edit` | `edit.rs`（894） | **codemode `tools.edit`**（同上） | 多处修改和版本核对，用 bash 跑 python 替换时没有这层保护。不过 Freehand 的做法就是 bash 改文件，删不删看数据 |
| `write` | `write.rs`（590） | **删除** | 用 bash heredoc 或 `tools.edit` 代替。它唯一独有的是对 komo 状态的写保护，而 bash 在 Linux 上靠 bwrap 已经有这层保护（`bash.rs:141-190`）；macOS 上没有 bwrap，见风险 |
| `rg` | `rg.rs`（1518） | **删除，直接用 bash 跑 `rg`/`grep`** | 当初单列是因为计划可以并发、可重跑（`docs/tasks.md` §4.4）。这在 bash+codemode 形态下不再成立：并发由 codemode 的 `Promise.all` 承担 |
| `then_run` | `fusion.rs`（511） | **删除** | 只有 edit/write 用它；codemode 里本来就不支持（`codemode.rs` 文档），脚本可以自己排顺序 |
| `task` | `task.rs`（635） | **`komo task start/send/status/list/stop`** | 见第二节 |
| `monitor` / `monitor_stop` | `monitor.rs`（365） | **`komo monitor start/stop/list`** | 见第二节；`list`/`stop` 已有 CLI（`crates/komo/src/main.rs` 的 `MonitorCommand`） |
| `komo`（记忆/目标/定时/会话/任务清单/介入） | `komo.rs`（1459） | **`komo memory|goal|area|session|task|intervention …`** | 业务函数已与 HTTP 共用（提交 `a4b1981d`），CLI 本来就是这些路由的客户端。缺的子命令有：`memory add/forget`、`task list`。身份通过 `KOMO_SESSION`/`KOMO_RUN`/`KOMO_CALL` 传递 |
| MCP 工具 | `tools/mcp.rs`（418） | **不变：codemode `tools.<ns>.*`** | 默认 exposure 就是 Codemode；无人值守 Run 里对外工具被提升为 Direct 的例外，见第三节 |
| 资源入口 `skill://` `tool://` `artifact://` | `resources.rs`（876） | **大部分删除**；`tool://codemode/doc` 改为 `komo doc codemode` 或 codemode 的 `describeTool` | 只有 read/rg 解析这些入口。skill 和 artifact 都对应真实路径，提示里直接给出目录即可 |

在 codemode 里，`NOT_IN_SCRIPTS`（`codemode.rs:21`）只剩 `["codemode"]`（防止脚本递归调自己）。
`task`/`monitor` 从工具表里消失后不必再拦。脚本里如果用 `tools.bash({command:"komo task start …"})` 派任务，
那次调用按 bash 嵌套调用落账：unsafe，不重跑，结果不明时由模型判断。语义和顶层 bash 一致，可以接受。

---

## 二、task / monitor / monitor_stop 改成命令 + 运行时唤醒

### 2.1 命令形态

```text
komo task start --title T [--model m] [--effort e] [--fork] [--contract schema.json] [--again]  < prompt.md
    → "已派出 #12「T」。做完会唤醒你，这一轮可以结束。"
komo task send 12 [--contract …] < followup.md        # 追加指令（steer / followUp，规则同现在的 task_id）
komo task status 12 | task list [--all] | task stop 12
komo monitor start --title T [--timeout 30m] [--resume-after-restart] -- '<script>'
    → "已开始监听 #3f2a。每出一批 stdout 会唤醒你。"
komo monitor stop 3f2a | monitor list [--all]
komo wake --after 20m | --at 2026-12-04T09:00+08:00  [--note "看发布是否完成"]
    → "已登记唤醒 #w7（12-03 14:22）。"
komo wake list | wake cancel w7
```

- 命令和 Orca 的对应关系：`worker-start/send` ↔ `task start/send`；`automations create --by` ↔ `wake --at/--after`；
  `automations create --on <event>` ↔ 隐式唤醒（task 结束、monitor 事件、后台 bash 结束），不必另登记。
  不提供 `wake --on task:12`，否则同一件事会被唤醒两次。
- prompt 从 stdin 读，避免 shell 引号问题；`--contract` 读 JSON 文件。
- 输出两行：第一行是人能读懂的回执，第二行是 `handle=12` 这样便于脚本解析的行。

### 2.2 durable 层怎么登记

**入口：** 新增 `POST /v1/tasks`、`POST /v1/tasks/{h}/inputs`、`POST /v1/monitors`、`POST/GET/DELETE /v1/wakes`，
放在 gateway `http/v2/`，现有 `tasks.rs`（76）和 `monitors.rs`（111）只读。CLI 用 `connect`（不用 `connect_or_start`，
避免 bash 里意外拉起一个 Gateway；`crates/komo/src/connect.rs:50`）。

**调用方身份与校验（在同一次 engine 提交里完成）：**
- 请求头带 `KOMO_SESSION`、`KOMO_RUN`、`KOMO_CALL`；
- 处理函数核对：`KOMO_RUN` 是该会话 `komo.live.run` 的当前 Run（`harness/live.rs`），否则拒绝，回"调用方 Run 已结束"；
  任务会话里不许再派任务（沿用 `orchestration/mod.rs` 的规则）。
- **请求键：** `cli:{run}:{sha256(规范化请求体)}`。同一个 Run 里同样的命令重跑会去重，返回原来的句柄；
  带 `--again` 时在键里加上 `KOMO_CALL`，强制新派。不用 call id 作主键，是因为 bash 结果不明时模型会重跑命令，
  而重跑会拿到新的 call id，造成重复派发。

**派任务：** 把 `orchestration/task.rs` 的 `spawn`/`follow`/`status`（`:142`、`:339`、`:637`）从
`Cx`（工具任务上下文）改成 `fn(tx, Caller, Request, RequestKey)`。锚任务 A、子 conversation C、
`komo.task` document 和第一条输入照旧在一次提交里建出来。`report.rs` 的交回逻辑**一行不改**：
它本来就挂在子 Run 收尾上，与发起方是不是工具无关。

**监听：** `monitor.rs` 的 `register_in_tx`（`:333`）和 `finish_in_tx`（`:273`）已经与工具无关，直接复用。
删除工具三明治专用的 `start`/`resume_start`/`abort_start`/`stop`/`resume_stop`/`abort_stop`/`own_record`/`stopping_record`
（`:366-645`），改成"登记 → 提交后调 `OrchestrationHooks::start_monitor`"。
起进程仍由 `GatewayMonitorRunner` 负责（`background/monitor_runner.rs`，890 行，不动）。
重启对账 `Harness::reconcile_monitors` 不变。

**定时唤醒（唯一新增的机制）：**
- conversation 级 document `komo.wakes`：`{id, due_ms, note, created: {run, call, at}, state: pending|fired|cancelled}`；
- 登记时在同一次提交里建一个 background 所有权的 durable 任务 `komo.wake`（与锚任务同类，不挡 idle）。
  它只做一件事：`rt.sleep_until(due_ms)`，然后提交一次：把 document 标为 `fired`，并 submit 内部输入
  `wake.fire`（请求键 `wake:{id}`）；
- `wake cancel` 在同一次提交里写 `cancelled` 并 abort 该任务；fire 提交里先核对 state 仍是 pending；
- **重启：** durable 任务从 checkpoint 恢复，重新 `sleep_until`；如果已过期，立即触发；请求键保证只交回一次。
  不需要另写对账代码。

### 2.3 唤醒 entry 的内容

所有唤醒共用一个抬头，正文沿用各自现有的格式：

```text
[唤醒 #w7 · 定时到点] 登记于 12-03 14:02（Run 88，komo wake --after 20m）
备注：看发布是否完成
（不值得转告就整段只回 NO_REPLY）

[唤醒 · 任务 #12「排查 X」已完成 · 6 轮 · 4m12s]
<任务最后的回复>

[唤醒 · 监听 #3f2a「CI」 · 3 行]
<行…>
```

- entry kind 新增 `wake.fire`，加进 `confirm.rs:30` 的 `UNATTENDED_INPUTS`。`task.result` 和 `monitor.event` 本来就在里面。
- 抬头里带上"登记于哪个 Run、哪条命令"。理由：被唤醒的那一轮可能离登记时已经过了很多轮，甚至经历过压缩，
  模型需要知道当初为什么登记。这对应主人要求的"附上为什么被唤醒"。
- 宿主忙时按现有的插话规则处理（`submit_interjecting`）：在下一个工具边界并进当前 Run，否则排队。

### 2.4 与 checkpoint / 重放的配合

| 窗口 | 现在（工具形态） | 新形态 |
|---|---|---|
| 派发提交前崩溃 | 工具任务从 checkpoint 重来 | bash 调用记为结果不明，模型重跑，请求键去重 |
| 派发提交后、bash 返回前崩溃 | 工具任务三明治保证"已派出"被落账 | bash 结果不明；重跑同一命令时请求键命中，返回同一个句柄 |
| 子任务收尾和交回 | `report.rs` 原子完成 | 不变 |
| 定时唤醒 | 无 | `komo.wake` 任务 + 请求键，重启后重新 sleep |
| codemode 里嵌套 `komo …` | 不允许（NOT_IN_SCRIPTS） | 嵌套 bash 子调用逐次持久化，重放时不再执行，原样回放结果 |

净效果：编排不再出现在工具 plan 里（删掉 `Operation::Task/Monitor/MonitorStop` 分支，`harness/tool.rs` 里有一个分支），
幂等由"请求键 + engine 一次提交"保证。

### 2.5 无人值守 Run

- 由唤醒起的 Run，第一条输入是 `wake.fire`、`task.result` 或 `monitor.event`，按 D1 一律算无人值守（`docs/confirm.md` §3）。
  对外 MCP 调用照现规则走确认。
- **防自激：** 一轮唤醒里模型可能又登记唤醒，形成无限循环。加两条硬限制：每个会话同时 pending 的唤醒数 ≤ 20；
  最短延迟 60 秒。此外 `wake.fire` 起的 Run 里再登记唤醒，计入一个按天的上限（建议 48/天/会话），超出时拒绝并在回执里写明。
  这些数值待主人定（Q5）。
- 任务会话、Cron 会话里登记的唤醒，被唤醒的一轮回答按现规则交回（任务会话交回父会话，NO_REPLY 不交回，
  见 `docs/monitor.md` §2"任务会话里也能挂"）。
- 删除会话时，同一次提交里把 `komo.wakes` 全部标为 `cancelled`，并 abort 对应的 `komo.wake` 任务（与监听的删除规则一致）。

---

## 三、codemode 的定位

**定位：** 需要编排的事交给 codemode：多次调用的并发、在脚本里筛选输出、调 MCP、看图片。
shell 能做的直接用 bash。

**仍然调用的 `tools.*`：**
- `tools.bash`：脚本里跑命令，包括 `komo …`；
- `tools.read`、`tools.edit`：第 1 阶段起只在脚本里出现，第 5 阶段看数据决定是否删除；
- `tools.<mcp>.*`：外部服务（devops、飞书等），exposure 不变；
- 不新增 `tools.memory` 或 `tools.web`：记忆和网络都走 `tools.bash("komo memory …" / "curl …")`。
  理由是两套入口会让提示里出现两种说法；`komo` 工具在 11-10 被做成独立工具，正是为了只保留一种说法
  （`docs/tasks.md` §4.4）。

**NOT_IN_SCRIPTS：** 仍然需要，但只剩 `codemode` 一项。
`prepare` 字面拒绝这一项（`codemode.rs:17-21` 的理由仍然成立：避免脚本跑到一半才失败，而前面的副作用已经发生）。

**外发确认怎么保证不漏：** 先说明边界，`docs/confirm.md` §1 已经写明 bash 不在保护范围内，现在和改造后都一样，
确认只覆盖声明了 `outward` 的工具，也就是 MCP。只有 bash + codemode 时，还剩两条路径：

1. **codemode 嵌套的对外调用**：无人值守时直接拒绝（D5，`confirm.md` §2），这一点不变；
2. **顶层直接调对外工具**：现在 `harness/hooks.rs:197` 在无人值守时，会把 outward 的 MCP 工具提升为 Direct，
   放进工具表，这样模型可以在顶层调用并等确认卡（`harness/tool.rs:565`）。

   **建议保留这条提升，作为"只有两个工具"的唯一例外**：只在无人值守 Run、且挂了 outward 工具时出现。
   这样确认路径零改动，不会漏。
   如果不想要这个例外，替代做法是"确认即唤醒"：codemode 里的 outward 调用不再直接拒绝，而是发确认卡，
   脚本收到 `ToolError("待确认 #c3，答复后会唤醒你")`；操作者同意后，Gateway 执行**已批准的那份 ExecutionPlan**，
   并以 `wake.fire` 把结果交回会话。这样语义更统一，但新增约 400 行，还要重写 confirm 测试，见 Q3。
3. **`komo` 子命令本身**：都是对 komo 自身状态的操作，没有对外发消息的动作。如果以后加 `komo reply`
   （回复当前线程）：回复是发给来源对端的，不算对外，不纳入确认。

**必须补的测试：** 在两工具形态下跑 `tests/cron/confirm.rs` 和 `harness/tests/confirm.rs`（262），
断言无人值守 Run 的工具表 = `bash` + `codemode` + 已声明 outward 的 MCP 工具，且嵌套 outward 调用被拒绝。

---

## 四、可整删 / 大幅缩减的模块

行数是现文件的实测；"删"是预计净删除量。

| 模块 | 位置 | 现行数 | 预计净删 | 删后风险 |
|---|---|---|---|---|
| 文件工具 rg / write / then_run | `tools/rg.rs`、`write.rs`、`fusion.rs` | 1518+590+511 | **−2600** | 不能并发只读搜索，由 codemode 补；macOS 上 bash 没有 bwrap 时，komo 状态会失去写保护 |
| read / edit（第 5 阶段，看数据） | `tools/read.rs`、`edit.rs` | 971+894 | 0（第 1 阶段）/ **−1800**（若删） | 失去图片通道和版本核对；删 read 前必须先有 `komo attach`（Q6） |
| 资源入口 | `tools/resources.rs` + `kernel types/resource.rs` 的一部分 + hooks 里的挂载 | 876 | **−600** | `tool://` 虚拟文档要换个出口 |
| 编排工具和 komo 工具 | `tools/task.rs`、`monitor.rs`、`komo.rs` | 635+365+1459 | **−2459**（CLI 那边新增见第五节） | komo 业务规则只剩 HTTP 一个入口；路由和 KomoService 本来就共用 |
| 编排的工具三明治 | `harness/orchestration/{mod,task,monitor}.rs` | 602+650+645 | **−600**（剥 `Cx`、`Reply`、`guarded`、`resume_*`/`abort_*`） | 幂等保证从工具 plan 换成请求键，需要新测试覆盖 |
| 编排测试 | `harness/tests/orchestration.rs` | 2256 | 改写，净 −800 | 测试覆盖的过渡期 |
| 基础规则段、按工具的规则、SELF_BLOCK、RESTART_NOTE、MCP 服务器段 | `komo-agent/src/context/prompt.rs` | 418 | **−300**（保留 project_block 和契约段，见 Q4） | 规则背后有实测依据（例如 sed 读行范围、整份打印日志），删掉后这些问题可能回来。meter 和 Freehand 的理念是让模型自己看成本、自己调整；用第 6 阶段的 A/B 验证 |
| `subagent_prompt` / `InvocationContext::Delegated` | `prompt.rs:362-398` | ~40 | −40（先确认没有调用方） | 低 |
| 每轮记忆召回 | `gateway hooks/recall.rs` + `komo-agent context/memory.rs` 的渲染 + `runtime durable/memory.rs` 的注入投影 + 测试 | 278+911+668 中的约一半 | **−1100～−1300** | 约定类记忆（"以后都…"）不再自动生效，要靠模型主动 `komo memory search` 或读 MEMORY.md，见 Q2 |
| 整个 komo-memory（仅当记忆改为文件） | `crates/komo-memory/src` + gateway background/memory + tests/memory | 12918+87+… | **−13000+** | 失去提取、确认、作用域、遗忘；目标/领域（matters）也在这个 crate 里，必须先拆出去 |
| 压缩经济账 | `komo-kernel/src/compaction/economics.rs` 及 plan/setup/config 的接线 | 728 | **−600** | 文件头已经写明 2026-10-16 后 `horizon` 恒为 None，按账压缩的那条路径是死代码（`economics.rs:7-9`），实际只剩"缓存已冷"和"窗口保护"两条。换成约 80 行的阈值规则即可，风险低 |
| skills 段注入 | `gateway hooks/sections.rs` 的 skills 部分 | 小 | −50 | skills 不再进系统提示，模型自己 `ls` 目录；可能少用 skill |
| tool 输出衰减（decay） | `generation.rs:383-399` 等 | — | **不删** | 上下文仍由宿主管理（本方案不做模型自管上下文），衰减和窗口保护都还需要 |
| 重复调用提醒 nudge | `generation.rs:338-349` | — | **不删** | 便宜，而且是 meter 的追加点 |

**合计（不含 komo-memory 整删）：** 实现约 −8.5k，测试改写净 −1.5k，总计约 **−10k 行**。

---

## 五、新增部分的规模

| 项 | 位置 | 估计 |
|---|---|---|
| CLI 子命令：`task start/send/status/list`、`monitor start`、`wake *`、`memory add/forget`、`doc` | `crates/komo/src/`（新建 `orchestrate.rs`） | 600–800 |
| HTTP 路由和请求类型：`POST /v1/tasks…`、`/v1/monitors`、`/v1/wakes`；调用方身份校验 | `gateway http/v2/`、`kernel protocol/http.rs` | 400–500 |
| 编排入口从 `Cx` 改成 `(tx, Caller, Request, Key)` | `harness/orchestration/` | 计入第四节的净删 |
| 定时唤醒：`komo.wakes` document、`komo.wake` 任务、`wake.fire` entry、attended 表、删会话级联 | `harness/orchestration/wake.rs`（新） | 300–400 |
| 唤醒测试（登记、触发、取消、重启恢复、去重、防自激、删会话） | `harness/tests/wake.rs` + `gateway tests/wake/` | 500–700 |
| meter：每轮一条 `komo.meter` 宿主附注 entry | `generation.rs` 在 prepare 里组装；累计值放 `komo.live.run`（与 `rounds`/`tokens` 同处，`live.rs:62-65`） | 120–180 |
| 价格表：`[models.<alias>] price = {input, cached_input, cache_write, output}`（USD/百万 token），未配置就不显示成本 | `komo-config`、`kernel types/model.rs` | 100–150 |
| `RunBudget.max_cost_usd` | `harness/hooks.rs:101` | 40–60 |
| meter / 价格测试 | `harness/tests/generation.rs` | 200–250 |
| 短提示（~200 词）和装配开关 | `context/prompt.rs` | 60–80 |
| bash 新增 `KOMO_CALL`（以及可选的 `KOMO_ATTACH_DIR` 收集） | `bash.rs:527-540` | 30（+120） |
| **合计** | | **≈ 2.3k–3.0k** |

**meter 格式**（对应 Freehand 的 `status_line`，`runtime/agent.py:1575`）：

```text
[komo] turn 7 | context 48,210 / 200,000 | in 312,400 (cached 280,100, written 21,300) out 9,820 | $0.41 | 6.2 min
```

- 何时追加：每轮模型回复之后、下一轮 prepare 时追加一条 user 角色的宿主附注（带 `komoOrigin = host`），
  与 nudge 同一种写法（追加，不改前缀）。
- 数据来源：`TokenUsage`（`kernel types/model.rs:356`）的累计值放进 `komo.live.run`，重启后不重置；
  context 取 `compaction/state.rs:28` 的 `last_context_tokens`。
- 成本只按 entry 里已提交的 usage 算，所以重放是确定的。
- 走 magpie 时 cache_write 一律按 1h 写入计价（记忆 `magpie-forced-1h-cache`），价格表要按 1h 写入价配置。

**提示草稿**（约 200 词，只描述环境，不立规则）：

```text
你是 komo，跑在用户自己机器上的常驻助手。工作目录 {cwd}。
工具：bash 和 codemode（TS 脚本，tools.* 可调 bash、read、edit 与 MCP 服务器 {servers}；用 searchTools 找）。
komo 自己的状态和能力都是命令：`komo --help` 列出全部。常用：komo memory search/add，komo goal …，
komo session search，komo task start（派一个看不到这段对话的后台任务），komo monitor start（脚本每出一行就叫你），
komo wake --after/--at（到点叫你）。
派出去或登记之后，这一轮可以直接结束；事情发生时 komo 会起新的一轮，开头写明为什么叫醒你。
你的身份与长期记忆在 {bot_dir}/SOUL.md、MEMORY.md，需要时自己读、自己改。skills 在 {skills_dir}。
每轮之后 komo 追加一行用量：轮次、上下文大小、token、成本、耗时。
不值得说的唤醒，只回 NO_REPLY。做完了就直接回复，不再调工具。
```

`TASK_MODE_BLOCK`（任务会话"中途没人能答"）是实测得来的约束（`prompt.rs:248-262`），建议压缩成一句保留：
"你是后台任务，没人能回答你；最后一行写 状态：完成 / 受阻：原因"。因为 `report.rs` 按状态行决定交回标题和是否续跑，
这一句删掉会改变行为。

---

## 六、分阶段实施（每步可单独合并、可回退）

每一步都先改 `docs/komo_bot.md` §4、`docs/monitor.md`、`docs/background-tasks.md`（设计文档是权威，AGENTS.md）。
每一步都跑 `cargo test --workspace`（约 10 分钟）+ `cargo fmt --check` + `cargo test -p komo-kernel --features ts`（如果协议改了）。

**阶段 0：Profile 开关（不改行为）**
- 内容：`AgentProfile` 加 `shape = "classic" | "lean"`（serde 默认 classic）。后面每一步都只在 lean 下生效，回退只需改配置。
- 验证：komo-config 解析测试；现有全量测试不变。

**阶段 1：meter + 价格表 + 成本预算（classic/lean 都可开）**
- 内容：`komo.live.run` 累计 usage；prepare 时追加 `komo.meter`；`[execution] meter = true`；`RunBudget.max_cost_usd`。
- 验证：
  - harness 测试：两轮后 meter 文本、累计值正确；重启后不重置（`tests/recovery.rs` 新增用例）；超出成本时以 `budget` 收尾；
  - 请求体快照：meter 在 tool_result 之后，不破坏 tool_use/tool_result 配对；
  - 端到端：本机 Gateway 跑一个 3 轮任务，对照 `komo run inspect` 的 usage 和 meter 是否一致。

**阶段 2：短提示 + 去掉每轮召回（lean）**
- 内容：lean 下 sections 只出短提示（含任务模式那一句）；`context_entries` 跳过召回，revoke 核对保留，直到老会话里的召回块全部失效。
- 验证：
  - `context/tests.rs` 段快照：系统提示 < 400 token；
  - `hooks/tests.rs`：lean 下不出现 `komo.memory.recall`；classic 不变；
  - 端到端：lean Agent 问"有哪些定时任务"，模型应该用 `komo goal list` 回答。

**阶段 3：read / edit / rg / write 降为 codemode（lean）**
- 内容：lean 能力面的工具表只有 `bash`、`codemode`；read/edit 在执行器里按 Codemode 暴露；rg/write 不挂。
  `executor::definitions_for` 的无人值守提升保留。
- 验证：
  - `executor/tests.rs`：lean 下 `definitions_for(true)` = {bash, codemode}，`definitions_for(false)` 另外加上 outward MCP 工具；
  - `harness/tests/codemode.rs`：脚本里 `tools.read` 读 png 能带回图片；
  - `tests/cron/confirm.rs` 在 lean 下跑一遍。

**阶段 4：编排改命令 + 定时唤醒（lean 先用，classic 的工具暂时保留）**
- 4a：把编排入口从 `Cx` 改成 `(tx, Caller, Request, Key)`，工具路径改为调用新入口（行为不变）。
  - 验证：`harness/tests/orchestration.rs` 全绿，不改断言。
- 4b：HTTP 路由 + CLI + `KOMO_CALL`。
  - 验证：gateway 测试覆盖派任务后交回父会话、同键去重、非当前 Run 被拒、任务会话里不许派任务；
    `tests/monitor/` 用 CLI 跑一遍现有用例。
- 4c：`komo wake` + `wake.fire`。
  - 验证：新增 `tests/wake.rs`，覆盖到点触发、取消、重启后过期立即触发、只交回一次、pending 上限、删会话级联、
    唤醒起的 Run 是无人值守。
- 端到端：lean Agent 执行"20 分钟后看一下 CI"，到点被唤醒并转告；执行"派个任务排查 X"，任务完成后父会话被唤醒并转告；
  期间重启 Gateway 一次。

**阶段 5：删除（只在 lean 已经稳定运行 ≥ 2 周后）**
- 内容：删 `task`/`monitor`/`monitor_stop`/`komo` 工具和 classic 下的规则段；删 rg/write/fusion/resources；
  经济账换成阈值；根据 codemode 内 read/edit 的使用统计，决定是否保留。最后删 `shape` 开关，只剩 lean。
- 验证：全量测试；`cargo tree -d`；`cargo build --timings` 记录；端到端回归（对话、派任务、监听、Cron、确认卡、MCP、看图）。

**阶段 6：A/B**
- 内容：同一组真实任务（约 10 个，取自近期会话）分别在 classic 和 lean 下跑。
- 验证：比较轮数、token、成本、成功率，结果写进 `docs/komo_observation.md`。如果 lean 明显更差，停在阶段 5 之前。

**回退点：** 阶段 0–4 只需把 `shape` 改回 classic。阶段 5 是唯一不能靠配置回退的一步，只能 git revert，所以放在最后，而且要有数据支撑。

---

## 七、需要主人决定的点

- **Q1 CLI 的前提是否已变：** 2026-11-10 主人确认过"命令执行处不一定有 komo、不一定连得到 Gateway"，并因此把 CLI 改成了 `komo` 工具
  （`docs/tasks.md` §4.4、`tools/komo.rs:4-6`）。现在 bash 都在 Gateway 本机执行（bwrap 本地包装，`bash.rs:141`），
  所以目前成立。但如果计划做远程或容器执行环境（`roadmap-muse.md` P5），`komo` CLI 就得能在那边连回 Gateway，需要令牌下发。
  需要确认：这个方向是否接受，以及以后上远程执行时怎么办。
- **Q2 记忆：** 三选一。
  - (a) 保留 komo-memory，只去掉每轮召回，模型用 `komo memory search/add`；
  - (b) 改成 SOUL.md/MEMORY.md 文件，komo-memory 的提取、召回整体下线（约 −13k 行，但 matters/目标要先拆出来）；
  - (c) 两者并存：文件是身份和长期笔记，komo-memory 只保留检索。

  建议先做 (a)（阶段 2），跑一段时间看模型是否主动查记忆，再决定是否走 (b)。另外，"约定类记忆自动生效"在 (a)/(b) 下都会消失，需要主人接受这一点。
- **Q3 确认的例外：** 无人值守时把 outward MCP 工具提升进工具表，是保留（零改动），还是改成"确认即唤醒"（约 +400 行，形态统一）？
- **Q4 项目规范 AGENTS.md 是否继续自动注入：** Freehand 不注入；komo 现在会注入（`prompt.rs:322`），而且会话中途改动也会补发。建议保留，否则在代码仓库里干活时效果明显变差。
- **Q5 唤醒的防自激限额：** pending ≤ 20、最短 60 秒、48 次/天/会话，这几个数值是否合适？是否允许 `--at` 超过 24 小时（monitor 的上限是 24h）？
- **Q6 删除 read 之后的看图方案：** `komo attach <path>`（写到 `KOMO_ATTACH_DIR`，由 bash 收集成 ToolOutput.images，约 +120 行），
  还是永久保留 codemode `tools.read`？Freehand 的做法是模型改 transcript，komo 没有对应机制。
- **Q7 回复方式：** Orca 是 `bot reply` 显式回复，komo 现在是最终文本即回复。建议不改：唤醒轮靠 NO_REPLY 静默已经够用，加 `komo reply` 会多一个漏回、重复回复的面。
- **Q8 主会话（home）的能力面：** `docs/tasks.md` §4.2/§4.5 规定 home 不给 bash，只给 `task`。两工具形态下 home 至少要有 bash
  才能跑 `komo task start`。是否接受 home 拥有完整的 bash？或者给 home 一个只允许 `komo …` 的受限 bash（11-10 版本被否掉的方案）？
- **Q9 classic 是否长期保留：** 上一份报告引用 Freehand 的结论，这套做法只对前沿模型有效。如果 Agent 会配较弱的模型，阶段 5 就不应删 `shape` 开关。
- **Q10 macOS 上的写保护：** 删 write/edit 后，komo 状态的写保护只剩 bwrap，而 macOS 没有 bwrap。是否接受"macOS 本机开发时 bash 能改 komo 状态"
  （AGENTS.md 已经承认 bash 拦不住）？

- **Q11 是否放弃确定性重放**（第八节 8.2）：建议只放弃 codemode 嵌套重放和 safe 重跑，保留效果三明治、probe 和确认路径。代价是：交互会话里，脚本被打断后由模型重跑，可能重复发出对外调用。是否接受？
- **Q12 是否加用户配置的 `pre_bash` hook**（第八节 8.5）：这会改变 AGENTS.md"无 Policy"的结构性规则，需要主人点头。

---

## 八、按 Freehand 的 agent loop 精简 generation / harness

依据：`docs/lean-research/freehand-harness-design.md` 第 1–7 节。
总的判断：**komo 和 Freehand 的根本差别在于 komo 是多会话常驻服务，Freehand 是单会话进程。**
这件事决定了 durable engine（一次提交跨多个 conversation 原子生效）不能换成"每轮重写一个 transcript 文件"：
任务交回、收件箱插话、监听、唤醒、Cron 和确认都依赖它。
能借鉴的是 harness 里"围绕工具副作用的恢复机制"和"出错提示的写法"，不是存储模型。

| # | Freehand 做法 | komo 现状 | 可行性 | 预计删减 | 风险 |
|---|---|---|---|---|---|
| 1 | 单个 `while True` 循环（约 170 行） | `generation.rs`（1833 行），按 checkpoint 推进 prepare → request → tools → next；每一段都可在重启后从 checkpoint 接着跑 | **不可行（整体）**；局部可以收：预算检查在 `generation.rs:423-456`、`:792-808`、`:876-903`、`:1151-1188` 写了 4 遍，可合并成一个函数；经济账删掉后，`wait_for_compaction` 和后台压缩的分支会变简单 | −250～−400 | 把 checkpoint 状态机改成循环，等于重写 durable 任务模型，牵连 inbox（1036）、submit（550）、live（406）和全部 harness 测试（10.8k）。收益和风险不成比例 |
| 2 | 每轮落盘；崩溃时给没有结果的 tool call 补错误结果，不做确定性重放 | **unsafe 工具其实已经是这种做法**：意图提交后崩溃 → 记为 `uncertain`，附上 `.partial` 末尾各 2 KiB，交给模型判断（`harness/tool.rs:27-31`）。真正属于"确定性重放"的只有三块：①safe 工具重跑（read/rg，lean 下基本消失）；②codemode 嵌套重放（`nested.rs` 433、`harness/codemode.rs` 789 的一部分、`komo.nested` document）；③probe：子进程在重启后还活着时继续等它（`tool.rs:1033-1100` + `tests/probe.rs` 469） | **部分可行**：①随 read/rg 降级自然消失；②可以删，改成"脚本被打断 → 整段记 uncertain，附上已完成子调用的清单"；③**建议保留** | ① −150；② −900～−1200（含 `tests/codemode.rs` 的重放部分）；③ 不删 | 见 8.2 |
| 3 | 修好协议再追加 `[harness] …` 提示，不在提示里预写规则 | 已有：重复调用 nudge（`generation.rs:338`）、溢出恢复、空回复超时、续写（`entries::CONTINUE`）、确认被拒或超时的结果正文、后台命令结束附注。缺：图片被拒后剥掉图片、reasoning 签名失效后剥掉 reasoning | **可行**：统一成一种 `komo.note` 宿主附注（`[komo] …`），meter 也走这一种；补上图片和 reasoning 两种修复 | 净 ±0（统一约 −80，补两种修复约 +120） | 低。附注是追加的 user 消息，不改前缀；注意同一轮里多条附注要合并成一条（Freehand 的 `flush_notes`），否则多出来的 user 消息会打断缓存 |
| 4 | 工具输出完整写入文件；返回时超长截掉中间，附上路径 | 已经写盘（`tool-output/{conv}/{task}/{attempt}/`，`tool.rs:1385` `commit_output`）。投影在 `kernel/projection.rs`（941）：full 视图在 30 KiB / 2000 行以内给全文，超出只给**开头 2 KiB**，附上 `artifact://` 引用；另有 decayed 视图 | **可行，改动小**：full 视图改成"头 + 尾"中段截断（Freehand 用 40k 字符，komo 可以用 30 KiB），引用改成 bash 能直接 `sed`/`rg` 的**绝对路径**（数据目录在 bwrap 下只读挂载，可以读）。删掉 `artifact://` 之后 resources 的删减已计入第四节 | −100～−150 | 中段截断会改变结果 entry 的正文，但只对新 entry 生效，老 entry 已经把投影存在里面（`tool.rs` 文档："收尾时算一次、存进去"），重放不受影响；decayed 视图保留 |
| 5 | 人侧机制：calltrace、hooks（`pre_bash` 等）、快照 `/undo`、会话锁 | trace：durable 的 entry 不可变，加上 `komo session export`（pi 树形 JSONL）和 `komo run inspect`、遥测 span，**已经是无损 trace，比 Freehand 更强**。会话锁：durable 单写线（`Line`）已覆盖。hooks：komo 刻意不设 Policy（AGENTS.md "Rules that are structural"）。快照：无 | trace 和锁**不用做**；`pre_bash` / `post_turn` hook **可以加**，只能写在 `config.toml`，返回非 0 就拦下命令，原因作为 `[komo]` 附注告诉模型，这和"安全放人侧"一致；快照**不建议做**（komo 常驻，工作目录多数是 git 仓库，私有快照仓库的成本和清理问题不小） | 新增 +150～+200（hook） | hook 在 Gateway 进程内同步执行，卡住会拖住工具任务，必须有超时；与"不恢复 Policy"的设计决定冲突，需要主人点头（Q12） |
| 6 | 各家 provider 用原生格式（约 10 个方法） | `komo-llm` 统一成 `Message`，durable entry 存的是统一格式 | **不建议**：这一条的收益来自"模型直接编辑 transcript"，本方案不做 | 0 | — |
| 7 | 默认关闭压缩，可选滚动摘要 | 压缩和衰减默认开 | 删经济账已计入第四节；**不建议默认关**：komo 会话是长期存在的（home、任务会话会持续几天），Freehand 是一次性任务 | 0 | — |

**本节合计：** −1.5k～−2k（实现加测试，不含已计入第四节的部分），另新增 +300 左右。

### 8.2 "放弃确定性重放"对无人值守和外发的影响（Q11）

komo 现在的恢复分层，以及放弃各部分之后的后果：

| 层 | 保证了什么 | 放弃后 | 无人值守 Run | 外发 |
|---|---|---|---|---|
| 效果三明治（先提交意图，再执行，再提交结果） | 意图提交前崩溃 = 一定没执行过，可以安全重来；之后崩溃 = 记为 uncertain，不会悄悄重跑 | **不能放弃**：这就是 Freehand 的"补错误结果"在 durable 里的写法，删掉以后连"没执行过"和"执行了一半"都分不清 | — | — |
| 确认等待（`tool.rs:624` confirm phase） | 批准的是哪份 ExecutionPlan，就执行哪份，**只执行一次** | **不能放弃** | 确认卡是无人值守 Run 里对外动作的唯一闸门 | 同左 |
| codemode 嵌套重放 | 脚本中途崩溃后重跑：已完成的子调用原样回放、不重新执行，从断点继续 | 改成：整段脚本记为 uncertain，附上已完成子调用的清单，由模型决定是否重跑、跳过哪些 | 无人值守 Run 里嵌套的 outward 调用本来就被拒（D5），所以**不会因此重复外发**；但非 outward 的写操作（例如 `tools.bash` 跑部署脚本）可能被重跑两次，而且没人看着 | **交互 Run 里有重复外发的风险**：脚本已经调过 `tools.<mcp>.send_message`，崩溃后模型重跑整段脚本，消息就会发两次。outward 声明只在无人值守时生效，交互 Run 不拦 |
| probe（子进程活过重启） | 长 bash（构建、部署）在 Gateway 重启后继续被跟踪，跑完才出结果 | 进程还在跑，但 komo 报告"已中断"，模型很可能再起一次 | **重复部署 / 重复迁移**：最危险的就是这一层 | bash 里的 curl/lark-cli 本来就不受保护，这一层只影响"是否重复执行" |
| safe 重跑（read/rg） | 只读工具中断后自动重跑 | lean 下这些工具已不在顶层，影响可以忽略 | — | — |

**建议：** 删 codemode 嵌套重放和 safe 重跑；**保留**三明治、confirm、probe。为了堵住交互 Run 里重复外发的口子，
被打断的脚本在 uncertain 结果里**逐条列出已完成的子调用（工具名、参数摘要、状态）**，并单独标出其中的 outward 调用，例如
`[komo] 脚本在第 3 个调用后中断；已执行：devops.issue_transit(#123 → done) ← 对外`。
这是 Freehand 第 3 条"修好再告诉模型"的写法，代价是要相信模型不会盲目重跑。
如果主人不接受这个代价，就保留嵌套重放（不删那约 1k 行）。

### 8.3 落地位置

- 8 的 #2、#3、#4 放进第六节的**阶段 5**（删除阶段）之后，作为**阶段 5b**单独合并：
  - 验证：`tests/codemode.rs` 改成断言"中断 → uncertain + 已完成清单"；`tests/recovery.rs`、`tests/probe.rs` 保持全绿；
  - 端到端：codemode 脚本里第 2 个子调用执行时 kill Gateway，重启后检查结果正文和模型的下一步；
  - 无人值守 Cron 里同样操作一次，确认没有任何调用被自动重跑。
- 预算检查合并（#1 局部）可以随时做，独立 PR，纯重构，靠现有 `tests/generation.rs` 验证。
- `pre_bash` hook（#5）等 Q12 定了再排。

## 不确定、未核实的地方

- `subagent_prompt` / `InvocationContext::Delegated` 是否还有调用方，没有逐一追查；
- 召回块删除后，`runtime durable/memory.rs` 的 `inject_memory_events` 能删多少，没有逐行核对（第四节标的是区间）；
- codemode 嵌套结果的图片在 lean 形态下端到端走通，只看了 `harness/codemode.rs:219-260` 的代码路径，没有跑测试；
- 新增行数是参照同类现有文件规模估算的，误差 ±30%。
