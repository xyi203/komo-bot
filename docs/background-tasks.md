# 后台任务：结果交回 home

> **`komo …` 子命令已删除（2026-12-30）**，下文出现的都是当时的写法；对照表见 `docs/komo_bot.md` §3。

> 状态：现行规格，已落地（2026-10-08），2026-10-25 起跑在新存储（pi-durable 提交模型）上。取代 `docs/home-dispatcher.md` 那套"home 改成分发器"的设计；
> 与 `docs/komo_bot.md` 冲突处以本文为准。
> 2026-10-16 定并落地：`dispatch` + `follow` 合成 `task`，同步 `delegate` 删掉，加 `model` / `effort` / `contract`，交回的结果在宿主还在跑时并入（§2a）。
> 2026-10-23 定并落地：`context: "fork"`，任务带着父会话的上下文起步、复用父的提示缓存（§2b）。
> 新存储上：任务是父 conversation 派生的**子 conversation**，交回是子 run 收尾的**同一次提交**里往父 conversation 提交一条输入（runtime 的 `report`，`crates/komo-runtime/src/durable/harness/orchestration/`）；旧的 `run_watch` / `report_to_parent` / 请求键 `task-result:{run}` 的看客路径已在 v0.8 存储重写中移除，见 `docs/storage-durable.md` §4.6、§13.2。
> **lean 阶段 6（2026-12）**：`task` 工具已删，派 worker / 追问 / 查进度改成命令，2026-12-30 又从命令改回工具 `task` 的 start / send / list（`docs/komo_bot.md` §3）；下文的参数写法是当年的，工具三明治与 `orchestrate` checkpoint 随之删除，结果交回、续跑与状态行的规则不变。

## 1. 问题

操作者的私聊全部落进同一个 home session（§11.2），而同一 Session 的 conversation 同一时刻只跑一条 run：一件要跑几分钟的事放在 home 里跑，
这段时间从任何渠道发来的话都排在它后面。

上一版的解法是把 home 改成**分发器**（`[home] mode = "dispatch"`）：home 用一个只有
`dispatch` / `follow` 的 Profile 跑，需要动手的一律派进任务会话，结果由任务会话**直接**
投回渠道，分发器靠系统提示里的"任务看板"知道任务的状态。实际用下来两个毛病：

1. **home 看不见结果。** 结果绕过 home 直接投给渠道，home 的历史里只有一句"已派出 #cb16"。
   用户接着问"进度怎么样"，home 答不上来，只能去读看板上截断到 80 字的首行。
2. **多一个身份，多一套东西。** 分发器 Profile、`[home]` 配置与校验、`freeze_run` 的分流、
   受理时冻结的看板（`RunSnapshot.dispatcher_tasks_ref`）、`#短号` 确定性路由——全是为了
   让一个不能动手的 home 也能用。

## 2. 现在的形状

```text
私聊 / 网页 ──▶ home session（就是这个 Agent 本身，能动手，也能派任务）
                       │ task(prompt, title, model?) → 回"已派出 #12：标题"，这一轮照常往下
                       ▼
                     任务会话 #12（sessions 行 kind = task，子 conversation 12，同一个 Agent）
                       │ run 收尾（回答 / 失败 / 取消 / 预算 / faulted）
                       ▼
                     同一次提交里往 home 的 conversation 提交一条内部输入
                       │ "[后台任务 #12「标题」已完成 · 6 轮工具调用 · 2 分 5 秒] …"
                       ▼
                     home 跑一轮，把结论转告来源渠道
```

- **没有分发器。** home 用会话自己的 Agent 跑；什么时候派、什么时候自己做，由模型按 `task` 的工具说明判断（几秒能做完的直接做）。工具说明只留这条判断、prompt 要自包含与结果交回的方式，追问、查进度、`contract`、并行的细则在 `tool://task/doc`（按需读，`docs/komo_bot.md` §4）。
- **派出 = 一次提交。** `task` 是一个 `komo.tool` 任务，`call` 阶段在 `Tool::prepare` 之后转进 `orchestration`（不走通用的 intent → execute）：同一次提交里建**锚任务**（`komo.background`，conversation 所有、background、立刻 completed）、子 conversation（所有者是锚任务）、`komo.task` document（父、标题、模型 / effort 名字、结果契约）、`sessions` 行（`kind = task`、`parent_session`）、第一条输入与它的 run，并把工具任务的 checkpoint 推进到 `orchestrate { reply }`，之后另一次提交落"已派出"结果 entry。两次之间崩溃，恢复从 `orchestrate` 接着落结果，**不会再派一遍**。锚任务让子 conversation 是 background 的：它不挡父的 idle，父的 run 被取消也不连带子（与旧规则一致）；子有活时锚任务停在 `completing`。
- **句柄**是由子 conversation ID 算出的 6 位小写字母加数字（`#1lxxbx`，2026-10-31 起；之前是十进制 ID `#12`，解析时还收）：`task_id` 算回候选 conversation 后核对 `komo.task.parent` 就是调用方，不需要登记表；算法与理由见 `docs/storage-durable-d5.md` W2c。派出回执、交回的消息头、查进度、`TaskLine::render`、`task_label` 都用它；`komo session list` 的"任务·#短号"由 `SessionSummary.task` 带过去，与回执一致（老 Gateway 不带时客户端退回会话 UUID 后四位）。
- **交回 = runtime 的 `report`，同一次提交。** 子 conversation 的 run 每个出口（回答、模型失败、预算、abort、调度器写的 faulted / orphaned）都经 `report::end_run` / `end_answered_run` / `end_run_abnormal`：在结束 run 的**同一次提交**里往父 conversation 受理一条 steer 输入——entry kind `task.result`，请求键 `task-result:{子 conversation}:{这条 run 的首个输入}`，在父里按请求键去重，所以原子、幂等，没有"终态了、交回之前崩溃"那个旧窗口。正文是 `[后台任务 #12「标题」<结局> · <轮数> 轮工具调用 · <用时>] …`（任务的最终回复，或失败 / 取消的原因）；结局与自动续跑见 §2c。
- **内部输入。** 交回的输入（以及监听的 `monitor.event` / `monitor.end`）带 `internal` 标记，规则三条：①取消父的 run 时 `abort_conversation` 只撤用户输入，**不撤内部输入**；②父的 run 非正常收尾（取消、失败、预算、fault、orphan）时，同一次提交里按 final boundary 放置收件箱里排着的全部输入、起后继 run——父照旧跑一轮把结论转告用户；③显式的单条 `Harness::withdraw` 对内部输入仍有效。**删除会话**时先撤回全部排队的输入（含内部输入）再 abort，不会再起后继 run（`docs/komo_bot.md` §8.10）。
- **父忙时并入。** 交回的输入是 steer：父的 run 在跑，就在它的 postTools boundary 并进当前 run（旧实现的"插话并入"）；父空闲就直接放置、起新 run。回复由宿主那一轮投回来源对端——来源对端取"当前路径上最近一条带 peer 的用户输入"的 peer，没有就退回 home chat（只有主会话；TUI / HTTP 开的会话不投）。任务自己的最终回复不再直接投给渠道。
- **父会话不在了**（删掉、purge）：`report` 在受理之前就返回，结果不交（任务会话本身仍在，网页上看得到）。
- **任务会话里不能再派任务**：调用方 conversation 自己有 `komo.task` 就拒绝，结果只交回一层。fresh 任务的能力面里没有 `task`（2026-10-31 起有 `monitor` / `monitor_stop`，§2e）；fork 任务保留父的（见 §2b）。
- **接着做**：`task(prompt, task_id)` 往已有的任务 conversation 提交一条输入，它带着自己的历史接着做；结果同样交回。不带 `contract` 的追问是 steer（任务正忙时并进当前 run），带 `contract` 的排在后面。
- **查进度**：`task(task_id)` 不带 `prompt`，只读那个任务的 `komo.live`、entry 与 `komo.task`，不提交任何东西：状态、已跑多久、正在执行的调用及其输出尾部；已收尾的 run 的终态来自 `komo.task.lastRun`。
- **取消**：模型没有取消子任务的工具；显式取消是 `Harness::abort_conversation(engine, 子 conversation)`（子 run 以 `aborted` 收尾，照常交回一条"没有完成"）。`/cancel` 只停 home 当前这一轮（`abort_run`），不动任务。
- **"需要你判断"**：任务里的调用没有审批，也没有结果不明的等待；会让任务停下的只有 faulted 的任务（blob 引用损坏），出现在介入清单（`GET /v1/interventions`）里，句柄前挂上 `后台任务 #12「标题」：`，同时看着几个任务时分得清是哪一个在问（`docs/komo_bot.md` §7.5）。

## 2c. 状态行与自动续跑（2026-10-28 定并落地）

任务以 `stopReason=stop` 收尾只说明模型不再调工具，分不出"做完了"和"自己觉得差不多了"：同一天四个 terra 任务里三个第一轮就交回，代码改到一半、测试没跑，标题却是"已完成"，父会话读了正文才发现、再手动转回去。任务模式提示（§2b、`docs/komo_bot.md` §4）解决"想问一句"，这里解决"没说做完就停"。

- **状态行。** 任务模式提示与 `FORK_NOTICE` 要求最后的回复末行写 `状态：完成`，做不下去写 `状态：受阻：原因`（写法是 kernel 的 `TASK_STATUS_DONE` / `TASK_STATUS_BLOCKED`）。`report` 读末行定标题：`已完成` / `受阻` / `交回了，没说做完没有`；失败、取消仍是 `没有完成`。加粗、引用、半角冒号都认，`状态：未完成` 按没写算。`task.result` 的 data 多 `status`（`done` / `blocked` / `unstated`，契约任务与没完成的为 null）与 `rounds`。
- **标题带数字。** 结局后面是这条 run 的工具调用轮数（`komo.live.run.rounds`，不含最后那次回答）与用时（`run.startedAt` 到收尾；旧 `komo.live` 没有开始时刻就不报）。父会话一眼看得出交得早不早，不用去翻任务会话。
- **自动续跑。** 回答没写状态行时先不交回：`answer` 的收尾提交里改调 `report::end_answered_run`，往任务会话放一条 `task.continue` 输入（"这条是 komo 自动发的……重新写一份完整的最后回复，末行写状态"）、起后继 run，`komo.task.continued` 记下它。以续跑输入开头的 run 收尾时不再续跑、照常交回，标题后加 `· 自动续跑过一次`——每条派出 / 追问的输入最多续跑一次，不会循环。父只收到续跑之后的那条回答，所以续跑提示要的是完整的最后回复。参考的是 Claude Code 的 `SubagentStop` hook：返回 block 时子 agent 接着做。
- **不续跑的情况。** 带结果契约的回答只放 JSON，不看状态行，结局看契约复验；这次 final boundary 放了用户项或收件箱还有东西（派它的会话追问过来了）时，后继 run 本来就要起，续跑让给它，回答照常交回；失败、取消、预算等非正常收尾不续跑。

## 2d. 内部输入可以不说话（2026-10-31 定并落地，roadmap-muse S1）

监听每来一个事件，home 都要跑一轮，多半还会转告一句；P2 的通知判断（说 / 不说 / 攒到摘要里）、看门狗 Cron 的"没事不说话"都要先能**什么也不说**。借 hermes 的 NO_REPLY：

- **记号。** 回答整段是 `NO_REPLY`（kernel `types::chat::SILENT_REPLY`；`is_silent_reply` 去首尾空白、再去一层反引号 / 引号后整段相等才算，夹在话里不算）。
- **对话会话**（看客 `watch.rs` 的 `finish`）：回答是记号、且这条 run 的输入**全是内部输入**（首个输入，以及并进来、与它共用同一条回答 entry 的那些都是 `task.result` / `monitor.event` / `monitor.end`）时：不投递（渠道与 home chat 都不投）、不起标题。entry 照常落、Run 照常收尾，审计不丢；TUI 在事件流里看得到那一轮（显示的就是记号本身，没有单独的"未转告"样式）。有一条是用户说的话（聊天、TUI、认不出来源）就照原样投——有人在等回答。
- **Cron prompt Job**（`service/durable/background/cron_watch.rs`）：回答是记号时触发照记 `ok`、不投，与命令型 Job 的空 stdout 一样（`docs/komo_bot.md` §10）。Job 的 prompt 自己写明"没事就只回 NO_REPLY"；宿主不往 Cron 的输入里补这句（输入正文带内容哈希，不动它）。
- **谁会被告知可以不说话。** 监听事件、监听结束、后台命令结束三处附注与 `monitor` 工具说明写了"不值得转告就整段只回 NO_REPLY"。`task.result` 的附注**不加**：派任务是用户要的事，结论得转告。任务会话的回答是记号时不交回，见 §2e（S2）。
- 验收：`watch_tests.rs` 的 `a_silent_reply_to_an_internal_input_is_not_delivered_but_one_to_the_user_is`，`tests/cron/notify.rs` 的 `a_silent_reply_settles_ok_but_delivers_nothing`，kernel 的 `only_a_reply_that_is_the_marker_alone_is_silent`。

## 2e. 任务会话自己挂监听（2026-10-31 定并落地，roadmap-muse S2）

外部事件（CI、MR 评论、工单状态）原来只能挂在 home 上：每个事件占 home 一轮，过程细节堆进 home 的上下文。借 DeepSeek Super-agent 的"订阅直通"：盯着的事交给任务，home 只在有结论时被叫醒。

- **能力面。** fresh 任务放开 `monitor` / `monitor_stop`（gateway `hooks/tools.rs` 的 `ORCHESTRATION_TOOLS` 只剩 `task`），runtime `monitor::start` 里"任务会话不能挂"的拒绝删掉。`task` 仍不给，结果只交回一层。
- **事件进任务会话。** 事件与结束消息照常交回挂它的 conversation（就是任务会话），在那里起一条 run；run 收尾照常经 `report` 交回父（`task-result:{子}:{这条 run 的首个输入}`，每条 run 一个键）。
- **只由事件起的 run**（输入的请求键全是 `monitor:` / `monitor-end:`，读 submission 判断，不算表读）：回答是 NO_REPLY（§2d）时**不交回**、`lastRun` 不动；不走"没写状态行就自动续跑"（§2c）——事件那一轮不是派出的活，没有状态行可写，说了话就直接交回，标题按状态行规则（多半是"交回了，没说做完没有"）。并进了派出 / 追问输入的 run 照常续跑、照常交回。
- **查进度**（`task` 只给 `task_id`）：`TaskProgress.monitors` 列出挂在这个任务会话上、还在跑的监听，渲染成末尾一行 `挂着的监听：#7「CI」`。
- **删会话停掉监听**（对所有会话，不只任务会话）：`delete_session` 推进到 `closing` 之后，先给它名下每个还活着的监听登记 `ended{stopped}`、再停进程（同 `monitor_stop` 的次序）。`finish_in_tx` 发现所在 Session 已不是 `active` 时只登记、不交回结束消息，所以不会在要删的会话里再起 run。purge 的"监听还在跑"阻挡项留着，兜住停进程失败的。以前 delete 不替监听收尾，正是因为结束消息会再起 run。
- 验收：runtime `a_task_monitor_reports_back_only_when_the_event_round_speaks`（任务挂监听；NO_REPLY 那一轮不交回；说话的那一轮交回且没有先续跑），gateway `task_sessions_lack_task_but_keep_monitor_in_schema`、`tests/monitor/durable.rs` 的 `deleting_the_session_stops_its_monitors_without_an_end_message`，kernel `live_monitors_are_listed_after_the_run`。

## 2a. `task`：合并 `dispatch` / `follow` / `delegate`（2026-10-16 定并落地）

同步的 `delegate`（子 Run 在同一 Session 里、父等它）删掉。不阻塞的子任务留不在父的 conversation 里——挪出去就是任务会话。它原来多出来的几样并进 `task`：

```text
task(prompt, title, task_id?, model?, effort?, contract?)
```

- **`model` / `effort`**：alias 与档位按当前配置快照在 `prepare` 校验，可选 alias 以 enum 写进工具说明（只给 `effort` 时所选模型在派出那一步才知道，由 gateway 的 `OrchestrationHooks::check_effort` 按 Agent 默认模型或任务上一次的模型校验）。省略时新任务用 Agent 的默认，接着做沿用那个任务上一次的。两者以**名字**写进子 conversation 的 `komo.task`，不冻结成配置：每个阶段（每次请求）按当前配置解析，已开始的请求用 checkpoint 里冻结的。**交回父的那条输入不带**，父按自己的默认。
- **`contract`**：存在 `komo.task.contracts`（key 是输入的 submission ID），装配时补在那条输入的任务后面；交回之前 runtime 用 `executor::check_contract` 复验任务的最后回复，复验结论写进交回的正文（不合契约也照样交回）。
- **Cron 触发的 run 不能派**：`prepare` 拒绝——结果交回 Cron 会话时没有对端也没有看客。
- **不是子代理**：同一个 Agent、主 Agent 的装配（记忆、skills 照常）。
- 旧的 `dispatch` / `follow` / `delegate` 不再有：新存储不读旧会话。

## 2b. `context: "fork"`：带着父会话的上下文派任务（2026-10-23 定并落地）

fresh 任务只拿到 `prompt`，父会话里聊清楚的东西要靠模型写进简报，写漏了任务就猜。fork 让任务从父会话**此刻**的对话接着想，并且首请求复用父会话的提示缓存——前缀与父的上一次请求逐字节相同，只多出这一轮的结尾。新存储里这是 pi-durable 的 `fork(at)` 原生做的：子 conversation 沿 `parent.at` 读父的 entry，不复制。

```text
task(prompt, title, task_id?, model?, effort?, contract?, context?)   context: "fresh"（默认）| "fork"
```

- **只用于新开任务。** 带 `task_id` 时给 `context` 在 `prepare` 拒；fork 时给 `model` / `effort` 也拒：fork 沿用父的模型与 effort，换了就不是同一个缓存前缀。`contract` 照常。
- **切口在父此刻最新的 entry 上**（`fork(at = 父最新 entry)`，派出时只有这一个工具任务在写父）。切在"发起调用的那条 assistant entry"上会把同一轮里排在前面、已收尾的调用结果落在切口之外，所以取最新一条。发起调用的那条消息里还没有结果的调用，在**子里**补一条 `komo.tool-result`，不进父：`task` 那次是"这次调用派出的就是你（fork）。……你最后的回复会作为这次调用的结果交回给它"（`FORK_CALL_RESULT`）；同一轮排在后面的是"派你的会话在派出你之后才执行这次调用，你看不到它的结果"（`FORK_LATER_CALL_RESULT`）。
- **角色说明在输入里，不在系统提示里。** 子的第一条输入开头是 `FORK_NOTICE`：上面是派你的会话到此刻的对话，你只做下面这件事；父同时还在跑，同一个工作目录里的文件可能正在变，不要接着做它没做完的事，不要改它正在改的东西，也不要再派任务；中途没人能回答，几种做法代价不同时自己选更保守的、在最后的回复里写明，只在做完或真的做不下去时才停（2026-10-28，fresh 任务同一套话在系统提示 `base` 段末尾，见 `docs/komo_bot.md` §4）；最后的回复交回。然后是 `prompt`。
- **身份沿用父。** fork 任务的系统段取父那份（`replay_sections`），模型与 effort 沿用父，provider session 身份（提示缓存路由键）用父的——pi-durable 里 fork 会拿新的 provider session 身份，这里按 komo 改成不换；记忆段已在父的系统提示里，不再召回。能力面**保留父的（含 `task` 与 `monitor`）**，否则工具声明变了整段缓存作废；"不能再派"落在派出那一步（调用方 conversation 有 `komo.task` 就拒，落一条失败结果）。
- **工作记忆。** fork 复制切口处的 `komo.working` 快照，运行状态 `komo.live` 仍由子任务自己维护。fresh 从空笔记开始。交回附上任务笔记，父会话自行决定怎么用，不自动覆盖自己的工作记忆。
- **资源。** 仅回读切口处可见消息携带的结构化引用，包括图片、输出、产物与脚本子调用结果。文件保留在原会话，父目录不挂入子任务的工作根。跨会话的 fork 尚在时，清除父会话会返回 409。旧记录缺少结构化引用时，不从正文推测授权。
- **窗口限制。** 父会话接近上下文上限时，fork 可能很快需要压缩。任务简报足以独立执行时优先用 fresh。
- **不做。** 用户手动分叉会话（`/fork`、`/clone`）是另一件事（`docs/session-tree.md`）。

验收：`harness/tests/orchestration.rs`（26 项，含 3 项 Turso：派出 / 交回 / 重开不重复交回，fork 与接着做，监听登记与对账；派出提交之后崩溃不重派）；gateway 的 `tests/agents/durable.rs`（`a_background_task_reports_back_through_home`、`a_fork_starts_from_the_parents_conversation_and_shares_its_prefix`、`a_fork_resumed_after_a_restart_sends_the_same_prefix`、`a_status_query_shows_what_a_running_task_is_doing` 等）；`tests/recovery_durable`（`a_background_task_in_flight_across_a_restart_still_reports_back`）。真机上 fork 首请求 4810 个输入 token 里 4016 个读自缓存（83%，2026-10-23 旧路径实测，前缀构造没变）。**未做**：Anthropic 原生接口上的核对（本机 relay 不回报缓存用量）。

## 3. 重启

没有只活在内存里的看客负责"交回"：交回在子 run 收尾的提交里，重启后任务停在哪个阶段由引擎按 checkpoint 接着跑（`docs/komo_bot.md` §8.4）。派出提交之后、落结果 entry 之前崩溃，从 `orchestrate` 接着落结果，不重派；子 run 收尾与交回同一次提交，所以不存在"终态之后、交回之前崩溃"的窗口，也不需要对账补交。gateway 仍给每个未结算的输入挂一个等结算的小任务（`watch::reattach`），那是**渠道投递**用的——把 home 转告的那一轮回复投回来源对端，按逻辑键幂等（`deliver_once`）。

## 4. 删掉的

`[home]`（`mode` / `dispatcher` / `worker`）及其校验、分发器 Profile、任务看板、`#短号` 确定性路由（旧的四位 UUID 短号）；旧存储里的 `run_watch::finish` / `tasks::report_to_parent` / `GatewayTaskSpawner` 的状态部分与"终态之后、交回之前崩溃"的已知窗口，随 v0.8 存储重写移除。配置里残留的 `[home]` 段会被忽略，可以直接删掉。

## 5. 验收

见 §2b 末尾；另有：`harness/tests/inbox.rs`（`a_failed_run_is_followed_by_the_queued_user_input`、`a_failed_run_places_the_queued_user_and_internal_inputs_together_in_id_order`：内部输入在取消 / 失败后照常放置）、`tests/agents/durable.rs` 的 `home_answers_while_a_task_is_stuck_in_a_call`（任务停在一次调用里时 home 照样答话）。

## 6. 后续

- 长任务的主动进度提示（任务自己隔一阵说一句）：按需查询已做（§2，`task(task_id)`），主动报仍未做。
- ~~交回的那一轮允许模型不说话（hermes 的 NO_REPLY，只对内部输入开放）~~：已做，§2d。
- 登记里的已结束监听只留最近 64 条；`komo.task` 随子 conversation 一直在，没有按时间清理。

## 7. 长 `bash` 自动转后台（2026-10-19）

> 本节 2026-12-30 从已删除的 `docs/monitor.md` §8 搬来，那份文档里的独立监听（`monitor`）早已没有。下文的 `monitor_stop` 现在是 `task.stop`，
> 「改挂 `monitor`」现在是用 `task.schedule` 带 `precheck`；TUI 已删，插话来自网页。登记仍叫 `komo.monitors`，对账是 `Harness::reconcile_jobs`（runtime `harness/orchestration/jobs.rs`）。

**问题（实测，本机 2862 次 bash 调用）：** 224 次跑过 60 s，45 次过 300 s，18 次过 600 s（最长 960 s），
全在 TUI / home 这类对话会话里，多半是等 CI / 工单的轮询循环和 release 构建；其中 65 次命令里带
`sleep`，跑过 60 s 的 224 次里 35 次带 `sleep`。会话严格串行，用户要等十几分钟才说得上话。

**形状：** 转后台就是一个**不发行事件、只在结束时交回一条消息**的监听。

```text
对话会话里的 bash ── 跑过 [execution] detach_after_secs（默认 120，0 = 不转）还没完
   │ 这次调用立刻结算：「已转后台 #3f2a」+ 到现在的输出末尾（状态 completed，结果体 `detached: <id>`）
   ▼
活子进程（管道、进程组、已收到的字节）交给 Gateway 的 `GatewayMonitorRunner`（`monitor_runner/detached.rs`，经 runtime 的 `Detacher` 槽，
   runtime 不依赖 gateway；接手后 `Harness::register_monitor` 登记进 `komo.monitors`）；同一个 id 空间，`monitor_stop #3f2a` 停得掉它
   │ 退出 / 超时 / 被停
   ▼
内部输入 `bash-done:{call_id}`：`[后台命令 #3f2a「命令首行」结束] 退出码 N，用时 …` + 输出末尾
（开头 10 + 最新 30 行，stderr 另带末 20 行）+ `artifact://…/background`
```

- **只对对话会话。** 任务会话（`kind = task`）、Cron 的 Run、子 Run、codemode 里的内层调用都不转
  （`ToolContext.detach_after = None`）；配置为 0 也不转。`CallEnv.detach_after` 由 `GatewaySegments`
  按当前快照填，热生效，与 `call_timeout_secs` 同一条路。阈值不早于这次调用的时限时不转。
- **调用已结算。** 转后台那一刻调用就有结果（不是 started 而无结果），所以重启恢复不会把它判成
  `uncertain`、更不会重跑。没有新增状态值。
- **用户插话提前转后台（2026-10-20）。** 阈值之前用户在 TUI 里插话（`interject: true`、不是重发命中），
  Gateway 举起这个对话会话当前一段的 `InterjectSignal`；前台 `bash` 跑满 3 秒宽限后看到它就转后台，
  回执写「用户插话了」，于是这一轮马上收尾、插话在下一次请求模型前并进去。起因是 session `01a15358`
  seq 973→976：插话等前台 CI 轮询跑完才被吸收，等了 240.685s。规则：信号每段装配换新，只有对话会话
  登记（任务会话、Cron、子 Run 不顶掉宿主那一份）；一次插话只换一次转后台（`take`）；没给阈值的调用
  （`0`、非对话）不转；受理成的那条 Run 自己已经开跑时不举。只有 HTTP 插话举旗——`bash-done:` /
  `task-result:` 这类交回不打断前台命令。
  2026-12-30 起 codemode 脚本也看这面旗（同样 3 秒宽限、一次插话只换一次）：模型只看得到 `codemode`，
  而内层 `bash` 不看旗，原来插话要等脚本跑满 `timeout_s`（最长 600 秒）。
- **完成通知能插话（2026-10-20 修正）。** `watch_detached` 用 `submit_interjecting` 交回
  `bash-done:{call_id}`，沿用已有的模型快照/对端资格检查：宿主仍在对话时，在下一次工具轮次
  收尾的边界合入并重新装配；没有合适宿主时照常排队。不打断已经在飞的模型请求或工具，最终
  回答没有工具边界时也仍排在后面。起因是 session `01a157e3`：#8b08 在 14:50:03 已结束，
  普通通知却排到 14:52:34 才跑，宿主期间仍拿旧回执调用 monitor_stop。新回归
  `a_detached_completion_interjects_into_the_still_running_host` 用可控子进程复现，确认完成通知
  以 `absorbed` 合入原 Run。完成与停止仍可能竞态；竞态时 `monitor_stop` 答「不用停了：…已结束」。
- **输出。** `stdout.txt` / `stderr.txt` 在结算时已按哈希封口，不能再追加；转后台之后的输出（两路按到达
  顺序混写）进同一尝试目录的 `background.log`，入口 `artifact://<run>/<call>/<attempt>/background`
  （`OutputFile::Background`）。转后台之前的输出在那次调用的结果里。
- **时限。** 原 `timeout_secs`（受 `call_timeout_secs` 收紧）从调用开始算，到点在后台终止进程组，结束消息
  报「超时」。
- **结束消息**与 worker 交回同一条投递路径（steer 输入，来源对端同上）。`monitor_stop` 停掉它
  时与监听不同：**会**交回一条「已被 monitor_stop 停止」（监听是模型自己停的、不再交回）。
- **重启。** 子进程随 Gateway 停机终止，登记（`komo.monitors`）留着；子进程
  另在 `runtime/monitors/children/` 在册，崩溃遗留的进程组按监听同一套核对身份后终止。下一代启动给会话
  交回「Gateway 重启，后台命令中断，结果不明」+ `background.log` 里已有的末尾，登记删掉。不重跑。
- **记忆。** `monitor:` / `monitor-end:` / `bash-done:` 与 `task-result:` 一样渲染为「任务交回」，不能引为
  `user_statement`。
- **TUI 的 `!` 命令（2026-11-01）。** 用同一个阈值 `detach_after_secs`，但**不走上面这条路**：不登记
  `komo.monitors`、没有 `#短号`、`monitor_stop` 停不掉、结束时不交回 `bash-done:` 输入、不起模型 Run。
  整条命令本来就跑在 Gateway 的后台任务里（`service/durable/submit/shell.rs`），HTTP 请求到点先回一张
  `detached: true` 的回执，TUI 显示「已转后台」；命令跑完照常提交那条 `shell.command` write（下一轮模型
  看得见）。起因：TUI 里 `!scripts/install-local.sh` 的 release 构建超过 120 s，被同步时限杀掉、什么都没装上。
  硬上限是整个 `call_timeout_secs`（默认 1800，`!` 给 `bash` 传 `timeout_secs`，与模型能要到的上限同一个），
  不是 `bash` 默认的 120 秒。
  没有崩溃重放：正常停机时终止进程组并在历史里留一条「Gateway 停机时它还没跑完」带已有输出；崩溃时丢了，
  历史里没有它（`docs/storage-durable-d5.md` 决定 9）。

**对话会话里禁 `sleep` 等待。** `bash` 的 `prepare` 在对话会话里拒绝命令中任何一个字面量、不短于 10 秒的
`sleep`（`sleep 20`、`sleep 1m`、`sleep 0.5h`，含循环体里的；`sleep $N` 这类非字面量不管，短 sleep 放行），
提示改挂 `monitor`（脚本只在完成或出错时打一行，间隔不短于 15 秒）并先回复用户。任务会话与 Cron 的 Run
照常能 sleep（任务会话不转后台；2026-10-31 起任务会话也能挂 `monitor`）。判断是词法的，引号里的 `sleep 20` 也会被拒——代价是偶尔多问一次，
换来不用解析 shell。

验收：`crates/komo-gateway/tests/detach/main.rs`（真数据目录、真子进程）——转后台立刻返回且进程跑完后交回
退出码 / 尾部 / 引用、`0` 不转、后台超时终止进程组、`monitor_stop` 停掉并说明、重启交回「结果不明」且原 Run
仍 Completed、对话里长 sleep 被拒；单元：`tools::bash`（阈值、时限从调用开始算、无接手方不转、禁 sleep 的
会话范围）、`tools::detach`（sleep 解析）、`service::segment`（谁算对话会话）、`memory::tests`。
