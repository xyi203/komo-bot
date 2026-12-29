# Komo：Rust 个人 Agent 框架设计

版本：v0.8 · 日期：2026-09-15 · 状态：现行规格（起稿时是“设计稿，尚未实现”，现已实现；验收与待验证清单见 §14）。

本文定义一个全新项目。Komo 是程序名称；架构只依据本文的需求与约束。

v0.8 相对 v0.7 的变化：状态数据库改为 Turso + toasty（§8.2；2026-10-25 起会话存储整个换成 pi-durable 的提交模型，见下）；工程结构曾为十二个 crate，渠道删除后是十一个（2026-09-22 抽出 `komo-agent`，2026-10-30 抽出 `komo-channel`（2026-11-13 随渠道删除），2026-11-10 从 runtime 抽出 `komo-llm` / `komo-config` / `komo-tools` / `komo-memory`），2026-12-18–20 按 `docs/crate.md` 收敛为 9 个 crate（`komo-items` / `komo-config` / `komo-agent` 及产品子系统并入新增的 `komo-app`，`komo-runtime` 去掉对 `komo-store` 的生产依赖），编译预算列为验收项（§13.4）；聊天渠道（飞书 / Telegram / WeChat）曾进入首版，已于 2026-11-13 删除（§11），TUI 已于 2026-11-12 删除，对话在网页里；新增 Skills（§5.6）；补齐 trait 清单（§13.5）；配置热重载，改 config.toml / .env 不重启 Gateway（§3）。全新实现，不迁移旧代码与旧数据。

2026-10-25：存储与 agent loop 整套采用 pi-durable 的提交模型（`docs/storage-durable.md`）：`durable.db` 是唯一权威（entry 不可变、task / submission / document、一条提交线、effect sandwich），events.jsonl 退成导出格式，会话树用 fork 表达，loop 按 pi 的钩子组织、跑在 Task 引擎上（§6、§8）。不迁移旧数据：旧 `sessions/*/events.jsonl` 与 `state.db*` 原地留着，新版本不读。§6、§8 与下文凡写到存储的地方都按新存储；被替换的旧机制已在 v0.8 存储重写中移除。

2026-10-11：删掉整套 Policy 与审批（§7）。单操作者、一直跑 `mode = "auto"`，审批不在做判断；之后模型要的 komo 就执行，唯一的硬限制是 `write` / `edit` 不碰 komo 自己的状态，真正的边界只来自执行环境（codemode 的 djs 引擎，2026-11-24 起取代 Monty）。旧数据里的审批痕迹不再读取（§7.4）。

## 1. 已确定的范围

**一个 Rust 程序、六个基础工具、一套可恢复的 Agent Runtime。**

| 项目     | 决策                                                                                             |
| -------- | ------------------------------------------------------------------------------------------------ |
| 部署     | Fedora Server 与 macOS 均可独立运行，每个实例保存自己的数据                                      |
| 进程入口 | 单个可执行程序 `komo`，包含 CLI 客户端和 Gateway                                            |
| 聊天     | 网页（`komo` / `komo web` 打开 Gateway 的网页：本机用一次性登录链接，远程走 OIDC，§13.1）；Gateway 未运行时自动启动。聊天渠道已删除（§11） |
| 执行方式 | LLM 原生 tool call，由 Rust 校验和执行；没有 Policy 与审批（§7）                                 |
| 基础工具 | 严格保留 `read`、`write`、`edit`、`bash`、`codemode`（外加只读的 `rg`，§4）                      |
| 能力扩展 | 可复用能力写成 Skill（`SKILL.md` + 脚本），由 `bash` 运行；没有 toolbox（2026-10-15 删除，§5.3）   |
| 程序性说明 | Skills：人写的 `SKILL.md`，模型用 `read` 读取，不增加工具                                       |
| 定时任务 | Cron 触发同一套 Agent Runtime                                                                    |
| 持久化   | `durable.db`（Turso，WAL）是会话内容、Run / 调用状态与生命周期的唯一权威，一条提交线原子提交；大正文、tool output 与产物在每个 Session 的数据目录里，先写文件再提交引用（§8）；`aux.db` 存 cron / 投递 / Memory |
| 人工介入 | 没有 Policy 与审批（2026-10-11 删除，§7）；结果不明与阻塞在飞书 / Telegram / WeChat 里回答，网页与 CLI 为辅 |
| 自动记忆 | 自动积累偏好、事实和经验，区分用户陈述、工具观察、模型推断与用户确认                             |
| 主动记录 | 用户明确要求保存的内容写入现有 Memos，原文以 Memos 为准                                          |
| 记忆检索 | 关键词与向量混合检索，索引保存在本机，可重建                                                     |
| 模型配置 | 主模型、记忆整理模型、记忆向量模型分别配置；统一提供 effort 并按模型能力校验                     |
| 聊天入口 | 无（2026-11-13 删除飞书 / Telegram / WeChat 三个渠道，§11）；对话与介入都在网页里 |
| 工程结构 | 七个 crate 按依赖重量与变更频率划分；冷编与增量编译时间是验收项                                  |

代码优化、HA、网页搜索、记事是工具组合的使用场景，不成为专用的 Rust 工具或 Runtime 业务类型。

首版保持单操作者、单实例运行方式，不引入实例同步、跨机器调度、外部消息队列或独立向量数据库服务。支持向量检索不要求部署额外服务。

## 2. 总体结构

```text
komo web / 操作命令                飞书 ws · Telegram 轮询 · WeChat iLink
              │                                     │
         HTTP / SSE                          Channel → Dispatcher
              │                                     │
        Gateway 常驻进程 ◀───────────────────────────┘
              │
     ┌────────┼───────────┐
     │        │           │
 Session   Agent Runtime  Cron Scheduler
  Store       │           │
     │        └── 同一个 Run 提交入口
     │
     └── durable.db（entry / task / submission / document，一条提交线）
         + Session 目录里的 tool output · 产物 · aux.db（cron / 投递 / Memory）
                    │
                Agent Loop ↔ LLM
                    │
               Tool Executor
                    │
           prepare（参数 / 版本校验）
             ┌──────┴──────┐
           执行           拒绝（明确的拒绝结果）
             │
      read / write / edit / rg / bash / codemode
```

**核心里没有 Run 与 Run 之间的关系（2026-10-16 定；同日 `task` 落地，同步委派删掉）。** 核心只管一个 Session 里的事：输入受理、Run 按次序跑、模型与工具的循环、落盘与恢复。凡是"一件事派生出另一件事"——后台任务（§4 `task`）、监听、Cron、渠道——都在核心外面，只用两个入口：**往某个 Session 提交一条输入**（带请求键，幂等）与**看某条 Run 进终态**。起因是同步委派：它让父 Run 等子 Run，一路穿进恢复、领取、回放线、装配与压缩；同样是委派，异步的 `task` 只占一个工具加 runtime 里一个编排路径。所以同步委派删掉（§4），也不为"等另一件事"加让出、信号表或可替换的 loop；要等结果就是这一轮先收尾，结果作为一条新输入回来（运行中则并入，§6 插话）。同一 Session 里的先后次序（收件箱按 submission ID 序，§8.4）与插话的并入（steer，§6）是会话内的次序，不算这里说的关系。

MemoryManager 在 Run 开始时装配相关记忆，在 Run 完成后异步整理新证据。它管理本机记忆与检索索引；访问 Memos 通过 Memos skill 里的脚本由 `bash` 运行，不新增模型工具。

Gateway 持有模型连接、数据库与提交线、工具环境和运行状态。网页负责提交输入、显示进度、回答介入（§11）。

每个实例的 Gateway 自己执行任务。CLI 从 Mac 连接 NAS 的 Gateway 时，命令都在 NAS 虚拟机中执行。

## 3. 命令与 Gateway 生命周期

以下是拟定命令，不代表已经安装或实现。

| 命令                                         | 行为                                                                        |
| -------------------------------------------- | --------------------------------------------------------------------------- |
| `komo`                                       | 确保本机 Gateway 就绪，再做 `komo web` 做的事（2026-11-12 起；此前是进 TUI 聊天，TUI 与 `komo resume` / `komo home` 已删除） |
| `komo web [--no-open]`                       | 在浏览器里打开网页版（`docs/clients.md`）：连本机 Gateway 时用本机令牌换一条一次性登录链接（`POST /v1/auth/local-link`，两分钟、用一次），打印并打开它，浏览器直接是登录状态，不需要 `[auth.oidc]`（2026-11-17）；连远程 Gateway（或换不到链接的旧版本）时打印并打开地址，登录由网页走 OIDC（§13.1「登录」）。**没有配对码了**（2026-11-14 删除，`docs/redesign.md` P21）。`--no-open` 只打印链接。需要 Gateway 在跑（同 `komo`，没起就拉起）；有 `komo login` 存下的远程登录时连那台远程的 |
| `komo login URL [--name N] [--no-open]`      | 登录**远程** Gateway（2026-11-14）：本机起一个只听 `127.0.0.1` 的临时端口，带 PKCE challenge 与回环回跳地址在浏览器里打开 `URL/auth/device/authorize`，走完 OIDC 后 Gateway 带一次性码跳回本机端口，命令用码 + verifier 换长期设备令牌，存进数据目录的 `remote.json`（0600）。之后的操作命令连这台远程 Gateway。机器上连本机 Gateway 不需要登录（本机令牌 `runtime/gateway.json`） |
| `komo logout`                                | 吊销服务端的设备令牌（尽力而为）并删掉 `remote.json`，命令回到连本机 |
| `komo session list [--all] [--limit N] [--cursor C]` | 查看会话列表和状态（最新创建的在前）；`--all` 才列出已逻辑删除的会话（§8.10）。一页 50 条，还有更多时末尾印出接着列的 `--cursor`；`--limit 0` 一次列完 |
| `komo session search 关键词 [--limit N]`         | 跨会话找回：在会话标题与正文里找，给会话、片段与能接着查的 ID（§8.11「跨会话找回」） |
| `komo context show / drop / replace` | 在 Run 里查看、精简当前上下文（§6） |
| `komo context working [--write\|--clear]` | 在 Run 里读取当前分支的工作记忆，`--write` 从 stdin 全量覆盖，`--clear` 清空（§6） |
| `komo bg list [--all]`                        | 后台作业清单（转后台的 bash 与让出的 codemode 脚本；没有独立监听，`docs/slim.md` §5）：短号、已跑多久、标题、所属会话；只读 |
| `komo bg stop HANDLE` / `komo bg wait HANDLE [--timeout S]` | 停一个后台作业（`POST /v1/bg/{handle}/stop`，先停进程并等进程组退出再登记结束）/ 在同一轮里等它的结果（`POST /v1/bg/{handle}/wait`），结束消息交回所属会话（`docs/monitor.md`） |
| `komo worker stop ID`（旧名 `komo task stop`） | 停下一个后台 worker（短号或会话 id，`POST /v1/tasks/{id}/stop` → `DurableCore::stop_task`）：撤回排队输入、停名下监听、取消当前一轮、取消名下待触发的 automation。在 Run 里（带 `KOMO_SESSION`）命令行先核对目标：调用方自己所在的会话、对话、定时会话都不停，报「#xx 就是你现在所在的会话 / 是对话 / 是定时会话，不是 worker」；终端里照旧什么都能停（2026-12-10） |
| `komo worker archive ID [--stop]` | 归档一个 worker（`POST /v1/sessions/{id}/archive`）：逻辑删除，内容不动，收进网页 bot 下的「已归档」，`worker list` 不再列。还在跑（没跑完的 Run 或排着的输入）就拒绝并说明，加 `--stop` 先停下再归档。主对话、对话、定时会话报「是主对话 / 是对话 / 是定时会话，不是 worker」（2026-12-10） |
| `komo worker unarchive ID` | 取消归档（`POST /v1/sessions/{id}/restore`）：归档或删除了的 worker 回到清单（2026-12-10） |
| `komo worker delete ID` | 删除一个 worker（`POST /v1/sessions/{id}/remove`）：在跑的立刻停下，逻辑删除并记 `removed`，之后哪个列表都不列，只有 `komo worker list --all`（状态「已删除」）看得到，`unarchive` 能拿回来；不 purge（2026-12-10） |
| `komo worker start/send/status/list`          | 编排命令（`docs/lean.md` §2.2）：`start --keep 2h|3d|never` 定交回后留多久再自动归档（不给按 `[execution] worker_retention_days`，默认 3 天；`docs/web.md` §21，2026-12-11）；`start --cwd <仓库>` 让它在那个仓库的一份副本里、在沙箱里改代码，提交取回原仓库的 `komo/…` 分支（`docs/sandbox.md`）；`start` / `send` 只在 Run 里跑，Gateway 核对 `KOMO_RUN` 是当前 Run；请求键 `cli:{run}:{sha256}`，同键重发不再产生效果。`status` / `send` 认不出短号时说清它是什么：调用方自己所在的会话、对话、定时会话、主对话（「不是 worker」），或别的会话派的 worker（「是 #yy（标题）派的 worker，只有派它的会话能查或追问」）；认领规则不变 |
| `komo worker list [--all]`                    | worker 清单（2026-12-10 起）：读 `GET /v1/tasks`（接口语义不变，仍列对话与定时会话），命令行只留 `source = dispatched` 的行——对话与定时会话不是 worker（DESIGN.md「对话与 worker」：定时运行归「运行记录」）。每行 `#短号 状态 · 「标题」 · 派出方 · N 轮 · M 个监听`；派出方在 Run 里是自己所在会话的标「你派的」，别的标「由 #短号「标题」派」（主对话标「由主对话派」，清单里认不出的逐个查 `GET /v1/sessions/{id}` 补，查不到写会话 id）。终端里没有 `KOMO_SESSION`，不标「你派的」 |
| `komo automation create/list/show/remove/run/runs` | 一次性（`--after`/`--at`，`komo.wakes` 与 `wake.fire`）与重复（`--every`/`--cron`，Cron，独立的 `automations` 表，`--item` 可选关联，`--precheck '<命令>'` 到点先跑、退出码 0 才触发：别的退出码记成 `skipped`，找不到命令、超过 60 秒记成 `error`，手动 `run` 不问；环境同默认 bot 的 `bash`）；取代 `komo goal`/`area` 的 `schedule` / `unschedule` / `run` |
| `komo session delete/purge SESSION_ID`       | 逻辑删除（`closing` → `deleted`）与回收（`purged`）。**删除只有这一条路**：`--now` 把未完成 Run 各写一条明确取消，`purge` 前先算引用（§8.10） |
| `komo session export SESSION_ID [-o FILE]`   | 导出成 pi v3 树形 JSONL（header + 全部分支 entry，当前位置落在末条；blob 保持引用，`komoBlobRoot` 指向 Session 目录）；默认写 stdout，只读，不导入（`docs/storage-durable.md` §9 D6） |
| `komo run inspect RUN_ID`                    | 查看执行过程、工具结果与产物                                                |
| `komo run cancel RUN_ID`                     | 请求取消运行                                                                |
| `komo gateway`                               | 启动后台 Gateway，等待就绪后返回                                            |
| `komo gateway --foreground`                  | 前台运行 Gateway，供服务管理器及调试使用                                    |
| `komo gateway status/stop/restart`           | 管理后台进程。在 Gateway 自己的 `bash` 里跑 `stop` / `restart`（模型发起的都算）不当场做，推迟到这条命令结束、结果记进会话之后（见下文"在 Gateway 里重启自己"） |
| `komo intervention list/show/answer`         | 待处理清单：结果不明、阻塞两类一张表；等价于聊天里的 `/pending` 与 `/answer`（§7.5、§11.3） |
| （无 `komo cron`）                          | 2026-11-14 起定时并进目标；2026-12 起设置、去掉、立刻触发都是 `komo automation …`（item 上不再有 schedule / unschedule / run / `--schedule`；`docs/redesign.md` P8、`docs/lean.md`） |
| `komo memory list/search/show`               | 查看自动记忆、来源与确认状态；`--include-archived` 带上随事项结案归档的条目（默认不列，`--state archived` 明确问时不受限）；search 支持 hybrid / keyword / vector，输出同 `list --full` 的列、约定与线索分开列；list --full 一条一行不截断，列为 `id@版本 状态 来源 确认 用量 使用方式 条件 归属 正文`（无条件、无归属写 `-`，旧条目使用方式写「未分类」）；show 同样显示使用方式与条件。在 Run 里（bash 子进程带 `KOMO_SESSION`）跑 list / search 时按该会话 Profile 放行的作用域答（`memory = off` 的会话被拒），输出首行是宿主标记「记忆查询结果：已有记忆，不是新证据」，提取不把它当证据；终端里不带会话，照旧 |
| `komo memory add`                            | 手动记一条（§9.3）；在 Run 里（带 `KOMO_SESSION` / `KOMO_RUN`）记成未确认、引用户原话，终端里直接记成已确认；`--application convention --applies-when "条件"` 记成长期约定，省略记成线索；`--for <事项 id>` 记明为哪件目标或领域记的（事项要存在且未结案） |
| `komo memory confirm/forget`                 | 确认具体版本或停用自动记忆；不删除 Memos 原文                               |
| `komo item add/set/comment/done/cancel/link/reassign/list/show`（旧名 `komo goal`） | Item（`docs/slim.md` §6；原目标与领域合成一种）：六个状态 planned / in_progress / waiting / needs_you / done / canceled，`set --status waiting` 必须 `--note`，`comment --ask` 向用户提问（Item 进 needs_you），`link` 挂 worker / url / file；没有 next / due / park / schedule，定时叫醒用 `komo automation create --item`；`komo area` 已删 |
| `komo vault list`                            | 列出保险库里的密钥（名字、说明，没有值）；在 Run 里只列这个 Bot 或任务能用的。填写和修改在网页（`docs/vault.md`） |
| `komo memory classify`                       | 操作者给指定 revision 定使用方式（约定 / 线索）、条件与归属，升一版；`--for <事项 id\|none>` 改挂 / 清空归属（事项要存在且未结案；带 private / off 会话被拒），`--application` 可省；存量分类用 |
| `komo memory consolidate`                    | 离线整理（§9.8）：对已有记忆去重、取代、标冲突，不新增正文；`--scope` `--kind` `--instruction`，默认预演，`--apply` 才写 |
| `komo memory index status/rebuild`           | 查看索引覆盖率或重建当前向量索引                                            |
| `komo config export-env`                     | 打印 Komo 自己用的密钥，`.env` 格式的明文，给换回旧版本前用；不经 Gateway，Bot 的命令里不给（`docs/vault.md` §2） |
| `komo init`                                  | 在数据目录（`KOMO_HOME`，默认 `~/.komo`）生成带注释的最小 `config.toml`（`default_agent` 与 `[agents.assistant]` 在最前面、一个 `[model_providers.default]` 占位、一个 completion 模型、`[models] default`、`[memory.retrieval] mode = "keyword"`——没有 embedding 时默认的 hybrid 校验不过）和权限 600 的 `.env` 模板；已有 `config.toml` **拒绝覆盖**，已有 `.env` 不碰。打印下一步：运行 `komo`，在网页里填 API key。不经 Gateway。**2026-12-26 起**直接运行 `komo` / `komo web` 时，全新的数据目录（没有 `config.toml`，也没有旧数据）会自动做这一步；有旧数据却缺 `config.toml` 的不替人新建 |
| `komo config check`                          | 校验各模型、effort、向量参数及其他配置；旧配置里留着的退役键（`[channels.*]` 等）每个报一条警告；只读，不改变运行中的 Gateway。数据目录里还留着 `policy.toml` 时报一句"已不再使用，可以删掉"（§7）。本机 Gateway 没在跑时直接校验磁盘上的文件（2026-12-26） |
| `komo config reload`                         | 让 Gateway 立即重载配置（等价于文件保存后的自动重载或 `SIGHUP`）；校验失败则保留旧配置并返回错误 |
| `komo mcp reconnect [SERVER...]`             | 让 Gateway 断开重连 MCP 服务器（不点名 = 全部），等握手完报各自状态；新连上的工具从下一条 Run 起可用，不用重启 Gateway（`docs/mcp.md` §2.5） |
| `komo auth codex login`                      | ChatGPT 账号 OAuth 设备码登录（Codex 模型走 `auth = "chatgpt"`，§13.3）；不经 Gateway，凭证写入 `<数据目录>/codex/auth.json` |
| `komo auth codex status`                     | 账号、邮箱、套餐与凭证过期时间；**不打印 token**；不经 Gateway               |
| `komo auth mcp login SERVER`                 | `oauth = true` 的 MCP 服务器：浏览器授权码 + PKCE，回调听 `127.0.0.1` 随机端口；不经 Gateway，凭证写入 `<数据目录>/mcp/<SERVER>/credentials.json`（`docs/mcp.md` §2.1） |
| `komo auth mcp status`                       | 各 OAuth MCP 服务器登录与否、过期时间、能否自动刷新；**不打印 token**；不经 Gateway |
| `komo skills list/inspect/enable/disable`    | Skills 目录（§5.6）；只读文件系统，不经 Gateway                             |
| `komo update`                                | 从 GitHub release 换掉当前这个可执行文件（§13.6）。**不经 Gateway**：换的是磁盘上那份二进制，不是在跑的那个进程 |

聊天启动顺序：

1. 读取当前实例的连接配置和发现文件。
2. 检查 Gateway 健康状态与实例身份，不能只凭 PID 或端口判断。
3. 本机实例未运行时，请求系统服务管理器启动。
4. 等待服务就绪，超时则返回具体诊断信息。
5. 做 `komo web` 的事：打印并打开 Gateway 的网页（本机是一次性登录链接，§13.1）；对话在浏览器里发生。

Gateway 获得数据目录进程锁并完成存储校验后，引擎自动恢复未完成的任务；不必等用户打开 CLI 或发送 resume。恢复与新请求共用调度器，恢复本身不等待全部旧任务完成才提供服务。恢复就是 §8.4 的那张表加 §8.9 的 blob 引用检查：`running` 一律回 `pending`，从 checkpoint 所在阶段接着跑（上一代不是干净关闭时记一次崩溃，连续 5 次就停住等人，§8.4）；被引用的 blob 读不到的工具任务写成 faulted，在下一次调度之前判定完（§8.7）。


Gateway 对数据目录持有进程锁。多个 CLI 同时启动时，只允许一个 Gateway 接管实例；启动失败不能通过删除仍有效的锁来强行重试。

**就绪也不等模型探测。** §9.5 那一次"省略 `dimensions` 时先探一次维度"同样是网络 I/O，同样排在"Gateway 就绪"**之后**的后台：端点慢、或者在收连接却不回话时，这一次探测要等满模型超时（本机实测一个只收不回话的端点 = 120s），压在就绪前面就是 `komo gateway restart` 看上去卡住。探测落定前检索这一侧按 §9.4 如实降级——hybrid 走关键词并带降级说明，vector-only 报**不可用**；**不是** `VectorUnconfigured`：配了 alias 只是后端还没在手上，那是"这一刻不通"，不是"配置错了"。探到维度就把向量后端装上，同一台实例的向量臂立刻可用；探不到就一直空着，与端点本来就不通时同一个行为。

**密钥加密存放（2026-12-29）。** Komo 自己用的密钥加密存在 `env.sealed`，`.env` 只是投递口：Gateway 启动和重载时把里面有值的行收走。本文其余地方说「`.env` 里的变量」，指的都是这份解开后的内容加上 `.env` 里还没收走的行。规则在 `docs/vault.md` §2。

**配置热重载。** `config.toml`、`.env` 改了不用重启 Gateway（`policy.toml` 2026-10-11 起不再读，文件还在时启动日志与 `komo config check` 报一句，§7）。三个触发方式落到同一个函数：文件 mtime 变化（每秒轮询一次，不引入 inotify 依赖，编辑器的临时文件与原子替换都覆盖到）、`komo config reload`、`SIGHUP`。流程固定：

1. 重新解析两个文件成一份**完整的**新快照，跑与 `komo config check` 相同的校验；任何错误 → 旧快照原样保留，错误写日志，重载命令返回该错误。**校验不过的配置永远不会被装上**，哪怕只错一个键。
   **不认识的键不算错**（2026-09-24）：`config.toml` 里多出来的键——升级后留下的退役键、拼错的键、写到了别的表下面的键（`default_agent` 落进前一个 `[agents.x]` 是最常见的一种）——被忽略，配置照常装上，但每一个都以完整路径（如 `gateway.listen_typo`）作为**警告**出现在 `komo config check`、`komo doctor` 与重载日志里。键认识、值的类型不对仍然是错误。
   **缺密钥只是警告**（2026-12-26）：模型的 `env_key` 没有值时照样装上、Gateway 照常启动，好让人在网页里填；这个模型调用时才报错。例外：重载时原来有密钥、现在没了的模型算错误，旧快照保留，免得一次手误让在用的模型断掉。对话用的模型后端每次请求取当前这份凭证，换密钥不用重启。
2. 校验通过 → 原子替换进程内唯一的 `Arc<ConfigSnapshot>`（arc-swap）。**读配置的地方按用途读当前快照，不缓存**：每个阶段（每次模型请求、每次工具调用）按当前快照解析 Agent / 模型 / effort（§6.2）——所以模型改完，下一次请求用新模型，**已经开始的请求（checkpoint 里冻结的模型与 effort）与进行中的后台记忆任务继续用它们各自开始时抓的快照**（§13.3），不在半路换模型。
3. 逐段比对新旧快照，只重建变化了的东西：模型 `base_url` / 凭证变了 → 换掉对应 `LlmClient` 实例；向量模型变了 → 走 §9.5 的空间指纹与索引代次流程，不在重载里偷偷重建索引。
4. 一小组键**只在启动时生效**：数据目录 / `KOMO_HOME`、监听地址与端口、数据库路径、`[web] dir` / `[web] serve`、`[gateway] trusted_hosts`、`[auth.oidc]`（登录配置在启动时读一次）、`[push]`（总开关与 `subject`）。这些键改了，重载照常完成其余部分，然后明确报告"以下键需要 `komo gateway restart`"，不静默忽略，也不假装已生效。

重载事件带新旧快照的差异（键名，不带值，凭证更不带）写进 Gateway 日志；`komo doctor` 显示当前生效配置的加载时间与来源文件 mtime，两者不一致就是"文件改了但没装上"，把上一次校验错误一并印出来。

**从 Web 改模型配置（2026-10-29，认可）。** 文件仍是唯一的配置权威，Web 客户端改的也是同一个文件：Gateway 代写 `config.toml` 与 `env.sealed`，写完走上面同一个重载函数。先只开放模型这一组——`[model_providers.<id>]`、completion 类的 `[model.<alias>]` 与 `[models] default`；Agent、记忆等其余各节仍只能编辑文件。（2026-11-14 起 MCP 的整台 / 逐个工具开关也能从 Web 写，同一套写法但不带 `version`，见 `docs/mcp.md` §2.8。）

- **读**：`GET /v1/config/models` 返回文件里写着的 provider 与模型（不是展开后的快照：看到的就是要改的），每个 provider 带"凭证在不在"（`env_key` 指向的变量在当前 `.env` / 进程环境里有没有值、`auth = "chatgpt"` 不用变量），**不返回任何凭证值**；另带一个 `version`（`config.toml` 与 `.env` 内容的哈希）。
- **写**：provider 与模型的增、改、删，改默认模型。每次写都带读到的 `version`，文件此刻的哈希对不上（有人在编辑器里改过、或另一个窗口先写了）就 409，什么都不写。
- **先校验后落盘**：Gateway 用 `toml_edit` 在原文上改（注释、空行、键序原样保留），把改后的文本连同 `.env` 交给与加载**同一个**解析 + 校验函数；有错误就 422 带问题清单，文件一个字节不动。通过后原子写（同目录临时文件 → fsync → rename → fsync 目录），`env.sealed` 是 0600，然后调用重载；重载若仍失败（两次之间文件被外部改了）就把两份文件写回改前的内容并报错。同一时刻只有一个写在进行。
- **API key 只写进 `env.sealed`**：provider 表单里填的 key 写成 `env_key` 指向的那一行（provider 没写 `env_key` 时用 `<ID 大写，非字母数字换成 _>_API_KEY` 并写回 provider），值用单引号原样保存（含单引号或换行的拒绝）；留空 = 不动现有的值。`config.toml` 里不出现凭证，日志、重载报告、响应都只出键名。
- **删除有守卫**：还有模型引用的 provider、作为 `[models] default` 的模型、被 `[memory] model` 或某个 Agent 的 `model` 指着的模型，删除 409 并列出引用方。
- 这几条接口与 `confirm` / `classify` 一样是操作者那一侧（回环 + bearer），不是对 Agent 的硬边界（§7 没有 Policy）。
- **实现（2026-10-29）。** kernel `protocol::http` 的 `ConfigModelsResponse` / `ProviderEntry` / `ConfigModelEntry` / `ProviderUpsertRequest` / `ModelUpsertRequest` / `DefaultModelRequest` / `ConfigVersionRequest` / `ConfigEditResponse`；runtime `config::edit`（纯文本进、纯文本出：`models_view`、`upsert_provider`、`remove_provider`、`upsert_model`、`remove_model`、`set_default_model`、`set_env_value`、`config_version`）、`config::check_candidate`（与 `load_config` 共用 `assemble_checked`，不碰磁盘）、`env::secrets_from_text`、`ConfigHolder::{edit_lock, read_texts, check_texts, write_texts}`；gateway `http::config` 的六个 handler 共用一个 `edit`（锁 → 比版本 → 改 → 校验 → 原子写 → `reload::reload`，重载失败写回原文）。provider 表单的 `api_backend` 下拉只给 `responses` / `chat_completions` / `anthropic_messages`。测试：runtime `config::edit::tests` 十条（保留注释与键序、凭证只进 `.env`、变量名推导与旧拼法、`auth` 与 key 互斥、引用守卫、`.env` 就地替换与单引号原样）、`holder::tests::edited_texts_are_checked_before_they_touch_the_disk`（校验不碰文件、写后重载、`.env` 仍 0600）；gateway `service::tests::model_settings_are_edited_through_the_gateway_and_reloaded`（读 → 建 provider → 挂模型 → 改默认逐步热装上，旧版本 409、校验不过 422 且文件不动、在用的删不掉、响应里没有凭证值）。另在临时数据目录起一个前台 Gateway，经 Web 设置页真实走了一遍添加 provider（带 key）、添加模型、改默认、删默认模型被拒，核对了两份文件；没有碰真实的 `~/.komo`。`cargo test --workspace`：2519 通过、0 失败、12 忽略；`cargo fmt --check` 通过；`cargo tree -d` 里 toml 一族没有多出版本。未做：没装二进制、正在跑的 Gateway 还是旧版本，所以 5180 那份网页的模型一节在装上之前读不到。

**从 Web 改常用设置与环境变量（2026-10-29，认可）。** 同一套写法（带 `version`、先校验后落盘、原子写、重载、失败写回原文、同一把锁）再开放两组：

- **常用设置**：一张写死的白名单，一项一个键，其余键仍只在文件里改。`default_agent`（选一个已有的 `[agents.*]`）、`[memory] enabled`、`[memory] model`（选一个 completion 模型；不写 = 跟默认模型）、`[memory.retrieval] mode`（`hybrid` / `keyword` / `vector`）、`[compaction] enabled`、`[execution] model_result_bytes`（1–30720，上限见 §8.6 的投影）、`[execution] call_timeout_secs`、`[execution] confirm_timeout_mins`。`GET /v1/config/settings` 每项给：种类（开关 / 整数 / 选项）、文件里写的值（没写为空）、当前生效的值（从快照读；`memory.model` 没写时是默认模型的 alias）、选项或范围。`PUT /v1/config/settings/{key}` 带 `value`，`null` = 删掉这一行回到默认；键不在白名单 404，类型、范围、选项不对 400。只改这一行，节不存在就建上。
- **环境变量**：`GET /v1/config/env` 按 `.env` 里的顺序列出变量名，再补上配置引用了、文件里却没有的名字（provider / 模型的 `env_key`、MCP 的 `bearer_token_env`、`oauth_client_secret_env` 与 `env`）。每个名字带：在不在文件里、当前有没有非空值（`.env` 或进程环境）、谁在用它。**任何值都不返回**——`.env` 是凭证文件，值只进不出。`PUT /v1/config/env` 一次设一批 `{name, value}`：名字只用大写字母、数字与 `_` 且不以数字开头（与 provider 的 `env_key` 同一条规则），值非空、不含单引号与换行，已有的行就地换掉、没有的追加；`DELETE /v1/config/env/{name}` 删掉那一行，还被配置引用的 409 并说出引用方，文件里没有的 404。
- 所有写接口（含模型那一组）都回同一个 `ConfigEditResponse`：模型、常用设置、环境变量三份视图（共用一个新 `version`）加重载报告，客户端不用再分别重读。
- Web 不显示两份文件的路径：设置页说"配置""环境变量"，不说它们在磁盘上的哪儿。
- **实现（2026-10-29）。** kernel `protocol::http` 的 `ConfigSettingsResponse` / `ConfigSetting` / `SettingKind` / `SettingRequest` / `ConfigEnvResponse` / `EnvVarEntry` / `EnvSetRequest` / `EnvAssignment`，`ConfigEditResponse` 加 `settings` 与 `env`；`EnvAssignment` 与 `ProviderUpsertRequest` 的 `Debug` 不印值。runtime 新增 `config::settings`（白名单表、`settings_view`、`set_setting`），`config::edit` 加 `env_view`、`set_env_values`、`remove_env_value`（引用方：provider / 模型的凭证变量、MCP 的 `bearer_token_env` 与 `env`、启用渠道的 `channel_credentials`）；gateway `http::config` 加五个 handler，仍走同一个 `edit`。测试：runtime `config::settings::tests` 四条（视图与选项、就地写且注释还在、清掉删行且没写的不建节、类型 / 范围 / 选项 / 白名单外被拒）、`config::edit::tests` 新增两条（列名字与缺的引用且不出值、批量设与删的守卫）；gateway `service::tests::settings_and_env_vars_are_edited_through_the_gateway_without_values_leaking`。另在临时数据目录起前台 Gateway，经 Web 走了一遍：粘贴整段 `.env` 拆成两行一次保存、删在用的被拒、删没人用的、切开关、改下拉、存数字、越界数字被拒；核对了两份文件，`.env` 仍 0600，之后两份文件还原。`cargo test --workspace`：2526 通过、0 失败、12 忽略；`cargo fmt --check` 通过。没装二进制。

**Web 看 MCP 服务器与向量模型（2026-10-30，认可）。** 两样此前在设置页看不到的东西补上，都只读：

- `GET /v1/mcp`：每台配置过的 MCP 服务器**此刻**的样子，不等握手、不触发重连（`McpHub` 手里的状态）：名字、状态与原因（同 `McpServerStatus`）、传输方式（`stdio` / `http`）、是否走 OAuth、`description`、服务器级的 `exposure`，以及**最近一次握手**列出、按 `tools` 白名单挑过的工具——每个带一行说明、实际的 exposure（`tool_exposure` 覆盖后的）、是否声明为对外（`outward`）与只读（`read_only`）。从没连上过的服务器工具清单为空。凭证变量名不返回；命令行与 URL 在 2026-11-14 起作为 `endpoint` 返回（URL 去掉账号与查询串，`docs/mcp.md` §2.8）。
- Web 的 MCP 一节是一张服务器表（服务器 / 方式 / 状态），点一行进详情：状态与工具数、说明、工具清单、"重连这台"（`POST /v1/mcp/reconnect` 点名这一台）；要登录的给出 `komo auth mcp login <名字>`。增删改服务器仍在配置文件里。
- `GET /v1/config/models` 加 `embeddings`：每个 `type = "embedding"` 的模型项（alias、`model`、协议、`base_url`、`model_provider`、凭证变量名与在不在、`dimensions`），和 `memory_embedding`（`[memory] embedding` 指的 alias）。（最初只读，2026-10-30 同日开放写，见下一段。）
- **实现（2026-10-30）。** kernel `protocol::http` 的 `McpServersResponse` / `McpServerView` / `McpTransportKind` / `McpToolView`，`ConfigModelsResponse` 加 `embeddings`（`EmbeddingModelEntry`）与 `memory_embedding`；runtime `McpConnection` 在 `adopt` 时记下挑过的工具（`listed`，交出工具不清空），`McpConnection::view` / `McpHub::views`；`config::edit::models_view` 列出 embedding 模型项（凭证变量名没写就继承 provider）；gateway `http::mcp::list`。测试：runtime `mcp::tests::views_list_the_selected_tools_with_their_flags`（白名单外不列、实际 exposure / 对外 / 只读、交出工具后清单还在、连不上的为空且带原因），`config::edit::tests` 的视图那条加了 embedding。另在临时数据目录起前台 Gateway，配一台演示 stdio 服务器（四个工具：只读、直出、对外、不挂各一）、一台起不来的、一台要 OAuth 的，经 Web 看了表、两种详情、单台重连，桌面与手机各截了图；没碰真实的 `~/.komo`。`cargo test --workspace`：2527 通过、0 失败、12 忽略；`cargo fmt --check` 通过。已装到本机，7777 上的 `GET /v1/mcp` 能读到。

**provider 表单与模型目录（2026-10-30，认可；替换同日的"provider 组"）。** 设置页按参考设计改：一个 provider 一张卡，卡头是它的显示名称；不再有"组"这一层（同日试过的 `group` 键撤掉，从没进过真实配置）。

- `[model_providers.<id>]` 加可选键 `name`（显示名称），只给设置页用，运行时不读；没写就显示 id。embedding 模型项也认 `name`。
- 新建 provider 先选"第三方模型提供商"（预设：OpenAI、Anthropic、OpenRouter、Google Gemini，选了填好 ID、显示名称、地址、协议与凭证变量名）或"自定义模型 API"（空表）。字段一列排开：Provider ID、显示名称、API 地址、API 协议；类型（对话 / 嵌入）在面板顶上单独切，切了协议下拉只列那一类，配置里不另存类型键，仍由协议看出、API 密钥；凭证变量名与请求时限收在"更多设置"。挂着模型时协议不能在对话与嵌入之间换。新建时 ID 已存在就拦下，不覆盖。
- 表单下面是这个 provider 的**整份模型目录**：一行一个模型（模型 ID、显示名称，› 展开 alias 与窗口 / 默认 effort / 可选档位，嵌入的是维数），可加可删。保存时 provider 的 `PUT` 带 `models`，同一次编辑里写：每行按 alias 增改（alias 没填就由模型 ID 换成合法字符得出），原来挂在它上面、同一类、不在目录里的删掉，删时照常过引用守卫（默认模型、记忆、Agent 用着的整次保存被拒）；别的 provider 的 alias 不让抢，同一 alias 写两次 400。不带 `models` 就不动模型。
- "获取可用模型"：`POST /v1/config/provider-models` 用表单里的地址、协议与 key（没填 key 就用凭证变量或那个 provider 已有的凭证，含 `auth = "chatgpt"`）问 provider 的模型列表——OpenAI 兼容与 Anthropic 是 `GET {base_url}/models`（Anthropic 带 `x-api-key` 与版本头），Ollama 是 `GET {base_url}/api/tags`——交回 id 列表，10 秒上限；表单里刚输入的 key 只进这一次请求，不写 `.env`。结果在目录上方列成可点的标签，点一下加进目录或移出，可筛选。
- 实现：runtime `config::edit::{set_provider_models, CatalogRow}`、`llm::list_models`（与窗口探测共用请求构造，加了两种嵌入协议），`ProviderFields` / `ProviderEntry` / `ProviderUpsertRequest` / `EmbeddingFields` 加 `name`，`ProviderUpsertRequest` 加 `models`；gateway `http::config::provider_models`。测试 `a_provider_carries_a_display_name_and_its_whole_catalog`、`model_ids_come_from_each_vendors_list_shape`。在 demo 数据目录经 Web 走了预设填充、切自定义清空、自定义 provider 带两行目录保存、编辑时删一行保存（模型随之删除）、对本机 Ollama"获取可用模型"，核对了配置文件。

**Web 看渠道状态（2026-10-30，已于 2026-11-13 随聊天渠道删除）。** `GET /v1/channels`、`POST /v1/channels/{id}/probe`、设置页「渠道」一节与 `komo channel list/probe` 都不在了（§11）。

**从 Web 加改向量模型（2026-10-30，认可；同日改为不分组）。** 模型一节能添加、编辑、删除 embedding 模型项，并选记忆用哪个。向量模型不单开一组：provider 就是组，provider 有类型——协议是 `ollama_embeddings` / `embeddings` 的是嵌入组（不另存类型键，由协议看出），组里的模型是向量模型、协议与端点继承组；没挂 provider 的向量模型各自成一组。名字后标"向量"。后端接口仍分两组，因为两类模型项的键不同。组名能改：provider 的 `PUT` 与向量模型的 `PUT` 都可带 `rename`，先把表搬到新名字下（位置与上方注释跟着走），再按其余字段写；provider 改名同步改所有 `model_provider`，向量模型改名同步改 `[memory] embedding`，撞名 409、新名字不合规 400。completion 的 alias 被默认模型、记忆、Agent 到处引用，不在这里改名。仍是同一套写法（`version`、先校验后落盘、原子写、重载、失败写回原文）：

- `PUT /v1/config/embedding-models/{alias}`：整份写这几个键——`type = "embedding"`、`model`（必填）、`api_backend`（`ollama_embeddings` / `embeddings`）、`base_url`、`model_provider`、`env_key`（原来写的是旧拼法 `api_key_env` 就沿用它）、`dimensions`；没给的删掉，表里别的键（`revision`、前缀等）与注释不动。带 `api_key` 只写 `.env`：没写 `env_key` 时变量名用 `<ALIAS 大写>_API_KEY`。同名的模型项不是 embedding 就 400；校验不过 422（例如凭证变量没有值）。
- `DELETE /v1/config/embedding-models/{alias}`：`[memory] embedding` 指着它就 409。completion 那组接口仍拒绝碰 embedding 项，反之亦然。
- 常用设置白名单加 `memory.embedding`，选项是文件里的 embedding 模型项；向量模型行上"让记忆用它"走的就是这一条。
- **记忆在用的那个换了（改它的键、或改 `memory.embedding`）要重启 Gateway 才生效**：向量后端只在启动后的后台探测里装上（§9.5，`memory.embedding` 不热重载，§9 的 `[memory]` 热重载那条），重启之后按新空间自动登记并补齐新的索引代次，追平之前检索按 §9.4 如实降级。Web 写完这类改动就明说"重启 Gateway 才换上"并给出 `komo gateway restart`，并提醒相关度门槛 `min_similarity` 是按旧模型校准的。
- **实现（2026-10-30）。** kernel `EmbeddingUpsertRequest`（`Debug` 不印 key）；runtime `config::edit::{upsert_embedding_model, remove_embedding_model, EmbeddingFields}`（协议只认 `ollama_embeddings` / `embeddings`，挂的 provider 要存在），completion 那组的拒绝措辞改指向向量那一组；`config::settings` 白名单加 `memory.embedding`（选项 = embedding 模型项，生效值报文件里指的 alias）；gateway `http::config::{put_embedding_model, delete_embedding_model}`。测试：runtime `config::edit::tests::an_embedding_model_is_written_whole_and_guarded`（整份写、表单外的 `revision` 与注释留着、key 只进 `.env` 且变量名推导、协议 / provider / 撞名 / 在用 / 不存在各被拒）、`config::settings::tests` 视图那条加了 `memory.embedding` 的选项；gateway `settings_and_env_vars_are_edited_through_the_gateway_without_values_leaking` 加了建 → 列出 → 成为选项 → 删。另在临时数据目录起前台 Gateway 经 Web 走了一遍添加（带 key）、让记忆用它、删在用的被拒、编辑，回执都给了重启提示，核对了两份文件（`.env` 仍 0600）后还原。`cargo test --workspace`：2528 通过、0 失败、12 忽略；`cargo fmt --check` 通过。已装到本机（2026-10-30），7777 上 `GET /v1/config/models` 列出 `embedding`、`memory.embedding` 的选项里有它。改成 provider 带类型、组名可改（2026-10-30）：runtime `config::edit::{rename_provider, rename_embedding_model}` 与测试 `renaming_moves_the_table_and_its_references`（注释与位置跟着走、引用一并改、行尾注释留着、撞名 / 不存在 / 不合规 / 改错类型被拒）；在 demo 数据目录经 Web 建了嵌入 provider、往里加向量模型、给 provider 与独立向量模型改名，核对了配置文件。更早一版改为不分组后（只动 `apps/web`）在临时数据目录又走了一遍：provider 卡里选"向量"添加（不写 `base_url` / `env_key`，继承 provider）、添加独立的（带 key，`.env` 仍 0600）、让记忆用它、编辑、在同一张卡里加对话模型、删除，桌面与手机各截了图，之后文件还原。


Fedora 使用 systemd 管理，Mac 使用 launchd；服务管理器运行前台形式的 Gateway。**单元名是全局的（`komo-gateway.service` / `dev.komo.gateway`），只有默认数据目录 `~/.komo` 拥有它。** 别的 `KOMO_HOME` 走 `komo gateway` / `stop` / `restart` 会被**拒绝**并告诉你去前台跑 `KOMO_HOME=… komo gateway --foreground`：那条路会把单元文件改写成指向这个数据目录，现役服务随即被换掉——2026-09-21 实测过一次，`KOMO_HOME=/tmp/… komo config check` 经 `connect_or_start` 起服务，把现役单元换成了一份 debug 构建 + 沙箱数据目录。`komo gateway status` 会印出单元实际在服务哪个数据目录，与当前 `KOMO_HOME` 不一致时明说。**单元文件只设 `KOMO_HOME`（与可选的 `KOMO_LISTEN`）和 `PATH`，不加载 `.env`、不含任何凭证**。`PATH` 取自写单元的那个进程（操作者的 CLI），单元在每次 start / restart 时重写，`PATH` 随之刷新；写单元的进程没有 `PATH` 或为空就不写这一项，不编默认值。写它的原因（2026-09-24）：`bash` 工具的子进程继承 Gateway 的环境，而 launchd / systemd 默认只给 `/usr/bin:/bin:/usr/sbin:/sbin`——实测一次会话里 `komo`（`~/.cargo/bin`）与 `rg`（`/opt/homebrew/bin`）都是 `command not found`，白白耗掉几轮。`PATH` 不是凭证，下面几条理由都不适用于它。凭证不进单元的理由：launchd 没有 `EnvironmentFile` 的等价物，只能把值抄进 plist，那是把密钥复制到第二个文件；走进程环境还会让 `.env` 的热重载失效，并让每个子进程与日志都可能看到它。`.env` 由 Gateway 自己读成 `Secrets`（§3 热重载覆盖它），需要凭证的 Python 模块按**变量名**声明（§5.3），Gateway 在起子进程时按名注入。Mac 若后续需要操作用户桌面应用，应按登录用户的执行环境配置。后台服务不会让睡眠中的电脑继续执行任务。[Fedora systemd](https://fedoraproject.org/wiki/Packaging:Systemd) · [Apple launchd](https://developer.apple.com/library/archive/documentation/MacOSX/Conceptual/BPSystemStartup/Chapters/CreatingLaunchdJobs.html)

**在 Gateway 里重启自己**（2026-10-13）。`bash` 工具的子进程带着 `KOMO_RUN`，`komo gateway stop` / `restart` 见到它就不当场做：同步做等于让 Gateway 停掉正在跑这条命令的自己——停机要等手上的调用收尾，那个调用正等着 Gateway 停下，互相等到服务管理器动手杀，这次调用的结果永远落不了盘；新 Gateway 起来时这条命令还在等它就绪，恢复扫描看见"上一代的子进程还活着"，把这条 Run 停在等人上（实测：TUI 里 `!komo gateway restart` 转了两分钟，事件订阅报 `error decoding response body`）。现在交给这条命令之外的人在它结束之后做：launchd 下起一个**自己进程组**的 `komo gateway <stop|restart> --after-pid <pid>`（`bootout` 不连它一起带走），等发起的命令退出再留 1.5 秒让结果落盘、Run 收尾，输出写 `logs/gateway-restart.log`；systemd 下后台进程躲不过 `stop`（同一个 cgroup），所以先按当前环境重写单元，再用 `systemd-run --user --on-active=2` 挂一次 `systemctl --user <verb>`。命令本身立刻返回一句"等它结束之后再重启"。`--after-pid` 是隐藏参数，只给那个后台进程用。只认 `bash`：`python` 的子进程没有 `KOMO_RUN`。TUI 的 `!` 命令也经 `bash` 工具跑，子进程同样带 `KOMO_RUN`（值是 conversation ID，不是输入 Run，所以 `komo memory add` 在 `!` 里照旧拒绝而不是记成 Agent 的）与 `KOMO_SESSION`，所以 `!scripts/install-local.sh` 末尾的 `komo gateway restart` 也走推迟；`!` 跑过 `detach_after_secs` 会转后台（`docs/storage-durable-d5.md` 决定 9），推迟的重启在它结束、结果落账之后才到——systemd 那 2 秒内没落完的，停机时被终止并在历史里留说明。systemd 这一支没有在真机上跑过（§14）。

默认监听回环地址。首版远程访问可通过 SSH 转发连接；直接开放网络监听时需要 HTTPS 和认证。选择远程实例时，不因连接失败而启动一个本机替代实例。`status` 与 `stop` 不隐式启动服务。

## 4. 六个基础工具

| 工具     | 输入与输出重点                                       | 执行约束                                             |
| -------- | ---------------------------------------------------- | ---------------------------------------------------- |
| `read`   | 路径、读取范围（`start_line` / `line_count`，也认 pi 的 `offset` / `limit`；不认识的参数直接拒，2026-10-26）；返回文本和文件版本（抬头印版本哈希前 12 位） | 大文件截断，明确显示未读范围                         |
| `write`  | 路径、完整内容、可选预期版本；可选 `then_run`（写完紧接着跑的命令） | 原子替换；覆盖现有文件需检查版本（完整哈希或 ≥8 位前缀；`{}`/`null` 按没给），回执印新版本。带 `then_run` 见下文 |
| `edit`   | 路径、`edits[]`（每处：明确匹配内容、替换内容、可选 `replace_all`）；可选 `then_run` | 匹配失败返回错误，不模糊猜测；多处对原文件匹配、互不重叠，一处失败文件不动（见下文）。带 `then_run` 见下文 |
| `rg`     | 正则、搜索路径、文件 glob；返回「路径:行号:正文」    | 只读（`Operation::ReadFile`，与 `read` 同属可并发的一类）；这台机器上没有 ripgrep 就不挂这个工具 |
| `bash`   | 命令、工作目录、超时；返回退出码和输出               | 管理进程组、限制输出、支持取消；超时也交回到点前的输出 |
| `codemode` | 一段 TypeScript / JavaScript 脚本；返回脚本的输出 | 跑在 djs 里，零直接文件 / 网络 / env / 进程访问；脚本里经 `await tools.<name>()` 调只读工具、写工具、bash 与 MCP（见下文与 `docs/codemode.md`） |

**`python` 工具删除**（2026-10-15）。模型不再有 `python`：`codemode`（2026-11-24 起为 djs TS/JS 引擎，经 `tools.*` 调其他工具；此前为 Monty）覆盖并发编排、聚合与过滤，需要完整 Python（第三方库、本地脚本）就用 `bash` 跑 `python3`；Gateway 不再管理 Python 虚拟环境（`python-envs/`、`[paths] python_env_root`、`PythonHost`、`env_version`、`KOMO_ARTIFACT_DIR` 都没有了）。旧记录照常解码与回放：`Operation::PythonCode` 与 `PlanVersions.env` 只为解码旧计划保留（没有构造方、没有写入方），投影只认落盘事实、不认工具名，所以历史 `python` 结果逐字节不变；`artifact://files/…` 仍读得到会话目录 `artifacts/` 里已有的产物，只是不再有新的写入方。恢复时的通用规则见 §8.6。

**`shell` 改名 `bash`**（2026-10-15）。模型看见的工具名从 `shell` 改成 `bash`——它本来就是 `/bin/bash -c`（没有 bash 退到 `/bin/sh`）。`Operation::ShellCommand`（序列化标签 `shell_command`）不动。改名前落账的记录照旧叫 `shell`：投影（`komo-kernel::projection`）与 TUI 对 `shell` / `bash` 两个名字同样处理，回放逐字节不变；恢复时一条按 `shell` 落账、已 `started` 而无结果的调用走 §8.6 那条通用规则（工具名已不在工具表里的在途调用记 `uncertain` 交给模型），不重跑也不当"没有这个工具"。Profile / skill 里写的 `tools = ["shell"]`、`requires_tools: [shell]` 要自己改成 `bash`，没有别名。

**`edit` 一次改同一个文件的多处：`edits[]`**（2026-10-21，照 pi 的 `edit` 与 `applyEditsToNormalizedContent`）。参数是 `path` 加 `edits: [{ match_text, replace_text, replace_all? }]`。语义与 pi 一致：每一处都对**原文件**匹配，不在前一处改完的结果上接着找；每一处必须唯一，除非这一处写了 `replace_all`；`match_text` 为空串就拒；各处的匹配区间重叠（含嵌套）就报错，首尾相接不算；全部成立才从后往前替换。报错点名是第几处（`edits[i]`）。整个调用是原子的：任意一处不成立，文件一个字节都不动。预期版本照旧只有一个来源——`prepare` 读到的那份内容哈希，绑定一次；保护路径照旧在 `prepare` 拒。照 pi 的 `prepareArguments`，`edits` 编成 JSON 字符串、或只给一个对象而不是数组，`prepare` 先摆正再解析。旧的单处写法（顶层 `match_text` / `replace_text` / `replace_all`）照常解码、执行，就是只有一处的 `edits`，`prepare` 给它补上明确的 `replace_all`，计划参数与此前逐字节相同；schema 里不再给它们，两种写法混用、都没给、`edits` 是空数组，都是 `InvalidArguments`。description 与系统提示引导模型"同一文件改多处，用一次 edit 带多个 `edits[]`，挨得近的改动合成一处"；此前（2026-10-15 起）是让模型在同一轮连发几个 `edit`，执行器的屏障让那样仍然成立（§6），只是每处都要一次往返、各绑一次版本。

**`then_run`：改完紧接着跑一条命令，一次调用、一条结果**（照 SoL-Pi 的 Action Fusion，省掉"改 → 模型 → 跑"中间那一次往返）。`edit` / `write` 的参数可以带 `then_run: { command, timeout_secs? }`；`prepare` 用 `bash` 自己的计划构造把它做成第二步，挂在计划的 `then_run` 上，`execute` 从 `plan.then_run` 取它；改动那一步照样受 §7 那条硬限制（不写 komo 自己的状态）。执行（`tools::fusion`）：改动失败 → 命令不跑，结果里写 `[then_run:skipped]`；改动之后目标的内容哈希必须仍是改动留下的那一份，否则同样跳过；命令走 `bash` 的正常执行（进程组、时限收紧到活动执行时限、取消），输出流进**同一次尝试**的 stdout / stderr；非零退出照实报（`exit_code`），改动不回滚。结果是 `{ mutation, then_run: { status: succeeded|failed|skipped, result } }`，状态只有"改动成功且退出码 0"才是完成；正文依次是改动的结论、`[then_run:…]` 标记、命令的输出。这次运行的能力面里没有 `bash`（或执行器没装它）时，带 `then_run` 的调用不放行、不执行，交回一句原因；交给模型的 schema 也一并摘掉 `then_run`。组合调用是写，所以是并发调度里的屏障（§6）。恢复见 §8.6。

**搜索走 `rg` 工具，不拼 bash 命令。** 两者结果一样，计划不一样：`rg` 的计划是一次**只读**动作（`Operation::ReadFile`，目标是搜索范围），所以它能和别的读同时在飞（§6）、恢复时可以直接重读（§8.6）。codemode 脚本同时允许 rg 与 bash；bash 的计划仍是顺序屏障，任意命令的恢复默认 unsafe（§4）。（2026-10-11 之前还有一条理由：`bash` 一律 Ask，只读搜索每次都停下来等人；审批删掉之后这条不再成立，§7。）HTTP 请求通过命令完成（需要库就 `bash` 跑 `python3`）；Git、构建、测试、HA 和记录查询都组合这些基础工具。

`rg` 内嵌 ripgrep 的**书库**——[`grep`](https://github.com/BurntSushi/ripgrep/tree/master/crates/grep)（匹配、搜索、打印）加 [`ignore`](https://github.com/BurntSushi/ripgrep/tree/master/crates/ignore)（遍历：隐藏文件、`.gitignore`、覆盖 glob）——**进程内跑**：不起子进程，机器上也不需要装 `rg`。要书库不要命令，是因为外部二进制要么没装、要么各家版本不同；而遍历规则本来就该用这套经过验证的实现，不该自己再写一遍。正则语法就是 Rust regex（只连 `grep-regex`，不带 PCRE2）。遍历与搜索是阻塞的，所以跑在 `spawn_blocking` 上、匹配经队列流式写进输出存储（§8.3），取消与超时靠一个停止标志让那边收手。**默认完整保存匹配，不设 8 MiB 存储上限；给模型的视图按 30 KiB / 2000 行投影**（放不下给开头预览），仍是完成；**命中超过 100 行且写下超过 16 KiB 时，工具自己的预览换成统计**：一共几行、几个文件、命中最多的 10 个文件，再给开头 100 行（≤ 8 KiB，所以预览总比写下的短、投影一定印出完整输出入口），完整匹配照样保存（照 pi `grep` 的 100 条上限；2026-10-28 统计 8 次 rg 结果超过 15 KB，在整个 `pi/packages` 下搜 `nested` 写下 107 KB，截下来的头部用不上，模型最后还是缩小范围重搜）；**超时（默认 30s）也交回已找到的部分**，标 `timed_out`、状态记失败（没搜完和"有读不了的"一样是不完整的搜索），不是一句光秃秃的"超时"。一行最多印 500 列（`rg --max-columns 500 --max-columns-preview`）：JSONL 事件一行动辄几十 KiB，不截的话一行就吃掉整份预算，要看全行就 `read` 那一行。停止标志被写入器看见时报的错**不能是 `Interrupted`**——`write_all` 会把它当成"再试一次"原地重试，搜索线程空转、队列不关（2026-09-24 实测：`cron|schedule` 搜 `~/.komo` 的副本，写满 8 MiB 后线程在 `write_all` 里空转，跑满 30s 只拿回"超时"、线程也不退出；修后 debug 构建 4.2s 完成，截到 500 列后只写下 2.9 MiB；把上限压到 1 MiB 时 3.3s 返回截断结果）。

**`bash` 超时也交回已有的输出**（2026-10-11）：到点终止进程组之后，结果是 `timed_out: true` 的失败、正文抬头 `timeout=<N>s`，后面照常是到点前 stdout / stderr 的首尾摘录——与 `rg` 超时交回已找到的部分同一条。起因是真实会话里的轮询循环：`for … sleep 15` 跑满时限只换回一句"超时"，模型看不到最后一次查到的进度，只能把整个循环重跑。（2026-10-19 起工具描述不再教"一条命令里循环轮询"，等状态改挂 `monitor`，见下一条。）回归测试：`tools::shell::tests::a_timeout_hands_back_what_was_printed_before_it`。

**长等待不占住对话（2026-10-19）。** 同一会话严格串行，插话只在一轮的调用全部收尾后并入（§6），所以 home 里一条跑十五分钟的 bash 轮询会让用户的话排十五分钟（会话 01a151ec，2026-10-19：子代理里的 bash 轮询单次 815–900 s）。起初只改了工具描述，模型预测不了时长，没拦住；实测（2862 次 bash 调用）224 次跑过 60 s、18 次过 600 s，65 次带 `sleep`、其中 35 次在跑过 60 s 的那 224 次里。现在两道机制（`docs/monitor.md` §8）：① **自动转后台**：对话会话里 `bash` 跑过 `[execution] detach_after_secs`（默认 120，热生效，0 = 不转）还没完，调用立刻以「已转后台 #id」结算，活子进程交给 Gateway（与 `monitor` 同一个 id 空间，`monitor_stop` 停得掉），结束时退出码与输出尾部以 `bash-done:{call_id}` 内部输入交回会话；原 `timeout_secs` 从调用开始算；任务会话、Cron 的 Run、子 Run、codemode 内层调用不转；重启时没交回的补一条「结果不明」。② **对话会话里禁 `sleep` 等待**：`prepare` 拒绝字面量 ≥ 10 s 的 `sleep`，提示改挂 `monitor`；任务会话仍可 sleep。工具描述同步重写：慢命令照常写、`timeout_secs` 按预计给足，等状态挂 `monitor`，要接着做一串事派 `task`。

**后台任务（`task`）不是第七个工具，是一条编排操作（2026-10-16 定并落地）。** 模型把一件自包含的事交给一个**独立的任务会话**去跑，自己不等：

```text
task(prompt, title, task_id?, model?, effort?, contract?, context?)
  无 task_id → 新开任务会话（kind = task，同一个 Agent），回"已派出 #2a9c：标题"，这一轮照常往下
               context = "fork" 时任务带着这段对话起步（见下）
  有 task_id → prompt 提交进那个已有的任务会话，它带着自己的历史接着做
  只有 task_id → 查进度：回那个任务最近一条 Run 的快照（状态、已跑多久、正在执行的调用与输出尾部），不提交任何输入
  任务的 Run 进终态 → 同一次提交里结果作为一条内部输入交回派它的会话（请求键 task-result:{子 conversation}:{首个输入}，只交回一次）
```

- **不是子代理。** 跑任务的是派它的会话的同一个 Agent（§6.1：Session 绑定一个 Agent，任务会话不换人格）；它拿不到父的消息历史，因为它是另一个会话，不是因为另一套提示。任务会话按主 Agent 装配（记忆、skills 照常），能力面里**没有 `task`**——深度只有一层，结果只交回一层。**系统提示的 `base` 段末尾多一段任务模式**（2026-10-28）：中途没人能回答，几种做法代价不同或方案与代码对不上时自己选更保守的接着做、在最后的回复里写明，只在做完或真的做不下去（缺权限、缺信息又查不到、前提不成立、后果难以撤回）时才结束——否则它照身份指令里的「先问一句」把事停在一半交回来（同一天四个任务里三个第一轮就这样交回，`stopReason=stop`，代码改到一半、测试没跑）。fork 任务的系统提示是父那份，同样的话写在 `FORK_NOTICE` 里。最后的回复末行写 `状态：完成` 或 `状态：受阻：原因`（带结果契约时只给 JSON），交回的标题按它定；没写状态行的回答在任务会话里自动续跑一次再交回（`docs/background-tasks.md` §2c）。
- **`model` / `effort`**：`model` 填 `[model.<alias>]` 的 alias，可选值以 enum 写进工具说明；`effort` 按所选模型的档位校验（§13.3）。都在 `prepare` 里按当前配置快照校验，不认识的拒绝并列出可选值（例外：只给 `effort` 不给 `model` 时，所选模型——Agent 的默认或那个任务上一条 Run 的——只有执行侧知道，档位在派出那一步校验，不合格同样是一条落账的失败结果）。可选 alias 是 `model` 参数的 JSON-schema `enum`，按每一段装配时的当前配置渲染。省略时，新任务用 Agent 的默认；接着做（有 `task_id`）沿用那个任务上一条 Run 的。它们以名字写进子 conversation 的 `komo.task`，每个阶段按当前配置解析（§6.2）。**交回父会话的那条输入不带它们**，按父会话自己的默认——任务用便宜模型，父的转告不跟着降级。可选值写进 schema 的代价：改 `[model.*]` 让工具前缀变化，而且 enum **不冻结**——在飞的 Run 从下一次请求起也看到新的列表（提示缓存从工具定义起失效一次）。`[model.*]` 很少改，先不冻结。
- **`contract`**：结构化结果的契约（JSON Schema，校验器认得的子集，与旧 `delegate` 的 `output_schema` 同一形状）。它记在子 conversation 的 `komo.task.contracts`（key 是输入的 submission ID），装配时补在那条输入的任务后面（系统提示不变）；交回之前用**同一份校验器**（`executor::check_contract`）复验任务的最后回复，复验结论写进交回的那条输入。
- **查进度（2026-10-19）**：只给 `task_id`、不给 `prompt` 是只读查询，计划是 `Operation::TaskStatus`、`SafeReread`（中断后可直接重查），不建会话、不受理输入。快照取自子 conversation 的 `komo.live`、entry 与 `komo.task`（最近一条 Run：状态、已跑多久、轮数与调用数、上次活动、正在执行的调用与参数摘要、等什么、终态的结论），渲染成一段中文（`TaskProgress::render`）；正在执行的调用再带 stdout 尾部（至多读末尾 2 KiB、留最后 8 个非空行），读 `tool-output/<conversation>/<task>/<attempt>/stdout.txt.partial`（已发布就读 `stdout.txt`，stdout 为空退到 stderr），读不到不是错误。起因：会话 01a151ec（2026-10-19）里用户两次问"为什么要这么久"，没人说得出任务在做什么。主动报进度（任务自己隔一阵说一句）没做，见 `docs/background-tasks.md` §7。
- **追问是插话（2026-10-23，§6）**：有 `task_id` 且没有 `contract` 的追问以插话受理，任务正忙时在它下一步之前并进它正在跑的那条 Run，结果由宿主那一次交回；带 `contract` 的追问照旧排在后面（并入会沿用宿主的契约，新契约会丢）。
- **`context: "fork"`（2026-10-23 定并落地）**：新开任务时可以带着父会话此刻的对话起步，而不是只拿 `prompt`。子 conversation 从父此刻最新的 entry `fork(at)`、沿 `parent.at` 读父的历史，系统段取父那份；fork 沿用父的能力面（含 `task`，派出那一步拒——下面"能力面"那条唯一的例外）、模型与 effort，首请求以父的上一次请求为逐字节前缀，复用父的提示缓存。见 `docs/background-tasks.md` §2b。
- **Cron 触发的 Run 不能派任务**：交回 Cron 会话的那条结果没有对端也没有看客，回复投不到任何人。`prepare` 拒绝，理由让它自己把事做完。
- **同一轮派几个就是几个在并行**，各自交回；宿主还在跑时并入（§6 插话），否则各开一条 Run。"派几个、等齐了汇总"因此不在同一轮里完成。
- 交回、重启补挂看客、"需要你判断"的投递见 `docs/background-tasks.md`。

**取代 `delegate` / `dispatch` / `follow` 三个。** `dispatch` + `follow` 就是 `task` 的两种用法；`delegate`（同步委派：父等子）**删掉**——不阻塞的子任务不能留在父的 conversation 里，挪出去就是任务会话；同步委派穿进核心的那些东西是 §2 那条规则要去掉的。旧的 `delegate` / `dispatch` / `follow` 调用与旧会话不再读（新存储不迁移，§8）。

**`update_plan` 已退役（2026-10-16）。** 它曾让模型报一份整份的工作计划，唯一的消费方是在线压缩的"计划边界"；压缩改为只按上下文窗口触发之后就没有用处了，工具、提示里那句话、计划折叠一并删掉。

**`codemode` 是组合，不是新能力。** 模型写一段 TypeScript / JavaScript（`async` 函数体，顶层可用 `await` / `return`），在 djs（纯 `no_std` Rust JS/TS 引擎，2026-11-24 起取代 Monty）里跑，跑在 komo 自己起的 worker 子进程中——语言本身没有任何直接文件、网络、环境变量或子进程访问，所有外部操作一律经 `await tools.<name>({ ... })` 调其他工具——放行 `Operation::ReadFile`（`read`、`rg`）、`Operation::WriteFile`（`write`、`edit`）、`Operation::ShellCommand`（`bash`）、`Operation::McpCall`（含写操作）与只读 `Operation::Komo` 的计划；带 `then_run` 的、编排操作与 codemode 自己仍要在脚本外调。只有脚本的输出回到模型。2026-10-11 之前还要"Policy 直接 Allow"；Policy 删掉之后范围外的读也放行（与当时的 auto 一致），边界是语言本身（§7）。**脚本里的子调用逐次持久化**（2026-10-13；2026-10-25 起是外层任务名下 `kind: "nested"` 的工具子任务，交付结果在 `komo.nested` 槽位，不进 transcript，模型只看见外层结果）：中断后整段重跑脚本：已交付的子结果按序原样接回，停在 `execute` 而没交付的按双 Safe 准则判（§8.6），unsafe 的那次先核实记录的存活子进程（probe），完整输出可验证且能重建脚本视图就复用，余下绝不重做；脚本的时钟、随机数种子与流式并行交付批次（`Nondet::Deliver`）经宿主、记成外层任务的 memo，恢复时原样还回去，所以重跑完全确定，越过已记录的前缀之后新调用照常执行；分歧（工具名 / 参数 / 读数 / 交付批次对不上）或结果不明整段记 uncertain 交给模型。因为脚本里可能有写工具、bash 或 MCP 写，codemode 不再算只读计划（`is_read_only()` 为 false），是同一轮里的屏障（§6）；脚本内部通过原生 `Promise.all` / `Promise.allSettled` 与流式 `wait` 支持多跳并发流水线。见 `docs/codemode.md` §5、§7。工具发现函数（`api()` 等）、子调用返回、256 次上限、输出截断与被打断后的处理写在 `tool://codemode/doc`（`crates/komo-tools/src/codemode/doc.md`），不在工具定义里（见上文「工具定义瘦身」）。

**MCP 工具也不是第七个工具，是操作者接进来的外部能力。** `[mcp.servers.<name>]` 里配的服务器在 Gateway 启动时连上（要登录的，登录后下一条 Run 受理时连上，不用重启；`docs/mcp.md` §2.2），每个工具注册成 `mcp__<server>__<tool>`，与内置工具走同一条 `prepare` / 落账的路；只读与否由操作者声明，不信服务器自报——它决定恢复时能不能直接重读（§8.6）。codemode 脚本里 MCP 工具都能调，只读声明只决定中断后能不能重做（2026-10-13 之前它还决定 codemode 能不能调）。**默认不声明给模型**（2026-10-14，照 pi 的 `exposure`）：`exposure = "codemode"` 的 MCP 工具不进 schema、只在 codemode 脚本里调，脚本用 `api("<服务>")` / `api({ query })` 查精简签名（旧的 `searchTools` / `describeTool` / `describeNamespace` 及 snake_case 别名照旧）；系统提示的 `services` 段每台服务器一行摘要（配置的 `description`，没写就是服务器 instructions 的第一行），instructions 全文只在脚本里读。`direct` 照常声明，`hidden` 不挂。见 `docs/mcp.md` §3。

**`komo` 工具也不是第七个基础工具，是"自己的状态"这一层（2026-11-11 定）。** 它不做事——读写文件、搜索、跑命令仍是上面那六个——只让模型操作 komo 自己的状态：记忆、目标（含它们的定时）、找会话、任务清单。此前这些由系统提示教模型在 `bash` 里跑 `komo <子命令>`，而命令执行的地方不一定有 `komo` 二进制、也不一定连得到 Gateway。参数只有 `action`（"领域.动作"，enum：`memory.add` / `memory.search` / `memory.forget`、`goal.add` / `goal.next` / `goal.wait` / `goal.resume` / `goal.done` / `goal.link` / `goal.list` / `goal.attach` / `goal.detach`、`goal.retire` / `goal.schedule` / `goal.unschedule` / `goal.run`、`session.search` / `session.list`、`task.list`，共 17 个）与 `params`（对象）；`goal.attach` / `goal.detach` 是任务把自己挂到目标上 / 摘下，只有任务会话里能用、不要用户原话；`task.list` 认 `goal` 过滤，`goal.list` 每项带 `tasks` 计数；各动作的字段不进 schema，写在 `tool://komo/doc`，`params` 填错时 `prepare` 的报错列出该动作认的字段。

- **在 Gateway 进程里执行，不经 shell，不走 HTTP 回环。** 工具本体在 `komo-tools`（它不能依赖 gateway）：`prepare` 把 `params` 反序列化成 kernel 里现成的请求类型（`MemoryAddRequest`、`MatterAddRequest`、`MatterActionRequest`、`ScheduleSpec` …），`execute` 经 `KomoService` 这个接缝交给 Gateway——接缝是个空槽（同 `bash` 的 `DetachSlot`：服务要等整份 `GatewayState` 才造得出来，装配完再接上），Gateway 的实现与 HTTP handler 直接调用 `komo-gateway::service` 下的共享服务，规则只有一份："改承诺类操作要有这个 Run 里的用户原话、任务会话与 Cron 被拒"、`memory = off` / `private` 的会话被拒、版本冲突，工具与路由自然一致。
- **身份取自 `ToolContext`**，不读 `KOMO_SESSION` / `KOMO_RUN`：会话是这个会话，Run 是输入 Run（与 `bash` 子进程的 `KOMO_RUN` 同一个口径）；`params` 里给 `session` / `run` 会被当成未知字段拒绝。请求键取这次工具调用的 id。
- **只读动作**（`*.search`、`*.list`）：计划是 `Operation::Komo` + `SafeReread`，可与相邻的只读调用并发、中断后可直接重跑；写动作是 `NoSafeRecovery`，顺序执行、中断后不重跑，交给模型判断。同一个工具里读写混着，所以 `Tool::replay` 声明 `Safe`（只否决不放行：两边都 `Safe` 才重跑），并发分组按动作判断（`Tool::parallel_for`，分组在 `prepare` 之前，只看工具名与原始参数）。`memory.search` 的输出首行带 `MEMORY_QUERY_MARKER`，记忆提取据此不把查到的已有记忆当新证据（§9.4）。
- **不含** `memory.confirm`（那是用户的动作）、`area.*`（领域并进约定）、Gateway 的重启与停止。所有会话都挂（主会话、任务会话、定时任务会话）；codemode 脚本里只放行它的只读动作（memory.search、goal.list、session.search / list、task.list、intervention.list；2026-11-20 起，此前跟随"只放行读写文件、bash、MCP"一律被拒），写动作到顶层调。现有的 `komo memory|goal|area|session|cron …` 子命令并存一个版本，之后 Agent 用的那几组再删。
- 系统提示的「komo 自查」段（下文）随之只在挂了 `komo` 工具时出现，指向这个工具。

工具执行的公共能力放在 ToolExecutor：参数校验、执行计划生成、执行状态保存、取消和输出限制。

**每次运行有它自己的能力面（`AgentSurface`）。** 这次允许调用哪些工具是一个显式的集合：**交给模型的工具 schema 与执行时查找的表出自同一份能力面**，所以两边不可能分家。schema 是能力面的投影：`exposure = "codemode"` 的 MCP 工具在能力面里、不进 schema（只在 codemode 脚本里调，`docs/mcp.md` §3）——隐藏 schema 不等于撤权。能力面里没有的名字，执行器不认——模型自己拼出这个名字，拿到的是"这次运行的工具集里没有它"，而不是"进去试试看"。执行器手里那份全局工具目录只用于**发现与构造**（`komo skills` 的 `requires_tools` 门控也问它），**执行时一次都不回退到它**：能回退就等于能力边界只是一句建议。任务会话是这条边界的使用者之一（它的 schema 里没有 `task`，于是它也调不动 `task`；2026-10-16 之前是子代理的能力面里没有 `delegate`）。**唯一的例外是 fork 任务会话**（2026-10-23，`docs/background-tasks.md` §2b）：为了与父的请求逐字节同前缀、复用提示缓存，它的能力面照抄父的、含 `task`，派任务在派出那一步被拒（调用方 conversation 自己有 `komo.task`），调用照常落一条失败结果——schema 与执行仍出自同一份能力面，执行器照旧不回退到全局目录。

工具**能不能**调用由能力面决定；一次**具体调用**能不能做由工具自己的 `prepare` 决定（参数、版本、目标；§7 那条硬限制也在这里）。没有第三层：能力面给了、`prepare` 过了，就执行（§7）。

```rust
#[async_trait::async_trait]
pub trait Tool: Send + Sync {
    fn definition(&self) -> ToolDefinition;

    async fn prepare(
        &self,
        args: serde_json::Value,
        ctx: &ToolContext,
    ) -> Result<ExecutionPlan, ToolError>;

    async fn execute(
        &self,
        plan: ExecutionPlan,
        ctx: &ToolContext,
    ) -> Result<ToolOutput, ToolError>;

    /// §8.6：这个工具现在声明的重放策略。started 而无结果的调用，计划里记下的与这里的
    /// 都是 Safe 才重跑；否则中断结果交给模型。默认 Unsafe，read / rg / codemode /
    /// 只读 MCP 覆盖成 Safe。
    fn replay(&self) -> Replay {
        Replay::Unsafe
    }
}
```

这是接口示意，辅助类型省略。prepare 可以解析参数和检查元信息，但不能通过运行命令等方式提前执行代码——`prepare` 没有副作用，副作用只在意图提交之后（§8.5）。

`ExecutionPlan` 带 `recovery: RecoveryMode`（§8.6，决定计划里记下的重放策略）与 `plan_hash`，由 `prepare` 填写，模型参数不能指定。`execute` 按值收 `ExecutionPlan`（2026-10-11 之前收的是只能凭 Policy 允许或审批换来的 `ApprovedPlan` / `Proof`，随 Policy 一起删掉，§7）。

ToolContext 由 Gateway 创建，包含 Session / Run / ToolCall 身份、工作目录、只读根、受保护路径名单（§7）和取消信号，不能由模型参数提升。

bash 子进程使用明确的环境变量集合。取消时停止所属进程组并等待回收，而不仅仅是丢弃异步等待。Tokio 默认不会因为进程 handle 被丢弃就终止进程。[Tokio process](https://docs.rs/tokio/latest/tokio/process/index.html)

**工具定义瘦身：长说明按需读，不进工具定义（2026-10-23）。** 每次模型请求都带全部工具定义，它排在提示最前面、跨会话共享，基本是缓存读，但仍约占 komo 等效成本的 4%（2026-10-23 统计），而低频工具的细则大多数 Run 根本用不到。做法：

- `ToolDefinition` 多一个**不发给模型**的 `doc: Option<String>`（`#[serde(skip)]`；Responses / Anthropic / Chat Completions 三条路的请求体都是逐字段拼的，不带它，各有一条测试守着）。`tool://<工具>/doc` 有 `doc` 时返回"简短说明 + 长文档"，没有就照旧只返回说明。
- 有 `doc` 的工具：`monitor`（写脚本的后几条守则、事件合并、轮询间隔、时限、`resume_after_restart`）、`task`（并行、追问、`contract`、查进度）、`codemode`（发现函数 `ALL_TOOLS` / `search_tools` / `describe_tool` / `describe_namespace`、子调用持久化与中断重跑、256 次上限、输出落盘与结果预算）、`read`（`path` 认的 `skill://` / `tool://` / `artifact://` 各种形式）。它们的 `description` 只留做什么、何时用 / 不用和最关键的规则，末尾一句"用前先 read tool://<名>/doc"（`monitor` / `task`）或指向 doc（`codemode`）。**只是换了位置，细则一个字没丢。**
- **路由规则只留一处**：系统提示的 `rules()` 按这次挂了哪些工具写"找代码用 `rg`、看文件用 `read`、多处用 `codemode`……"，`bash` / `rg` / `codemode` 的 description 不再重复这几句；`bash` 里 `timeout_secs`、等状态挂 `monitor`、对话会话里 sleep 被拒这类**不重复**的约束照旧。
- `edit` / `write` 共用的 `then_run` 描述缩成一句；`rg` 的参数描述精简（语义不变）。
- 代价：第一次用 `monitor` / `task` 多一次 `read tool://…/doc` 的往返（使用频率约 4% / 3%，旧数据）；改工具定义让工具前缀的提示缓存失效一次。
- 效果（9 个工具的 name + description + parameters 的 JSON 字符数）：8973 → 7729，其中 `monitor` 1232 → 846、`task` 1184 → 1013、`codemode` 1970 → 1691、`read` 688 → 493。工具定义里只剩每次都要用的东西；以后新增低频工具，细则放 `doc`，不要写进 description。

### 资源命名空间：`skill://` / `tool://` / `artifact://`

模型仍然只用现有的 `read` / `rg`，把资源 URI 当路径交给它们。**URI 不是"特殊文件路径"**：它在执行计划里是一个明确的目标类型（`TargetRef`），计划同时带着**逻辑** URI 与解析出来的**真实**目标——审计与界面显示的是"读了哪个逻辑资源"，越界与只读根的判断看的仍是真实路径。

```text
skill://<skill>/<path…>                      → 那份 skill 的目录 + <path…>（只读）
skill://                                     → 配置里的 skill 根（`rg` 的搜索根）
tool://<tool>/schema|doc                     → 虚拟入口：内容由运行时按能力面现算
tool://                                      → 这次能力面里的工具名
artifact://files/<path…>                     → sessions/<id>/artifacts/<path…>（只读；产物按 Run 分目录，所以通常是 `files/<run>/<名字>`）
artifact://<conversation>/<task>/<attempt>/<stdout|stderr|result>      （三段都是十进制 ID）
                                             → sessions/<id>/tool-output/…（只读）
```

- **`tool://` 是说明入口，不是执行入口**：读它不改任何状态；真实动作仍走 native tool call 与 `ExecutionPlan`。
- **`tool://<tool>/doc` 是长说明的家**（2026-10-23）：返回工具的简短说明加上 `ToolDefinition.doc` 里按需读的长文档；`doc` 不进发给模型的工具定义，原因与做法见上面「工具定义瘦身」。`tool://<tool>/schema` 仍是发给模型的那份 JSON Schema。
- **越权当场是错**：`..`、空段、`tool://` 里能力面之外的工具、别的会话的 conversation、没有会话目录，一律在 `prepare` 就拒绝（`ToolError::Failed` 说清原因），**不进计划就没有执行**；解析链接之后还要再核一次"仍在挂载点里面"。
- **挂载由装配决定，不能由模型参数提升**：skill 根来自当前配置快照的 `paths.skill_dirs`，会话内容目录来自这一次的 Session，`tool://` 只认这一次的 `AgentSurface`。三者随 `ToolContext` / `CallEnv` 走。
- **计划里的两种目标**：本地路径（序列化成 `{"path": …}`，与改造前逐字相同——旧计划的哈希不变）与资源（`{"uri": …, "resolved": …}`）。**没有磁盘目标的读**（`tool://`）不编假路径——给虚拟入口编一个假路径才是真的越权口子。
- **首阶段不做**：memory / session 的任意写入、bash 里的 URI 展开、通用 VFS。本地路径的用法一个字都不变。
- **lean 阶段 6 之后（2026-12-10 加回）**：`skill://` / `tool://` 随 lean 阶段 6 删过，后来照 omp 加回，让模型用同一种 URI 认识 skill、工具说明与产物；只在 `read` 里（`rg` 已删，不再有多根搜索）。现状：

  ```text
  skill://                    → 虚拟：列出 skills（`skill://名字 — frontmatter 的 description`，同名前面的根赢，没有 SKILL.md 的目录不列）
  skill://<skill>[/<path…>]   → <skill 根>/<skill>/<path…>，不给 path 就是 SKILL.md（只读，链接跳出 skill 目录就拒）
  tool://                     → 虚拟：列出这次能力面里的工具（名字 — description 第一行）
  tool://<tool>[/doc|/schema] → 虚拟：`Tool::doc()`（没有就是 description）/ 参数 JSON Schema；默认 doc
  ```

  挂载点仍是装配给的：`ResourceMounts { session_root, skill_dirs, tools }` 在 `chat/agent_env/env.rs` 里由这次的 Session、`paths.skill_dirs` 与 `chat/agent_env/surface.rs::tool_resources`（能力面 ∩ 装着的工具）组成。`tool://<tool>/doc` 现在只返回长说明本身（不再拼简短说明）；有 `doc` 的工具目前只有 `codemode`。面外的工具、不存在的 skill、`tool://x/<doc|schema 以外>` 在 `prepare` 就拒，报错指向 `read("tool://")` / `read("skill://")`。

产物（2026-10-15 python 工具删除后没有新的写入方，下面是历史记录的形状）由运行时登记：工具结果的 `artifacts` 引用记的是 `<会话内容目录>/artifacts/<run>` 里的文件（**相对会话目录的路径**，落在 `output.json` 的 `body.artifacts` 里），投影那一处把它映射成 `artifact://files/<相对 artifacts 的那一段>`（映射函数在 kernel，落盘与投影共用同一个，§8.3）。工具输出那一条的引用直接由 §8.3 的投影给出（`artifact://<conversation>/<task>/<attempt>/stdout`），重启之后照样读得回来——它是**按引用回放**，不是把正文再抄一遍。

## 5. 能力保存

### 5.1 / 5.2 Python 环境与 `python` 工具（已删除，2026-10-15）

`python` 工具与 Gateway 管理的 Python 虚拟环境（`python_runtime`、`python-envs/`、`[paths] python_env_root`、`PythonHost`、`env_version`）整体删除，没有迁移层。聚合与过滤用 `codemode`（Monty，文件只读，§4、`docs/codemode.md`），需要完整 Python（第三方库、写文件、联网）就用 `bash` 跑 `python3`；可复用的集成写成 Skill（§5.6）。章节号保留，是为了不让别处的 §5.3 以后的引用错位。

旧会话里的 `python` 调用照常读得出来：`Operation::PythonCode` 与 `PlanVersions.env` 只为解码保留（`komo-kernel/src/events.rs` 的测试用真实形状的旧计划钉着：解码、重新序列化一致、计划哈希不变；`projection.rs` 的测试钉着历史 `python` 结果的回放逐字节不变）。TUI 仍按名字渲染历史 `python` 调用的代码。

### 5.3 toolbox（已删除，2026-10-15）

「把 Python 模块保存进 toolbox、候选测试后启用、用 `python` 的 `call` 模式调用」这一整套已删除：`toolbox/` 目录、`komo toolbox` 命令、`/v1/toolbox` 路由、`Operation::PythonCall` 与 `call` 形式的 `PythonJob`、`PlanVersions.module`、`[paths] toolbox_dir`、`python` 子进程的凭证注入与 import 禁区钩子，都不再存在，也没有迁移层。可复用的集成改写成 Skill（§5.6）：`SKILL.md` 写步骤，脚本放在 Skill 目录里，模型用 `bash` 运行。

凭证边界不变（别处引用 §5.3 指的就是这条）：原始凭证不放进模型提示词、不进计划、不进事件、不打印到对话或日志，也不进服务单元文件（§3）；`bash` 子进程只拿显式的环境变量集合，不继承 Gateway 的环境。

### 5.4 AI 迭代流程（已删除，2026-10-15）

随 §5.3 一并删除。章节号保留，是为了不让别处的 §5.5、§5.6 引用错位。

### 5.5 Memos 作为主动记录的原文来源

用户说“记一下”“保存这段内容”时，Agent 按 Memos skill 的说明用 `bash` 运行其中的脚本，写入 Memos。脚本提供创建、查询、读取、修改等操作；成功后返回记录 ID 和原文链接。

查询用户主动保存的记录时，通过 Memos skill 的脚本查询 Memos 并读取原文。自动 Memory 可以保留相关摘要与 Memos 引用，但不建立第二份完整笔记库，也不把模型对笔记的推断视为用户确认。

Memos 使用用户访问令牌进行 API 认证；接入时核对用户部署的具体版本，不能把 latest 文档当成该实例的接口保证。[Memos API](https://usememos.com/docs/integrations/api-access) · [查询接口](https://usememos.com/docs/api/latest/memoservice/ListMemos)

写入失败要明确报告；请求已发出但响应丢失时标记 uncertain，先核对远端结果，不能直接重试导致重复记录。脚本不得在 Memos 不可用时静默改存本地并声称已完成。

### 5.6 Skills：程序性说明

Skills 是**人写的程序性说明**——"做 X 时按这几步、跑这个脚本"。脚本放在 Skill 目录里，由 `bash` 运行；komo 不另设"已保存的可执行能力"这一层（toolbox 已于 2026-10-15 删除，§5.3）。

```text
~/.komo/skills/<name>/SKILL.md   主目录
~/.agents/skills/                与其他本地 agent 共享，只读
```

只认这两处（加上配置里显式声明的目录）。`<workspace>/skills`、`~/.claude/skills` 不扫：根多了，模型拿不准 skill 在哪个根下，会把每个根下的同名 `SKILL.md` 都读一遍（真实会话里 `~/.claude/skills/sls` 是指向 `~/.agents/skills/sls` 的链接，同一份 16 KB 正文进了两次上下文）。

- `SKILL.md` frontmatter：`name`、`description`，可选 `platforms:`、`requires_tools:`（对工具名）。
- 搜索路径有序，**同名先到先得**；每次查询重扫目录，编辑或新增无需重启。
- **lean 阶段 2 起系统提示不再列目录行**，只在 `base` 里说 skills 在哪几个目录（模型自己 `ls`、`cat`）；下面是旧做法的记录。只有系统提示里的**目录行**（名字 + 一句描述，总量有上限）是系统段里钉住的快照，为了提示前缀稳定；`platforms:` / `requires_tools:` 只门控这份目录，不门控加载。实现上这一块是两行开头加若干目录行：先给**按序的根**（只列真的出了条目的那些，顺序就是搜索顺序——"同名先到先得"因此落得下来），再给目录行；模型按这个顺序去找 `<根>/<名字>/SKILL.md` 并 `read` 它。一条能露面的都没有时这一块整个不出现（不留空标题）。第一次展示时渲染一次，作为系统段 `skills` 钉住到下一个 head 标记（§6.2），期间每个请求（包括退避重发）都逐字用它——目录行是提示前缀的一部分，不能一次请求一个样；`SKILL.md` 的增删改、`disable` 名单、配置重载都从下一个 head 起生效。**整批装得下「名字 + 一句描述」就用它，装不下就只留名字**——列全比列得详细要紧：166 个 skill 的实测里，2000 字符的预算只留下字母表前 16 条，`log-diagnosis` 根本没进提示，模型为了找它去 `ls` 了整个目录；只留名字是 2752 字符、装得下全部（默认上限已按这个实测改成 4000）。名字都装不下时末尾会写「另有 N 条没列出来」：**「没有它」和「没列出来」是两件事**。
- **没有 skill 工具。**模型通过 `read` 读 `SKILL.md`——写本地路径，或者写 `skill://<名字>/SKILL.md`（§4.7，逻辑入口，审计显示的是它）；skills 目录是只读根（§4.7 的资源根也在 `ToolContext.roots` 里）。
- **目录行的门控按这条 Run 的能力面**：某个 Agent 的面里没有 `bash` 时，`requires_tools: [bash]` 的 skill 不进它的目录行；而 `skill://` 仍然读得到——门控管的是"要不要摆在眼前"，不是"能不能读"。
- Cron Job 可以声明 `skills = ["…"]`，触发时把这些 SKILL.md 正文预载进首轮上下文。
- `komo skills list | inspect <name> | enable | disable`；`disable` 只从目录行隐藏，不删文件（名单在 `runtime/skills-disabled.json`）。没有安装 / 候选 / 治理流程——Skills 由人写、由人放进目录。
- **设置页的开关（2026-11-14）**：`GET /v1/skills` 列出（名字、说明、来源、启用与否）、`PUT /v1/skills/{name}` 开关，写的是同一个名单文件，写完当场重渲目录行（之后受理的 Run 生效，在跑的冻结着旧的）。停用的 skill 另外不在 `skill://` 的挂载里（`skill://<名字>` 读不到）；模型没有 `skill` 工具，所以"不可被调用"就是这两处。CLI 仍直接读写文件、不经 Gateway，改完要等下一次配置重载（或网页上点一下）目录行才跟上。

## 6. Agent Loop

**loop 的形状照 pi 的 `runLoop`：一个函数、一份消息数组、一组钩子**（2026-10-23 定、10-25 落地，`docs/storage-durable.md` §12）。loop 不知道存储、不知道压缩算法、不知道收件箱，全是钩子；钩子由存储层实现，**每个钩子边界就是一次提交**。执行跑在通用的 **Task 引擎**上（pending / running / waiting / completing / terminal，整值 checkpoint，所有权与自底向上 abort，`komo-kernel/src/durable/task/`、`komo-runtime/src/durable/{engine,scheduler}.rs`）：loop 不是一个长跑的 async 函数，而是**拆在提交点上**的几种任务，重启后 `running` 回 `pending`，从 checkpoint 写明的阶段接着跑，不靠"看尾巴猜"。模型这一侧是**无状态**的：`ModelStream::stream(request, progress) -> AssistantMessage`，每次给完整 context（`komo-llm/src/model_stream.rs`，三家 provider 各一个 `stateless.rs`，`RoutingStream` 按模型配置路由）。

```text
一次提交：输入 submission 受理（请求键去重）
  空闲且收件箱空 → 输入 entry placed，同一提交建 run（komo.live.run）与 komo.generation 任务
  忙或收件箱非空 → queued 进 komo.inbox，等 boundary 放

komo.generation（一轮）
  prepare   从 entry 推导 context → compaction::decide（衰减 / 压缩）→ 系统段 / 工具表 / 模型
            （变了才写 komo.system entry）→ checkpoint 记 cutoff、模型、effort、预算
  request   stream(context)；流式进度节流写 komo.live；assistant entry 含 provider_blocks
  retry     退避到点再来（回到 prepare，配置变化下一次尝试生效）
  tools     按组建 komo.tool 子任务并 waiting
              prepare 通过 → 提交意图（komo.live 槽位 + checkpoint execute）
              执行（blob 流式写 .partial，进度节流写槽位尾巴）
              blob 收尾同步 → 提交结果 entry（projection 的 full 视图）+ 清槽位
  postTools boundary：steer 并进 → 交给下一个 generation；final boundary：当前输入 settle，followUp 开后继 run
```

| pi 钩子 | komo 里做什么 | 提交什么 |
|---|---|---|
| 开始 / `agentLoopContinue` | 从 entry 推导 context（pi-durable spec §2.1 规则，kernel 的纯函数 `derive_context`） | — |
| `prepareNextTurn` | `compaction::decide`：衰减 → 换了视图的 context；压缩 → 摘要请求后换新 context | `komo.decay`（只带 `edits`）/ `komo.compaction` entry |
| `getSteeringMessages` | 收件箱 postTools boundary（插话） | 放置 submission，追加输入 entry |
| `prepareRequest` | 能力面、系统段、工具表；变了才写 | `komo.system` entry |
| `stream` | 无状态 provider 调用；进度节流写 `komo.live` | assistant entry |
| 执行工具 | 意图 → 执行 → 结果（effect sandwich，§8.5） | 槽位 → 结果 entry |
| `finishTurn` | 预算（轮数、token）、取消 | — |
| `getFollowUpMessages` | final boundary（下一条输入）；当前输入 settle `done` | submission settle + `komo.settled` + 新 run 的输入 entry |

读代码按 pi 的 `runLoop` 一段段找：每个阶段一个小函数（`harness/generation.rs`、`tool.rs`、`compaction/`），阶段之间的状态只在 checkpoint 里。**已经没有的东西**：执行段（`Segment` / `SegmentOutcome` 的 `Recompose` / `Interjected` / `Suspended`）、有状态的 `TurnDriver` 与 `revised` 就地换、`RunQueue::claim` 的租约与心跳、Gateway 侧的段装配——压缩在 `prepareNextTurn` 里直接换 context，插话就是 steering 消息，衰减就是下一次请求用了换过的 context（前缀字节没变就命中提示缓存，变不变由 `compaction::decide` 那本账决定）。

工具名称和参数来自 provider 原生字段，不从自然语言或代码块推断。完整 assistant 消息与每个工具结果保持调用 ID 配对，这是原生 function calling 的执行方式。[Function calling](https://developers.openai.com/api/docs/guides/function-calling)

**同一轮的多个调用：连续的只读调用一组同时在飞，其余各自一组顺序执行。** 够格的是 `Operation::ReadFile` 这一类计划（`read`、`rg`）；`write`、`edit`、`bash`、`codemode`（脚本里可能有 bash 或 MCP 写，§4）、`task` / `monitor` 这些编排调用是屏障——前面一组收尾之后再做它（pi 只有全并行 / 全顺序，这里按组，D4b 的偏离）。同一轮的只读调用一组至多 10 个同时在飞（`MAX_PARALLEL_CALLS`），多出来的排进下一组（2026-11-19；此前不设上限，模型一轮发几十个 `read` / `rg` 会一下子全压上去）。屏障按顺序做，所以同一轮对同一个文件连发的几个 `edit`，后一个在前一个改完之后才做计划、绑定版本（系统提示让模型改同一文件的多处用一次 `edit` 带多个 `edits[]`，§4）。两条不变量不因为并发而改变：意图提交之后才允许产生副作用（§8.5）；结果 entry 按**原始调用顺序**交给模型（推导 context 时"结果挪到调用后"）。不可用的工具（名字不在能力面、热重载撤掉的 MCP 工具）也建工具任务，结果经输出存储落盘，视图与今天一致。

**主会话空闲压缩。** `[compaction] enabled` 开着时（默认），Gateway 每 30 秒检查一次已正常答复的主会话。默认空闲满 300 秒且上下文达到 100,000 token 时尝试提前压缩，取软阈值与窗口保护阈值中较小的一个。保留最近的完整轮次与工具调用配对。按当前切点估算，压缩后仍达阈值就跳过。等待用户介入、问题答复、运行中的子任务或监听时暂缓。Worker、定时任务和普通支线沿用原策略。

同一时间最多执行一个空闲摘要任务。每轮共用一份阻塞信息。其他会话占用摘要名额或提交条件临时改变时，下轮重新判断。只有已启动或确定无需压缩的末尾才记入检查缓存。任务直接复用 `komo.compaction`，不占用 Run，也不发送唤醒。新消息会取消正在等待的摘要，提交前再核对分支、末尾和收件箱。失败后同一末尾不重复发起任务，前台窗口保护仍可执行。用量面板从当前分支最近的压缩记录读取前后估值，后续请求实报用量后更新当前用量。

**在线压缩（`[compaction]`，2026-12-28 起默认开；写 `enabled = false` 关）。** 判断在 `prepare`（`komo-runtime/src/durable/harness/compaction/plan.rs`）：**前台有两个触发条件**——**窗口保护**：估计的上下文（字节 / 4 的估计与实报用量取大）到了窗口的 `window_ratio`（默认 85%）与 `max_context_tokens`（默认 150k）先到的那个才判，**先衰减**旧的大结果、换完仍贴着窗口或没有可换的才压成摘要；**超长**：provider 报上下文超长，强制压一次（不看 `enabled`）。没有"缓存冷了就改写""后台预备摘要""冷却期""回本账"：平时上下文由模型自己管（`komo context`，见下），这里只兜底。决定压时建一个**阻塞压缩**（`komo.compaction` 任务，生成拥有的子任务）并 `waiting`，压完回到 `prepare` 读一次结局再接着这一轮；摘要请求两条消息、没有工具（pi 的 `serializeConversation` 格式：`<conversation>…</conversation>` + 指令，思考块与 system 消息不进，工具结果截 2000 字符），默认提示是 pi 的结构化检查点格式，gateway 经 `AgentHooks::compaction` 换成 komo-agent 的 `SUMMARY_INSTRUCTIONS`——九节（任务与意图、用户说过的话、关键事实、改动与产出、错误与修复、已完成与验证、待办、当前进行到哪、下一步；2026-11-19 对齐 Claude Code / Grok Build / ZCode 收敛出来的结构，单列用户原话、踩过的坑和正在做的那一步，这三样只写"做完什么、剩什么"时最容易丢）。摘要后面接 `SUMMARY_FOOTER`（压掉的原文没删：工具输出按 `artifact://` 读回，对话原话用 `komo session search` 找回）；短于 `SUMMARY_MIN_CHARS`（200 字）的摘要当退化的回复，按临时失败退避再要，最多要 3 次就以失败收场（`SummaryPrompt::{footer, min_chars}`，runtime 默认不接尾注、不设闸）。模型、提示、尾注、最短字数、`tail`、`firstKept`、时间戳钉在 checkpoint，重启后重发逐字节相同。切点用 pi 的 `selectCut`（以 entry 为单位，候选是以 user / assistant 消息开头的 entry，工具结果与 system entry 从不是候选，调用永远不和结果分开），近期至少留 `keep_recent_tokens`；结果是一条 `komo.compaction` entry，`head` = 第一条保留的 entry，**摘要取代切点之前的一切**（不再单独钉住开头那句任务）。**决定不压时一切原样**：下一次请求与关着压缩时逐字节相同，提示缓存照样命中。在线状态（请求次数、上下文增量、缓存债、冷却）**从 entry 折出来**（`durable::compaction::online_state`：用量读 assistant 消息，压缩 / 衰减欠下的债记在各自 entry 的 `data.debt`，`head` 指自己的 entry 即 `/new` 归零），重启、fork 之后重折一遍就回来，没有第二份真相；唯一不在 entry 里的是"刚压失败过"（`komo.live.compactionFailure`，之后出现一条完成的工具结果就解除）。**worker 的上下文预算（2026-12，产品改版二期）**：任务会话（worker）的窗口保护阈值再与 `[compaction] worker_max_context_tokens`（默认 150k，写 0 = 跟主会话一样）取小者，而且**不看 `enabled`**——10-31 一个 worker 11 小时用掉 68.7M、平均每次请求带 292k 上下文，只压过一次（gateway `hooks/compaction.rs` 的 `settings_for`）。手动压缩（`/compact`）是 `Harness::compact`（conversation 所有、`instructions` 可选）。摘要请求的 token 不进累计用量（`komo.usage` 未做）。

**溢出恢复：provider 以上下文超长拒了请求，强制压一次再接着跑。** 估计是字节 / 4，可能比 provider 的分词低，窗口保护会来不及。识别只看错误文本（`is_context_overflow`，`komo-llm/src`：先排除限流类，再匹配各家措辞，两张表移植自 pi 的 `utils/overflow.ts`），**识别先于重试判断**——有的代理把超长包成 500，照 5xx 退避只会把同一份超长的上下文再发几遍。`request` 收到超长、这个生成还没压过（checkpoint 里的 `compacted`）、"压成摘要之后至少有一次成功请求"也满足时，追加错误 entry、建阻塞压缩（`reason: overflow`，决策记 `context_overflow: true`）并 `waiting`，回到 `prepare`；不看缓存账、不看冷却、不判压完贴不贴窗口；这次恢复请求不算重试预算。**只救一次**：压过之后又超长、压不出摘要（只剩最后一轮、摘要不比被收的那段小）、摘要请求失败，都照原错误 `model_error` 失败。**不受 `[compaction] enabled` 管**（不压的话 Run 反正失败）。只因输出到了 `max_tokens` 而截断的回复不在此列：那是输出上限，压缩救不回来，**续写**救得回来（2026-11-19）。有字、没有调用的截断：这一段照常落账（进之后的上下文），后面补一条 `komo.continue`（user 消息"从断开处接着写，不重复、不加开场白"），同一次提交交给下一个生成；连续 3 次（`MAX_CONTINUATIONS`，与带调用的截断共用 `RunControl::truncations`）之后再截断才以 `model_error` 收场。截断的几段记在 `RunControl::continued`，最终回答落账时把它们与最后一段接成整段正文写进回答 entry 的 `data.text`（`data.continued` = 那几段的 entry）——渠道投递（`watch::completed_text`）与任务交回（`report::answer_text`）只读回答那一条 entry，读到 `data.text` 就用它；中间有一轮工具调用就清空。只有思考、一个字没写的截断照旧失败（记成失败的 assistant entry，不进上下文）。带调用的截断见下文。

**衰减并入窗口保护。** 工具结果换短视图（§8.3）是对前缀的改写，只在窗口保护成立时与压缩一起判（`compaction::plan`）：先换短视图；没有可换的，或换完仍贴着窗口，就直接压缩——否则下一次请求又触发，每次只省一点却整段重写前缀。其余时候（包括缓存冷了）前缀只追加，不改写。**资格**（`projection::decay_eligible`）：成功、full 超过 `[execution] decay_threshold_bytes`、短视图至少省 1 KiB、且已完整给过 `decay_full_sends` 次（= 它之后的 assistant 消息数）；失败与结果不明的结果**从不衰减**——那是模型要对着改的正文。换的时候一次换一批，提交**一条 `komo.decay` write entry**：只带 `edits`（每个目标 = `replace` 成"原结果 + 正文换成 `data.decayed`、图片块留着"的消息）与 `data { decayed: [entry id], debt, decision }`，和 `komo.system` 同一次提交追加，所以 `cutoff` 之后的请求就带短视图；这一轮的 `revised_from`（第一条被换的结果在请求里的下标，Anthropic 要在被改消息前补一个缓存断点）写进 `request` 的 checkpoint，重启后重发带同一个值。回放按 edits 选视图，决定是记下来的、不是重算的：刚跑完与回放逐字节相同。**改写代价按后端算**：Anthropic Messages 有显式断点，代价 = 从最早被改那条消息到末尾；Responses / Chat Completions / 代理是自动前缀缓存，按全部消息算。估高只会少换，符合缓存优先。

**当前任务的工作记忆。** 每完成 6 轮模型调用，若最近这段有工具结果且没有写入或清空工作记忆，运行时在下一轮附注中记录最近的工具结果编号，提醒模型按需更新笔记。检查点不复制工具输出，也不会覆盖显式笔记。长任务在切换步骤、暂停或交接前，用 `komo context working --write` 保存一份短笔记。先用 `komo context show` 找到成功工具结果的编号。以下示例假设 #42 的原文含有 `3 passed`。

```sh
komo context working --write <<'JSON'
{"goal":"修复导入","constraints":["保留旧格式"],"facts":[{"entry":42,"quote":"3 passed"}],"decisions":["复用解析器"],"todo":["检查空文件"],"next":"运行集成测试"}
JSON
komo context working
```

仅 `goal` 必填。规范化后的 JSON 最多 4096 字节，`facts` 最多 16 条。每条新引用须逐字匹配当前 conversation 的成功工具结果 entry（原始 `model`，不取衰减或编辑后的版本）。核对范围限于引文出处，工具结果的内容仍可能不可信。模型自述、决策、待办不充当验证证据。工作记忆只保留当前任务的快照，同一对话换任务时用 `komo context working --clear` 或全量覆盖，`/new` 落地时清空。这里不做长期记忆提取，也不额外请求模型。

`GET /v1/sessions/{id}/context/working` 返回快照或 `null`。`POST` 同路径收 `{caller, op:"write", memory}` 或 `{caller, op:"clear"}`，校验调用方会话和当前 Run。一次提交追加 `komo.working` entry 并更新 conversation 级同名 document，重复写入相同状态无副作用。下一次 `prepare` 将快照并进 `komo.note`，同一版本仍可见就复用，压缩或编辑移走后再补。暂停后按原 checkpoint 恢复，已发出的请求仍遵守原 cutoff。普通 worker 从空白开始，`--fork` 继承切点的独立快照。worker 交回时在结果中标注其笔记，父会话的工作记忆保持原样。

**模型自管上下文：`komo context show / drop / replace`（lean 阶段 2，`docs/lean.md` §4.7）。** 平时由模型自己精简上下文，衰减与阈值压缩退为兜底。`show` 列出当前上下文的可见条目：`#编号 类型 token 一行摘要`（编号 = entry ID，登记与采用之间不会错位；工具结果写工具名与调用的 `description`；受保护的行标"（受保护）"）。`drop A-B` 删掉范围，`replace A-B < 摘要` 用一段摘要替换（摘要是一条普通 user 消息，之后压缩时当内容收进摘要）。
命令**只登记**：会话级 document `komo.context_edits`（`{ next, pending: [{ id, op, from, to, summary?, at }] }`）；下一圈 `prepare` 把登记按次序对着当前上下文过一遍，合法的转成一条 `komo.context-edit` write entry——只带 `edits`（`Omit` / `Replace`），与这一圈的 checkpoint 同一次提交追加，登记同一次提交里清掉（只清处理过的号），所以重启后既不丢也不采用两次；这一圈不判压缩（估价还是编辑之前的）。
校验（`komo-kernel/src/durable/context_edit.rs`，登记时先查一遍好当场 400，采用时再查）：范围两端必须是现有条目；tool 调用与结果必须成对处理（范围里有一边、另一边不在就拒）；不能动系统提示（不是条目）、首条输入（或压缩后的摘要）、最近 2 轮（一轮 = 一条 assistant 回复加它的工具结果；不足两轮时整个上下文都算最近）；`replace` 要有摘要。不合法的不采用，原因写进这一圈的 `[komo]` 附注（与"已删除 #12-#30，约省 N token"同一条 `komo.note`）。**不用 `head`**：编辑只改条目的视图；挪 `head` 会把首条输入与系统基线一起切掉、系统段还要重写基线。
模型 API 拒收编辑后的请求（`LlmError::Rejected`、非超长、非可重试）且上下文里最近一条自管编辑之后还没有被接受过的回复时，追加一条 `data.revert` 的 `komo.context-edit` entry——每个目标恢复到编辑之前的视图（更早的衰减 / 编辑还在就恢复成它，没有就是条目原来的消息），附注 `[komo] 上下文编辑被模型 API 拒绝，已退回：<错误>`，回到 `prepare` 重发，不占重试预算；退回过一次不再退。被删的 entry 不物理删除，trace 里原文还在，模型自己读不回来。HTTP 入口：`GET /v1/sessions/{id}/context`（条目清单）、`POST /v1/sessions/{id}/context/edits`（登记，请求体 `{op: "drop"|"replace", from, to, summary?}`）。CLI 外壳 `komo context` 依赖命令基础设施（调用方身份），随阶段 4 集成。

**每个 conversation 同一时刻只有一条 run**：`komo.live.run` 在不在就是 conversation 忙不忙（pi-durable §6），没有租约也不需要防双跑；不同 Session 并发。后到的输入在 `komo.inbox` 排队，次序就是 submission ID 序（全局单调数字 ID，不再有"UUIDv7 同毫秒乱序、要另加 seq"的坑）；同请求键在同一 conversation 内去重，内容哈希不同则拒绝。

**插话 = steer 输入。** 顺序执行的代价是"在跑的时候说一句话要等它跑完"，所以收件箱里的 steer 在**一轮的调用全部收尾之后、下一次请求模型之前**（postTools boundary）并进当前 run，followUp 在 final boundary 才放（`docs/storage-durable.md` §4.3）。谁带 steer：HTTP（网页）的 `interject: true`（`!` 命令不带）、聊天渠道同一 peer 的普通消息（`WhenBusy::Steer`，宿主 run 是别的 peer 起的就排在后面——回复要投回各自的对端）、无契约的任务追问、`task` 交回的结果、监听的事件与结束消息。后两类是**内部输入**（`internal` 标记，entry kind `task.result` / `monitor.event` / `monitor.end`）：取消或失败不撤它们（结果丢了就没人转告用户），这是对 pi 的有意偏离（`docs/storage-durable.md` §13.2）。**取消只停当前一轮**（`/cancel`、Esc = `Harness::abort_run`）：run 任何非正常收尾（取消、模型失败、预算、faulted、orphan）时，**同一次提交**里结束 run 并按 final boundary 放置收件箱里排着的全部项（先 write，再内部与用户输入按 ID 序，各按队列模式；`OneAtATime` 时每种取第一项，余下留给后继 run 自己的 boundary），有输入就起后继 run——"前一轮怎么结束都不挡后面的消息"，没有"run 结束了、后继没起"的崩溃窗口。排队中的单条用 `Harness::withdraw`；删除会话用 `abort_conversation`（先撤用户输入，§8.10）。被并进来的输入在回放里**就在并入的那一刻**：上一轮的结果之后、下一轮回复之前，前缀只追加，提示缓存照样命中。多个操作者在同一个话题里同时说话会并进同一条 run（并入只比较 peer，不比较发送者）：`allow_tenant = true`（§11.3）时同事在别人正在跑的话题里补一句，这句并进当前回答；权限上没有差别，要分开时并入条件加上发送者即可。被并走的聊天消息，回复卡片要收尾：看客收到 `RunAbsorbed`，飞书把"处理中"卡片 PATCH 成灰色的"已并入正在进行的回答"，找不到卡片就什么都不发；Telegram / 微信直接视为已处理。

Gateway 设置活动执行时限、输出长度和子进程并发预算。对话与 worker 的总轮数默认不设上限：任何一个数在真活上都会撞到，撞上就是一次失败的 Run；停一条 Run 靠取消。定时任务自己的会话没人看着，默认最多 100 轮（2026-12-24，`[execution] cron_max_rounds`，0 = 不限），单个 Job 写了 `max_rounds`（§10）以它为准；预算（轮数、token）记在 `komo.live.run`，重启不重置，撞上预算的未答原因是 `budget`。**打转只提醒、不停**（2026-11-19）：`prepare` 从上下文末尾往前数同一个调用（名字与参数都相同）连了几次（工具结果、system 跳过；没有调用的 assistant 回复或任何 user 消息截断这一串），到 6 次就在这次请求末尾补一条 `komo.nudge`（user 消息：结果不会变，等事情发生用 `monitor`，否则换办法或停下说明；`data.count`）。提醒本身截断这一串，所以重试再进 `prepare` 不会重复补，模型不理会就每再连 6 次提醒一次。无人值守的 Cron / monitor Run 靠它少烧一些 token，真停仍靠取消或 `max_rounds`。

普通工具失败作为结果交给模型修正；模型回复截断或调用参数未收齐时不能开始执行。远端写入结果不明时停止自动重试，结果连同判断方法交给模型，由它核对目标后决定重做还是往下走（§8.6）。

**退避只用于可以安全重试的失败**：限流、连不上、5xx（`retry_cause` 分得开）。`retry` 阶段把次数与到点时刻持久化在 checkpoint（`until`）：2 s 起步指数退避、单次封顶 60 s、第 10 次失败才 `failed`，连续退避约 5 分钟；等退避时不占着 run 之外的任何东西；模型成功回了一轮就清零（下一个 generation 从 attempt 1 起）；重启不重置预算。429 带了 `Retry-After`（`retry-after-ms` 优先，其次 `retry-after` 的秒数；HTTP 日期形式不认）时，三家无状态适配器报 `LlmError::Throttled { retry_after_ms }`，这一次退避取 `max(指数退避, Retry-After)`；没带照指数退避。不加抖动：单操作者实例没有多客户端齐射的问题，且退避表被测试钉成精确值。工具那一侧"结果不明"**不能**用退避：那是副作用有没有发生都不知道，交给模型判断（§8.6）。

**额度用完单独走一路，挂着等恢复**（2026-12-16，`harness/quota.rs`；取代原先 Retry-After 封顶 10 分钟、仍吃重试次数的做法）：429 的 `Retry-After` 超过 10 分钟就当成套餐额度用完（magpie 默认把到用量窗口重置为止的整段时间告诉 agent）。不吃重试次数，每 10 分钟探一次而不是一觉睡到重置，所以中途换模型、加账号、提前重置都在下一次探测生效；从第一次撞上算起最多等 24 小时，恢复时刻超出的马上以 `model_error` 失败并写明何时恢复。等待状态在 checkpoint（`quotaSince`）里，重启接着等；可以照常停止这一轮。开头在对话里说一句（`main.reply` 展示条目，没有 `model`，不进上下文），之后的探测不再添条目。压缩的摘要请求同样处理，空闲压缩除外（撞上就照旧退避、放弃）。只认 `Retry-After`：额度用完却不带它的 provider 仍按次数退避。

**备用模型**（2026-12-24，`harness/fallback.rs`；默认不开）：`[model.<alias>] fallback` 指定另一个 alias 之后，这个模型额度用完（不论要等多久）就马上换，不再挂着等；能重试的失败连着 3 次（限流、连不上、5xx、超时）也换。请求本身被拒（401、403、参数错误）和模型拒答不换，免得把配置错误盖住。换了之后重试从头数，用备用模型自己的 effort 与窗口，压缩阈值与摘要跟着它；对话里说一句（`main.reply`，不进上下文）。每条 Run 只换一次，备用的也用不了就照上面两条等或失败；下一条 Run 先试原来的模型。"已换"记在 `komo.live.run.fallback`，和失败记录、下一个 checkpoint 同一次提交，重启后接着用备用的。有一轮在等的压缩同样会换，手动与空闲压缩不属于任何 Run，不换。换到哪个由 App 在每次 `prepare` 解析，Runtime 只决定时机。注意：换到别家的模型，这段对话的内容就会发给那一家。

普通追问可以作为 assistant 回复结束本轮；用户下一条输入开启同一 Session 的新 Run。没有工具审批（§7）；需要人回答的只有 faulted 的任务（§7.5），回答通常来自聊天渠道（§11）。

**主 Agent 的系统提示是一段 lean `base`（lean 阶段 2，`docs/lean.md` §4.2）。** 只有环境描述：身份与工作目录、codemode 是唯一工具（`$` 跑 shell、`read` / `edit`、`tools.*` 调外部服务，先 `await api(...)` 查签名）、脚本默认超时（home 45 秒，到点转后台）、`komo item / worker / automation / memory / context / bot` 各一行、唤醒与 `NO_REPLY`、命令被拒时看报错、输出被截时看路径、每轮的用量行、skills 所在的目录与「`read("skill://")` 列出」（只列目录，不列目录行）、"做完了就直接回复"。**`base` 不含任何会变的事实**——不列工具名、不列 skills——所以一个 head 内逐字节不变。脚本能调的外部服务单独成 `services` 段（2026-12-10，`docs/codemode.md` §6）：每个服务一行，head 内钉住，中途变化由 `services_sync` 补 host 提示，同样不改前缀；规则不写在提示里，写进命令的校验与报错。验收：系统提示（带两个 skills 目录）小于 400 token（字节 / 4）。任务会话（`worker` / `task`）的 `base` 末尾多一句 `TASK_MODE_BLOCK`（没人能回答；需要用户决定的事用 `komo item comment --ask`；末行 `状态：完成` / `状态：受阻：原因`，带结果契约时只给 JSON）。`rules()`、MCP 服务器段只留给子代理的提示（`InvocationContext::Delegated`，没有调用方，随阶段 6 清理）；`SELF_BLOCK`、`RESTART_NOTE` 已删。`skills` 段不再有，旧会话里钉着的原样沿用到下一个 head。

（下面一段是被它取代的旧提示的记录。）
**系统提示告诉模型它就跑在 komo 里（2026-09-24）。** 主 Agent 的提示在工作目录 / 工具 / 行为约束之后、skills 目录之前多一小段：cron、会话与 Run、记忆、待处理的介入、配置、skills、Gateway 都是 komo 自己的状态，问到就用 `komo` 工具（动作清单一句话带过，字段指向 `tool://komo/doc`；2026-11-11 起不再教模型在 `bash` 里跑 `komo <子命令>`，见上文）。这一段是**常量**，提示前缀因此稳定。只在主 Agent 且挂了 `komo` 工具时出现：子代理只拿任务里写的东西；没给 `komo` 的 Profile 说了也调不了。挂了 `bash` 时另有一句重启 Gateway 的提醒（`komo gateway restart|stop` 是给人用的命令，不在工具里）。回归测试：`context::prompt::tests::the_main_prompt_tells_the_model_to_query_komo_with_its_tool`、`the_komo_section_needs_the_komo_tool_and_the_main_agent`，`context::tests::the_self_block_follows_the_komo_tool_not_the_shell`。

Run 完成仅表示本轮结束。测试是否通过、性能是否改善、设备是否到达目标状态，都要依据具体执行证据报告。

### 6.1 Agent、Session 与 Run：三种身份

Bot 是长期负责工作的 Agent。普通请求由当前会话直接处理。需要持续跟进的事用 Item 记录目标和完成条件，需要并行或独立上下文时才派 Worker。Worker 是任务会话，底层和主会话共用一套 Run 和收件箱逻辑。等待外部结果时，可以让当前 Run 结束，保留事项和等待条件。

等外部结果时，有两种办法（`docs/slim.md` §4、§5）：自己同一轮里等一个转后台的命令用 `komo bg wait 短号 --timeout S`；要「盯一个条件」就让当前 Run 结束，用 `komo automation create --every 5m --precheck '<命令>' --once` 登记条件等待，预检通过时叫醒这个会话一次；需要时把 Item 设成 `waiting` 并写明在等什么（`--note`）。没有独立的监听，也没有「事项挂监听」。

运行时在同一笔提交里判断唤醒目标能否接收输入。已删除、正在删除或已停止的目标不会被迟到的结果重新启动。一次性定时到点、监听结束、Worker 交回和事项答复沿用各自的请求键，统一构造内部输入。前三种在忙碌时按 `steer` 并入，用户答复以 `followUp` 另起一轮，保留用户答复的身份（§7.5）。

同一 Gateway 的 Bash、转后台的命令和监听共用一个构建名额。排队计入原时限，可以取消。普通查询和外部状态监听不占名额。具体识别范围与唤醒方式见 [监听](monitor.md)。

父会话忙时，队列中连续到达、明确完成且只关联同一 Item 的普通 Worker 结果可以在一轮内处理。每条正文、报告和请求键各自保留。阻塞、取消、契约复验和纯监听回报独立处理。父会话空闲时立即交回。动态页按事项汇总可见的近期进度，需答复和失败的任务保留独立入口。

| 对象 | 是什么 | 住在哪 |
| --- | --- | --- |
| `AgentProfile` | 一个助手的长期定义：身份指令、模型、能给的工具、允许的 Skill、工作目录、记忆模式与作用域、要不要项目文件 | 操作者写在 `config.toml` 里 |
| Session | 一段持续对话，**绑定一个 Agent**（`sessions` 行的 `agent`、`komo.agent` document 的 `agent`），不随消息路由改人格 | `durable.db` 的 `sessions` 行 + 一组 conversation（§8.1） |
| Run | 一条输入 submission + `komo.live.run` + 一串 `komo.generation` 任务；对外的 `RunId` = 它首个输入 submission 的十进制 ID | `durable.db` |

**没有隐含的默认助手。** `default_agent` 指名"没有归属的入口（网页、CLI、Cron）走谁"，`[agents.<id>]` 是唯一写法：一个都不声明就是**配置不完整**，`komo config check` / 启动会拒绝，并把该写的形状印出来。只声明一个 Agent 时它就是 `default_agent`——那不是隐含默认，是没有第二个答案。

```toml
default_agent = "assistant"

[agents.assistant]
instructions = "你是家里那个助手，回答用中文。"
model = "chat"                     # [model.<alias>] 的 alias；省略 = [models].default
tools = ["read", "rg", "codemode"]   # 省略 = 目录里全部；[] = 一个都不给
workspace = "home"                 # 相对数据目录；省略 = [paths] workspaces_dir
memory_scope = "personal"

[agents.coder]
instructions = "你在仓库里干活，动手前先把计划说清楚。"
tools = ["read", "write", "edit", "rg", "bash", "codemode"]
workspace = "code/komo"

[agents.helper]                    # 给别人用的助手：自己一份记忆、不读项目文件
memory = "private"                 # shared（省略）/ private / off
project_files = false              # 省略 = true
```

**记忆模式与项目文件。** `memory`：`shared`（省略）= 召回 `memory_scope` + Personal，没写 `memory_scope` 就是全部作用域——**但不含任何 `agent:*`**；`private` = 这个 Agent 自己的 `agent:<id>` 作用域，召回只看它、不并 Personal，提取前的候选召回也只看它，提取结果不管模型选了什么都由 Rust 改写成 `agent:<id>`，别的 Agent 的召回与提取候选都看不见它（双向隔离，判断只有 `memory::scope_allowed` 一处）；`off` = 不召回，提取当场结案、不调模型。`private` 与 `memory_scope` 不能同写，任何 Profile 的 `memory_scope` 都不能写 `agent:...`——那一格只属于 `private`。**召回按当前 Profile（每段第一次钉住时）；提取按提取那一刻的配置**——新存储没有受理快照，也不把模式冻进 `komo.agent`：提取要等会话空闲之后，这段空窗里把记忆关掉应立即生效，而不是让已说过的话在关掉之后又入库；沿用的注入每次请求前按现在放行的作用域重新过一遍。`project_files = false` 不做项目文件的发现（发现会从工作目录一路往上到 `/`）。操作者看某个 Agent 的私有记忆要显式 `komo memory list --scope agent:<id>`。

两个字段各带一次"省略 ≠ 空"的区分，写在类型里（§4 的能力面）：`tools` 省略 = 目录里全部，`[]` = 一个都不给；写了目录里没有的工具名**不算数**，装配时 warn 出来，模型看到的 schema 里也不会出现它（`AgentProfile::surface` 把不认识的名字单独返回，就是为了不静默采纳一份写错的配置）。

**Session 的归属创建后不变。** 换助手 = 路由到另一个 Session，而不是给已有会话换人格、同时留着原来是另一个助手的上下文。每个 Agent 的主会话（`kind = main`）唯一：两个入口并发地要它，只落一条。归属的 Agent 后来从 `[agents]` 里删掉了，解析时退回默认 Agent（一条配置改动不该让输入失败，`chat/agent_env/resolved.rs`）；会话里存的模型 alias 在当前配置里找不到则这一轮的输入以 `no_model` 结案并说清是哪个 alias，只有 Profile 指的 alias 写错时退回主模型。

**后台任务。** home session 用它自己的 Agent 跑，不另设分发器身份；要跑很久的事由模型调 `task` 派进一条独立的任务会话（同一个 Agent，一个 owned、background 的子 conversation），结果收尾时在**同一次提交**里作为一条内部输入交回派它的会话、由它转告，见 `docs/background-tasks.md`。

**监听。** 要"每出一件事就知道"（MR 流水线的每个 job、工单的每次状态变化、日志里的每条报错）时，模型调 `monitor` 在 Gateway 里挂一个长时间跑的脚本：它的 stdout 每出一行（按批合并，同一个监听同时只有一条在飞）就作为一条内部输入交回挂它的会话，脚本退出或超时时再交回一条结束消息；`monitor_stop` 停掉它。登记在 `komo.monitors` document。监听默认不跨重启：停机终止脚本，下一代启动时告诉会话"中断了"，不自动重挂；声明了 `resume_after_restart`（脚本只读、重跑无副作用）的，下一代按原句柄、剩余时限重新起它，见 `docs/monitor.md` §5。

### 6.2 按名字解析，已开始的请求才冻结

新存储没有"受理时冻结一份 `RunSnapshot`"。每个决定点按**当前配置**重新解析（pi-durable 的 "names resolved at each use"）：`komo.agent` document 与 `komo.task`（任务会话）只存 Agent / 模型 / effort 的**名字**，生成任务的 `prepare` 每次问 `AgentHooks::prepare` 解析 Agent、指令、能力面、投影预算、模型，工具任务的 `call` 问 `AgentHooks::tools`。**已经开始的 `request` 阶段**用 checkpoint 里冻结的模型、effort、预算与 `cutoff`（重启 / 重发逐字节相同）；退避重发走 `prepare` 会重新解析，所以配置变化从下一次尝试起生效，`[execution] model_result_bytes` 与 `decay_*` 的变化只影响之后落的结果（旧结果按当时存下的视图）。

**生成和恢复分开解析。** 同一次 `prepare` 共享配置快照、记录索引、工具目录和记忆投影，调试日志记录耗时及消息、系统段、工具数量。工具执行与冻结请求的图片读回不解析模型别名，纯文本重放跳过图片解析。新开的独立后台任务可以指定自己的模型，只有沿用父模型的生成才依赖父别名。

**工具能力变化。** 模型直接调用的入口只有 `codemode`，脚本内部再按本次能力面分发。没有该入口时不声明工具，读、改、执行权限不完整时缩减工具说明。权限变化时同步修正基础提示和服务清单，执行仍须核对当下权限。连续六次相同调用且结果没有变化时，追加提醒。脚本比较忽略说明文字和耗时，保留代码、超时和嵌套结果差异，连续同类错误也能触发提醒。

**一个 head 内整套系统段钉住**（lean 阶段 2；此前只钉 `project` / `skills` / `memory`）：系统段（`instructions` / `base` / `project`，`komo.system` entry 里按 key 一段一段存；升级前的会话还可能钉着 `skills` / `memory`）一旦展示过，**所有段都用已展示的那份**——Profile 身份指令、工作目录、规范文件、skills 目录的变化——到下一个 head 标记（`/new`、压缩）才重算；认得的段原样沿用，升级前的 `memory` 段由补丁去掉。不然一个 skill 的增删、规范文件的改动、记忆条目的变化会让前缀缓存从系统提示起整段作废；规范文件变了，由 `submit` 把 `project_update_block` 补在下一条输入正文后面——比的是模型最近看到的那一版（这个 head 之后补过的最近一块，没补过才比钉住的 `project` 段），同一版只补一次；补的那段只给模型，输入 entry 的 `data.projectUpdateAt` 记下原话长度，消息面与记忆抽取只读原话，客户端只提一行。fork 任务的系统段取父那份（`replay_sections`），模型与 effort 沿用父。随 Run 变化的提示（记忆召回块 §9.4、渠道篇幅附注 §11.2）不进系统段，按 Run 追加在输入之后。`SKILL.md` 的增删改、`disable` 名单、配置重载都从下一个 head 起生效。

等待期间改 Profile，在飞的请求不受影响，下一次解析用新的一版。（§7 那条硬限制由工具在 `prepare` 里判，本来就不进任何冻结。）

## 7. 执行与介入：没有 Policy

**2026-10-11 删掉了整套 Policy 与审批**：规则表（strict / auto 两套基表、`policy.toml`、`command_patterns` 那张网）、范围授权（本次调用 / 本次 Run / Cron Job）、绑计划哈希的审批与它的状态机、批量答复、`Proof` / `ApprovedPlan` 类型状态，全部不再存在。理由是数据，不是偏好：komo 是单操作者实例，操作者一直跑 `mode = "auto"`（`~/.komo/policy.toml` 一条 `Ask` 都没有）；账本里 152 次审批**全部**落在 2026-09-18 一天（auto 出现之前），148 次批准、4 次拒绝，等待中位 3.2 秒、p90 65 秒——审批没有在判断什么，只是一次按键。而 auto 之下本来就什么都不拦，连写 `state.db` 都放行；删掉之后的行为与当时的 auto 等价，只多一条挪进工具里的硬限制（§7.2）。

### 7.1 规则：模型要的，komo 就执行

一次调用只过两道，过了就执行：

1. **能力面**（`AgentSurface`，§4）：这次运行的工具集里没有这个名字，执行器不认。
2. **工具自己的 `prepare`**：参数校验、目标解析、版本检查（覆盖已有文件要对得上版本，`call` 模式只认已启用版本的导出函数）、资源 URI 越界（§4.7）——这些是"这次调用说得通吗"，不是"允不允许"。不过就是一次没有执行过的调用，按 `fail_call` 落账，理由交给模型。

没有第三层。委派、派任务、追问、更新计划、MCP 调用、codemode、Memory 内部变更都走同一条路。cron 命令 Job 不再在 `cron add` 时签授权（§10.1）。

**例外只有一条（2026-10-29，[`docs/confirm.md`](confirm.md)）**：由触发器起的 Run（Cron、monitor 事件、任务回报，或任务会话里的 Run）调一个**声明为对外**的工具（`Tool::outward`；MCP 由操作者在服务器配置里写 `outward = [...]`），`prepare` 之后先停在 `confirm` 阶段，发一张确认卡，操作者答 `approve` 才执行，`reject` 或到点（`[execution] confirm_timeout_mins`，默认 24 小时）就不执行、结果交给模型。操作者自己发起的 Run 不受影响；bash 不在内（它能对外，这里挡不住，§7.3）。这不是规则表：没有"总是允许"，一张卡只管那一次调用。

`policy.toml` 不再读：文件还在时 `komo config check` 与 Gateway 启动日志**报一句**"policy.toml 已不再使用，可以删掉"——与 start-only 键同一条规则（§3），报出来，不静默忽略。

### 7.2 唯一的硬限制：不写 komo 自己的状态

`write` / `edit`（含 `then_run` 的改动那一步）在 `prepare` 里拒绝目标落在 komo 自己的状态里：数据目录下的 `sessions/`、`durable.db*`、`aux.db*`、`runtime/`、`.env`、`env.sealed`、`vault.json`（2026-10-25 起新库；留在盘上的旧 `state.db*` 不再被打开，名单里仍保留它，别让手滑改了留着的旧数据）。拒绝是 `ToolError::Denied`，结果状态 `denied`，理由点名那条路径并指向 §8.10（会话只有 `komo session delete/purge` 一条删法）。名单由 Gateway 算好经 `ToolContext` 传入，kernel 不读机器路径。

这条留下来的理由：`durable.db` 是唯一权威、Session 目录里是它引用的 blob（§8.2），模型一次手滑改了它们，坏的是 komo 自己的恢复能力——库没了或 blob 对不上，§8.4 那张表无从判起。别的写入坏了是用户的文件，这一类坏了是 komo 自己失忆。

**它只拦得住 `write` / `edit`。** `bash` 跑的是任意代码，`rm sessions/…`、`sqlite3 durable.db` 都在它外面；读也不拦（线上见过一条 WeChat 会话找不到数据时去读 `runtime/gateway.json` 与 `.env`）。这里如实写：这条限制挡的是手滑，不是有意绕过。

### 7.3 执行边界：只来自执行环境

内置文件工具可以在 Rust 里执行路径与版本限制；任意 shell 代码一旦启动，就有它运行账号的全部操作系统权限，cwd 和参数检查不是进程沙箱。所以**真正的边界只能来自执行环境**，不能来自对命令文本的判断——2026-10-11 之前那张 `command_patterns` 网就是例子：`rm -r -f /`、`find -delete`、变量拼出来的命令全在网外。

今天唯一的执行环境边界是 codemode（`docs/codemode.md`）：脚本跑在 Monty 里（2026-10-15 起，此前是 macOS Seatbelt / Linux Landlock + seccomp 里的 CPython），语言没有网络、子进程，文件只读（宿主 `/` 只读挂载，每个 OsCall 先在 worker 里拦：规范化后落在 komo 自己的状态里的连读也拒，名单是 `write` / `edit` 那份去掉 `sessions/`（会话日志 `read` 本来就读得到，2026-10-20 放开），同一个 `Protected`；写类一律拒），环境变量为空；worker 子进程由宿主管墙钟、内存与取消，到限 SIGKILL；脚本里经 `tools.<name>()` 的内层调用允许只读计划、bash 与 MCP 调用（§4），命令由宿主工具执行；Monty 本身的文件写入与直接起进程仍被拒，`write` / `edit` 与编排在脚本外。这层边界是语言层的，不是内核隔离——Monty 自身的漏洞不在它的承诺里。要给 bash / python 也立边界，路只有一条：把它们放进同类的执行环境，而不是加回规则。

### 7.4 审批痕迹（已移除）

审批 2026-10-11 删掉；2026-10-25 的存储重写又**不迁移旧数据**，旧会话与旧库里的审批痕迹（`approval.*` 事件解码、`waiting + approval` 旧行按批准续跑、退役的 delivery / outbox 行跳过、退役列写空值）所需的兼容代码一并删除。`ToolError::Denied` 保留：§7.2 与 codemode 还在用，落账时是一条 `failed` 结果（`ToolResultStatus` 只有 completed / failed / uncertain，从来没有 denied）。

### 7.5 等你处理：事项提问与运行故障

网页把事项提问和运行故障放在「等你处理」中。事项提问按事项和问题编号答复，故障按任务句柄处理，按钮只展示服务端返回的 `verdicts`。动态和 Bot 面板省去同一会话的重复后台任务行，保留每个问题和故障。未关联事项的故障仍可在动态中处理。这个视图没有独立的状态表。

- **子进程探不出是否结束**：工具任务的 `probe` 阶段每轮自动重探，不必等人（§8.7）。
- **blob 引用损坏**（被引用的 `output.json` / stdout / stderr 读不到或对不上，§8.9）：该工具任务写成 **faulted**（pi-durable spec §10.1"用户代码只让自己那个单元失败"），run 的输入 `unanswered`，原因写明缺哪个文件。
- **崩溃循环保护停住的任务**（2026-11-10，§8.4）：一个任务连续 5 次在执行中被 Gateway 崩溃打断，就不再自动恢复。它还是活任务（`pending`），所在会话一直忙着；清单里同样是 `Blocked`，句柄 = 任务 ID，问题写明被打断了几次，结论两个：`resolve` 放行（计数归零、照常调度，再崩到上限还会停住）、`abandon` 放弃（先记 ack，再不跑任务代码直接写 `faulted`，run 照 faulted 收尾）。它是调度器的派生状态（`Engine::inspect` 的 `Blocked { RestartLimit }`），不在 `FaultIndex` 里；只在开库时出现，所以 NeedsAttention 在 Gateway 启动时投一次（键按任务与起跑时刻，幂等）。

**无人值守的对外调用**按 `docs/confirm.md` 处理。被标记为对外的工具会拒绝这次调用并提示用 `komo item ask` 提问，答复唤醒的 Run 按有人值守处理。运行时不会挂起一个工具调用等批准。

**故障清单**由 `GET /v1/interventions` 和 `komo intervention list | show | answer` 提供。已经终止的 `faulted` 任务只有 `abandon` 选项，表示确认已知晓。确认记录在会话的 `komo.interventions.ack` 文档里，原任务的结局保持不变。只有崩溃保护停住的活任务能用 `resolve` 重试。

投递沿用 §11.4：faulted 出现时按来源对端（渠道会话 `chat:{peer}`；主会话取路径上最近带 peer 的输入；任务会话沿父会话）与 home 投一条 NeedsAttention（逻辑键 `intervention_key`），**没有界面在看这个会话时进 home chat**——那是任务在问，不是在报告（§10）；cron 会话没有来源对端、不看 `notify`，照投 home。订阅在 `core.resume()` 之前建好，任务里先回放全部未确认的再等新的。

## 8. Session 存储与自动恢复

**2026-10-25 起，存储与恢复整套采用 pi-durable 的提交模型**（推导、分阶段与实现中的偏离见 [`docs/storage-durable.md`](storage-durable.md)，gateway 接线的决定见 [`docs/storage-durable-d5.md`](storage-durable-d5.md)）。本章只写现状。被替换的旧机制——JSONL 权威与 `session_log_index` / `checkpoints` / `payloads/`、"正文 → JSONL → 数据库"的跨文件写入顺序、对账（reconcile）处置"半个事实"、`control_outbox`、`RunQueue` 的领取代次与租约、`accepted` / `waiting + approval | dependency | intervention`、执行段（Segment）与有状态 `TurnDriver`——**已在 v0.8 存储重写中移除**；不迁移旧数据：旧 `sessions/*/events.jsonl` 与 `state.db*` 原地留在盘上，新版本不读、不删。

### 8.1 核心对象

| 对象 | 含义 |
| --- | --- |
| Session | 连续对话、工作目录和上下文的载体：`sessions` 行（对外 UUIDv7、标题、来源、cwd、生命周期 §8.10、根 conversation、当前分支、`leaf`）+ 一组 conversation |
| conversation | 一条 entry 序列。Session 的根是一个 conversation；分支是从父 conversation 的某条 entry 处 fork 出来的子 conversation（§8.11）；后台任务的会话是 owned、background 的子 conversation |
| entry | **不可变**的记录（`model` 消息 JSON / `data` / `head` / `edits` / `by_task`）：`komo.user` / `komo.assistant` / `komo.tool-result` / `komo.system` / `komo.compaction` / `komo.decay` / `komo.reset` / `komo.settled`、`label`、`session.info`、`branch.summary` …。**改写只能追加新 entry**：`edits`（`replace` / 省略某个目标的模型视图）与 `head`（上下文从哪条开始，`"self"` = `/new`） |
| task | 持久任务状态机：`pending` / `running` / `waiting` / `completing` / terminal，整值 checkpoint，所有者（task 或 conversation）、`background`、abort 标记、memo。内置种类 `komo.generation`、`komo.tool`（含 `kind: "nested"` 的嵌套调用）、`komo.compaction`、`komo.background`（`task` 工具的锚任务） |
| submission | 一次进入 conversation 的输入或写入：`queued` / `placed` / `done` / `unanswered{reason}`，带 `request_id`（conversation 内去重）。排队的在 `komo.inbox` document |
| document | 可变状态，**只存整值**、每次替换（没有 delta、没有历史）：`komo.agent`、`komo.live`、`komo.inbox`、`komo.task`、`komo.monitors`、`komo.memory`、`komo.memory_cursor`、`komo.nested`、`komo.interventions.ack` …，scope 是 session / conversation / task |
| Run | 一条输入 submission + `komo.live.run` + 一串 `komo.generation` 任务；对外的 `RunId` = 首个输入 submission 的十进制 ID |
| ToolCall | 一个 `komo.tool` 任务；尝试序号在 checkpoint 里，blob 按尝试分目录；provider call_id 与轮次保留在 assistant entry |

所有 ID（entry / task / submission / conversation / document）是**全局单调数字 ID**，由提交线内的计数器分配（`mintId`，AGENTS.md 的"never AUTOINCREMENT"不受影响：不是数据库自增，只有一条写入者）。ID 顺序就是创建顺序，所以不再需要单独的 `seq` 来判先后；上限 `i64::MAX`。**ID 不复用**：`durable_meta.max_id` 高水位随每次提交在同一事务里推进（取号器当前值与该批写自带 ID 的较大者，只在变大时写），开库时取号器从"表里最大 ID"与"高水位"较大者起——purge 掉末尾的 ID 后也不会被重新分配，旧的 SSE 游标与记忆证据引用不会指向新数据。对外稳定的 ID 仍是 UUIDv7 字符串：Session（`komo session export SESSION_ID`）、投递、cron。

**一次提交原子覆盖所有写入**：entry、task 状态、submission、document、`sessions` 行在同一个数据库事务里提交；只有提交之后才在内存里采纳并发布（SSE、等待者）。"受理与正文同一提交"，所以 `accepted`（预留了 ID、正文还没写完）这种半个事实**不可能出现**。本节的"任务完成"是 submission 有明确结局（`done` / `unanswered{reason}`）与任务 outcome（`completed` / `failed` / `aborted`），不能根据最后一条助手消息猜测；长期 Memory、任务摘要和模型生成的计划均不能代替提交记录。

### 8.2 存储分工

**唯一权威是 `durable.db`。** Session 目录里只有**副作用产物**（大正文），先写文件、再提交引用它的 entry；它们不是第二个权威。`events.jsonl` 不再存在，它是导出格式（§8.11、`komo session export`）。

| 保存位置 | 内容 | 说明 |
| --- | --- | --- |
| `<data_dir>/durable.db`（Turso，WAL，一个新文件） | `conversations`、`entries`、`tasks`、`submissions`、`documents`、`sessions`、`durable_meta` | **会话内容、Run / 调用状态、可变状态、生命周期的唯一权威**；一条提交线写，读不经过线 |
| `<data_dir>/aux.db`（Turso + toasty，同一套模型与 migration） | `cron_jobs`（**已退役**：定时并进了 `matters`，回填之后不再读写）、`cron_firings`（键是目标 id）、`auth_sessions`（登录状态：网页会话与设备令牌，只存令牌的 SHA-256，§13.1「登录」；与 `durable.db` 的对话 `sessions` 无关）、`push_subscriptions`（浏览器推送订阅：endpoint 唯一，`p256dh` / `auth` 是浏览器的加密密钥，§13.1「浏览器推送」）、`deliveries`、`memory_items` / `memory_evidence` / `memory_terms` / `memory_vectors` / `memory_index_generations`、幂等键等辅助表 | 与 `durable.db` **分库**：跨库靠预分配 ID 与请求键幂等（cron：先在 `aux.db` 写 firing 行并预分配 Session ID，再一次 engine 提交建会话并受理 `request_id = cron:{job}:{slot}`；投递：先写后发、按逻辑键 `deliver_once`）；"同库同提交"推迟到以后 |
| `sessions/{session_id}/tool-output/{conversation}/{tool_task}/{attempt}/` | `output.json`，以及按需的 `stdout.txt` / `stderr.txt` / `image-<n>.<ext>` / `background.log` | 每次执行的完整工具输出，按尝试独立、完成后不可变；运行时先写 `.partial` |
| `sessions/{session_id}/artifacts/…` | 工具生成的二进制文件、脚本快照与报告 | 独立产物；正文里以 `artifact://` 给出引用（§4.7） |

`durable.db` 的事实与由此而来的规则：

| 事实 | 规则 |
|---|---|
| **一条提交线**：`komo-store` 里的 `Line`（`komo-store/src/durable/line.rs`）是一个 tokio 任务，独占唯一的写连接，按到达顺序串行执行提交闭包；提交成功后才发布。 | 闭包内只能读表与 document、追加写入，**不许 `await` 模型、子进程、文件同步或用户**。大批量写（记忆向量重建）切成多次小提交。读直接走读连接（读口只有一条连接，并发补读经 `READ_PERMITS = 2` 的闸门）。写全部经过线，包括 cron、投递、Memory 的 engine 提交 |
| **WAL、新库文件**（D0 实测：单写入者下 MVCC 与 WAL 提交延迟一样，MVCC 的读在事务外大量 `database is locked`） | 不用 MVCC、不用 `BEGIN CONCURRENT`、不用 `with_write_retry`；新版本用新文件，不在旧 `state.db` 上切日志模式。`aux.db` 仍是 toasty + MVCC，它的规则（DDL 走非 MVCC 连接、写进 `with_write_retry`）只对它适用 |
| **每次结构性提交 fsync**（`synchronous = FULL`，约 13 ms 一次，单线上限约 70 次/秒）；**只写进度的提交不 fsync**（`PRAGMA synchronous = OFF`，约 0.13 ms） | 线在进度提交前把同步档位切到 OFF、结构性提交前切回 FULL，所以新库的写走裸 `turso::Connection`、**不经 toasty**（连接池做不到逐次切 PRAGMA）。`commit_progress` / `Tx::mark_progress` 是**显式**的：进度提交只改 `komo.live` 里的进度字段，从不追加 entry、不改任务状态。日志是只追加的，下一次 FULL 提交的 fsync 会把之前没同步的进度一起落盘，所以掉电后剩下的是一个提交前缀，最多丢掉最后一次结构性提交之后的进度（"丢一个节流窗口"）；进程崩溃不丢（这条是按机制推的，崩溃注入测试只跑在 tmpfs 上） |
| `PRAGMA data_sync_retry = 1` | Turso 默认 `false` 时 fsync 出错是 `panic!` 而不是返回 `Err`；显式设 1，让"磁盘写失败"成为一个可处理的错误 |
| **存储错误让整条线失败**（引擎 / IO 错误）；校验失败只拒绝这一笔 | Gateway 停止受理、关掉，由 launchd / systemd 拉起后从已提交状态恢复；客户端重发带请求键，命中已受理的那条。提交了没有是未知的，重开是唯一干净的判断方式 |
| 裸 SQL 只许在 `komo-store/src/durable/{schema,write,line,storage}.rs`（建表、索引、写、读） | schema 演进：每张表一个 `*_TABLE_DDL` 常量 + 与实际建表的字节对等测试，新库首版之后只做加法 |
| 每个 db 文件由进程独占锁定；`turso` 的 `mimalloc` 是全局分配器 | Gateway 是唯一打开状态的进程，CLI 与网页永远走 HTTP（§3）；工作区只能有一个 turso 版本（§13.4） |
| MVCC 下 FTS 不可用 | 关键词检索在索引时分词写入 `memory_terms`（§9.4，`aux.db`） |

两条运维事实：① `durable.db-wal` / `aux.db-log` 与主文件同等重要，备份和清理不能只拷主文件（备份：`VACUUM INTO` 快照 + `komo session export`）；② `durable.db*` / `aux.db*` 是受保护路径（§7.2）。代价也写清：**内容不再是可以 `grep` 的纯文本文件**，单库单线——`durable.db` 坏了所有会话一起坏，没有 JSONL 可以按会话手工救。

### 8.3 Entry、外部正文与模型视图

**entry 是不可变的，`model` 是消息 JSON 原样。** 图片是例外：base64 不进任何记录，`model` 里图片块存 `{mime, path, hash}`，组请求时读回；单张上限 3.5 MiB（`IMAGE_LIMIT_BYTES`，Anthropic 单张 5 MB 按 base64 计），`read` 超限直接失败、提示先缩小，别的来源超限只在正文末尾说明少附了哪张；没有图片时请求与原来逐字节相同。图片读不回来的那张少附、正文照旧——它只是模型视图，不是执行事实；压缩估价每张按 1200 token 计。

**工具输出的完整事实在 blob，`model` 里存 full 视图。** 所有工具的完整输出都单独保存，不区分大小：`output.json` 保存结构化结果或错误正文，并绑定 Session / conversation / 任务 / attempt、计划哈希和完成状态；stdout / stderr 如有则写入独立文本文件，在 `output.json` 中引用；图片按文件存（`image-<n>.<ext>`，`output.json` 里只记 `images: [{mime, content: {path, size, hash}}]`）。规则：

1. 运行时流式写 `.partial`（避免在 Gateway 内存里积累完整输出）。
2. 收尾：同步文件 → 原子改名 → 同步目录 → **再**提交引用它的结果 entry。blob 先于引用，所以"引用指向不存在的文件"只可能来自人为删除。
3. blob 写完后不再改；解析引用时基准是 Session 目录、禁止越出（不依赖进程工作目录）。
4. 因中断只留下的 `.partial` 可以用于诊断，不能当作完成结果：重启后那次调用的中断结果接管它（末尾一段进正文，完整的那份随结果发布成那次尝试的 stdout / stderr，§8.6）。

**后台任务的只读引用。** `worker start --fork` 按分叉点的有效上下文取结构化图片、工具输出、标准流、产物和脚本子调用结果引用。当前会话文件优先，缺失时才按相对路径精确回读，不把父目录加入工作根。带哈希的引用在读回时校验。正文里写出的 URI 不产生授权，独立任务不继承。仍有其他 Session 的分支引用父历史时，清除父会话返回 409 并列出分支。网页复制会话的语义仍见 §8.11。

**模型视图只有一处投影**（`komo-kernel/src/projection.rs`），**收尾时算一次、存进结果 entry 的 `model`**：full 视图放得下（`30 * 1024` 字节且 2000 行以内）就给全文，逐字不变；放不下时**每个工具都一样**给头 12 KiB + 尾 12 KiB 的整行（预算小于 30 KiB 时按比例缩小；头尾各再受 1000 行约束；单行超长时退到 UTF-8 边界），中间一行写明省了多少行 / 多少字节、原文多大、超了哪条上限、剩下的怎么看（`sed -n` 按行读或 `rg`）——裁剪必须写在正文里，模型才不会把摘录当成全部；尾部通常是结论、报错与退出状态，只留开头会丢掉它们（lean 阶段 2，`docs/lean.md` §4.4）。30 KiB 也是**上限**：`[execution] model_result_bytes` 只能往小调，写得更大按 30 KiB 算、`config check` 报警告。理由是模型后端：magpie 把工具结果当 MCP 结果交给 Claude Code，超过 `MAX_MCP_OUTPUT_TOKENS`（默认 25000 token）就把整条结果换成一句报错、全文另存，komo 账上记的与模型看到的不再是同一份（2026-10-26 实测 50,083 / 50,836 字符的两次被换，47,609 字符的通过）；压在 30 KiB 以内，裁剪就只发生在 komo 这里。`read` 的默认读取量随之收在投影之内（28 KiB / 1999 行，抬头占一行），截断在 `read` 自己按整行发生并报未读范围，照着引用读回来的不会又是一份预览。"刚跑完"与"重启后回放"逐字节相同，因为存下的就是那份——这条性质由"同一函数算两次"改成了"只算一次"。超限视图总给出完整输出的**绝对路径**：`<Session 目录>/tool-output/<run>/<call>/<attempt>/output.json`，流另有 `stdout.txt` 与 `stderr.txt`；脚本里的 shell 直接 `sed -n` / `rg`（bwrap 下数据目录只读挂载可读）。路径取自结果 entry 里落盘事实（相对 Session 目录）拼上 Session 目录，所以刚跑完与回放逐字节相同；事实里没有 Session 目录时（测试替身、嵌套调用的旧路径）退回 `artifact://<conversation>/<task>/<attempt>/result` 入口（§4.7），它们映射到同一份只读的 `tool-output/` 原件。产物同样印绝对路径。只对新 entry 生效：投影在收尾时算一次，老 entry 重放不变。`[execution] model_result_bytes` 改了只影响之后的结果，旧结果按当时存下的视图。codemode 的 1 MiB 聚合保护属于执行保护，不是模型投影预算。

**衰减写成 `komo.decay` 的 `edits`**（§6）：决定换的时候提交一条 write entry，`edits` 里每个目标 = `replace` 成 decayed 视图（抬头 + 首尾各留一段**整行** + **总是**给出那条可 `read` 的完整输出引用；图片留着，decayed 正文放在 `data.decayed`）。被改处之后的提示缓存整段失效、按写价重写，所以"前缀默认只追加"，只在窗口保护成立时才换（§6）。**摘要、预览和衰减都只改变模型视图，不能代替或改写 blob 与 entry 里的完整事实。**

**上下文推导**（`komo-kernel/src/durable/context.rs`，pi-durable spec §2.1 规则）：从当前分支最新的 head 起、`edits` 后者赢、结果挪到调用后、缺结果的调用补一条明确的失败结果、去掉 aborted / error 的 assistant 消息、孤儿结果丢弃——provider 看到的配对永远完整。**纯函数，loop 自己调，不查别的状态。**

`write` / `edit` 拒绝修改 `durable.db*` / `aux.db*` 与 Session 目录（§7.2）；bash 拦不住。回放只能接受 Gateway 提交的合法记录，不能把模型生成的 JSON 当作执行事实。

### 8.4 重启后的默认行为

**Gateway 自动接续能够确定恢复位置的任务。用户只处理需要判断的情况；结果不明交给模型核对（§8.6）。** 恢复就是 pi-durable 的开库对账（spec §5.1）加工具任务的 `execute` 阶段，整张旧表缩成下面这张：

| 重启前停在哪里 | 处理 |
|---|---|
| 任务 `running` | 回 `pending`，checkpoint 与 abort 标记保留，从 checkpoint 所在阶段重跑 |
| 任务 `running`，上一代没有干净关闭（崩溃、被杀、断电） | 同上，另给它的 `restarts` 加一；任务自己提交新状态就归零。连续到 5 次（`restartLimit`）就**停住**：不再起它的任何代码（run 与 abort handler 都不起），会话一直忙着，进 intervention 清单（§7.5）等 `resolve` 放行或 `abandon` 放弃；有人取消它（`/cancel`、删除会话）就直接判 `orphaned`，不等。干净关闭的标记是 `durable.db` 里的库级 document `komo.engine`（`docs/storage-durable-perf.md` §6）；从没有过这份标记（第一次升级）不算崩溃 |
| 生成任务在 `request` | 已提交的部分回复转成 `aborted` 的 assistant entry；按已提交上下文重发（丢弃未完成的流式输出，可能再次产生模型费用） |
| 生成任务在 `retry` | 沿用已持久化的次数与到点时刻（`until`），到点再尝试 |
| 工具任务在 `call`（意图未提交） | 确定没执行过，正常执行 |
| 工具任务在 `execute`，盘上有身份齐全、哈希对得上的 `output.json` | 补提交结果 entry，复用原输出，不重做（只因"blob 写完、结果没提交就崩"出现） |
| 工具任务在 `execute`，没有完整输出 | **已存的与当前的 replay 都 Safe → 新尝试重跑（同一个任务、attempt + 1）；否则 `uncertain` 结果**，附 `.partial` 末尾交给模型（§8.6） |
| 工具任务在 `execute`，记录的子进程还活着 | `probe` 阶段：每轮调度探一次，结束了再按上一行判（§8.7） |
| 编排工具（`task` / `monitor`）在 `orchestrate` | 效果已在上一次提交里完成，只落结果 entry，**不再产生一遍效果**，也不经重放判断（`docs/background-tasks.md`、`docs/monitor.md` §5） |
| `waiting` | 原样；等的任务进终态后由调度器重新评估 |
| submission `queued` | 在收件箱里，下一个 boundary 放 |
| 结果已提交，客户端没收到 | 客户端按 SSE 游标补读，不重做 |
| Session 在 `closing` / `deleted`，run 还没跑完 | 照跑或停在等待，但不新开；`--now` 的逻辑删除已把它们各写一条明确的取消（§8.10） |
| 终态（任务、submission） | 保持终态，不因重启自动开启新一轮 |

**消失的行**：`accepted` 正文没写完、"JSONL 已有结果而 db 落后"、`run.absorbed` 已同步而 db 未提交、`waiting + approval` 旧行、`waiting + dependency`、`waiting + intervention`（blob 损坏改成 faulted 任务，§7.5）。

**submission 终态**：`done`（回答、reset、write）、`unanswered{reason}`（失败、取消、预算、撤回；原因进 `komo.settled` entry 的 `data`），**每结算一个输入追加一条只展示的 `komo.settled`**（结算锚点；写入 entry 不追加）。任务 outcome：`completed` / `failed` / `aborted`。**同一 conversation 后面的输入不越过前面的**：收件箱按 submission ID 序，boundary 按确定规则放（postTools 放 write 与 steer，final 再加 followUp；先放 write 再放用户项）。

用户明确取消的输入不自动复活；普通错误达到重试或执行预算后以 `failed` / `unanswered` 结案。Gateway 关闭或系统重启属于中断，**不等于用户取消**：任务 `running` 一律回 `pending`。有时间限制的动作，先检查有效期；过期不能按旧指令直接产生新的外部影响。

### 8.5 提交线与 effect sandwich

**一次提交 = 一个事务，提交成功才可见。** 对外没有"可见但未持久"的路径（pi-durable 不变量 3）：SSE 只推已提交的东西——entry 追加、document 替换（带提交序号作 SSE 游标）；流式 token 与工具输出走 `komo.live` 的**节流提交**（默认 250 ms，`HarnessSettings.partial_interval` / `output_interval`），崩溃最多丢一个节流窗口。

**副作用 = effect sandwich：先提交意图、做副作用、再提交结果。** 这是旧"先 JSONL 后数据库"顺序的替代，现在是一种结构：

```text
工具调用:
  prepare 通过
  → 提交意图：komo.live 槽位 {call, replay, attempt, pid?} + checkpoint execute（含完整 ExecutionPlan）
  → 执行：blob 流式写 .partial，进度节流写槽位尾巴（子进程身份 pid / pgid / startedAt 由工具起进程后立即报告并叫醒进度提交）
  → blob 收尾：同步文件 → 改名 → 同步目录
  → 提交结果 entry（projection 的 full 视图）+ 清槽位 + 任务 terminal
外部效果（task 派出、monitor 登记、cron 触发、投递）同构：效果在一次提交里完成并推进 checkpoint，之后另一次提交落结果；崩溃在两次之间，恢复从 checkpoint 接着落结果，不重复效果。
```

意图提交返回之后才允许产生真实副作用；没有槽位 = 确定没执行过。**大正文先于引用它的 entry**（上图第 4 步先于第 5 步）；"blob 在、结果没提交"由 §8.4 的表第 4 行补。

**意图 checkpoint 存完整 `ExecutionPlan`**，Safe 重跑用原计划。生成任务同理：`request` 的 checkpoint 记 `cutoff`（这次请求包含的最新 entry）、模型、effort、预算，重发逐字节相同。

**输入受理 / 结算 / boundary 都是一次提交里的闭包**（先做表读：请求键、最新的 head 标记；再写）：输入空闲且收件箱空 → `placed`，同一提交建 run 与生成任务；忙 → `queued`；run 的回答 / 失败在**同一次提交**里结算输入、移除 `run`、放置后继（§6）。同一请求键重发返回原 submission，内容哈希不同则拒绝（跨分支靠 `data.inputHash` 比）。cron firing 与它创建的 submission 同一笔 engine 提交；`deliveries` 在 `aux.db`，先写后发。**数据库事务中不等待模型、用户、子进程或文件同步。**

完整模型块、工具调用 ID、原始参数、结果和 provider 回放所需字段通过 entry（`provider_blocks`）与它引用的 blob 完整保留。未完成的流式模型输出没有执行权限；只有意图提交之后才能调用工具。模型请求结果与用量都未知时不能把这次消耗当成零（预算在 `komo.live.run`，重启不重置）。重试预算见 §6。

### 8.6 工具恢复：先判断是否发生，再决定是否重试

Runtime 无法对任意 shell 和外部服务共同提交一个原子事务。副作用已发生、完整输出与结果 entry 尚未提交时，必须保留 uncertain，而不是用"重试成功"掩盖这段窗口。

**重启续跑时只问一件事：这次调用能不能重放**（规则借自 pi-durable 的 `replay`，spec §8.4）。一个停在 `execute` 的调用，盘上若有一份身份齐全、哈希对得上的 `output.json`，按 §8.4 补提交结果、复用原输出，不重做；没有的话看两份重放策略：

| 意图 checkpoint 里记下的（`plan.recovery.replay()`） | 工具现在声明的（`Tool::replay`） | 怎么办 |
| --- | --- | --- |
| safe | safe | 带原计划重跑一次：同一个任务，新的一次尝试 |
| safe | unsafe | 不重跑——现在的声明能否决记下的 safe（升级改了声明） |
| unsafe | 任意 | 不重跑——现在的 safe 不能把记下的 unsafe 升级 |

不重跑的那次写一条 `uncertain` 的结果 entry（**中断结果**），交给模型，Run 接着往下走。正文写明"上一次执行被 Gateway 重启打断、重启后不会自动重跑"，附一段判断方法（先核对目标的实际状态；已生效就接着往下，没生效或只做了一半就继续或重做，只读命令直接重跑；发消息、扣款这类重复做会出问题又核对不了的先问用户），再附**中断前已落盘的部分输出**：stdout / stderr 在运行时流进那次尝试的 `.partial`，这里各取末尾至多 2 KiB 放进正文；完整的那份由这条结果接管，随它发布成那次尝试的 `stdout.txt` / `stderr.txt`，模型可以按引用 `read`。一个字节都没落下也说一句。正文在收尾时固化进 `output.json`，回放逐字相同。部分输出只是"做到哪儿了"的证据，不是完成结果。

理由：停下来问人并不比模型更有把握——人多半也得去看一眼目标才答得上来，而模型手里就有 read / bash。**执行器本身不重跑 unsafe 的调用**，重做是模型发起的新一次调用，记录里看得见。**执行当中**工具自己报"结果不明"（如 unsafe 的调用超过时限、远端没回话）也一样：结果正文附同一段判断方法交给模型，Run 不停。仍交给人的只剩模型拿不到上下文、或放出去可能重复执行的：blob 引用损坏（§7.5）。

**工具名后来没了的在途调用**（`shell` 改名、`python` 删除，以后别的工具也一样）：恢复时一条调用已经停在 `execute`，而它的工具名不在这次的工具表或能力面里：不看重放策略——没有工具可问——直接按中断处理，记 `uncertain`（带上它留在盘上的部分输出）交给模型。只落了意图之前（`call` 阶段）的确定没执行过，与模型这一轮新发的调用一样，叫到不存在的工具名照旧被拒，并列出这次能用的工具。

`RecoveryMode` 由 `prepare` 填写，模型不能随意填"可重试"：

| `RecoveryMode` | 重放策略 | 谁写它 |
| --- | --- | --- |
| `SafeReread` | safe | `read`、`rg`、`codemode`（safe 只表示可以重新进入嵌套任务的回放：已交付的子结果原样接回，unsafe 子调用不重做，`docs/codemode.md` §7）、服务器标了只读的 MCP 工具 |
| `IdempotencyKey` | safe | 外部接口确实保证去重、所有尝试复用同一逻辑操作的键；目前没有工具产出它 |
| `VerifyTarget` | unsafe | 保留的变体；新计划不再产生 |
| `NoSafeRecovery` | unsafe | `write`、`edit`、`bash`、带 `then_run` 的组合调用、其余 MCP 工具 |

`Tool::replay` 默认 unsafe，只有重跑一遍确实无害的工具覆盖它，就是上表 safe 的那几个。**带 `then_run` 的组合调用是 unsafe**：与单独的改动一样，停在 `execute` 就补一条中断结果交给模型，执行器不重跑任何一步。

**`task` 按请求键幂等**：派出（建子 conversation + 受理第一条输入）与接着做（受理一条输入）都只是"往某个 conversation 提交一条输入"，同一个请求键重放只拿回原来那条；交回同理（`task-result:{子 conversation}:{首个输入}`）。编排工具不走上面的重放表（§8.4 `orchestrate` 一行）。

典型情况：

- 已保存某次测试的完整结果：恢复后直接使用，不重复跑。
- 测试进程中断且结果丢失：bash 不重跑；中断结果带着已经打出来的那段测试输出交给模型，由它决定重跑。
- HA 的"设为关闭"：模型可以读取当前状态核对目标；"切换一次"不能据此重复调用，且恢复前要检查时效。
- 创建 Memos 记录或 PR：优先保存远端 ID，或使用接口实际支持的幂等键 / 可验证关联 ID。只有内容相似、时间接近，不能证明就是原调用创建的记录；无法确认时请用户处理。

一次重跑沿用任务 ID，attempt 加一（blob 目录按尝试分）。已完成或已失败且结果已保存的调用不重做。重复尝试与新模型调用都计入原任务预算。

### 8.7 Gateway 启动与进程回收

业务启动序列在 `komo-app/src/boot.rs`（`Boot::open → assemble → recover → start_background`，停机是 `close_durable`），Gateway 的 `service::start` 与 App 的进程内测试驱动共用它；实例锁、配置、监听与发现文件归接入层。

```text
取得实例锁，打开 durable.db（校验 durable_meta 格式版本）与 aux.db（不打开旧 state.db，不跑旧 scheduler / audit outbox）
  → feed 订阅（提交订阅，SSE 与看客）与 NeedsAttention 订阅先建好（引擎恢复之前，免得丢终态帧）
  → blob 引用检查（对账只剩这一件事，§8.9）：还没终结的工具任务的 output.json / stdout / stderr 读不到或对不上 → 该任务 faulted
  → 对未结算的输入挂看客 / 等结算的小任务（watch::reattach）
  → core.resume()：引擎对账 + 恢复（§8.4 表）；running 一律回 pending；并行调度各 conversation
  → 后台（start_background：warm_aux_db → automation::look_around::sync_jobs → background::spawn，resume 之后）：监听对账（boot 核对并终止遗留进程组 + reconcile_monitors，docs/monitor.md §5）、
    停在 closing 的删除、投递补发、记忆 / cron 循环
```

**就绪（HTTP 监听起、发现文件有效）之后**才做两件不影响调度事实的事：渠道起来后按平台补发它名下积压的投递，以及启动时那一次整体补发（§11.4）。两件都在后台，就绪不等它们；顺序上唯一的硬要求是**渠道登记之后**（§3）。

**没有领取代次与租约**：Gateway 是一个进程、一条提交线、持实例锁；conversation 忙不忙就是 `komo.live.run` 在不在。领取代次防的是"旧执行者写账本"，新模型里没有第二个写入者。代价是：**无法确认旧执行已结束**的情形只剩子进程这一种，由 `probe` 阶段处理。

**子进程探测（`probe` 阶段）。** 工具任务在 `execute` 恢复时，槽位里记着这次尝试的子进程身份（pid / pgid / 起来的时刻，工具经 `OutputWriter::child_started` 在起进程后立即报告，写进槽位）就写 checkpoint `probe { …同 execute…, child, until }` 并返回；`probe` 阶段 `sleep_until(until)` → 用 `IdentityProbe` 探一次 → 还在就 `until += probe_interval`（默认 5 s）再来，结束了回到 `execute` 那张表重新判。每一轮探测是一次 checkpoint 提交；重启后从 checkpoint 里的 `child` 与 `until` 接着探，不依赖槽位。`output.json` 完整性先于子进程判断：盘上已有完整输出就直接复用，不进 probe。**身份不能只看 pid**：登记行带 `started_at` 时核对起来的时刻（Linux 读 `/proc/<pid>/stat` 第 22 字段 + `btime` + `CLK_TCK`，其他平台 `ps -o stat=,etime=`，容差 10 s），对不上就是 pid 被复用 → `Gone`；僵尸进程也是 `Gone`；读不出来 `Unknown`，**`Unknown` 当作还在**（阻止重复启动比重复执行安全），所以核实不了的子进程会让任务一直 probe，直到进程确实没了或用户取消。取消 probe 中的任务不终止那个子进程：abort handler 照常写 `aborted` 结果（带 `.partial` 末尾），再探一次，进程还在就在正文里写明"重启前这次调用起的子进程（pid N）取消时还在运行，komo 没有终止它"。**Tokio 的 `Child` handle 被丢弃并不默认终止进程**，`kill_on_drop` 不能取代异常退出和进程树回收（监听与转后台命令的进程组由 gateway 自己管，`docs/monitor.md`）。[Tokio process](https://docs.rs/tokio/latest/tokio/process/index.html)

首版不承诺让 shell 进程本身跨 Gateway 重启继续存活。正常停机时停止接收新执行，给正在完成的工具短暂收尾时间，提交可用结果；超时则回收所属进程及子进程，剩余任务由下一代按 §8.4 判。关键文件原子修改完成后再停，不在半次替换中主动取消。长脚本要拆成多个可观察的工具步骤，或由脚本把阶段进度写进文件。首版恢复到工具调用边界，不恢复脚本的内存、调用栈或某一行。

### 8.8 恢复所需的上下文与用户体验

未完成 run 引用的 Session 目录及其 `tool-output/` 与产物、外部工作目录、代码与环境快照和配置，都不可被普通清理策略删除，**也不许直接 `rm`**：删除只有 `komo session delete` / `purge` 一条路，走 §8.10 的状态阶梯。tool-output 不作为临时日志按天直接清扫；已结束会话清理时也先处理恢复、Memory 和审计引用，显式清理后不得将缺失输出伪装成仍可回放。目录丢失、脚本版本不可用、权限被撤销或模型协议不再可回放时，保存具体原因并等待处理，不能换到另一个目录或新版脚本自动重来；**blob 被人删了是 faulted 任务（§7.5、§8.9）**，不是让下一次运行对着空上下文说话。

原始请求来源与操作者身份也要保存。Cron 恢复后仍是 Cron，不能因为重启后由本机 Gateway 发起，就取得交互操作者的额外权限。Memory 的过期、遗忘和版本检查照常进行。

CLI 不承担恢复调度。网页打开时可以看到"2 个任务已接续，1 个等你核对"——**真有事才说这一句**，没有未完成的任务是默认情况，不占一行；多个客户端同时连接不会开启多个执行。自动恢复无需再次询问是否继续，只有过期动作、冲突或无法核实的效果才打断用户。

**SSE 从已提交的 entry / submission 投影补读**：gateway 订阅引擎的提交（`Line::subscribe_commits`，回调只把 `Publication` 送进 mpsc），entry 与 submission 经 kernel 的 `legacy_events` 投影成事件词汇（协议冻结，`SseEvent::Event(Event)`），`komo.live` 的 document 变化与上次发出的部分回复比较，发 `AssistantDelta`（后缀；正文在 `text`，部分消息里的推理块拼起来的思考在 `thinking`，2026-11-18 起，换了 run 或轮次从头算）；其中 `nestedTools` 变了就按外层调用发整份 `NestedCalls` 快照（同样只在 SSE 上，SSE 补读结束后再补一帧当前快照），codemode 的结果事件在补读与直播两边都带外层 `output.json` 收窄出的 `result.calls`（`docs/codemode-bash.md` §8）。游标 `Seq = (记录 ID << 12) | k`（记录 ID 是 entry 或 submission 的全局单调 ID，`k` 是同一记录产出的第几帧）；补读与直播是同一个纯函数，补读每次全量投影再丢 `seq <= cursor`（长会话的重连是 O(历史)，已知限制）。**事件流里看得见恢复扫描停下的 Run**：faulted 任务是 `komo.live` / 任务记录里的事实，待处理清单可直接查询（§7.5），不依赖用户一直在线；事件流读到一半断掉（对端进程没了）报"Gateway 断开了连接，可能正在重启"。之后接入主动推送渠道时，应为待发送结果持久保存投递记录（§11.4），不能为补发一条结果消息重跑任务。

用户处理 uncertain 时（现在是模型处理，§8.6），应先看到原操作、已有证据和待确认事项。如果决定终止，则补齐明确的取消 / 未知结果；若允许继续，也不能伪造原调用成功。任何后续模型请求都保持完整的调用与结果配对。

### 8.9 对账：只剩一件事

旧的 reconcile（对"目录与数据库对不上"的各种半个事实的处置）已移除：提交是原子的，不存在半个事实。**`POST /v1/reconcile` 与启动时的对账只做一件事：被引用的 blob 读不到。** 对还没终结的工具任务（checkpoint `execute` / `probe`），检查尝试目录里的 `output.json` 能不能解析、它引用的 stdout / stderr 在不在、大小对不对；对不上的 → `Engine::fault_idle_task`（没有 invocation 在跑才写 `faulted`，走 `terminate`，所以槽位、run 收尾照常），run 的输入 `unanswered`，原因写明缺哪个文件。响应带 `checked` / `blocked` / `closed` / `purged` 计数。启动时的对账在 `core.resume()` 之前；不扫全库，不调用工具、不发送外部请求、不改写任何内容。

### 8.10 Session 生命周期：Closing → Deleted → Purged

Session 不是只能追加的对象。pi-durable 没有删除，komo 保留三个状态，**删内容只能是最后一步，而且必须有人明确下令**：

| 状态 | 谁能进 | 新输入 | 队列 | 内容 | 列表 / resume |
|---|---|---|---|---|---|
| `active` | 默认 | 接受 | 正常 | 在 | 列出，可 resume |
| `closing` | `komo session delete`（逻辑删除的受理） | **拒绝** | 排队的输入撤回；在跑的 run 跑完，不新开 | 原样不动 | 列出并标注"正在关闭" |
| `deleted` | `komo session delete --now`，或 `closing` 里再没有未结束工作 | 拒绝 | 空 | 仍在——逻辑删除**不碰内容** | 默认不列出（`--all` 可见），resume 拒绝并说明 |
| `purged` | `komo session purge <id>`，且前置检查全过 | 拒绝 | 空 | **已删除**，只剩墓碑行 | 不列出；`komo session show <id>` 仍答得出它曾经存在、何时被回收 |

规则：

1. **状态权威是 `sessions` 行的生命周期字段**（`lifecycle`），`closing → deleted` 的推进是 CAS。删除（`komo-app/src/chat/sessions/lifecycle.rs`）：`closing` → 撤回全部 conversation 里排队的 steer / followUp（**含内部输入**，否则 abort 之后仍会起后继 run）→（`--now`）`engine.abort_conversation(.., background = true)` → 循环到没有 run / 排队 / 活任务 → `deleted`。不带 `--now` 只撤回排队的，在跑的跑完，后台补做（启动 + 每 5 秒）推进；`cancelled` = 删除时没结束的 run（含排队的）。
2. **`purge` 要求已 `deleted`**（否则 409，不自动先删）。阻挡项 = 未结束工作（run / 排队输入 / 活任务 / 监听）+ `aux.db` 的记忆证据 / 投递 / cron 触发（先处置：停用无法再验证的记忆条目、把投递标成终止）；引用检查不过就 409 并列出要先处置什么。**一次提交 `PurgeConversations`**（删该 Session 所有 conversation 的 entry / task / submission / document 行与 conversation 行）+ 退役 ack document + 墓碑 `purged`，**之后**删 Session 目录；已 `purged` 再来只收残留目录（幂等：删一半被杀也不会留下说不清的状态）。**删不掉就说清楚，不假装成功**。`purged` 之后任何试图往该 Session 写内容的路径都是 bug，不是"重新开始"。purge 不级联任务子会话。
3. **跨 Session 永远没有共享**：被别的 conversation 用 `parent.at` 引用的不许 purge，所以 fork（网页的"分叉"）**复制** entry 与 blob，只有同一 Session 内的分支用 `parent.at`（§8.11）——purge 的判据只有一条。
4. **禁止直接 `rm`。** 命令层——删除只有一条路（`komo session delete` / `purge`）；工具层——`write` / `edit` 拒绝写数据目录下的 `sessions/`、`durable.db*`、`aux.db*`、`runtime/`、`.env`（§7.2），bash 拦不住；对账层——blob 被删了会被 §8.9 报成 faulted 任务，而不是等下一轮模型对着空上下文说话。

### 8.11 Session 树：用 fork 表达（已实现，2026-10-25）

**用户行为沿用 pi SessionManager 的模型**（2026-10-23 定，对照 pi coding-agent 1.4.0 的 `core/session-manager`、`AgentSession.navigateTree`；远端文档会变化，实现与对照测试使用固定版本），**底层换成 pi-durable 的 fork**：一个分支 = 一个从父 entry 处 fork 出来的 conversation，Session 是一组 conversation 加"当前位置"。详细的映射、实现与验证清单见 [`docs/session-tree.md`](session-tree.md)，验收见 §14。

#### 会话模型与用户行为

> **2026-11-12：会话树的用户入口已删除**：`/tree` 导航、编辑历史输入重发、分支摘要、`/label`、`/context-edit`、`/fork`、`/clone`、`/compact`，随 TUI 一起；`navigate` / `label` / `context-edit` / `compact` / `resume` / `boundary` 路由与 `fork` 路由的 `target_id` / `clone` 字段也已删（调用方只有 TUI）。存储层不动：`fork_conversation`、`pi_tree`、导出、`GET …/tree`（网页右栏读它）。`sessions.record.leaf` 没有写入方了，只在更早的会话行里可能有值，提交与改名对它的落点逻辑照旧。要带着上下文另起一件事，用 `task` 的 `context: "fork"`（`docs/background-tasks.md` §2b）。下面保留仍然成立的部分。

- `GET /v1/sessions/{id}/tree`：从根 conversation 出发，把各 fork 挂在各自的 `parent.at` 上拼出 pi 的树；网页右栏沿 `leafId` 读它算上下文构成。
- 网页会话菜单的"分叉"（`POST /v1/sessions/{id}/fork`，无请求体）建立独立 Session：**复制**当前路径的 entry（`head` / `edits` / label / 分支摘要的引用按 ID 映射重写）与 blob（先复制并同步、核对后提交）；末条是用户输入时复制到它的上一条。
- 会话命名（`session.info`，`POST …/name`）：空闲时追加 entry、同一提交改标题；忙时只改标题。
- 生成回复或压缩期间不能同时 fork：**任一分支忙（`komo.live.run` 在、收件箱非空、压缩进行中）就 409**。

#### 上下文的唯一来源

```text
当前分支（conversation + 沿 parent.at 的祖先 entry）+ leaf
           │
           ▼
 最新 head（compaction / reset）起的范围
           │
           ▼
 edits（context.edit、衰减）：后者赢，null / 省略
           │
           ▼
 模型消息、系统段与工具状态
```

1. 先从当前位置向根取路径，不把兄弟分支混入历史。
2. 路径上最新的 `komo.compaction` 提供摘要，`head` 决定保留的早期条目，再接上压缩之后的条目；支持不保留早期条目的情况和反复压缩。
3. `context.edit` 只改变未来模型上下文；同一路径对同一目标的最后一次编辑生效。原消息、界面历史、导出和用量统计保留原记录。
4. 模型与 thinking level 沿路径恢复（`model.change`）；komo 的实际模型连接、能力校验仍由 Gateway / Runtime 提供。
5. 消息和工具往返跨 Run 保留，直到压缩或上下文编辑改变模型视图。工具调用、结果和 provider 原生块的配对由推导的"缺结果补错误"保证，不会引入缺少工具结果的 provider 错误。
6. 分支摘要、上下文编辑、压缩和已保存的记忆注入，只能从选中的路径取。长期 Memory 仍按作用域共享；切换分支不撤销已经形成的记忆。

#### 与执行状态的关系

用户正文、assistant 正文、模型工具调用与模型可见的结果内容归 entry，不再有第二份"执行事件"。Run / 调用状态（task、submission、`komo.live`）按 ID 关联 entry，负责执行、调度、取消与恢复。

- **Run 固定自己的 conversation**，重启恢复按它继续；当前 UI 的 `leaf` 不决定旧 Run 的恢复输入。
- 插话在实际并入宿主的协议位置成为对话 entry；排队输入不能按受理时的相邻关系误接到尚未完成的工具调用之间（boundary 按确定规则放）。
- 内容由提交线唯一写入；大正文先写文件、再提交引用（§8.5）。
- fork 保留所选路径需要的工具输出、图片、产物以及 `edits` / `head` 的目标关系；原 Session 被合法回收后，新 Session 仍可读取。生成的新会话不复制原 Run 的可执行状态，也不重放已发生的工具动作。

#### 跨会话找回（`komo session search`，2026-10-31，roadmap-muse S3）

飞书一个话题一个 Session、私聊进 home，彼此看不到；记忆提取不保证带上链接、ID 这类细节。`GET /v1/session-search?q=…&limit=…`（`komo-app` `chat/sessions/search.rs`）只读：在 `active` / `closing` 会话的标题与 entry 正文（用户的话、助手的回答、工具结果；宿主附上的召回块、渠道附注与 system 消息不看）里按关键词找，空白分开的几个词要在同一条消息里都出现（不分大小写），空关键词 400。每个 conversation 只看它自己的 entry（fork 祖先的算在祖先所在的会话里）。按最近一条命中的时刻倒序，默认 10 个会话、上限 50，每个会话给命中条数与最近 3 个片段（`用户：…` / `助手：…` / `工具 bash：…` / `标题：…`），带能接着查的 ID：会话 ID、任务会话的短号与派它的会话、还在跑的监听。可见性同 `komo memory search`：会话的 Agent 是 `memory = private` / `off` 的不出现（任务会话没记 Agent 时看父会话）。实现是逐会话扫 entry，个人用的量够了；慢了再加索引。系统提示「komo 自查」那段教模型在用户提到别的会话、别的渠道里的事时用它，不再 export 整个会话去 grep。要看全文仍用 `komo session export`。

#### 导出（`komo session export`）

`GET /v1/sessions/{id}/export` → `komo session export SESSION_ID [-o FILE]`（`http/v2/export.rs`）：输出 `application/x-ndjson`，header 是 pi v3 的 `{type:"session", version:3, id, timestamp, cwd, parentSession?}` 外加 `komoBlobRoot`（Session 目录的绝对路径）；entry 逐条是 kernel 的 `pi_tree(..)` 结果（与 `/tree` 同一投影：一条 durable entry 可展开成 `"{id}"`、`"{id}:{n}"`，分支 = 同一 `parentId` 下的多个孩子）；blob 保持 komo 的引用（图片块 `{mime, path, hash}`，`artifact://…` 与 `tool-output/…` 路径都落在 `komoBlobRoot` 之下，不内联字节）；当前位置安排在文件末尾（本来就是末条则原样；leaf 没有后代且不是 `label` / `session_info` 则挪到最后；否则追加 `custom` entry `komo.leaf`）。只出不进。用 pi 的 `SessionManager.open` 真读这一步仍待做（本机没有 node，已对着 `session-manager.ts` 逐点核对，`docs/storage-durable.md` §9 D6）。

#### 与 pi 的对照验收

验收以同一组 entry 在 pi 与 komo 中的结果为依据：根与空路径、用户消息重新编辑、分支切换、fork / clone、标签、模型切换、重复压缩、retain-none、`edits` 覆盖与省略，以及分支摘要（kernel 的 conformance 与 `pi_tree` 用例，pi-durable 的上下文与 fork 用例已移植）；另加 komo 的故障与并发验收：输入幂等、排队与插话定位、导航竞争、各提交边界中断、原 Run 恢复、工具动作不重放、输出引用缺失、原会话回收后 fork 可读。所有分支行为经 API / TUI 端到端验证（`komo-gateway/src/http/v2/tree_tests.rs`）。

## 9. Memory：自动积累、可信来源与混合检索

当前自动记忆交给 Hindsight。受理输入时在 submission 中保存 Bot、记忆模式和作用域。关闭记忆期间的输入、缺少权限快照的旧输入、合并了不同权限输入的 Run 均跳过自动交付。私有输入只写原 Bot 范围，项目输入保留原项目范围。交付时若 Bot 已删除或已关闭记忆则跳过，切换到私有后按私有范围处理。已有的记忆记录不随切换搬迁。

启动后首次领取时补扫活跃会话，之后由 Durable 提交标记变化，按会话轮转领取。只读取处理边界之后的输入和事件，同批复用一次投影。处理进度随 `komo.memory_cursor` 保存。失败会话独立退避，未完成的工作保留到下次领取。

早期内置记忆的规格原在 `docs/memory.md`（2026-12-18 删除，见 git 历史），本文其他地方的 §9.x 指那份文档的小节号。

| 节 | 内容 |
|---|---|
| §9.1 | 两类内容分别保存：用户主动保存的笔记在 Memos，自动记忆在 `aux.db` 的 `memory_items` / `memory_evidence` |
| §9.2 | 数据模型：kind、scope、provenance、confirmation、state、证据引用、revision |
| §9.3 | 自动积累：会话空闲后后台按批提取、校验、去重与冲突整理，只收翻不到的东西 |
| §9.4 | 混合检索：关键词（`memory_terms`）∪ 向量 → RRF → 可选重排；注入按对话段钉住 |
| §9.5 | 向量索引的空间指纹、代次切换与自动补齐 |
| §9.6 | 冲突、失效与遗忘 |
| §9.7 | 与 resume 和权限的关系 |
| §9.8 | 离线整理（设计，未实现） |
| §9.9 | 判关系时候选用编号（设计，未实现） |
| §9.10 | 按会话空闲后提取，提取与判关系一次调用（部分实现：按会话提取已落地，合并判关系未做） |

同一文档的附录收着外部记忆仓库调研（graphiti / mem0 / OpenViking）与此前的改进方案、差距分析。

## 10. Cron

Cron Scheduler 只负责产生 Run，复用 AgentLoop、工具和存储。

```text
发现到期
 → `aux.db` 写 cron_firing（先写，预分配 Session ID 与请求键 `cron:{job}:{slot}`，触发快照不可变）
 → 一次 engine 提交：建 Session（`kind = cron`，`komo.agent` 带模型覆盖与 `maxRounds`）并受理触发输入（`cron.input`）；Session 已存在就跳过，取回原 Run
 → 普通执行（同一套 harness）
 → 保存结果和产物
 → 更新本次触发状态
```

**定时归 Automation（`docs/slim.md` §4，取代 2026-11-14「定时是目标的一项配置」）**：重复的定时是 `automations` 表里的一行，一条命令建好、改、停、立刻跑；可选关联一个 Item（`--item`），Item 自己没有定时，也没有 `komo area …` / item schedule。每个定时包含五字段 cron（或 `--every` 的间隔）、时区、prompt、工作目录、enabled、执行预算、重叠策略、`notify` 与版本（定义改一次 +1，暂停不算）。`notify` 三档 `always`（默认）/ `on_error` / `never`。

```bash
komo automation create --cron "0 9 * * *" --tz Asia/Shanghai --title "每天早上看告警" --item ITEM_ID   # prompt 从 stdin 读
komo automation create --every 5m --precheck 'gh pr checks 123' --once --until 2h          # 条件等待：预检过了叫醒登记它的会话一次
komo automation run ID                                                                     # 立刻触发一次（不冒充计划触发）
komo automation remove ID                                                                  # 一次性的取消、重复的去掉
```

带 `--precheck` 的 `--every` 最短 1 分钟（否则 10 分钟）。`--once` 预检第一次通过就唤醒登记它的会话（会话没了退回普通 Cron 会话）并结束；`--until` 到点还没触发过，就带「到截止时间仍未满足」的抬头触发最后一次。

默认行为：

- 唯一键 `job_id + scheduled_at_utc` 防止同一计划时间重复创建运行。
- 同一 Job 上一次仍未结束（含等待重试或结果核对）时，跳过本次并记录原因。
- Gateway 停机期间错过的触发不集中补跑；停机前已经持久创建、尚未完成的 Cron Run 则按原 Run 自动恢复，这是两种不同情况。
- 时区明确保存（IANA 名，`TimeZone` 只存名字）；同一日历时间因夏令时出现两次时，两次不同 UTC 时刻分别视为计划时间；不存在的本地时间跳过。**这两条与 croner 的内建策略相反**（它把缺口里的固定时刻抬到缺口之后、把重复的只算较早一次），所以由 kernel 的 `cron::search_from`（跳缺口）和 `cron::repeated_twin`（补后一半）自己实现，换 croner 版本时要一起看。时区解析走 `ZoneResolver` port（§13.5）：kernel 不带 tzdb，真 tzdb 实现在 runtime；没有 tzdb 时 `FixedOffsetZone` 是**明确的降级**（答不出重复与缺口，等于当这个区没有夏令时），不是默认。
- 手动 run 使用独立请求幂等键，不冒充定时触发。
- cron 触发的 Run（含手动 run）不做自动记忆召回，不注入「[已知记忆]」块（线索、约定、事项都不带）；要用记忆就在 prompt 里让 Agent 跑 `komo memory search`。同一个 cron 会话里用户自己发的消息照常召回。
- 无人值守不改变执行规则：Cron Run 与交互 Run 一样，没有 Policy 与审批（§7）；需要人判断的只有阻塞，照常投 home chat；结果不明交给模型。
- Cron 的结果去原 Session 查看，也可以用 resume 接手。

### 10.1 命令直跑模式：`command` 与 `prompt` 二选一

Cron Job 有一个 `command: Option<String>` 字段，与 `prompt` 二选一（不能同时给；命令定时的 `prompt` 写空串）。`komo automation create` 现在不暴露它（只有 `--precheck`，那是「先判断再决定叫不叫模型」，不是命令直跑），它只留给内部与存量的命令型 Job。

**命令 Job 不建 harness run，也不碰模型。** 触发时一次提交建好 Session（`kind = cron`），之后由 gateway 直接用 `bash` 工具跑那条命令（`komo-app` `chat/submit/shell.rs` 的 `run_command`，与 `shell` 提交（原 TUI 的 `!` 命令，TUI 已删，路径还在）共用；工作目录就是 Session 的 `cwd`，已经从 Job 的 `workdir` 落到 Session 上），输出落 `tool-output/` 下的 blob，再提交一条 `shell.command` write entry 落账（RunId = 那条 write submission 的 ID）；**不做崩溃重放**——命令跑到一半崩溃，重启后 `recover` 只补做"queued 的触发记录"：有 Run 重挂看客、有 Session 无 Run 补投、都没有记 error，不会再跑一遍命令。**全程零模型请求**，也不触发记忆提取（没有对话可提取，提取本身还要发一次模型请求，会打破"零模型请求"这条硬约束，§9.3）。命令照样过 `bash` 的 `prepare`（受保护路径等）。
改命令是改 Job 定义（定时版本 +1）；去掉定时只清调度，`cron_firings` 都留着
（§13.1「移除后续调度，已有执行历史保留」）。

触发输入与 Session 在同一次提交里落地；firing 行（`aux.db`）与它们跨库，靠预分配的 ID 与请求键幂等：启动时 `recover` 补做 queued 的触发记录，重复触发拿回原 Run。

## 11. 聊天入口与介入

**聊天渠道（飞书、Telegram、WeChat）已于 2026-11-13 删除**（决定见 `docs/redesign.md` P17，做法见其 §2.6）。直接删代码，没有停用的版本：`komo-channel` crate、发布包里的三个 `komo-channel-*` 插件、Gateway 的渠道进程宿主与 Dispatcher、渠道命令（`/new` `/cancel` `/status` `/pending` `/answer` 等）、`/v1/channels` 接口、`komo channel` 子命令、群聊与话题会话、主动投递（`Notifier`、`deliveries` 的读写、`home_chat`）、渠道篇幅附注都不在了。

现在没有任何聊天入口：对话与介入的回答都在网页（`komo web`，`docs/web.md`）里，介入走 `GET /v1/interventions` 与 `POST /v1/interventions/{handle}/answer`（§7.5）。定时的结果与要人判断的提问，后续步骤会投到网页的主对话里（`docs/redesign.md` §2.7 末项，还没做）；在那之前它们只在任务清单、介入清单和原会话里看得到，**Komo 不会主动找你**。

旧数据照常能读：`chat.input` 一类 entry 里的 peer / principal、`chat:{peer}` 来源的会话、`aux.db` 里的 `deliveries` 表（建表保留，没有代码读写）、`inbox/{平台}/` 里收过的图片都原样留着；旧 `config.toml` 里的 `[channels.*]` 整段不再认，每个键报一条警告但不挡加载，`.env` 里的渠道凭证不再被引用。


## 12. 数据目录与记录习惯

```text
~/.komo/
├── config.toml          # 行为配置：模型、渠道的 allow_from / home_chat / allow_tenant 等
├── env.sealed           # Komo 自己用的密钥，整份加密（docs/vault.md §2）；钥匙在数据目录外面
├── .env                 # 投递口：写在这里的密钥会被收进 env.sealed
├── durable.db           # Turso（WAL）；会话内容、Run / 调用状态、可变状态、生命周期的唯一权威（§8.2）
├── aux.db               # Turso + toasty；投递记录、Cron、Memory 与它们的索引
├── sessions/
│   └── <session-id>/
│       ├── tool-output/
│       │   └── <conversation>/<tool-task>/<attempt>/
│       │       ├── output.json # 完整结果或错误正文、执行身份、文件引用
│       │       ├── stdout.txt  # 按需保存
│       │       └── stderr.txt  # 按需保存
│       └── artifacts/  # 当前会话的报告、脚本快照和生成文件
├── runtime/             # 发现文件、锁等
├── skills/              # 人写的 SKILL.md（§5.6）
├── wechat/              # 微信登录凭证
├── workspaces/          # 项目副本和普通工作文件
└── logs/                # Gateway 自身的运行日志
```

Session 内容以目录为单位管理和归档，不再使用顶层 tool-output 或 artifacts 分散存放会话数据。自动 Memory 保存在 `aux.db`，用户主动记录保存在 Memos；可复用能力保存在 skills，实际项目副本保存在 workspaces。会话 artifacts 中需要长期保留的报告和文件，不因清理聊天历史而自动删除；不能直接删除整个 Session 目录代替引用检查。**会话的删除只有一条入口**：`komo session delete` 进 `closing`、没有未结束工作后进 `deleted`、`komo session purge` 才真的删内容（§8.10）——`rm -rf sessions/{id}` 不在流程里，它造成的正是"数据库说有、内容说没有"的那种对不上（§8.9 报成 faulted 任务）。会话来源需要清理时，先为仍引用它的记忆保留必要的、经脱敏的证据摘录与来源元信息，或停用无法再验证的条目，不能留下伪装有效的引用。重建记忆索引不删除任何会话内容；purge 一个 Session 时 `durable.db` 的行与 `aux.db` 里指向它的证据、投递、cron 引用要一并处置（§8.10）。

记忆正文、来源和确认记录需要持久保留；关键词与向量索引可从原文重建，禁止为了重建索引删除整个数据库。Memos 原文由 Memos 自己的备份策略覆盖。

数据目录可通过配置或 KOMO_HOME 改变。配置项中的相对路径按配置文件所在目录解析；entry 与 `output.json` 中的 blob 引用统一按对应 Session 目录解析。每个实例独占自己的数据库（`durable.db`、`aux.db`）；Turso 对 db 文件持进程独占锁，文件放在运行机器的本地磁盘，不能作为多机器共享数据库。

备份要同时覆盖 `durable.db`（连同 `-wal`，建议 `VACUUM INTO` 快照）、`aux.db`（连同 `-log`）和各 Session 目录里被引用的 blob（`tool-output/`、`artifacts/`）：blob 先于引用写入，所以先取库快照、再拷目录，不会出现引用指向还没拷到的文件的相反情形；不能只备份 `durable.db`，也不能把不同时间点的库和目录随意拼接。`komo session export` 另给每个会话一份 pi v3 JSONL（带 blob 引用）作可读备份。渠道的身份匹配（`allow_from` / `home_chat`）不在数据库，备份 config.toml、env.sealed 和它的钥匙（`docs/deploy.md` §6）即可。旧 `state.db*` 与 `sessions/*/events.jsonl` 若还留在盘上，新版本不读，要不要留自己决定。

## 13. 通信、技术栈与项目结构

### 13.1 通信

CLI 通过 HTTP 发命令，通过 SSE 观察运行。Gateway 内部采用函数调用，无需在本机模块之间再发 HTTP。

最小接口：

| 接口                             | 行为                                           |
| -------------------------------- | ---------------------------------------------- |
| GET /healthz                     | 最小健康检查与实例标识                         |
| POST /v1/sessions                | 创建会话                                       |
| GET /v1/sessions                 | 列出会话，最新创建的在前（默认不含已逻辑删除的，`?all=1` 才列）。可选 `limit`（1–500）分页：响应在还有下一页时带不透明的 `next_cursor`，下一次放进 `cursor`；**不带 `limit` 返回全部**，与分页之前相同 |
| GET /v1/sessions/{id}            | 会话详情与运行状态                             |
| GET /v1/sessions/{id}/events     | 按游标获取或订阅事件                           |
| POST /v1/sessions/{id}/runs      | 提交新输入；会话不在 `active` 时 409 并说清是 `closing` / `deleted` / `purged` |
| POST /v1/sessions/{id}/delete    | 逻辑删除：进 `closing`（`{"now":true}` 立刻 abort 未完成的 run（各留一条明确的取消）并进 `deleted`）。**不碰内容**（§8.10） |
| POST /v1/sessions/{id}/purge     | 回收内容进 `purged`；引用检查不过则 409 并列出要先处置什么（§8.10） |
| POST /v1/sessions/{id}/restore   | 逻辑删除（网页上叫「归档」）的会话回到 `active`：`deleted` / `closing` → `active`，`SessionLifecycleResponse`；已经活着的原样返回，`purged` 409。删除时停掉的监听、撤回的输入、取消的 Run 不会回来（2026-11-18） |
| POST /v1/reconcile               | 立刻跑一次 blob 引用检查（§8.9）；幂等，返回 `checked` / `blocked` / `closed` / `purged` |
| GET /v1/runs/{id}                | 执行详情                                       |
| POST /v1/runs/{id}/cancel        | 取消                                           |
| GET /v1/runs/{id}/changes        | 这条 Run 改了哪些文件与增删行数；还没收尾就等它（至多 20 秒）。只活在 Gateway 进程里，没记过是 404（`docs/web.md` §16） |
| GET /v1/runs/{id}/changes/{index} | 其中一个文件开始与收尾两份之间的 unified diff |
| GET /v1/sessions/{id}/changes    | 这个会话里还记得的、改了文件的各条 Run |
| GET /v1/interventions            | 待处理清单：faulted 的任务与崩溃循环保护停住的任务（§7.5）。每条带句柄、问题与可答的结论 |
| GET /v1/interventions/{handle}   | 单项详情：问题（fault 原因）与可答的结论 |
| POST /v1/interventions/{handle}/answer | 答复：faulted 只有 `abandon`，停住的任务 `resolve` / `abandon`（其余 422）；已答复的返回原结论，不报错。**只有人这一侧能答**：请求带着 `session` / `run`（`komo` CLI 在 Run 的 shell 里从 `KOMO_SESSION` / `KOMO_RUN` 读来）一律 403，与 `komo item answer` 一样（`docs/lean.md` §7.6；防误用，不是安全边界） |
| POST /v1/matters/{id}/schedule   | 设置 / 修改目标的定时（给出的字段才改，`enabled` 暂停恢复）；创建目标时在 `POST /v1/matters` 里带 `schedule`。清单与详情里带着定时（`schedules` / `schedule`）；原 `/v1/cron*` 已删（2026-11-14） |
| POST /v1/matters/{id}/unschedule | 去掉定时，目标与已有执行历史保留                 |
| POST /v1/matters/{id}/run        | 立刻触发一次（不冒充计划触发）；回应的 `fired` 带会话与 Run |
| GET /v1/memories                 | 按作用域、状态和查询条件列出记忆               |
| POST /v1/memories                | 手动记一条（§9.3）；拒绝后台任务会话           |
| GET /v1/memories/{id}            | 内容、版本、证据与确认记录                     |
| POST /v1/memories/{id}/confirm   | 操作者确认指定 revision                        |
| POST /v1/memories/{id}/forget    | 停用指定 revision 并失效索引                   |
| GET /v1/memory-index             | 当前空间、进度、覆盖率和错误                   |
| POST /v1/memory-index/rebuild    | 幂等提交重建任务                               |
| GET /v1/matters                  | 目标与领域清单：默认未结案，`all=true` 带结案，`kind` 筛种类；带 `session` 时 private / off 的会话 403 |
| POST /v1/matters                 | 新建目标或领域；Run 里要有用户原话、后台任务会话被拒 |
| GET /v1/matters/{id}             | 详情（含证据）；响应带 Gateway 本地的今天，超期按它读 |
| POST /v1/matters/{id}/{action}   | next / wait / resume / park / done / drop / retire / reopen / edit；可带预期 revision，状态不允许 409 |
| GET /v1/models                   | completion alias 菜单：显示名、上游 model、provider、协议、上下文与 effort 档位 |
| GET /v1/config/check             | 当前配置的校验结果（与热重载同一个函数）       |
| POST /v1/config/reload           | 热重载；校验不过 422 并保留原配置               |
| GET /v1/config/models            | 文件里写着的 provider、completion 模型与默认模型，另列只读的 embedding 模型；每个 provider 带凭证在不在，不带值；带 `version`（§3「从 Web 改模型配置」） |
| PUT /v1/config/model-providers/{id} | 新建或整份改一个 provider（含显示名称 `name`）；可带 API key（只写 `env.sealed`）；可带 `rename` 改名（同步改挂在它上面的模型）；可带 `models` 整份写它的模型目录（目录外的同类模型删掉，引用守卫照常）；带 `version`，对不上 409，校验不过 422 不落盘 |
| POST /v1/config/provider-models | 用给的地址、协议、key（或已有 provider 的）问 provider 有哪些模型，交回 id 列表；不写任何东西 |
| DELETE /v1/config/model-providers/{id} | 删 provider；还有模型引用它 409 |
| PUT /v1/config/models/{alias}    | 新建或整份改一个 completion 模型 |
| DELETE /v1/config/models/{alias} | 删模型；是默认模型或被 `[memory] model`、Agent 引用 409 |
| PUT /v1/config/default-model     | 改 `[models] default` |
| GET /v1/config/settings          | 常用设置白名单：每项的种类、文件里写的值、生效值、选项或范围；带 `version`（§3「从 Web 改常用设置与环境变量」） |
| PUT /v1/config/settings/{key}    | 改一项常用设置，`value: null` 删掉回默认；不在白名单 404 |
| GET /v1/config/env               | `.env` 里的变量名与配置引用却缺的名字：在不在文件、有没有值、谁在用；不返回任何值 |
| PUT /v1/config/env               | 一次设一批变量（只写 `env.sealed`）|
| DELETE /v1/config/env/{name}     | 删一个变量；还被引用 409 |
| PUT /v1/config/embedding-models/{alias} | 新建或整份改一个 embedding 模型项；可带 API key（只写 `env.sealed`）；可带 `rename` 改名（同步改 `[memory] embedding`）（§3「从 Web 加改向量模型」） |
| DELETE /v1/config/embedding-models/{alias} | 删 embedding 模型项；记忆在用 409 |
| GET /v1/mcp                      | 每台 MCP 服务器此刻的状态、传输方式与最近一次握手列出的工具；不等握手、不重连（§3「Web 看 MCP 服务器与向量模型」） |
| POST /v1/mcp/reconnect           | 点名的 MCP 服务器（空 = 全部）断开重连，等握手完交回各自状态；名字不在配置里 400（`docs/mcp.md` §2.5） |
| POST /v1/mcp/disconnect          | 点名的 MCP 服务器（空 = 全部）手动断开，停到重连为止：后台不再连，调用报"已手动断开"；只在内存里，重启后照常连（`docs/mcp.md` §2.7） |
| PUT /v1/mcp/{name}               | 整台持久开 / 关（体 `{"enabled": bool}`，写 `[mcp.servers.<name>] enabled`，热重载生效）；回 `McpServersResponse`（`docs/mcp.md` §2.8） |
| PUT /v1/mcp/{name}/tools/{tool}  | 逐个工具持久开 / 关（写 `disabled_tools`，不重连服务器）；回 `McpServersResponse`（`docs/mcp.md` §2.8） |
| POST /v1/mcp/{name}/oauth/start  | 网页里登录一台 `oauth = true` 的 MCP 服务器（`docs/mcp.md` §2.1）：在 Gateway 里备好授权会话（动态注册 + PKCE，内存、10 分钟、用一次），回 `{ "authorization_url" }`；没有 `[auth.oidc] public_url`（没有公开地址）400 |
| GET /v1/mcp/{name}/oauth/callback | 授权服务器跳回 `<public_url>/v1/mcp/{name}/oauth/callback`：按 `state` 对号（必须是发起它的那条登录状态），换 token 写进凭证文件，后台重连这台服务器，回一张 HTML 页 |
| GET /v1/push/key                 | 浏览器推送：服务端的 VAPID 公钥 `{ "public_key" }`（未压缩 P-256 点的 base64url；密钥对首次需要时生成，落 `runtime/vapid.json`，0600） |
| POST /v1/push/subscriptions      | 订阅：`{ endpoint, keys: { p256dh, auth }, user_agent? }` → `{ "id" }`；同一 endpoint 再订阅 = 更新；endpoint 必须是 https |
| DELETE /v1/push/subscriptions    | 取消订阅：`{ endpoint }` → 204（没有这条也 204） |
| GET /v1/skills                   | skill 列表：名字、说明、来源（配置目录 / komo / 共享）、是否启用、开着却进不了目录行的原因（§5.6） |
| PUT /v1/skills/{name}            | 开 / 关一个 skill（体 `{"enabled": bool}`，写 `runtime/skills-disabled.json`，与 `komo skills enable|disable` 同一个文件）；关掉的不进目录行、`skill://` 不挂；回 `SkillsResponse` |
| POST /v1/attachments             | 网页输入框的附件：请求体是原始字节（`?name=` 原文件名），存进 `{workspaces_dir}/inbox/web/`，交回路径、拼进正文的说明，图片另有缩略图地址；上限 20 MB，超了 413 |
| GET /v1/attachments/{inbox}/{name} | 取回收件箱里按内容哈希命名的图片（网页缩略图；渠道删除前收进 `inbox/{平台}/` 的旧图也行）；别的名字一律 404，不是读文件的口子 |
| GET /v1/home-session             | 操作者的 home session（§11.2）                 |
| GET /auth/login[?next=/路径]     | 不要登录。发起 OIDC 登录：记下 state / nonce / PKCE verifier（内存，10 分钟），种绑定浏览器的短命 cookie `komo_oidc`，303 跳去提供方授权端点；`next` 只认本站相对路径 |
| GET /auth/callback               | 不要登录。提供方回调：核对 state（含 `komo_oidc` cookie）、用 code + verifier 换令牌、校验 ID token（签名 / iss / aud / exp / nonce）、核对允许名单，建登录会话并种 `komo_session`（HttpOnly + SameSite=Lax，公开地址是 https 时带 Secure），303 跳回 `next`。失败回一张 HTML 页 |
| POST /auth/logout                | 不要登录。吊销当前 cookie 对应的会话并清 cookie；带 cookie 时核对 Origin |
| GET /auth/me                     | 不要登录，永远 200：`AuthMeResponse`（`authenticated`、`oidc_configured`、`credential` = `web` / `device` / `local` / `tailscale`、`subject`、`email`、`session_id`）。网页据此决定要不要跳 `/auth/login` |
| GET /auth/device/authorize       | 不要登录。桌面端 / CLI 在系统浏览器里打开：`code_challenge`（S256）、`redirect_uri`（只认 `komo://auth/callback` 与本机回环 `http://127.0.0.1:端口/…`、`localhost`、`[::1]`）、可选 `state`、`name`。浏览器已登录就直接发码，否则走一遍 OIDC；最后 303 到 `redirect_uri?code=…&state=…`（码两分钟、用一次） |
| POST /auth/device/token          | 不要登录（一次性码即凭据）。`DeviceTokenRequest {code, code_verifier, redirect_uri}` → `DeviceTokenResponse {token, token_type: "Bearer", session_id, subject, email}`；令牌只出现这一次，库里只存哈希 |
| POST /v1/auth/local-link         | **只认本机令牌**（设备令牌、网页会话 403）。→ `LocalLinkResponse {path: "/auth/local?code=…"}`，码两分钟、用一次，只在内存里。给 `komo web` 用 |
| GET / PUT / DELETE /v1/tailscale | 设置里的 Tailscale 开关。PUT 收 `{enabled}`，打开马上返回，进展接着用 GET 看；DELETE 退出 Tailscale 登录并关掉。都回 `TailscaleStatus`（`phase` = `off` / `missing` / `starting` / `sign_in` / `approval` / `https` / `certificate` / `ready` / `failed`、`enabled`、`url`、`login`、`action_url`、`message`）。安装里没有 `komo-tailscale` 时打开回 409 |
| GET /auth/local?code=…[&next=/路径] | 不要登录（码即凭据）。核销码，建一条网页会话（账号记为 `local`）并种 `komo_session`，303 跳回 `next`（只认站内路径）；码不对 / 用过 / 过期回 401 页 |
| GET /v1/auth/sessions            | 没过期的登录状态（网页会话与设备令牌）：`AuthSessionsResponse`，每条 `id` / `kind` / `label` / `subject` / `email` / `created_at` / `last_used_at` / `expires_at`（设备令牌为 null）/ `current`（设置页「通用」或「关于」的设备清单） |
| DELETE /v1/auth/sessions/{id}    | 吊销一条（`AuthRevokeResponse`），该 cookie / 令牌立刻失效；id 不存在 404 |

除最小健康检查、`/auth/*` 与网页静态文件外，所有 `/v1/**` 统一认证（SSE 同），接受三种凭据：`Authorization: Bearer <本机令牌>`（`runtime/gateway.json`，机器上的命令行用，不经 OIDC）、`Authorization: Bearer <设备令牌>`（`komodev_…`）、浏览器的会话 cookie；用 cookie 的**非 GET / HEAD** 请求另外核对 `Origin`（与 `Host` 同源，或等于 `[auth.oidc] public_url` 的源），否则 403。失败一律 401，不区分「没带」与「带错」。

**网页壳与 Host 校验（`docs/clients.md` D5、D6）。** `/v1/*` 与 `/healthz` 之外的路径是网页壳的静态文件：从 `[web] dir` 读（没配就退到 `komo` 二进制旁的 `web/`，发布包与 `install.sh` / `komo update` 装在那里，§13.6），先找文件，没有扩展名的路径回落壳 html（`_shell.html`，客户端路由），带扩展名而找不到的 404；目录不存在不报错，只是没有网页（`komo config check` 给一条警告）。文件不嵌进二进制，Rust 冷构建不依赖 Node。**所有路由**（含静态文件、`/healthz`、`/auth/*`）都先过 Host 校验：只放行回环（`127.0.0.1`、`::1`、`localhost`）、监听地址的主机部分、`[gateway] trusted_hosts`（主机名列表，经反向代理 / 隧道访问时填域名；端口不参与比较）和 `[auth.oidc] public_url` 的主机，其余一律 403——挡 DNS 重绑定，只负责放行、不替代鉴权。`[web] dir` 与 `trusted_hosts` 都是启动期键（§3 第 4 条）。**`[web] serve = false`（默认 `true`）**：网页单独发布时关掉静态托管，Gateway 只提供 `/v1/**`、`/auth/**`、`/healthz`，其余路径一律 404（不读 `[web] dir`，也不找二进制旁的 `web/`）；同一域名下由 Cloudflare 按路径把这三类分给 Gateway、其余给静态网页，所以**不做 CORS**（`docs/deploy.md`）。网页启动时读 `GET /healthz` 的 `protocol_version`（kernel 的 `PROTOCOL_VERSION`，**协议类型有不兼容改动时递增**）与 `version` 核对是否与自己配套。

**登录（OIDC，2026-11-14，`docs/redesign.md` §2.9、P21；真实提供方上的流程未实测，见 `docs/clients.md`「操作者怎么实测」）。** komo 是 OIDC 的接入方（授权码 + PKCE S256），身份提供方是操作者自己搭的（Pocket ID；不写死任何提供方，端点全按 `{issuer}/.well-known/openid-configuration` 发现）。配置在 `config.toml` 的 `[auth.oidc]`，客户端密钥放 `.env`：

```toml
[auth.oidc]
issuer = "https://id.example.com"
client_id = "komo"
# client_secret_env = "KOMO_OIDC_CLIENT_SECRET"   # 默认；.env 里没有这个变量就按公开客户端（只靠 PKCE）换令牌
public_url = "https://komo.example.com"            # 回调 = <public_url>/auth/callback；cookie 的 Secure 与 Origin 核对也看它
allowed_subjects = ["<sub>"]                        # 与 allowed_emails 至少写一个；不在名单里一律拒绝
allowed_emails = []                                 # 小写比较；提供方明说 email_verified=false 的不算
```

- **没配 `[auth.oidc]`**：配置照常装上，Gateway 起来 warn 一句、`komo config check` 给 `auth.oidc` 一条警告「未配置登录」；网页只能经 `komo web` 的本机登录链接进（`/auth/login` 回 404 页，`/auth/me` 报 `oidc_configured: false`，网页的说明页会提示运行 `komo web`），设备登录发不了；机器上的命令行与本机开发（`pnpm dev` 的代理自己带本机令牌）照常用本机令牌。配了但填错（issuer 不是 https、没有名单 …）是配置错误，不装上。
- **登录状态落盘**：`aux.db` 的 `auth_sessions`（网页会话 `web`、设备令牌 `device`），**只存令牌的 SHA-256**，重启后仍有效；两种都是 7 天滑动续期（2026-12-29 起；距上次记录超 10 分钟才写库，网页会话并重发 cookie），一周没用就失效，过期的行在下一次登录时清掉；可列出可吊销（`GET /v1/auth/sessions`、`DELETE /v1/auth/sessions/{id}`）。登录过程的临时状态（state / nonce / verifier、设备登录的一次性码）只在内存里，重启丢了重新登录即可。
- **ID token 校验**：算法只认 RS256 / ES256 / EdDSA（拒 `none` 与 HS*），验签用工作区已有的 `ring`，JWKS 按 `kid` 取、对不上时（密钥轮换）强制重取一次（间隔至少 60 秒）；再核 `iss`、`aud`（含 `azp`）、`exp` / `nbf`（容 60 秒）、`nonce`，最后核允许名单。token 响应缺邮箱而名单是邮箱时，补问 `userinfo_endpoint`（只认同一个 `sub`）。
- **防登录 CSRF**：`/auth/login` 种的 `komo_oidc` cookie（HttpOnly、SameSite=Lax、仅 `/auth` 路径、10 分钟）必须与回调的 `state` 一致，state 用一次作废。
- **设备令牌**：桌面端 / CLI 走「跳系统浏览器登录再跳回」——`GET /auth/device/authorize` → OIDC → 带一次性码 303 回 `redirect_uri` → `POST /auth/device/token` 换令牌。回跳白名单：`komo://auth/callback`（桌面端深链）与本机回环地址的任意端口；其余一律不发码。PKCE 保证码被别人截获也换不出令牌。令牌形如 `komodev_…`，Gateway 只存哈希。
- **浏览器推送（Web Push，`docs/redesign.md` §1.8）**：`[push] enabled`（默认开）与 `subject`（VAPID `sub`，`mailto:` 或 `https:`；省略用 `[auth.oidc] public_url`，两个都没有就不发）。只推需要操作者看的：停住的运行往对话里问你、定时结果按 `notify` 投进对话（这两处都在 `say_in` 落下之后，判重挡掉的不推）、对话里不是操作者发起的那一轮（监听事件、任务交回触发）说的话；操作者自己发起的那一轮不推。负载 `{ title, body, url, tag? }`，`url` 是站内路径（主对话 `/`，支线 `/chats/<会话 id>`）。发送按 RFC 8291（`aes128gcm`）+ RFC 8292（VAPID，ES256），后台发、失败只记日志；推送服务回 404 / 410 删订阅。推送要求页面是 https。
- **本机登录链接（2026-11-17）**：只在这台机器上用时不必搭身份提供方——`komo web` 拿本机令牌换一次性链接，浏览器打开就有网页会话（7 天滑动，与 OIDC 签发的同一种，可在设备清单里吊销）。**不按「请求来自回环地址」放行**：Cloudflare 隧道 / 反向代理转进来的请求也来自回环地址；凭据是本机令牌（`runtime/gateway.json`，0600），拿得到它就是人在这台机器上。与删掉的配对码的区别：没有页面、没有人工抄码，链接由命令行直接打开。
- **Tailscale 开关（2026-12-26，次日改成内置；`komo-gateway/src/tailscale/`、`tailscale/`）**：设置 › 通用 › 用手机访问。电脑上不用装 Tailscale 应用：Gateway 在开关开着时拉起同目录的 `komo-tailscale`，它让 Komo 自己作为一台叫 `komo` 的设备加入用户的 tailnet，提供 `https://komo.<tailnet>.ts.net`（443，80 只跳转过来；重名时 Tailscale 会加数字）。登录了同一个账号的设备直接打开，不用登录链接，也不用改 `trusted_hosts`。登录、第一次给 tailnet 开启 HTTPS 都在 Tailscale 的网页上点，`action_url` 就是那一页，做完自动往下走。
  - **`komo-tailscale` 是 Go 写的小程序**（官方的 `tsnet`，约 22 MB），不是 Rust：官方的 Rust 版 `tailscale` 0.8.1 自称不安全、不要用于生产，也不支持 HTTPS 证书和 MagicDNS。它只做接入（登录、证书、按连接问来人是哪个账号、转发），放不放行由 Gateway 判断。标准输入第一行收配置，标准输出一行一个状态；标准输入一关就退出，所以 Gateway 被强杀它也不会留下。意外退出按 2、5、15、30、60 秒重试。环境变量只给它代理、证书目录这几项和 `TS_CONTROL_URL`（自建 headscale），不往 Tailscale 上传运行日志。
  - **单独一个回环监听**，主监听不认这些头。请求要同时满足：带着这次启动随机生成的密钥（只经标准输入交给 `komo-tailscale`，不落盘；本机别的程序伪造账号头也进不来，回 404）、`Host` 是 Komo 的 tailnet 名字、账号等于 Komo 这台设备登录的那个。不满足一律 403，静态文件也不给。来人自己写的同名头会先去掉；带标签（tag）的设备没有账号，进不来。
  - **每个请求现认**，不签发登录状态：`credential` 是 `tailscale`，关掉开关立刻失效，开着的事件流也断。和 cookie 一样是浏览器自动带上的身份，所以修改请求核对 `Origin`，浏览器标明跨站的请求只放行整页跳转，响应带 `X-Frame-Options: DENY`。
  - 开关和上次的账号在 `runtime/tailscale.json`（0600），登录状态在 `runtime/tailscale/`（目录 0700，文件 0600），不进 `config.toml`。Gateway 重启后接着开。关掉只是断开，再开不用重新登录；退出登录会在 Tailscale 注销这台设备，通知不到时删掉本机的登录状态并提示去设备页删除。登录过期时谁都进不来，回到 `sign_in`；换账号登录后只认新的那个。
  - 限制：Tailscale 的登录默认 180 天过期，到期要在电脑上再登录一次。`komo.<tailnet>.ts.net` 会进公开的 https 证书记录，里面没有电脑名。
- **上游已删**：配对码（`komo web` 的配对链接、`POST /v1/web/pair-code`、`POST /v1/web/session`）整套删除，不留兼容；`state.db` 时代没有落盘的会话，所以存量的内存 cookie 在升级重启时本来就会失效，没有需要迁移的登录状态。

创建会话、提交输入、介入答复、Cron 与 Memory 变更都支持幂等请求键；同一键对应不同内容则拒绝。创建会话的请求键与正文哈希持久保存，同键同内容重发返回原会话，同键不同内容返回 409 `request_key_conflict`，重启后仍有效。

聊天渠道已删除（§11），所有入口都经 HTTP / SSE。

SSE 事件带递增序号（`Seq = (记录 ID << 12) | k`），断线后按游标补读：补读与直播是同一个投影函数，读的是 `durable.db` 里已提交的 entry / submission（§8.8）；内存通知仅提示有新数据。CLI 退出或连接中断不取消后台运行，取消通过明确操作发起。

### 13.2 技术选择

| 用途                  | 选择                                                                     |
| --------------------- | ------------------------------------------------------------------------ |
| 异步与进程 IO         | Tokio、tokio-util                                                        |
| HTTP / SSE            | Axum                                                                     |
| HTTP 客户端与模型调用 | Reqwest                                                                  |
| CLI                   | Clap                                                                     |
| 状态数据库            | `durable.db`：Turso（WAL，关 `fts`），一条提交线、裸 `turso` SQL（只在 `komo-store/src/durable/`）；`aux.db`：Turso（MVCC）+ toasty，其 raw SQL 走 `toasty::sql`，限于 schema / 关键词索引（§8.2） |
| 对话与执行记录        | `durable.db` 的 entry / task / submission / document（Serde 序列化的 JSON 列，裸 `turso` 写，§8.2）；大正文在 Session 目录 |
| 工具完整输出          | 按执行尝试保存 output.json / stdout.txt / stderr.txt，流式写入后持久发布 |
| 关键词检索            | `aux.db` 的 `memory_terms` 列：索引时 CJK bigram + ASCII 词分词，查询 `instr`，IDF 加权（§9.4） |
| 向量存储与检索        | `aux.db` 保存向量（f32 BLOB + 维度 + 代次），Rust 在过滤后执行精确余弦检索               |
| 向量生成              | 独立 EmbeddingClient，使用 memory.embedding 配置                         |
| 配置与结构化数据      | TOML、Serde；进程内唯一 `Arc<ConfigSnapshot>` 用 arc-swap 原子替换，mtime 轮询触发热重载（§3） |
| Schema 与异步工具接口 | Schemars、async-trait                                                    |
| 日志                  | tracing                                                                  |
| Cron                  | 支持指定五字段语义及时区的 Rust 调度库，落地时做语义验证                 |
| 飞书                  | openlark，仅 `websocket` 特性；事件自己解析，回复走 reqwest（komo-channel 的 feature `feishu`）           |
| Telegram              | reqwest 手写 Bot API 长轮询，无 SDK                                                      |
| WeChat                | wechatbot（iLink，DM）；komo-channel 的 feature `wechat`                                                 |
| TLS                   | reqwest `rustls-no-provider` + rustls `ring`，启动时安装 provider；不引入 aws-lc          |

Axum 已提供 SSE 响应；toasty 的 turso 驱动提供连接与事务，MVCC 冲突重试由 komo 自己包（§8.2）。实现时锁定实际依赖版本并验证 Fedora/macOS 构建。[Axum SSE](https://docs.rs/axum/latest/axum/response/sse/index.html) · [toasty](https://docs.rs/toasty)

生成模型有三个独立协议适配器：OpenAI Responses API（`api_backend = "responses"`）、Chat Completions（`api_backend = "chat_completions"`）与 Anthropic Messages API（`api_backend = "anthropic_messages"`）。三者各自处理请求形状、流式终态、tool call 拼接和原生历史回放；切换协议时只用标准化的文字与 tool call 历史，不把一种协议的私有块直接发给另一种协议——Anthropic 的 `thinking` / `redacted_thinking` 块和 Responses 的 `reasoning.encrypted_content` 一样，只在同协议内原样回放，跨协议历史一律从文字与调用记录重建。Anthropic 一次请求 `POST {base_url}/messages`，鉴权是 `x-api-key` 请求头（不是 Bearer），`max_tokens` 必填；工具调用是 assistant 内容里的 `tool_use` 块，结果放进**下一条 user 消息**的 `tool_result` 块，同一轮多个结果并进同一条 user 消息；协议要求 user / assistant 严格交替，相邻同角色消息（例如两个历史 Run 之间缺了中间那句答复）合并成一条。向量协议是 OpenAI-compatible `/embeddings`（`embeddings`）与 Ollama `/api/embed`（`ollama_embeddings`）两种。`model_provider` 只表示一组可继承的连接默认值，`api_backend` 才决定适配器；因此 OpenAI、OpenRouter、Anthropic 官方端点与自建网关可以复用协议实现，但不会被误认为同一个供应商。

### 13.3 模型角色与统一 effort 配置

模型先进入统一目录，再由角色引用：

| 配置                    | 职责 |
| ----------------------- | ---- |
| `model_providers.<name>` | 一组可复用的 `base_url`、`api_backend`、`env_key` 与超时默认值 |
| `model_providers.<name>.name` | 可选，设置页显示的名字；运行时不读，没写就显示 id |
| `model.<alias>`          | 一项模型；`type = "completion"` 或 `"embedding"`，可覆盖 provider 的任一连接字段 |
| `model.<alias>.fallback` | 可选，这个模型用不了时换用的另一个 alias（§8.5）；不能是自己，指的 alias 不存在则配置无效 |
| `auth`                   | 凭证不走 `.env` 变量，走另一种机制；目前只有 `"chatgpt"`（ChatGPT 账号 OAuth，给 Codex 模型用）。与 `env_key` 互斥，只允许 `api_backend = "responses"`（下方单独一段） |
| `models.default`         | 默认对话模型 alias；Session / Cron 的 `model` 参数也使用 alias |
| `models.main`            | 主对话这一段会话用的 completion alias（2026-11-14，`docs/redesign.md` §2.3）；省略时使用 `models.default`。优先级：会话里 sticky 的模型 > `models.main`（只对主对话）> Agent 的 `model` > `models.default`；支线、任务、定时会话不看它。写了不存在或非 completion 的 alias 配置判无效；设置白名单里 `models.main` 可改可清 |
| `memory.model`           | 记忆提取模型 alias；省略时使用 `models.default` |
| `memory.embedding`       | 向量模型 alias；hybrid / vector 检索时必填 |

解析优先级固定为“模型项 > model provider > 非敏感默认值”。进入 `ConfigSnapshot` 前，每个 alias 已经展开成完整配置；运行时、Cron 持久化和热重载不再临时拼接字段。completion 项的 `context_window` 也在这时并进它那份模型配置，随模型配置在每次 `prepare` 解析、在 `request` 的 checkpoint 里冻结——热重载改窗口从下一次请求起生效，已开始的请求不变。**窗口的来源（2026-10-15）：配置写了用配置；没写就问 provider 的 `/models`**（与真实请求同一份凭证；条目按 `id` / `slug` 精确匹配 `model`，取 `max_input_tokens`，没有再取 `context_window`、`context_length`——优先输入上限，因为窗口保护的阈值按输入窗口的比例算，容不下 128k 的输出上限就会超长）；**都没有就是未知**，窗口保护只按 `[compaction] max_context_tokens` 算。窗口归 (provider, model) 而不归模型名：同一个 Claude 走 magpie 是 1M，走别的代理未必，所以不内置"模型名 → 窗口"表。探测在 Gateway 启动、模型配置重载、受理 Run 时发现缺项或上次失败时后台进行，结果只在内存（按 `(base_url, model)` 缓存），从不挡就绪路径；受理时把查到的值并进这条 Run 的模型快照，随 `run.accepted` 冻结——探测还没回来时受理的 Run 就是未知，回放照旧逐字节相同。`komo config check` 列出每个 alias 的窗口与来源（`config` / `provider` / `unknown`），未知的提示去配置里写上。`env_key` 是凭证所在的环境变量名（兼容旧拼法 `api_key_env`），凭证值仍只存在 `.env` / 进程环境中。

以下是配置模板，模型名称与服务地址为占位值，effort 示例需要替换为目标模型支持的值：

```toml
[model_providers.openrouter]
base_url = "https://openrouter.ai/api/v1"
api_backend = "chat_completions"
env_key = "OPENROUTER_API_KEY"
# 等待响应头或正文多久没收到数据算超时；连续 3 次零字节超时停止重试。
timeout_secs = 120

[model.union]
type = "completion"
model_provider = "openrouter"
model = "stealth/union-alpha"
name = "union-alpha"
# 省略 = 问 provider 的 /models；provider 不报（比如只回 id 的代理）就得写上。
context_window = 200000
effort = "medium"
# 可选：额度用完或连着失败时，这一轮换用这个 alias（§8.5）。不写就不换。
# fallback = "memory"

[model.memory]
type = "completion"
model_provider = "openrouter"
model = "openai/gpt-5.4-mini"
# 单项可覆盖 provider 默认值：
api_backend = "responses"
effort = "low"

[model.embedding]
type = "embedding"
api_backend = "ollama_embeddings"
base_url = "https://embedding.example.com/v1"
model = "YOUR_EMBEDDING_MODEL"
env_key = "OLLAMA_API_KEY"
# dimensions 省略时使用模型返回维度，校验后固定到索引代次。
# 这一次探测在 Gateway 就绪**之后**的后台跑（§3），不压住就绪；落定前向量臂按 §9.4 降级。
# revision 可用于标识服务端同名模型的权重版本。

[models]
default = "union"

[memory]
enabled = true
model = "memory"
embedding = "embedding"

[memory.retrieval]
mode = "hybrid"
candidate_limit = 40
top_k = 8
max_tokens = 1500
# 约定组（active + convention）不过门槛、不占 top_k，另有一份 token 预算；超出的按创建先后截掉，回到门槛那条路。
convention_tokens = 800
# 事项组（进行中 / 等待中的目标与在管的领域）同样不过门槛，另有一份预算；超出的从最久没更新的截掉。
matter_tokens = 600
# 没有归属的线索要不要推；false 时它们只能 komo memory search 查到。存量挂好归属之前保持 true。
push_unattached = true
# 相关度门槛：过任一道才留下；0 = 不启用（默认）。
# 分数随 embedding 模型与前缀变，按自己的向量空间校准后再填（`komo memory search --mode keyword|vector|hybrid` 逐条显示对应的分数），
# 例如 qwen3-embedding:0.6b 无前缀：
# min_similarity = 0.56
# min_keyword_score = 1.0
# 只过关键词门槛的条目，向量跑了且余弦低于它就不算过（挡常用词凑分的误召回；没向量、降级时不管）：
# min_keyword_cosine = 0.45

[execution]
# 交给模型的工具结果正文上限（字节）。完整输出在 sessions/<id>/tool-output/ 下；这里
# 只限模型视图：放不下（另有固定 2000 行上限）就给头尾各 12 KiB、中间写明省了多少，并给出完整输出的
# 绝对路径（§8.3、§4.7）。只能往小调：大于 30720 按 30720 算（模型后端的 MCP 结果上限）。
# 改动只影响之后落的结果（旧结果按当时存进 entry 的视图，§8.3）。省略 = 30720。
model_result_bytes = 30720
# 单次工具调用的活动执行时限（秒）。bash 的 timeout_secs 会被收紧到它以内：到点是工具自己
# 杀掉进程组、报超时（可以再发）；只有工具不守时限时执行器才兜底，那一刻报的是"结果不明"。
# 它也是 `shell` 提交（原 TUI 的 `!` 命令）的时限（不用 bash 默认的 120 秒：跑过 detach_after_secs 会转后台，
# 到这里才终止进程组）。命令型 Cron Job 仍是 bash 默认的 120 秒。
# 热生效，对下一轮调用立即生效。省略 = 1800。
call_timeout_secs = 1800
# 定时任务每次运行最多跑几轮模型，到了就停下并按失败报告。任务自己写了 max_rounds 以它为准；
# 对话与 worker 不受它管。热生效。0 = 不限。省略 = 100。
cron_max_rounds = 100
# 写代码的任务的沙箱（docs/sandbox.md）：起不来就报错，不会不隔离地跑
task_sandbox = true
task_hosts = []         # 除内置名单外还能连的网站
task_memory_mib = 4096  # 一条命令的内存上限，0 = 不限
task_cpus = 4           # 一条命令能用几个核，0 = 不限
# 对话会话里的 bash 跑过这么久还没完，就自动转到后台：这次调用先返回「已转后台 #id」，跑完时
# 退出码与输出尾部作为一条消息交回会话（docs/monitor.md §8）。任务会话与 Cron 的 Run 不转。
# `shell` 提交（原 TUI 的 `!` 命令）用同一个阈值转后台，跑完以一条 shell.command 进历史（不交回、不起模型 Run）。
# 热生效。0 = 不转。省略 = 120。
detach_after_secs = 120
# 投影超过这么多字节的成功结果才有资格换成稳定的短视图（抬头 + 首尾整行 + 完整输出引用，§8.3）。
# 有资格不等于换：只在上下文贴着窗口时与压缩一起判（先衰减、不够再压，§6），一次换一批。0 = 不衰减。省略 = 4096。
decay_threshold_bytes = 4096
# 资格之一：至少完整给过模型几次之后才可能换短视图。至少 1。省略 = 2。
decay_full_sends = 2
# 短视图开头最多留多少字节的整行。省略 = 2048。
decay_head_bytes = 2048
# 短视图结尾最多留多少字节的整行；head + tail 要小于阈值。省略 = 1536。
decay_tail_bytes = 1536

[compaction]
# 在线压缩（§6）。默认关：真实会话上核对过触发频率与省下的量再开（§14）。每次判断读当前快照。
# 控制主会话的空闲压缩和窗口保护。provider 报超长时始终尝试恢复。
enabled = false
# 主会话空闲时提前生成摘要，任一项设为 0 就关闭提前压缩。
idle_secs = 300
idle_context_tokens = 100000
# 切点之后至少原样留这么多 token 的近期轮次。省略 = 20000。
keep_recent_tokens = 20000
# 上下文到 model.<alias>.context_window 的这一成就算贴着窗口。省略 = 0.85，取值 (0, 1]。
window_ratio = 0.85
# 上下文到这么多 token 也算贴着窗口（与 窗口 × window_ratio 取先到的）。省略 = 150000。
max_context_tokens = 150000
# 摘要本身的 token 估计。省略 = 1000。
memo_token_estimate = 1000
# worker（任务会话）的上下文预算：与 max_context_tokens 取小者，且不看 enabled（worker 总会压）。
# 省略 = 150000；0 = 跟主会话一样。不能 ≤ keep_recent_tokens。
worker_max_context_tokens = 150000

[owner]
# 用户时区（IANA 名）：主动看看的时刻、Tidy-up 的「今天」与 journal 日期、事项的「今天」、
# 新建定时不给时区时的默认都按它。省略 = 系统时区（新建定时省略时区仍是 UTC）。设置弹窗「通用」里可改。
# timezone = "Asia/Shanghai"
```

`memory.model` 省略时使用默认 completion alias 的完整配置，包括 effort；它不继承某个 Session 或 Cron 的临时覆盖。显式引用时必须指向 completion，`memory.embedding` 必须指向 embedding。若明确选择 keyword 模式，可以不配置 embedding。`GET /v1/models` 只列 completion alias；选择 alias 会携带完整端点、协议和凭证引用，而不是只替换上游 model id。

**`auth = "chatgpt"`：用 ChatGPT 账号 OAuth 调 Codex 模型，而不是 `.env` 里的一个 key。**

```toml
[model_providers.codex]
base_url = "https://chatgpt.com/backend-api/codex"
api_backend = "responses"
auth = "chatgpt"

[model.codex]
type = "completion"
model_provider = "codex"
model = "gpt-5-codex"
```

- Codex 走的协议就是 OpenAI Responses API 的 SSE 流，复用同一个 Responses 适配器（`store: false` + `include: ["reasoning.encrypted_content"]`、原样回放 `provider_blocks`）——不是一个新协议，只是凭证来源不同。请求体不带 `max_output_tokens` / `temperature` / `top_p` / `stop` / `prompt_cache_retention`。
- Responses 适配器（API key 与 Codex 两条路）的请求体都带 `prompt_cache_key: <当前 Session id>`（64 字符封顶），照 pi：同一个键的请求路由到同一批缓存机器。起因（2026-10-14）：不带时同一会话里 GPT 系模型的 `cache_read` 常落后一轮甚至归零，`codex/gpt-6.1-sol` 命中 87%、`gpt-6-sol` 81%，同期 Claude 93.5%。
- 请求头额外带 `Authorization: Bearer <access_token>`、`ChatGPT-Account-ID: <JWT 里的 chatgpt_account_id>`、`originator: komo`、`session_id: <当前 Session id>`。
- 凭证文件是 `<数据目录>/codex/auth.json`（权限 0600，原子写），**不是** `~/.codex/auth.json`——那是 Codex CLI 自己的文件，`refresh_token` 单次有效会轮换，写它一次就可能把 Codex CLI 挤下线。
- `komo auth codex login`：设备码登录，终端显示配对码与网址，轮询直到确认或超时（约 10 分钟）；不经 Gateway，直接落盘（同 `komo channel wechat login` 的先例）。`komo auth codex status` 给账号、邮箱、套餐与过期时间，不打印 token。
- 刷新：每次请求前取 token，快过期（剩余 < 5 分钟）时刷新并写回，新的 `refresh_token` 会轮换；429 是额度问题，不是登录失效；400/401（`invalid_grant` / `refresh_token_reused` 一类）需要重新登录，报错里指名 `komo auth codex login`。
- `komo config check`：配了 `auth = "chatgpt"` 但凭证文件不存在 → 报错并指出该跑的命令；`auth` 与 `env_key` 同时配、或 `api_backend` 不是 `"responses"` → 报错。

**`api_backend = "anthropic_messages"`：Anthropic 官方 Messages API 或兼容它的中转。**

```toml
[model_providers.anthropic]
base_url = "https://api.anthropic.com/v1"
api_backend = "anthropic_messages"
env_key = "ANTHROPIC_API_KEY"

[model.claude]
type = "completion"
model_provider = "anthropic"
model = "claude-sonnet-4-6"
effort = "medium"
```

- 鉴权是 `x-api-key` 请求头（协议原生鉴权），不是 `Authorization: Bearer`；`auth = "chatgpt"` 只支持 Responses，`anthropic_messages` 配了 `auth` 一律拒绝，和 Chat Completions 的口径一样。
- effort → thinking 的映射是一张固定表，`budget_tokens` 之外再留一段响应预算（32000 tokens，要装得下 `write` 一整份文件的工具参数；按实际输出计费，给大不多花钱）给最终答案与工具调用 JSON，凑成必须发送的 `max_tokens`（协议要求 `max_tokens` 大于 `budget_tokens`）：

  | effort | `thinking` | `budget_tokens` | `max_tokens` |
  | --- | --- | --- | --- |
  | 未配置 / `none` | 不发送这个字段 | — | 32000 |
  | `low` | `{"type":"enabled"}` | 4096 | 36096 |
  | `medium` | `{"type":"enabled"}` | 10000 | 42000 |
  | `high` | `{"type":"enabled"}` | 24000 | 56000 |
  | `xhigh` | `{"type":"enabled"}` | 28000 | 60000 |
  | `max` | `{"type":"enabled"}` | 32000 | 64000 |

  只收 effort 的模型（`anthropic.rs` 的两张名单，Opus 4.7 起）改发 `thinking: {"type":"adaptive"}` 与 `output_config.effort`，档位原样，`max_tokens` 仍按上表；内建档位比旧模型多一个 `xhigh`，旧模型要用得在 `efforts` 里声明。声明了、但上表换算不出的档位在请求前拒绝，不会悄悄不发。

  开着 thinking 时不发自定义 `temperature`（本来就不发）。同一次请求可能没有 `thinking` 块（模型判断不需要）——这不是错误，正常收尾。
- **回放**：assistant 这一轮的全部 content 块（`text` / `tool_use` / `thinking` / `redacted_thinking`）原样存进 `Round::provider_blocks`，下一轮原样放回同一条 assistant 消息；`thinking` 块的签名有两种到达形态都要接：中转在 `content_block_start` 里就给出完整签名，官方 API 则留空、末尾用 `signature_delta` 补上。没有存过块的历史（跨协议来的，或 §8.3 只发布用户正文与最终答复的历史 Run）从文字与调用记录重建，重建出的块里不会有 `thinking`。
- **历史核对**：Opus / Sonnet 5.5 与 5.6、Haiku 5.5、Fable 5.1 与 5.2 的 `thinking` 块绑定它之前的系统提示、工具表和消息，改过再回放就可能 400（5.6 与 Fable 5.2 默认必报），而衰减、压缩、系统段更新都会改。带着旧块的请求因此附 `anthropic-beta: thinking-binding-controls-2026-08-01` 与 `thinking.block_binding.prefix_mismatch_behavior: "drop_block"`，由服务端丢掉对不上的块，丢了几块记日志。中转不认这个 beta 时不带它重发一次；仍因签名被拒，去掉全部 thinking 块再发一次。这两次重发只针对这两种拒收，不动 effort。
- **提示缓存**：`system` 最后一块、`tools` 最后一个、当前请求最后一条 user 消息的最后一块各打一个 `cache_control: {"type":"ephemeral"}`（3 个断点，协议上限 4 个）；只加在**这一次要发**的请求体副本上，`self.messages` 自己保存的历史不带这个标记，避免它被当成正文的一部分存进 `provider_blocks`。

effort 的行为统一，取值按协议和具体模型校验：

- 未配置：不发送 effort 字段，由服务端采用默认行为；不等同于显式 none。
- 显式配置：适配器确认目标模型支持后转换为该协议参数。low / medium / high / max 等值不是所有模型共享的固定集合。
- 不支持：komo config check 和配置启用流程返回具体错误，指出模型、配置位置及支持值；不静默忽略或强行映射为另一档。
- 能力未知：需要显式能力声明或在实际启用前完成最小探测。无法确定时拒绝该显式参数；运行中收到不支持参数的响应，也不能删掉 effort 自动重试。
- embedding：配置结构保留可选 effort，但普通向量接口没有该参数时必须省略；dimensions、批大小和输入长度是另一组控制，不用 effort 冒充。
- 后续新增辅助模型、重排模型等角色，也复用同一配置解析与校验入口，不另藏固定 model 或 effort。

不同模型的 effort 可用档位确实不同；例如 Claude 的官方文档按模型列出支持档位，Ollama embed 的请求则列出输入、维度等参数，没有通用 effort 字段。[Claude effort](https://platform.claude.com/docs/en/build-with-claude/effort) · [Ollama embed](https://docs.ollama.com/api/embed)

配置热重载（§3）：模型 / effort / 凭证改动对**新** Run 立即生效；当前 Run 与后台记忆任务保留各自开始时抓取的配置快照，跑完才换。resume 默认沿用原运行的模型 / effort；若操作者明确切换，记录配置变更事件并重新验证协议历史可回放性。任何情况下都不能通过重放已完成工具来适应新模型。

每次生成与向量请求记录角色、模型身份、实际 effort 或 provider_default、耗时和错误；不记录密钥。每轮用量随 `message.assistant` 落盘：`input_tokens` 是**整个提示**（含缓存读写的部分——Anthropic 报三个互斥的数，适配器加总；OpenAI 两种协议本来就是总数），`cache_read_tokens` / `cache_write_tokens` 是其中由前缀缓存供给 / 这次写进缓存的部分（只有 Anthropic 报写入）；provider 没报的一律留空，不记成 0。具体服务可能更改默认值，所以未设置 effort 时只记录“服务端默认”，不能虚构当时采用的强度。索引任务还记录向量空间、代次与条目版本。遥测（OpenTelemetry 链路与指标）、日志与运维视图的设计在 [`docs/observability.md`](observability.md)。

### 13.4 Crate 划分与编译预算

编译速度是架构约束，不是事后优化。基线：对一个同类 Rust 工作区（9 crate、约 97k 行，同样依赖 Turso / toasty / axum / reqwest）做冷编 `cargo build --timings`，总墙钟 64.7s，关键路径 `turso_core` 13.5s → `toasty` → 持有 toasty 模型的 crate 13.5s → 二进制 9.0s。三个结论：**toasty 派生宏展开极贵**（11k 行编得和整个 Turso 引擎一样久），持有模型的 crate 必须最小、最少被重编；**二进制 crate 在关键路径末端**，任何下层改动都要再付一次，它必须薄；最重的三方单元（`aws-lc-sys` 17s 构建脚本、`tantivy` / `zstd-sys` 14s、`rusqlite`）全部来自默认特性而非需求。

划分原则：按**依赖重量**和**变更频率**切，不按 DDD 层。重依赖（toasty/turso、axum、reqwest）各自只出现在一个 crate；高频改动的代码所在的 crate 不依赖任何派生宏重的东西；被所有人依赖的 crate 不含 I/O、不含 tokio；二进制只有 clap 分发。

```text
komo-kernel    值类型、`durable/` 模块（entry / conversation / task / submission / document 的记录类型，
               上下文推导、fork 遍历、Task 状态机的纯逻辑 `durable/task/`、压缩的纯逻辑、`Storage` trait、
               内存实现 `durable/memory.rs` 与 conformance 用例、`pi_tree` / `legacy_events` 投影）、
               Session 生命周期、cron 到期计算、协议线格式、全部 trait（§13.5）。
               deps: serde, serde_json, uuid, jiff, thiserror, async-trait, sha2, croner（`default-features = false`，
               无 chrono）。不依赖 tokio，不查 tzdb。

komo-store     `durable/`：`Line`（一条提交线，唯一写连接）、Turso `Storage` 实现、新库 DDL 与字节对等测试、
               `blob`（先写文件后提交引用）、`ids`（取号器与高水位）——**裸 `turso`，不经 toasty**；
               `aux.db` 的 toasty 模型 + `*_TABLE_DDL` + 仓库（cron / 投递 / Memory / 登录状态 `auth_sessions` / 推送订阅 `push_subscriptions`）、tool_output（输出存储）、vault（保险库文件的加解密，`docs/vault.md`）、
               session_dir（`SessionPaths` 与落盘小工具）、purge（回收前的引用检查与删目录）。
               唯一依赖 toasty/turso 的 crate。deps: kernel, toasty(turso only), turso, tokio(fs, sync), ring（保险库的 AES-256-GCM）, base64

komo-llm       模型这一层：生成协议适配器（无状态 `ModelStream` + `RoutingStream`、ChatGPT OAuth 的 `codex_auth`）、
               模型调用的埋点（`telemetry`）、effort 声明表、凭证的值（`Secrets`）、从模型回复取 JSON 的帮手
               （`json_repair`）。只依赖 kernel，不碰 store，冷编时与 turso 并行。（向量与 TypeSafe 判断后端已随
               内置记忆删除。）
               deps: kernel, reqwest, tokio, grep（上下文超长的报错匹配）, base64, tempfile, futures-util

komo-tools     tools/{read,edit,bash,codemode,mcp,…}（都在 codemode 脚本里调用，模型只看到 `codemode`）、
               工具目录（`executor::ToolExecutor`）、codemode（djs worker 与协议，`komo __codemode-worker`
               的函数体也在这里）、MCP 客户端与登录（`mcp` / `mcp_auth`）、子进程登记（`recovery`）、
               `images` / `limits` / `spawn` / `cancel` 小件。编排（worker、automation）是 `komo` 命令，不是工具。
               不碰 store，也不认识 durable 引擎：工具任务由 runtime 的 harness 驱动；不依赖 config。
               deps: kernel, komo-llm, reqwest, tokio, rmcp, image, tempfile,
               djs-core + djs-prelude（codemode 的纯 Rust JS/TS 脚本引擎）, libc（unix）

komo-runtime   `durable/`：Task 引擎（`engine` / `scheduler` / `runtime` / `tx` / `line`）与 harness
               （`harness/{generation,tool,inbox,live,system,compaction,orchestration,codemode,nested,landing,…}`，
               按 pi 的钩子组织的 agent loop，§6；`landing` 是工具结果落地的小函数，`orchestration::report`
               里有 `task` 交回前的 `check_contract` 复验）、记忆的 durable 接缝（`durable::memory`：
               `SessionEvents` / `MemoryWorkLog`）、`cron` 调度（原 `scheduler/`）。日常改动落在这里；
               它从不重新展开 toasty 宏。
               deps: kernel, komo-llm, komo-tools, tokio, tokio-util, arc-swap, jiff, futures-util。
               **无 `komo-store` 生产依赖**（仅 dev-dependency 跑一致性与恢复测试）。不依赖 komo-app。

komo-app       Komo 应用层（`docs/crate.md`；2026-12-20 抽出，并入原 `komo-config` 与 `komo-agent` 及
               8 个产品子系统）：`config/`（config.toml / .env 解析与校验、`ConfigHolder` 热重载、`edit`、`reloader`）、
               `agent/`（`surface_of`、skills 发现与目录 `SkillRegistry`、系统段装配 `context`；值类型留在 kernel）、
               `bot/`（bot 设置与文档、bot 间消息、开局模板、主动看看的设置）、`chat/`（会话、提交、订阅、介入、conversation 的 Agent 解析 `agent_env`、看客 `watch`）、
               `item/`（事项的业务操作；`ItemManager` 在叶子 `item_manager`，原 goals / areas，`docs/slim.md` §6；仓储经 kernel 的 `ItemRepo`）、
               `worker/`（后台 Agent）、`automation/`（一次性唤醒、重复定时、触发收尾、内置的主动看看与每日整理）、
               `memory/`（Hindsight 后端 + retain 泵）、`activity/`（动态页、用量聚合）、
               `events/`（`SharedHub`）、`notify/`（不含 URL / 按钮的业务通知）、
               `base`（无业务规则的共用资源 `Base`）、`durable`（`DurableCore`）、`bot_files`、`owner_time`、`builtin_jobs`、`read_cache`、`llm` 等叶子，
               `app` / `boot`（启动序列，§8.7）/ `reload` / `config_ops` / `runtime/`（hooks 装配、后台循环、编排；Item 产品规则不在这里，只留
               `wake_with_user_answer` 与 `OrchestrationHooks::worker_reported`）组成装配层，`attachment`、`idempotency`、
               `secrets`（凭证识别与遮挡）、`vault`（保险库的规则，`docs/vault.md`）、`evidence`（"这个 Run 里用户说过的话"）、`error`。
               结构：`Base` 之上是 `Chats / Workers / Jobs / Automations / Memories / Items / Bots / Activity`，各自只持有更下层的子系统；
               `App` 只做装配并 `Deref<Target = Base>`，只有装配层能引用 `App`。顶层模块线性分层
               `chat → worker → automation → memory → item → bot → activity → 装配层`，由 `layering.rs` 单测守着，新增顶层模块要在那里登记。
               绝不依赖 `axum`、`ring`、`flate2` 或 `komo-gateway`（含 dev-dependencies）。
               deps: kernel, runtime, store（仅构造函数与 repo 类型）, komo-llm, komo-tools, reqwest,
               arc-swap, toml, toml_edit, serde_ignored, dotenvy, tempfile, tokio, uuid, jiff,
               futures-util, base64

komo-gateway   接入层（§13.1）：axum 路由（`http/v2/`）、`sse/`（把 `events` 写成 HTTP SSE）、
               `web`（Host 校验与静态壳，可关）、登录（OIDC 客户端、网页会话、设备令牌，`auth` / `oidc` / `http/auth`）、
               网页附件收件箱（`inbox`）、Web Push（`push`，渲染 `notify`）、Telegram 兜底入口（`telegram`，渲染 `notify`）、
               进程锁与发现文件（`lock`）、launchd/systemd（`service/units`）、遥测（`telemetry`）、
               `service/state`（`GatewayState = App + 接入层资源`，`Deref<Target = App>`）与 `service/test_support` 门面；
               `http/config.rs`、`http/mcp.rs` 等 handler 只做协议转换，App 行为测试在 komo-app，gateway 只留 HTTP 级测试。
               为保持 bin 薄，转导 `komo_app::config`、`komo_app::agent::skills`、`komo_llm::codex_auth`、`komo_tools::mcp_auth`。
               聊天渠道进程宿主、Notifier、deliveries 已随渠道删除（§11）。
               deps: kernel, app, runtime, llm, tools, store（仅构造函数与 repo 类型）, axum, tokio,
               reqwest, ring, base64, flate2, jiff, arc-swap, futures-util（`tempfile` / `rustls` 仅 `test-support`）


komo-client    HTTP + SSE 客户端、发现文件读取、`komo login` 存的远程登录记录（`remote`）、操作子命令的输出渲染（2026-11-12 删除 ratatui TUI）。
               只依赖 kernel——不认识 store / runtime。
               deps: kernel, reqwest, tokio

komo (bin)     clap 分发：`komo` / `komo web` → 打开 Gateway 地址；`komo login` / `logout` → 远程设备登录（`remote.json`）；操作子命令 → client；`komo gateway` → gateway；
               `komo update`（§13.6）是 bin 里唯一自己发 HTTP 的地方。遥测 SDK 也只在这里初始化。
               deps: kernel, client, gateway, komo-tools（`__codemode-worker` 与 `spawn`）, clap, reqwest, rustls, flate2, tar,
               opentelemetry 一族, tracing-subscriber, tracing-appender
```

依赖只向下，三条支线在 bin 汇合（2026-12-20 按各 crate 的 `[dependencies]` 校准：`komo-items`、`komo-config`、`komo-agent` 与产品子系统并入 `komo-app`，`komo-runtime` 去掉 `komo-store` 生产依赖，工作区剩九个 crate）：

```text
kernel ← llm ← tools ← runtime ─┐
kernel ← store ─────────────────┴─ app ← gateway ──┐
kernel ← store / llm / tools / runtime ← gateway   │
kernel ← client ───────────────────────────────────┴─ komo (bin，另直接依赖 tools)
```

gateway 除了 app 也仍直接引用少量下层类型（`auth` / `push` 的 repo、`http/config` 的 `llm`、`lock` / `http/mcp` / `http/v2/jobs` 的 `tools`、`telegram` / `sse` 的 `runtime`）；bin 只为 `__codemode-worker` 多依赖一条 komo-tools，并经 gateway 转导拿 `config` / `skills` / `codex_auth` / `mcp_auth`。

`gateway` 与 `app` 直接依赖 store，但只用它的构造函数与仓储类型（`Db` / `Coordinator` / `Turso*Repo` / `RecoveryStore`），看不到 toasty 类型；`app` 看不到 `axum` / `ring` / `flate2` / `gateway`（编译期强约束）；`runtime` 看不到 `axum`、不依赖 `app`、生产代码也不再依赖 `store`（冷编时可与 `turso` / `toasty` 并行编完）；`client` 只认协议类型。改服务端不重编 client；冷编时多条支线并行。2026-11-10 曾把 runtime 拆成五块（llm、config、tools、memory 抽出，`komo-memory` 后于 2026-12-06 随内置记忆删除），2026-12-18–20 再按 `docs/crate.md` 收敛到 9 个 crate 并补上 `komo-app` 应用层。前后实测见编译预算表下的记录。

依赖清单与禁用项：

| 依赖 | 配置 | 理由 |
|---|---|---|
| `toasty` / `toasty-driver-turso` | `default-features = false`（toasty 另开 `features = ["turso"]`）；`0.12.0`，两者同版本（2026-12-22 从 git rev `c6532549` 换回 crates.io） | 去掉 `sqlite` 特性拉进来的 rusqlite / libsqlite3-sys；0.12 依赖 turso ^0.8。0.12 起 SQLite 方言的整数列一律写 `INTEGER`（上游 #1339），`aux.db` 的 `*_TABLE_DDL` 常量随之从 `BIGINT` 改为 `INTEGER`；老库里记录的 `BIGINT` 不用迁移（同为 INTEGER 亲和性，补列只按列名比对） |
| `turso` | `0.8.4`，`default-features = false, features = ["mimalloc"]`；与 `toasty-driver-turso` 同 major，工作区唯一 | mimalloc 全局分配器只能有一个；上游 #1234 起驱动不再替用户开 `mimalloc`，由工作区显式打开 |
| `reqwest` | `default-features = false, features = ["rustls-no-provider", "json", "stream", "charset", "form"]` | `rustls` 特性 = `__rustls-aws-lc-rs`；`no-provider` 后由 komo 在 `main` 里 `rustls::crypto::ring::default_provider().install_default()`，且必须在飞书 ws 线程启动之前。`form` 是 ChatGPT OAuth 的 token 端点要的 `application/x-www-form-urlencoded`（§13.3），只多拉 `serde_urlencoded` 一个纯 Rust 包 |
| `rustls` | `default-features = false, features = ["ring"]` | 同上。0.23.48 起上游因 ring 没有后量子算法把 `ring::default_provider` 标为弃用；换 aws-lc-rs 要带进 C 工具链，继续用 ring，调用处写 `#[allow(deprecated)]` |
| `base64` | `0.22`；komo-llm（JWT）与 komo-tools（图片、codemode 的字节） | ChatGPT OAuth 的 access_token / id_token 是 JWT：只 base64url 解 payload，不验签（§13.3）。0.22.1 已经是依赖树里被拉得最多的一份（reqwest 等间接拉入），钉住它不再添一份重复版本；reqwest 自己另拉一份 0.23.1，是既有的重复，与本次改动无关 |
| `tempfile` | 已在工作区（此前只在各 crate 的 `[dev-dependencies]` 里）；komo-llm、komo-app（`config`）、komo-tools 的 `[dependencies]`（komo-gateway 仅 `test-support`） | 凭证与配置文件的原子写（临时文件 + rename，§13.3、§3）——不引新包，只是把已有的测试依赖也用到生产代码里 |
| `tokio` | 按需特性，不用 `full` | kernel 不依赖 tokio |
| `axum` | 默认（2026-12-06 起不再带 `tower-http/cors`） | 仅 gateway；gateway 自己直接声明 `tokio`（`rt-multi-thread`, `signal`, `fs`），不靠 axum 传递 |
| `tower-http` | **已删除（2026-12-06，`a951e8c4`）**；删除前为 `0.7.1`，`default-features = false, features = ["cors"]` | 删除前只给 gateway 提供 CORS 层 |
| `sha2` | `0.11` | 工作区自己用的版本（2026-11-24 移除 Monty 后依赖树里不再有它拉入的 `sha1` / 旧版摘要包） |
| `croner` | `default-features = false`（W2 确认无 chrono 时的时刻表达） | 工作区只有 jiff 一套日期时间库；croner 默认特性拉进 chrono；5.0 起不再依赖 derive_builder / darling / strum |
| `grep`（原 `grep` + `ignore`） | `0.4`，`default-features = false`；现只剩 komo-llm（上下文超长的报错匹配）。`rg` 工具与 `ignore` 已于 2026-12-06（`a951e8c4`）随旧工具删除，下面是当时引入的理由 | 内嵌 ripgrep 的搜索与遍历，不起子进程：外部 `rg` 要么没装、要么各家版本不同，而遍历规则（隐藏文件、`.gitignore`、覆盖 glob）本来就该用这套实现。默认特性集是空的，写出来是钉住两件事：**不开 `pcre2`**（"正则语法 = Rust regex"是对模型可见的契约）与不引 SIMD 的 `avx-accel`。带进来的 13 个包（`globset`、`walkdir`、`termcolor`、`crossbeam-deque`、`encoding_rs_io`、`memmap2`、`bstr` 等）全是纯 Rust、无 C 工具链，且没有新的重复版本（2026-09-21 对 `cargo tree -d` 核过） |
| `jiff` | `1.0`，默认特性（系统 tzdb + 系统时区）+ `serde`；全部 crate（含 `komo-app`） | **工作区唯一的日期时间库**（2026-11-20 起取代 `time` 0.3）：时刻 `Timestamp`、时长 `SignedDuration`、民用日期 `civil::Date`。`Timestamp` 自带的 serde 输出 RFC 3339，与原先 `time::serde::rfc3339` 逐字节相同（UTC、小数秒去尾零），旧 durable.db / 协议数据照读；截止日期仍只认 `YYYY-MM-DD`（`types::matter::iso_date`）。时区：runtime 的 cron `ZoneResolver`（IANA 区名 → 偏移，§10）；memory、gateway：Gateway 本地的今天；client：CLI 的时刻一律印成本机墙钟 + 偏移（`2026-09-25 14:00:00 +08:00`），偏移按每个时刻各自取。kernel 只用时刻、民用时间与固定偏移，不查 tzdb。2026-11-24 移除 `monty-types` 后 `jiff 0.2` 重复版本彻底消失；`time` 0.3 经 `tracing-appender`（bin 与 turso）间接留在树里，工作区代码不直接用 |
| `ring` | `0.17.14`，`default-features = false, features = ["alloc"]`；komo-gateway 与 komo-store | **保险库（2026-12-28）**：store 用 `aead` 的 AES-256-GCM 加密密钥的值，不新增包。**Web Push（2026-11-14）也手写在它上面，不引 web-push crate**：RFC 8291 的 ECDH P-256（`agreement`）、HKDF-SHA256（`hkdf`）、AES-128-GCM（`aead`），RFC 8292 的 ES256 JWT（`ECDSA_P256_SHA256_FIXED_SIGNING`，签名正好是 JWT 要的 r‖s），无新依赖。OIDC ID token 的验签（RS256 `RSA_PKCS1_2048_8192_SHA256` / ES256 / EdDSA），`ring::signature` 直接验 JWK 里的公钥，不引 JWT / OIDC 库（`jsonwebtoken`、`openidconnect` 都要另选密码后端或再拉一串依赖）。**已在依赖树里**：rustls 的 ring provider 拉进来的同一个包，Cargo.lock 只在 komo-gateway 的依赖列表里多一行，不新增包也不新增重复版本 |
| `base64` | `0.23.1`（工作区那份）；komo-app（`activity`）、komo-store（保险库）与 komo-gateway 直接依赖 | 解 JWT 的三段与 JWKS 的 `n` / `e` / `x` / `y` 以及分页游标（base64url）；不新增包 |
| `uuid` | 工作区特性加 `v4`（原有 `v7`、`serde`） | `komo-kernel::pkce::random_token` 用 `Uuid::new_v4` 取操作系统随机数拼 32 字节令牌（Gateway 的 `lock::random_token` 早就这么用，只是靠别的 crate 把 `v4` 带进来；kernel 单独编译时要自己声明）。不新增包 |
| `arc-swap` | 默认；komo-app（`ConfigHolder` / `SwappableLlm`）、komo-runtime（harness 钩子）与 komo-gateway | §3 热重载的唯一 `Arc<ConfigSnapshot>` 原子替换 |
| `toml_edit` | `0.25`，默认特性；仅 komo-app（`config::edit`） | §3「从 Web 改模型配置」：在 `config.toml` 原文上改并保留注释与键序。与 `toml 1.1` 共用 `toml_parser` / `toml_datetime` / `toml_writer`，不多出重复版本 |
| `serde_ignored` | `0.1`，默认；仅 komo-app（`config`） | §3 的「不认识的键只警告」：包住 `toml::Deserializer`，把每个被忽略的键路径交给回调。只依赖 `serde`，不进别的 crate 的图 |
| 判断后端（TypeSafe「System One」，**已删除**：2026-12-06 `a951e8c4` 随内置记忆移除） | **不新增依赖**：走已有的 `reqwest`（`rustls-no-provider`）+ 同一个 ring provider；凭证只从 `.env` 的 `TYPESAFE_API_KEY` 读 | §9.4 的可选重排用它。默认关；开着时才会发请求，且会把候选记忆的正文（截到 200 字符）发给第三方端点 |
| `tracing-subscriber` / `rustls`（**dev-only**） | komo-llm 的 `[dev-dependencies]`（komo-memory 已删除）；`tracing-subscriber` 另在 komo-llm 的 `test-support` 后面（`telemetry::capture`） | 前者用来抓 §47/§48 的行内指标做断言，后者让真机验收测试自己装一次 crypto provider（装 provider 是进程的事，见上面 `reqwest` 行）。**不进发布构建** |
| `proptest`（**dev-only**） | `1`，`default-features = false, features = ["std"]`；kernel / store / llm / runtime / gateway / client 的 `[dev-dependencies]` | 不变量的随机化验证（`docs/invariants.md`）：纯函数与小状态机用随机输入、随机操作序列对照模型。**不进发布构建** |
| `opentelemetry` / `opentelemetry_sdk` | `0.33`；sdk `default-features = false, features = ["trace", "metrics"]`；仅 bin | 遥测（`docs/observability.md` §4）。SDK 只在 bin 初始化，runtime / gateway 只写 `tracing`。实测编译（2026-10-19，`cargo clean -p` 这几个包后 `--timings`，与别的构建并发、含等锁）：opentelemetry 12.7s、opentelemetry_sdk 13.1s |
| `opentelemetry-otlp` | `0.33`，`default-features = false, features = ["http-proto", "reqwest-blocking-client", "trace", "metrics"]`；仅 bin | OTLP/HTTP + protobuf，走工作区同一份 reqwest 0.13（多开其 `blocking` 特性）；不开 `grpc-tonic` / `logs`。**blocking 而非 async 客户端**：SDK 在无 tokio reactor 的线程上 `block_on` 导出。`opentelemetry-otlp` 12.7s、`opentelemetry-http` 25.9s、`opentelemetry-proto` 6.9s；`cargo tree -d` 重复项与加之前逐条相同（95 个根），无新重复 |
| `tracing-opentelemetry` | `0.34`，默认特性（含 `metrics`）；仅 bin | `OpenTelemetryLayer` + `MetricsLayer`（6.1s） |
| `tracing-appender` | `0.2`，`default-features = false`；仅 bin | Gateway 日志按天轮转、留 7 个（`docs/observability.md` §6）（6.3s） |
| `ts-rs` | `12`，`default-features = false, features = ["serde-compat", "no-serde-warnings"]`；仅 komo-kernel，且在 `ts` feature 后面（默认关，不进发布构建与冷编预算） | 协议类型 → TypeScript（`docs/clients.md` D3），生成物提交在 `packages/protocol/src/generated/`；`cargo test -p komo-kernel --features ts` 里有一条测试核对生成物是最新的，类型改了用 `KOMO_UPDATE_TS=1` 重新生成。只用 serde 属性兼容，不开 chrono / uuid 等类型适配（`Timestamp` / `Date` 与大整数在类型上显式标 `string` / `number`） |
| `tailscale.com`（Go） | `v1.106.8`；不进 Rust 工作区，在 `tailscale/go.mod` | `komo-tailscale` 用它的 `tsnet` 让 Komo 自己加入 tailnet（§13.1）；不进冷编预算 |
| `clap` | `derive` | 仅 bin |
| `flate2` / `tar` | `flate2` 显式 `default-features = false, features = ["rust_backend"]`（miniz_oxide），`tar 0.4` | 仅 bin：`komo update` 解发布包（§13.6）。两者都是纯 Rust（不带 C 工具链），且**不进 gateway / runtime 的图**——它们谁也不更新自己；`rust_backend` 写死是不跟上游默认后端变 |
| `syntect` / `two-face`（代码高亮） | 可选，按编译预算实测再定 | 纯 UI 增强，不是需求 |
| `libc` | `0.2`，仅 komo-tools 的 unix 目标 | Gateway 起来时 `setrlimit` 抬能开的文件数（`limits.rs`，launchd 默认软上限 256，子进程跑 `cargo test` 不够）；codemode worker 的内存看门狗读 RSS（macOS `proc_pid_rusage`、Linux `/proc/<pid>/statm` 的页大小）。原本就被 tokio 等拉进依赖树，不新增包、不新增重复版本。（2026-10-15 之前还用于 codemode 的 Linux 沙箱：Landlock / seccomp 的系统调用号，随沙箱删除。） |
| `djs-core` / `djs-prelude` | 钉 git rev `21eda41a`（v0.3.1，`https://github.com/earendil-works/djs.git`），`djs-core` 开 `["embed", "unicode"]`、`djs-prelude` 开 `["raw", "embed", "unicode"]`；仅 komo-tools；dev profile 对 `djs-core` / `djs-libm` 设 `opt-level = 1` | codemode 的脚本引擎（2026-11-24 起取代 `monty` / `monty-types` / `monty-fs` / `num-bigint`，`docs/codemode.md` §2）：纯 `no_std` Rust 实现的 TypeScript / JavaScript 引擎，零第三方依赖（仅自研 `djs-libm` 与 `djs-lzrc`），无文件 / 网络 / env / 子进程，支持 `Goal::AsyncBody` + `typescript: true`、`Vm::from_bytes_trusted` 预编译快照复原、`fatal_out_of_memory = true` 硬内存上限与确定性 PRNG/时钟。替换后 `Cargo.lock` 净减 94 个包，`cargo tree -d` 重复根由 82 降至 64（`djs-core` 仅因同时作为 `djs-prelude` 的 build-dep 出现一条构建依赖项） |
| `rmcp` | `3.x`，`default-features = false, features = ["client", "transport-child-process", "transport-streamable-http-client-reqwest", "reqwest-tls-no-provider", "auth", "server"]`；仅 komo-tools | MCP 客户端（`docs/mcp.md`），官方 Rust SDK。HTTP 走工作区同一个 reqwest 0.13（rustls-no-provider），不开宏。`server`（2026-12-29，自带的 Outlook 服务器，`docs/mcp.md` §2.10）新拉 `schemars`、`schemars_derive`、`dyn-clone`、`serde_derive_internals`。`auth`（2026-10-14，`oauth = true` 的服务器，`docs/mcp.md` §2.1）新拉 `oauth2 5.0`（不开默认特性），它的 chrono / rand / url 等依赖图里已有，Cargo.lock 只多这一个包。新拉 `process-wrap`、`sse-stream`、`futures`，新增一条重复版本 `nix 0.31`（process-wrap；既有 0.29）。实测（2026-10-08，增量重编）：rmcp 2.8s + 构建脚本 0.3s + process-wrap / sse-stream 各 0.2–0.3s |
| `image` | `0.25`，`default-features = false, features = ["png", "jpeg", "gif", "webp"]`（不开 rayon / avif / exr / tiff）；仅 komo-tools | 给模型的图片超过 `IMAGE_LIMIT_BYTES` 时缩成 JPEG（`komo_tools::images::fit`，2026-11-26 起，取代原先「不引入 image」；komo 主要跑在 Linux 上，借 `sips` / ImageMagick 的写法在那里不可用）：解码、按 EXIF 方向摆正、透明铺白底、长边逐级缩短、重编码不带 EXIF。实测（2026-11-26，15 核，`cargo build` 冷编，独立 target 目录）：53.9s → 54.1s，CPU 总和 +7.5s，新包都与 turso 等并行、不在关键路径；最慢的是 `moxcms` 1.6s、`pxfm` 1.1s、`image` 1.0s。新增一条重复版本 `miniz_oxide 0.8`（`png 0.18` 直接依赖；既有 0.9 经 `flate2`） |
| `tantivy` / `zstd-sys`（经 `turso` 默认特性 `fts`） | **已做**：工作区的 `turso` 写 `default-features = false, features = ["mimalloc"]`；`toasty-driver-turso` 0.11 起上游自己对 `turso` 关了默认特性，原先 `vendor/toasty-driver-turso` 那份补丁（只改 manifest 里 `turso` 那几行）已删 | 实测（2026-09-16）：冷编 71.5s → 64.2s，编译单元 577 → 515，单元耗时总和 −36s CPU，`tantivy` / `zstd` / `lz4_flex` 从依赖树消失，少一条 C 工具链。墙钟只省 7s 是因为它们与 `aws-lc-sys` 并行、不在关键路径。功能零损失：turso 的 FTS 是索引方法，MVCC 直接拒绝。升级 toasty 时核对驱动对 `turso` 的版本与特性，CI 用 `cargo tree -e features -i turso` 断言只剩 `mimalloc`；见 `vendor/README.md` |

聊天渠道（`komo-channel` 与 `openlark` / `wechatbot` / `qrcode` 三个只为渠道存在的依赖、`vendor/wechatbot` 补丁）已于 2026-11-13 删除；发布与本地安装都只构建 `komo` 一个包（`cargo build --release --locked -p komo`）。`cargo tree -d` 的重复版本按引入它的依赖归因。

编码规则：

- 接缝上 `dyn`，不泛型：`Vec<Box<dyn Tool>>`、`Arc<dyn ModelStream>`、`Arc<dyn Storage>`。泛型执行器让每个组合单独实例化，编译时间和二进制都付账，而这里没有需要内联的热路径。
- 派生宏只用 `serde`、`toasty::Model`（store 内）、`clap::Parser`（bin 内）、`thiserror::Error`。不用 `strum`、`derive_more`、`bon`。
- 测试放在代码旁 `#[cfg(test)]`；跨 crate 需要的替身放在各 crate 的 `test-support` feature 后面，只作为 dev-dependency 启用。
- kernel 的 `lib.rs` 只有模块声明。
- 提交只经一条线：`durable.db` 的所有写都是 `Line` 上的提交闭包（`komo-store`），runtime / gateway 只见 `Storage` / `Tx` / `Engine::commit`；blob 的写入点（tool-output）在 store 的 `ToolOutputStore` 实现里。

```toml
[profile.dev.package."*"]
debug = "none"               # 第三方不带调试信息

[profile.dev]
debug = "line-tables-only"   # 自己的 crate 保留行号即可

[profile.release]
strip = "symbols"
lto = "thin"
codegen-units = 16
```

编译预算——第一阶段结束时在目标 Mac 与 Fedora 上各测一次并记入仓库，之后每个阶段重测；下面是初始预算，实测后校准：

| 场景 | 命令 | 初始预算 | 骨架实测（2026-09-16，Fedora） |
|---|---|---|---|
| 冷编 | `cargo build` | ≤ 60s（基线 65s：去掉 aws-lc、rusqlite、MCP、image；当时保留 ratatui 与三家渠道 SDK；两者都已删除） | 70.2s（8 核 / 11 GB；`--no-default-features --features feishu,telegram`——本机缺 `openssl-devel`，`wechat` 无法构建。关键路径 `zstd-sys` 构建脚本 10.5s → `tantivy` 14.6s → `turso_core` 26.8s → `turso_sync_*` → `toasty-driver-turso` 5.1s → `toasty` 3.3s → 四个 komo crate 0.4s。openlark 确实把 aws-lc 拉了回来：`aws-lc-sys` 构建脚本 32.4s，但并行不在关键路径上。三个渠道全关时 68.5s） |
| 改 runtime 一行 | `touch crates/komo-runtime/src/lib.rs && cargo check` | ≤ 5s | 0.34s（骨架为空，只验证扇出形状：runtime → gateway → bin） |
| 改 client 一行 | `touch crates/komo-client/src/tui/app/mod.rs && cargo check` | ≤ 5s；不得触发 gateway / runtime / store 重编 | 0.32s；只重检 komo-client 与 bin，gateway / runtime / store 未重编 |
| 改 store 一个模型 | `touch crates/komo-store/src/models/cron_job.rs && cargo check` | ≤ 12s（toasty 展开不可避免，但只影响 store 及以上） | 0.37s（骨架里还没有 toasty 模型，此数不代表展开成本） |
| 改 kernel 一个类型 | `cargo check` | 全量，允许 ≤ 20s；这是有意为之的代价 | 0.41s（六个 crate 全部重检，骨架为空） |
| `cargo test --workspace` | 增量 | ≤ 30s | — |

预算不达标时，先用 `--timings` 找关键路径，再决定拆 crate 或换依赖——不凭感觉拆。

**2026-10-15 codemode 换 Monty 的构建账**（本机 macOS，`cargo build --timings`，空 target 目录；测量时机器满载、别的 agent 在并行编译，墙钟不可比，只记事实，**预算文字不改**——60s 的基线早已超了，见 §14 的 2026-09-21 一条）：

- 编译单元 577 → 661（+84），`Cargo.lock` 583 → 647 个包（+64）。新增单元 CPU 合计 146.6s：`monty` 38.3s（在关键路径上，可与 `turso_core` 并行）、`ruff_python_ast` 10.0s、`object` 9.9s、`monty-types` 6.9s、`bitvec` 6.6s、`unicode-general-category` 构建脚本 5.5s、`itertools 0.15` 4.4s、`ruff_python_parser` 4.2s。
- 两次整体墙钟：带 monty 3m28s、基线 4m48s（后一次撞上别的构建，顺序也不同，**不能当结论**）。POC 在较安静时测到冷构建 98s → 111s（+13s）、release 冷构建约 +8 MB。
- `cargo tree -d` 新增的重复版本（基线 90 行 → 99 行），全部来自 monty 的依赖：`compact_str 0.10`（`ruff_python_ast`，ratatui 那边原本就有 0.9.1）、`itertools 0.15`（`ruff_python_literal`；原有 0.12 / 0.14）、`bit-set` / `bit-vec 0.8`（`fancy-regex`，Monty 的正则引擎）、`phf_shared 0.11.3` ×2 与 `rand 0.8.8` 的又一份特性集（`phf_generator` / `unicode_names2` 构建脚本）、`smallvec 1.16.1` 的另一份特性集。komo 自己直接依赖的包没有被挤成两份。升到 1.6.0（2026-11-20）又多出 `phf` / `phf_shared` / `phf_generator` 0.12（monty 打开了 `strum` 的 `phf` 特性，`unicode_names2` 仍要 0.11），`fancy-regex` 0.17 → 0.20、`sha2` 换成工作区已有的 0.11、新增 `sha1`（`hashlib`）；仍没有 komo 直接依赖的包被挤成两份。
- 2026-10-15 再加 `monty-fs`（脚本文件只读挂载）：`Cargo.lock` +10 个包（`monty-fs`、`cap-std`、`cap-primitives`、`ambient-authority`、`fs-set-times`、`io-extras`、`maybe-owned`、`rustix-linux-procfs`、`winx`，加两份 `io-lifetimes`）；`cargo tree -d` 99 → 101 行，新增的重复版本只有 `io-lifetimes 2.0.4` 与 `3.0.1`（`cap-primitives` / `io-extras` / `fs-set-times` 各取一个大版本，都来自 `monty-fs` 的 `cap-std`）。其余（`rustix` 等）与树里原有的同版本，没有再多出一份。


**2026-11-10 拆 runtime 的构建账**（本机 macOS M 系 10 核，`cargo build --timings`；测量时机器被别的进程占满，
load average 11–40，绝对数只能看相对。拆分前用 `git archive 1f36bdea` 导出的同一棵树、各自独立的 target 目录，
前后交替各跑两次）：

- 冷编（空 target，`cargo build`）：拆前 227.0s / 250.8s，拆后 226.8s / 250.3s——**整体墙钟没有可见差别**，关键路径
  仍是 `turso_core` → store → … → gateway → bin，这一段由第三方依赖与机器负载决定。komo 自己的单元：拆前 runtime
  37.1s / 17.5s、gateway 36.1s / 23.1s；拆后 llm 14.3 / 17.9s、config 9.6 / 9.4s、tools 29.9 / 13.4s（这三个在 store 之前
  与 turso 并行编完）、memory 7.8 / 5.4s、runtime 11.2 / 7.5s、gateway 31.9 / 30.7s。
- 改 llm 一行（`sse.rs` 插一条无用语句）后 `cargo build`：拆前 20.9s / 32.1s，拆后 15.6s / 23.5s（llm → memory / config /
  tools → runtime → gateway 依次重编，每个都小；bin 链接 4–7s 两边一样）。
- 同一改动后 `cargo test -p <所在 crate>`：编测试目标拆前（komo-runtime）11.8s / 16.6s，拆后（komo-llm）2.4s / 3.1s；
  跑测试拆前 905 条约 19–23s，拆后 163 条约 2–3s。
- `cargo tree -d`：没有新的重复版本（少了 toml 一族同版本按特性分开的四行）。全量 `cargo test --workspace`
  2597 通过 / 0 失败 / 12 忽略，与拆前相同。

**2026-11-24 codemode 由 Monty 换 djs 的构建账**（本机 macOS，`cargo build --timings`）：

- `Cargo.lock` 包数 **567 → 473（−94 个包）**：移除 `monty`、`monty-types`、`monty-fs`、`num-bigint` 及 ruff / `cap-std` / `fancy-regex` / `unicode_names2` 等整条依赖链，新增 `djs-core` / `djs-prelude` / `djs-libm` / `djs-lzrc` 共 4 个纯 Rust 包（0 第三方依赖）。
- `cargo tree -d` 重复根 **82 → 64（−18）**：彻底消除了 `jiff 0.2` / `jiff-core 0.1`、`io-lifetimes 2.0/3.0`、`phf* 0.11/0.12`、`itertools 0.15`、`hashbrown 0.16`、`unicode-width 0.1`、`bit-set` / `bit-vec 0.8` 等重复版本；`djs-core` 仅因 `djs-prelude` 的 build script 在 `[build-dependencies]` 里多出现一条。
- 增量 dev `cargo build --timings` **29.92s**（`komo-tools` 3.03s，报告 `cargo-timing-20261124T104535881Z-ce4345f6994bcbbc.html`）。全量 `cargo test --workspace --no-fail-fast` **2205 通过 / 0 失败 / 11 忽略**（`komo-kernel --features ts` 398 通过）。

**2026-11-30 Gateway 共享服务提取**：本机 macOS 执行 `cargo build --locked --offline --timings` 成功，Cargo 报 **2m 16s**（复用依赖缓存，同一 target 的 workspace 测试也在执行）。报告位于 `target/cargo-timings/cargo-timing-20261130T122610706Z-14e82b29dd00db58.html`。

**2026-12-13 生成恢复和工作记忆。** 本机 macOS 复用依赖缓存，`cargo build --locked --timings` 耗时 37.92 秒。报告在 `target/cargo-timings/cargo-timing-20261212T235630780Z-fb1376ab185a3c22.html`。

**2026-12-18 架构调整前的基线**（`f515ce9d`，本机 macOS Apple M5 10 核，rustc 1.100.0；独立的空 target 目录冷编 `cargo build --workspace --timings`；测量时机器 load average 约 13，别的进程在跑，绝对数偏大，只作前后对照用）：

- 冷编墙钟 **109.1s**（CPU 合计 user 368.7s + sys 41.3s），534 个编译单元，`Cargo.lock` 488 个包。
- 关键路径：`turso_core` 36.8s → `turso_sdk_kit` / `turso_sync_sdk_kit` → `toasty-driver-turso` 4.7s → `toasty` 2.9s → `komo-store` 8.8s → `komo-runtime` 5.2s → `komo-gateway` 23.5s → `komo`（bin）9.1s。gateway 是 komo 自己最贵的单元，也是关键路径上最后一个库。
- komo 各 crate 单元耗时：kernel 27.2s（与 `turso_core` 并行，不在关键路径上）、gateway 23.5s、bin 9.1s、store 8.8s、llm 5.9s、tools 5.5s、runtime 5.2s、config 3.7s、client 2.9s、agent 1.7s、items 1.2s。第三方最贵的是 `turso_core` 36.8s、`djs-core` 26.3s、`rmcp` 14.3s。
- 增量 `cargo check --workspace`（同一 target，`touch` 后）：runtime `lib.rs` 2.6s、gateway `lib.rs` 1.7s、kernel `lib.rs` 4.2s。

**2026-12-20 9-crate 收敛后重测**（`7a11606d`，`docs/crate.md` 步骤 1–6 全部完成后；本机 macOS Apple M5 Pro 15 核，rustc 1.100.0；独立空 target `/tmp/komo-bench-target` 冷编 `cargo build --workspace --timings`；测量时机器 load average 2.0–2.8，负载与核心数低于/多于 2026-12-18 基线，**绝对墙钟不可直接等比比较**，重在看关键路径结构与各 crate 占比）：

- 冷编墙钟 **53.31s**，532 个编译单元，`Cargo.lock` 486 个包（均较基线少 2）。
- 关键路径：`turso_core` 14.07s → `turso_sdk_kit` 0.97s → `turso_sync_sdk_kit` 0.91s → `turso` 0.24s → `toasty-driver-turso` 3.82s → `toasty` 2.15s → `komo-store` 7.13s → `komo-app` 9.58s → `komo-gateway` 7.64s → `komo`（bin）1.86s。**结构变化**：步骤 6 去掉 `komo-runtime` → `komo-store` 生产依赖后，`komo-runtime`（4.62s）不再卡在 `turso` / `toasty` 后面，改为与 `turso_core` 并行编完（18.37s–22.99s，先于 `toasty-driver-turso` 结束）。
- komo 各 crate 单元耗时：app 9.58s、kernel 7.64s（并行）、gateway 7.64s、store 7.13s、runtime 4.62s（并行）、tools 2.99s（并行）、bin 1.86s、llm 1.39s（并行）、client 0.73s（并行）。第三方最贵的是 `turso_core` 14.07s、`djs-core` 8.00s / 7.76s、`rmcp` 3.91s、`toasty-driver-turso` 3.82s。
- 增量 `cargo check --workspace`（同一 target，`touch` 后）：`komo-runtime` `lib.rs` **1.43s**（重检 runtime / app / gateway / bin）、`komo-app` `lib.rs` **1.09s**（重检 app / gateway / bin）、`komo-gateway` `lib.rs` **0.55s**（仅重检 gateway / bin）、`komo-kernel` `lib.rs` **2.78s**（全量 9 个 crate）。只改接入层 handler 时增量 check 最快。

### 13.5 trait 边界

一个 trait 只在两种情况下存在：**有第二个实现**（生产之外还有测试替身，或有多个后端），或**要做编译防火墙**（上层依赖 trait 就够，不需要看到 toasty / reqwest / axum 类型）。其余组件是具体类型，直接构造、直接测；不为"以后可能换"预留 trait。所有 trait 定义在 kernel，实现散布在 store / runtime / gateway。接缝上一律 `Arc<dyn Trait>` / `Box<dyn Trait>`，异步 trait 用 `async_trait`（对象安全，一次堆分配相对模型往返可忽略）。

| trait | 生产实现 | 测试实现 | 为什么是 trait |
|---|---|---|---|
| `Storage` | `TursoStorage`（store，`Line` 串行提交 + 读连接）：entry / task / submission / document / session 的整笔原子提交与按条件扫描 | 内存实现（kernel `durable/memory.rs`），两个实现跑同一套 conformance 用例 | Engine / harness 的唯一存储入口；让 loop、引擎与恢复的测试不碰文件与 Turso |
| `ToolOutputStore` | 文件流式写入 + 原子发布（store） | 内存 | 子进程 stdout/stderr 流式落盘，`bash` 测试需要替身 |
| `ModelStream` | 每家 provider 一个无状态适配器 + `RoutingStream`（runtime） | 脚本化 stream（`FakeLlm` / `DriverStream`） | 一次请求给完整 context、返回一条 assistant 消息；主模型调用的唯一接缝 |
| `CronRepo` | toasty（store） | 内存 | 调度器 + CLI + Gateway API |
| `MemoryRepo` | toasty + `memory_terms`（store） | 内存 | `MemoryManager` 的全部状态读写；召回排序逻辑要在无数据库下测 |
| `LlmClient` / `TurnDriver` | 每种协议一个适配器（runtime） | 脚本化 driver | 记忆模型、标题 / 摘要等**辅助模型调用**（一次往返）；只有 harness 的 loop 走 `ModelStream` |
| `EmbeddingClient` | OpenAI-compatible / Ollama（runtime） | 固定向量 | 空间指纹与维度校验要在无网络下测 |
| `Tool` | 6 个（runtime） | — | §4 已定；executor 只认 trait |
| `Clock` | 系统时钟 | 可拨时钟 | Cron 到期、`valid_until`、重试退避全部依赖时间 |
| `ZoneResolver` | tzdb 实现（runtime，W3 选 crate） | `ScriptedZoneResolver`（可编脚本的假时区）/ `FixedOffsetZone`（降级） | §10 的夏令时两条规则要在无 tzdb 下测；kernel 不带时区数据库 |

不是 trait 的东西：`Harness`（loop）、`ToolExecutor`、`Engine`（Task 引擎与恢复）、`MemoryManager`、`SkillRegistry`——各只有一个实现，依赖上表的 trait 就可测。**Intervention 不需要 `Approver` trait**：清单（§7.5）是 faulted 任务上的查询，没有需要注入的第二实现。Telegram / WeChat / 飞书的 `/answer`、TUI 的待处理清单、CLI 子命令都打到 `POST /v1/interventions/{handle}/answer`；faulted 任务可答的结论只有 `abandon`（记在 `komo.interventions.ack`），崩溃循环保护停住的任务另有 `resolve`（§7.5）。渠道之间的差别只在渲染（§11.3），不在决策。（2026-10-11 之前这里还有 `Policy` trait 与 `ApprovalRepo`，随 Policy 删掉，§7。）

关键签名（接口示意，辅助类型省略；`Tool` 见 §4）：

```rust
/// 存储接缝（kernel `durable/storage.rs`）：一次 `commit` 原子覆盖一批 `StorageWrite`
/// （entry / task / submission / document / session / conversation 的写），返回提交序号；
/// `commit_progress` 是显式的"只写进度"提交（不 fsync，§8.2）。读不经过提交线。
#[async_trait]
pub trait Storage: Send + Sync {
    async fn commit(&self, writes: &[StorageWrite]) -> StorageResult<Seq>;
    async fn commit_progress(&self, writes: &[StorageWrite]) -> StorageResult<Seq>;
    /// 全局单调数字 ID（`mintId`，线内计数器 + `durable_meta.max_id` 高水位，§8.1）。
    async fn mint_id(&self) -> StorageResult<u64>;
    async fn entry(&self, id: EntryId) -> StorageResult<Option<StoredEntry>>;
    async fn scan_entries(&self, query: EntryQuery, /* … */) -> StorageResult<Page<StoredEntry>>;
    async fn task(&self, id: TaskId) -> StorageResult<Option<TaskRecord>>;
    async fn submission_by_request(&self, conversation: ConversationId, request_id: &str) -> StorageResult<Option<SubmissionRecord>>;
    async fn find_document(&self, address: &DocumentAddress) -> StorageResult<Option<DocumentRecord>>;
    async fn session(&self, id: &str) -> StorageResult<Option<SessionRecord>>;
    // conversation / scan_conversations / scan_tasks / scan_submissions / scan_documents / scan_sessions …
    async fn close(&self) -> StorageResult<()>;
}

#[async_trait]
pub trait ToolOutputStore: Send + Sync {
    /// 为一次尝试打开流式写入器（stdout/stderr 写 .partial）。上一个进程留下的 .partial 由它接管。
    async fn begin(&self, attempt: &AttemptRef) -> Result<Box<dyn OutputWriter>, StoreError>;
    /// 收齐后同步、原子写 output.json，返回带路径、大小、哈希的引用。
    async fn publish(&self, writer: Box<dyn OutputWriter>, result: ToolResultBody) -> Result<PublishedOutput, StoreError>;
    /// 按引用读取并校验哈希；不匹配返回 Corrupt，不返回内容。
    async fn open(&self, output: &OutputRef) -> Result<VerifiedOutput, StoreError>;
    /// 一次被打断的尝试留下的部分输出，各取末尾至多 tail_bytes（§8.6 的中断结果用）。只读。
    async fn interrupted(&self, attempt: &AttemptRef, tail_bytes: usize) -> Result<InterruptedOutput, StoreError>;
}

/// 主模型的唯一接缝（`komo-llm/src/model_stream.rs`）：无状态，每次给完整 context。
/// `progress` 收节流前的部分回复；返回完整的一条 assistant 消息（含 provider 回放用的块）。
#[async_trait]
pub trait ModelStream: Send + Sync {
    async fn stream(
        &self,
        request: &ModelRequest<'_>,
        progress: &mut (dyn for<'m> FnMut(&'m AssistantMessage) + Send),
    ) -> Result<AssistantMessage, LlmError>;
}

/// 辅助模型调用（记忆提取与整理、标题、分支摘要）仍用 `LlmClient`，一个 driver 做一次往返；
/// harness 的 loop 不经它（D5 决定 14）。
#[async_trait]
pub trait LlmClient: Send + Sync {
    async fn begin_turn(&self, req: TurnRequest) -> Result<Box<dyn TurnDriver>, LlmError>;
}

#[async_trait]
pub trait TurnDriver: Send {
    async fn next(&mut self, input: RoundInput) -> Result<Round, LlmError>;
    fn usage(&self) -> TokenUsage;
}

#[async_trait]
pub trait EmbeddingClient: Send + Sync {
    /// §9.5 的空间指纹；凭证不进入。
    fn space(&self) -> &EmbeddingSpace;
    async fn embed(&self, kind: InputKind, texts: &[String]) -> Result<Vec<Vector>, EmbedError>;
}

/// kernel 不查 tzdb；两个方向都要，cron 的搜索两头都走。
pub trait ZoneResolver: Send + Sync {
    fn resolve(&self, zone: &str, local: jiff::civil::DateTime) -> Result<ZoneResolution, ZoneError>; // Single / Ambiguous(早, 晚) / Gap
    fn offset_at(&self, zone: &str, instant: jiff::Timestamp) -> Result<jiff::tz::Offset, ZoneError>;
}

// `Channel` / `Inbound` / `Notifier`（飞书、Telegram、WeChat 渠道的入站与主动投递）已于 2026-11-13 随聊天渠道删除（§11），
// kernel 里不再有这三个 trait。

pub trait Clock: Send + Sync {
    fn now(&self) -> jiff::Timestamp;
}
```

**W3 落地后的契约修订**（2026-09-16；实现见 `crates/komo-kernel/src/traits.rs`，与上面的示意不一致时以代码为准）：

- `Tool::execute(&self, plan: ExecutionPlan, ctx: &ToolContext, sink: &mut dyn OutputWriter)`（2026-10-11 起按值收 `ExecutionPlan`，此前是 `ApprovedPlan`）：工具**借用**本次尝试的流式写入器，发布仍在工具任务手里（§8.5 的下一步）。
- `CronRepo::advance(&self, id, next_run_at, status, last_error)`：推进槽位**不递增版本**：版本只在定义变了时才变（当初的理由是不作废绑定该 Job 的授权，授权 2026-10-11 删掉）。
- `StoreError::VersionConflict` + `From<StoreError> for RepoError`：`aux.db` 的仓库事务闭包只有一条错误通道。
- protocol：`ManualCronRunRequest`（2026-11-14 随 `/v1/cron` 删除）、`BoundaryRequest`、`MemoryScope` 的 `Display` / `FromStr`（`personal` | `project:<id>` | `environment:<id>`）、`GET /v1/models` → `ModelsResponse`、`GET /v1/config/check`、`POST /v1/config/reload`、`SseEvent::AssistantDelta`（**只在 SSE 上，不落库**：由 `komo.live` 节流提交的部分回复与上次发出的比较后给后缀；assistant entry 仍是一次完整回复）。§13.1 的接口表相应多这三个端点。
- 旧的 `Ledger` / `RunQueue`（预留 → JSONL → 数据库的串行写入口、领取代次与租约）已随存储重写移除，由 `Storage` + `Line`（§8.2）取代。

### 13.6 安装与升级

发布产物由 `.github/workflows/release.yml` 在 `v*` 标签上构建，四个平台各一个包：`komo-darwin-arm64.tar.gz`、`komo-darwin-amd64.tar.gz`、`komo-linux-amd64.tar.gz`、`komo-linux-arm64.tar.gz`，外加一份共用的 `SHA256SUMS`（`sha256sum` 的默认两列格式）。**包内是 `komo`、内置 Tailscale 用的 `komo-tailscale`（§13.1，装在 `komo` 旁边；旧版本的包没有它就不动现有的），外加网页壳目录 `web/`**（2026-11-13 之前还有三个 `komo-channel-*` 插件，随聊天渠道删除）（`pnpm build` 的静态产物 `apps/client/dist/client`，`release.yml` 在每个平台的作业里构建；`install.sh` 与 `komo update` 把它解到 `komo-web/<代次>/`，`<安装目录>/web` 是指向它的符号链接，整份靠一次 `rename` 换上，旧一代随后清掉；旧版本的包没有 `web/` 就不动现有的）。Gateway 的 `[web] dir` 没配时读二进制旁的 `web/`。linux 包在 Ubuntu 22.04 上原生构建（ring 与 mimalloc 编 C，不走交叉编译），glibc 下限因此是 2.35；darwin 两个架构都在 arm64 runner 上出。

装与升级是同一条约定的两个入口：`scripts/install.sh`（`curl -fsSL …/main/scripts/install.sh | bash`，认平台 → 问 `releases/latest` 或 `KOMO_VERSION` → 下包与 `SHA256SUMS` → `shasum`/`sha256sum` 核对 → `tar -xzf` → 落到 `komo.new` 再 `mv -f`；默认装到 `~/.local/bin`，不用 sudo，`--prefix` / `KOMO_INSTALL_DIR` 可改——2026-09-24 起，原来是 `/usr/local/bin`）和 `komo update`（§3，用 Rust 自己走一遍同一套名字与校验，`crates/komo/src/update.rs`）。仓库名、资产名、校验和文件名与包里的 `komo-tailscale`、`web/` 三处必须一致：那两个文件加 `release.yml`。

`komo update` 的顺序是**下载 → 校验 sha256 → 白名单解出 `komo`、`komo-tailscale` 与 `web/`（只认普通文件与目录，路径不许 `..`；包里别的成员一律跳过） → 试跑 `komo --version` → 准备网页壳和 `komo-tailscale` → 同目录 `rename` 主程序**。更新是装着的旧版本在做：从还不认识 `komo-tailscale` 的版本更新过来时它不会被装上，要用 `install.sh` 装一次。`komo-tailscale` 由 `scripts/build-tailscale.sh` 编（不用 cgo，可以交叉编译；机器上没有 Go 1.27 时从 Go 官方的模块代理下一份固定版本、核对 sha256，不装进系统），`install-local.sh` 与 `release.yml` 都走它。已有安装目录里旧版本留下的 `komo-plugins/` 不再有人读，也不清理，可以手工删掉。三条不变量：

1. **换上去是最后一步，而且是一次 `rename`**。中途任何一步失败（校验和不对、包坏了、试跑不过），现在装着的那个 komo 一个字节都没动；临时文件与目标同目录，跨文件系统的 rename 会退化成复制。自我更新唯一不可接受的结局不是"没更新成"，是"更新成一个跑不起来的东西"。
2. **试跑要求新二进制自报的版本就是标签版本**。glibc 太旧、架构不对、包被改过都在这一步挡下来。这条同时把发布流程绑住了：标签与 `[workspace.package].version` 不一致的包会被拒收，所以 `release.yml` 里那个 `guard` 作业是这条不变量的另一半，不是可选项。
3. **只换磁盘上那份，不碰在跑的进程**。发现文件里核对得上一个在跑的 Gateway 时就打印 `komo gateway restart`，**不替操作者重启**：重启会打断正在跑的 Run，那不该由一条更新命令决定。

只报告，不降级：装着的比最新发布新（源码构建的开发机、或者刚回滚过）时只说一句"发布的比它旧"，什么都不做。

**从本地源码装**是第三个入口：`scripts/install-local.sh [--prefix DIR] [--no-restart]`——`cargo build --release --locked -p komo`、→ 试跑 `--version` → 复制成 `komo.new` 再 `mv -f`（旧的留 `komo.bak`）→ `komo gateway restart`。与 `komo update` 的第 3 条不变量不同，它**替操作者重启**：会跑它的人就是在本机改 komo 的人，装完不重启等于没装（实测会话里每次"本地重新安装"都以手动重启收尾）；在 komo 的 bash 工具里跑时重启照常推迟到这条命令的结果记进会话之后，声明了 `resume_after_restart` 的监听重启后自动重挂（`docs/monitor.md` §5）。在 git worktree 里跑、且没设 `CARGO_TARGET_DIR` 时共用主检出的 `target/`：实测（2026-10-14）在新 worktree 里冷编 release 用了 659 秒，而依赖本来可以共用。

**装机并重启（系统级 systemd 服务）**：`scripts/install-and-restart.sh [--label 标签] [--check '<新文字>'] [--no-web]`——备份二进制、web 链接与网页目录到 `~/komo-backup-<时间>-<标签>/` → `install-local.sh --no-restart` → `sudo -n systemd-run --collect` 起临时单元重启 `komo-gateway`，轮询 `http://127.0.0.1:7777/` 到 200 写 `RESTART_OK`，不到 200 就换回备份再重启、写 `ROLLED_BACK` → 核对 is-active、网页、`cmp` 二进制、journalctl 无 panic / ERROR，打印结论和回滚命令。换二进制和重启在同一流程里（codemode 协议号可能变）。重启与核对整段在临时单元里跑完（以当前用户身份跑备份里那份脚本的 `--finish`；Gateway 单元是 `KillMode=control-group`，setsid 逃不出它的 cgroup，临时单元可以），结论写进 `<备份目录>/result`（`RESULT=OK|PROBLEM|ROLLED_BACK|ROLLBACK_OK|ROLLBACK_FAILED` + 核对明细）。安装锁（`~/.local/state/komo/install.lock` 的 flock 护住 `install.owner`：pid 或临时单元还活着就算占着）让第二个安装默认报错退出、`--queue` 时排队等前一个连重启带核对做完，不会半途互相重启。不在 komo 里跑时前台等 `result`；在 komo 的 bash 里跑时打印 `--wait <备份目录>` 后立刻返回，重启后跑那条命令等结论；`--wait` / `--verify` 不给目录时用最近一份备份；`--rollback <备份目录>` 换回备份（同样拿锁、交给临时单元）。用户级单元照旧交给 `install-local.sh` 重启。

已核实（2026-09-20，本机 macOS arm64）：`install.sh --prefix` 走真实 `v0.0.2` 发布包，核对与安装都通过，包内成员名就是 `komo`；`komo update` 打真实 `api.github.com`，正确判定"发布的比它旧"并停在原地；`update.rs` 的下载 → 校验 → 解包三段用真实 `v0.0.2` 资产生跑过一遍——`SHA256SUMS` 认得、GNU tar 打的包解得出来（50318240 字节，与 `install.sh` 装出来的那份一致），试跑按预期拒收了标签对不上的那个包（`v0.0.2` 的二进制自报 `0.1.0+00b23c6`，正是上面第 2 条要挡的形状）。发布流程自身（四平台构建 + 校验和 + provenance + 发布）要等 v0.8 的第一个 `v*` 标签才会真跑一次。

## 14. 实现顺序与验收

**主会话空闲压缩与后台命令。** 本机 macOS 复用依赖缓存，`cargo build --locked --timings` 用时 32.99 秒。`cargo test --workspace --no-fail-fast` 通过 2,131 项，忽略 10 项。脚本模型和真实存储验证了空闲边界、后续请求的摘要与近期原文、新输入中断摘要、失败重启去重。真实子进程验证了事项等待重放、即时退出、失败唤醒和静默登记。浏览器用模拟数据在 1200 和 390 像素宽度验证了用量面板、停止确认与取消。实际首字延迟和压缩成本仍需在部署后测量。

**2026-10-30 渠道插件拆分验证（本机 macOS）**：渠道全部集中到 `komo-channel`，产出三个独立插件程序；Gateway 只依赖默认关闭平台 feature 的公共协议。`cargo test --workspace --offline --config build.incremental=false`：**2516 passed / 0 failed / 12 ignored**（35 个测试目标，保留既有跳过项）。包括真实 fixture 子进程的双向调用、崩溃、协议不兼容、宿主来源校验、并发重载不产生双消费者，以及自定义渠道配置、凭证指纹和登录引导。`cargo tree -p komo --edges normal` 不含 openlark / wechatbot / qrcode；Cargo.lock 外部包版本集合没有增删。CLI 的 `channel --help`、主程序版本和三个插件的 `--describe` 已本地运行，未连接真实平台。收尾修正插件连接错误的分类后，宿主桥接 2 项回归再次通过；最终核心构建无警告。

构建账：关闭增量缓存，分别运行 `cargo build -p komo --timings --offline --config build.incremental=false` 与 `cargo build -p komo-channel --features feishu,telegram,wechat --timings --offline --config build.incremental=false`；最后核心增量 **24.96s**，插件正常依赖图构建 **70.7s**。报告分别为 `target/cargo-timings/cargo-timing-20261030T031918358Z-cad003b0e67e15b9.html`、`target/cargo-timings/cargo-timing-20261030T031047585Z-cad003b0e67e15b9.html`。这些结果复用了第三方缓存，**不是冷编基线，不据此认定 60s 预算通过**。完整安装、Linux 分发和三个真实账号的收发仍需真机验收；本轮没有安装、发布或重启运行中的 Gateway。

**TUI 空闲 CPU 验收（2026-10-21）**：`next_stream` 原先每次等待都 clone 连接状态的 `watch::Receiver`，只推进临时副本的已读版本；SSE 连上后，同一次状态变化会反复唤醒驱动并重绘。现在帧与状态在 `SseHandle::next` 中等待，句柄持有状态游标，并以 `borrow_and_update` 消费变化。回归测试：`tui::tests::idle_sse_state_is_consumed_once` 在修复前失败、修复后通过（收到一次已连接后，两次被时钟取消的等待均保持挂起）；`sse::tests::updates_deliver_reconnections_frames_and_the_end` 覆盖连接、重连、恢复、事件帧和订阅结束。`cargo test --workspace`：2096 通过、8 忽略、0 失败。隔离假 Gateway 的空会话、120×40 PTY、各测 3 秒：已安装 release 为 2.77 秒 CPU / 3.015 秒墙钟（91.9%），修复后的 dev 构建为 0.03 秒 CPU / 3.000 秒墙钟（1.0%）。真实会话的旧进程尚未更新。增量 `cargo build --timings`：7.73 秒，只重编 `komo-client` 与 `komo`；报告在 `target/cargo-timings/cargo-timing-20261021T020540806Z-cad003b0e67e15b9.html`。

| 阶段 | 交付 | 验证 |
|---|---|---|
| 1. 进程与会话骨架 | 六个 crate 骨架（§13.4）；komo、Gateway 自动启动、HTTP/SSE；`komo-store`：Turso 连接、`ensure_schema` + DDL 对齐测试、`with_write_retry`、统一 Session 目录与状态索引；`komo-client`：HTTP/SSE 客户端与 TUI 骨架；**编译预算首次测量** | 多个 CLI 同时启动仅产生一个实例；断线后能查看原会话；两个写入器对不同 Session 并发提交不互相阻塞，对同一行冲突时一方重试成功且只应用一次；DDL 对齐测试挂掉能定位到列；改 client 一行不重编 gateway；保存一份合法的 config.toml 后 `komo doctor` 一秒内显示新 mtime 已生效，保存一份非法的则旧配置继续生效且 home chat / 日志有具体错误 |
| 2. AgentLoop 与执行 | 模型往返、执行计划、`prepare` → `start_call` → `execute`；`Ledger`；loop 用 `MemLedger` + 脚本化 `TurnDriver` 测（2026-10-11 之前这一阶段还有 Policy、Allow/Ask/Deny、审批持久化与 `ApprovedPlan` 类型状态，§7） | `start_call` 返回之前没有副作用；同一轮的两条只读调用同时在飞（`read` / `rg`），写是屏障、取消要收齐已在飞的那些（§6）；**不在本次运行能力面里的工具，模型拼出名字也执行不了**，而交给模型的 schema 与执行时的表来自同一份（§4）；**`write` / `edit`（含 `then_run` 的改动那一步）写数据目录下的 `sessions/`、`state.db*`、`runtime/`、`.env` 在 `prepare` 被拒**，结果 `denied`、理由点名路径，账上有结果不悬着（§7.2） |
| 3. 六个工具 | 文件、搜索、进程、codemode 与输出处理（`python` 工具与 Python 环境 2026-10-15 删除，§4）；重放策略声明（`Tool::replay`，默认 unsafe，§8.6） | 文件版本冲突可见；取消停止子进程；未知工具无法调用；`rg` 是只读计划（可并发、codemode 可调），且它不依赖机器上装没装 `rg` |
| 4. 聊天入口（飞书 + Telegram + WeChat） | `Channel` / `Inbound` / `Notifier`、Dispatcher、`allow_from` / `home_chat` / `allow_tenant` 配置与 `/id`、`deliveries`、介入通知渲染、飞书 Run 回复卡片、`komo channel probe` | 同一 `event_id` / `update_id` / `msg_id` 重发只产生一个 Run，同一条介入被答两次第二次得到「已决定」；不在 `allow_from` 的发送者被拒且不留记录，`/id` 对其仍可用；把发送者加进 `allow_from` 并保存后，不重启 Gateway 其下一条消息即进入 Run；`/answer` 重发只答一次；来源会话与 home chat 都收到介入通知且第二个答复得到"已决定"；`/approve`、`y` 不是命令；Gateway 重启后 pending 投递补发一次，老库里 `approval_request` / `approval_settled` 的 pending 行被跳过而不卡住补发；飞书 ws 断线重连不丢事件也不重跑 Run；微信在用户未发消息前 `Deferred`，发消息后先收到积压的介入通知 |
| 5. 自动恢复与 resume | 持久队列、启动扫描、领取去重（`RunQueue` 条件更新 + 代次，`toasty::sql`）、检查点、调用核对与子进程回收；恢复决策表在 kernel 里是纯函数 | 重启自动接续原 Run；已完成动作不重放；未知效果不盲目重试；两个执行者并发 `claim` 同一 Run 只有一个成功；决策表对 §8.4 每一行有一个单元测试；重启后等待中的介入仍能在手机上 `/answer`；**旧数据照常起来**：带 `approval.*` 事件的旧会话能加载、回放与续聊（那些事件按未知事件解码），停在 `waiting + approval` 的旧 Run 在 Gateway 启动后按"批准"续跑、那次调用只执行一次，老库里多出来的 `approval_requests` / `policy_grants` 表不妨碍启动（§7.4） |
| 6. Skills | `SkillRegistry`、目录行门控、`read` 只读根（toolbox 已于 2026-10-15 删除，§5.3） | 新增 SKILL.md 无需重启即被 `komo skills list` 看到；`requires_tools` 不满足时不出现在提示里但仍可 inspect |
| 7. Cron | 持久调度、去重、重叠处理、人工接手 | 重启不重复创建同次触发；命令 Job 触发时直接执行、全程零模型请求，`cron add` 不签任何授权；Cron Run 的介入在聊天里 `/answer` 后继续，不获得交互操作者身份 |
| 8. 模型配置与 Memory | 独立记忆 / 向量模型、effort 校验、自动提取、混合召回（`memory_terms` + 向量）与遗忘 | 不串用模型配置；推断不自行确认；过期或遗忘内容不召回；重建可恢复 |
| 9. 场景与双平台验收 | 真实代码仓库、测试 HA 设备、Memos 主动记录；编译预算复测 | 两平台独立运行；记录从 Memos 找回；代码交付含验证证据；冷编与增量编译在预算内，或有记录在案的偏差原因 |
| 10. 生命周期与对账 | Session 的 `closing → deleted → purged`（§8.10）、Intervention 统一清单与四种结论（§7.5）、reconcile 的三条判定与领取守卫（§8.9） | **逻辑删除可靠**：`delete` 之后新输入被拒、未完成 Run 各写一条明确取消、内容一个字节没动；`purge` 在引用未处置时 409 并列出要先处理什么；`purged` 之后没有任何路径再创建那个目录。**清单堵死漏网**：`intervention list` 为空而会话被挡住这种组合构造不出来——"挡队"与"进清单"同源，且每一条 `waiting + intervention` 都在清单里（旧的 `waiting + approval` 不进清单，启动时按 §7.4 续跑）。**orphan 自动 reconcile**：目录被手工删掉而状态不是 `purged` → 对账报出来且 Run 不被领走（不出现"按空上下文执行一轮"）；handler 任务 panic 留下的 `running`（租约过期 + 存活判定）被回收；无法确认旧执行结束的那条停成清单里的一条 |
| D5 新存储接入 gateway（**2026-10-25**，`docs/storage-durable-d5.md`） | 生产默认 Durable（`durable.db` + `aux.db`，不再开 `state.db`）；读连接池 | **本机真模型冒烟通过**（release 二进制、临时数据目录、监听 17788、magpie）：新建会话得到真实回复；`/tree` 见分支；编辑历史输入成分支；`komo session export` 11 行 pi v3；停 Gateway 再起后会话 / 树 / 当前位置都在、能接着对话；`doctor`、`config check`、命令型 cron、`session delete` / `purge` 正常；`cargo test --workspace --no-fail-fast` 全绿（2982 通过 / 0 失败 / 11 ignored） |
| D7 之后的 P1 存储优化（**2026-10-26**，`docs/storage-durable-perf.md`） | 上下文范围读取与 conversation 增量缓存；全历史缓存账续折；macOS 写连接启用 fullfsync | **2293 测试通过 / 0 失败 / 12 忽略**；随机 edits / head / fork / cutoff 与全量推导等价；一万条历史的扫描暂停时，另一会话仍能提交；fullfsync 的 P50 3.967 ms、P95 4.164 ms（1000 次真盘单行事务）；dev 增量 `cargo build --timings` 33.33 秒。具体口径与后续范围见 `docs/storage-durable.md` §10.1 / §13.4 |
| codemode 嵌套 bash（**2026-10-26**，`docs/codemode-bash.md`） | 脚本调用 bash；嵌套 live 槽位与 probe；bash 正文采用有界尾部视图，原始流留在 blob | **2305 测试通过 / 0 失败 / 12 忽略**，新增 12 条；真 worker 的非零退出往返、真 Gateway 在脚本里 `read` 完整 artifact 通过；重启、取消、旧格式与宿主超时覆盖。dev 增量 `cargo build --timings` 18.55 秒，详细口径见 `docs/storage-durable.md` §13.5 |

存储的基本约束（§8.5 的写入顺序、§7.2 的硬限制）从第二阶段开始贯穿全部工具，不能在所有功能完成后才补。

**Session 树验收（2026-10-23，§8.11，详见 `docs/session-tree.md`）**：以下全部走真实 `service::start`、真实 HTTP 与 state.db / JSONL，模型是脚本化替身；`cargo test --workspace --no-fail-fast` 全部通过。① 编辑第一条输入后新输入成为兄弟分支，模型请求里只有新路径、没有旧分支（`navigating_and_editing_an_input_creates_a_sibling_that_alone_reaches_the_model`）；② Gateway 重启后两条分支都在、位置 = 最后写入的 entry，之后的请求仍只带当前路径（`a_branch_and_its_current_position_survive_a_gateway_restart`）；③ 有未结束 Run 时 `navigate` / `compact` / `name` / `fork` 一律 409（`tree_changes_are_refused_while_a_run_is_unfinished`）；④ clone 之后对源会话 `delete` + `purge`，新会话仍能读历史、产物，且不带任何可执行 Run（`cloned_messages_and_artifacts_survive_source_purge_without_copying_executable_runs`）；⑤ 旧格式会话（无头、v:1）只读浏览后文件逐字节不变，继续对话后旧字节原样是前缀、旧上下文进模型、新记录 `v:2` 且无 `seq`（`a_pre_tree_session_is_browsable_without_rewriting_and_continues_in_the_same_tree`）；⑥ 分支摘要与手动压缩的模型输入是 pi 形状的序列化对话，不含 entry 字段名，只含被放弃的那一段（`summaries_and_compaction_are_entries_on_the_new_path`、`a_serialized_conversation_truncates_tool_results_and_skips_thinking`）；⑦ 执行恢复（重启接续、调用不重放、故障注入）的既有用例在树格式下全部通过。**没有验证的**：真实模型 provider；真人在交互式 TUI 里的操作（客户端只有单元与线格式测试，311 项）；用真实的、线上积累的旧会话目录做迁移（只有按旧格式手写的夹具）。

首个端到端验收：启动 komo 自动拉起 Gateway，通过模型调用 write 生成工作文件，在任务的后续步骤前重启 Gateway；不打开 CLI 也应自动接续原 Run，随后 resume 原会话查看结果，再读出原文件。随后验证一次 bash 调用在 started 之后、结果落盘之前被杀：重启后不自动重跑，中断结果连同已经打出来的部分输出交给模型，由它核对之后决定（§8.6）。

恢复故障注入验收：

| 强制中断位置                                         | 预期结果                                                         |
| ---------------------------------------------------- | ---------------------------------------------------------------- |
| Run 已提交，内存队列尚未收到通知                     | 启动或周期扫描找到原 Run，自动执行一次                           |
| 输入已持久保存且 queued 已提交，客户端确认响应丢失   | 客户端用同一请求键重发，仍返回原 Run                             |
| LLM 输出尚未收齐                                     | 重试模型请求；未收齐的调用从未执行                               |
| 完整计划已同步到 JSONL，第一个工具尚未 started       | 自动执行原计划，调用 ID 不变                                     |
| started 已提交，真实动作还没发出                     | 不能从 started 单独推断已执行或未执行：unsafe 的不重跑，中断结果交给模型；safe 的带原计划重跑一次 |
| Memos 等外部写入成功，完整输出与结果事件尚未持久保存 | 借助可靠幂等或关联信息核对；没有证据则记 uncertain 交给模型判断，执行器不产生第二条记录 |
| 输出文件和 JSONL 引用已持久保存，state.db 尚未更新     | 校验输出后补结果索引，复用原输出，工具不重做                     |
| output.json 已完成但 JSONL 结果事件尚未写入          | 校验身份、计划及完成状态后补记结果；不能只凭文件存在判断         |
| 输出文件引用已提交，但正文缺失或被修改               | 停止受影响任务，报告引用损坏，不通过重跑补造旧结果               |
| 控制决定（如 `session.closing`）已提交，审计 JSONL 尚未补写 | 从 state.db 读取原决定，outbox 幂等补写；旧库里残留的 `approval.*` 审计行不卡住补写器 |
| JSONL 最后半行未被任何提交引用                       | 隔离尾部后修复；按最后完整记录恢复，未知副作用仍按 §8.6 交给模型 |
| JSONL 已提交范围缺失或中间损坏                       | 停止受影响会话，报告损坏，不跳过记录或重做动作                   |
| 最终结果已同步到 JSONL，SSE 尚未送达                 | 客户端补读原结果，Run 保持 completed                             |
| 旧子进程仍存活，或恢复和 resume 同时触发             | 先阻止重复执行；核实进程结束，并且只有一个领取者                 |
| 用户取消后重启，或连续恢复失败耗尽预算               | 已取消的不复活；失败有明确终态，不无限循环                       |
| 逻辑删除进行到一半被杀（已进 `closing`，未完成 Run 还没处置完） | 重启后仍是 `closing`：Run 照 §8.4 走完或停在等待，不推进到 `deleted`，内容一个字节没动 |
| `purge` 进行到一半被杀（墓碑已提交、内容删了一半） | 对账把"标了 `purged` 而内容还在"的会话幂等收尾；不表现成损坏，也没有 Run 被领走 |
| 会话目录被手工删除，而状态仍是 `active` / `closing` | Run 不被领走（不按空上下文执行一轮），对账把这条不一致报成 `blocked` Intervention |

目录与引用验收：工具事件、大参数、完整输出及 stdout / stderr 都位于同一 Session 目录；改变 Gateway 当前工作目录不影响引用读取；不同 Session 或不同 attempt 不能互相覆盖。清理历史时保留未完成任务、Memory 证据和持久产物仍需引用的文件。**读路径不写**：把会话目录删掉之后，`GET /v1/sessions/{id}/events`、会话详情、对账与恢复扫描都不得把它建回来，而且对账必须把这条 Run 停成 `waiting + intervention` 并说明缺内容。

**task 进度查询验收（2026-10-19，§4，已做）**：① 任务正跑着一条 `bash`（已打出一行、还在 sleep）时，home 只给 `task_id` 调 `task`，快照里有 `正在执行：bash`、命令摘要和 `.partial` 里的输出尾部；② 查询不往任务会话提交任何输入（Run 数不变）；③ 查不存在的短号是一条落账的失败结果，开头 `查不到进度`，不建任务会话；④ 输出尾部读取：只取末尾最后几个非空行、起点落在多字节字符中间不出乱码、文件缺失或全空白是 `None`。测试：`komo-gateway` `tests/agents`（`a_status_query_shows_what_a_running_task_is_doing`、`a_status_query_for_an_unknown_task_fails_cleanly`）与 `service::tasks::tests`（尾部读取三条）；kernel 侧 `fold::progress`、`types::task` 的快照与渲染，runtime 侧 `tools::task::tests`、`executor::tests` 的状态查询。

**`task` 验收（2026-10-16，§4，已做）**：① 派出后这一轮照常往下，同一会话里用户的下一句不等任务就开跑；② 一轮派三个，三个任务会话同时在跑，各自交回一次；③ 宿主还在跑时交回的结果在一轮收尾后并入（`run.absorbed`），宿主空闲时开一条新 Run；④ `model` 填不认识的 alias / 不合法的 effort 在 `prepare` 被拒且账上有结果，填对的那条任务 Run 的快照是它，交回的那条输入是父的默认；⑤ 有 `task_id` 时省略 `model` 沿用那个任务上一条 Run 的；⑥ 带 `contract` 时交回的输入里写着复验结论，不合契约也照样交回；⑦ 任务会话里调不动 `task`；⑧ 同一请求键重放不派第二个；⑨ 旧库里停在 `waiting + dependency{子 Run}` 的父 Run 升级后照旧收尾，旧的 `delegate` / `dispatch` / `follow` 调用回放逐字节不变；⑩（2026-10-23，§6）无契约的追问以插话受理、带契约的照旧排队，追问并进正忙的任务后结果只由宿主那一次交回。Cron 触发的 Run 调 `task` 在 `prepare` 被拒（原先待定的"结果回到 Cron 会话投给谁"因此不出现）。测试：`komo-runtime` `tools::task::tests`、`executor::tests::task`（①②④⑤⑧、旧 `dispatch` / `follow` 按旧键收尾）、`executor::tests::delegation`（⑨，旧委派调用以"已落账计划"的形状交给执行器，工具已不在目录里）、`agent::tests::a_new_delegate_call_is_refused_and_the_run_carries_on`；`komo-store` coordinator 的对端规则；`komo-agent` `context::tests::a_task_contract_trails_the_task_not_the_system_prompt`；`komo-gateway` `tests/agents`（①③④⑤⑥⑦端到端，③是 `a_task_result_is_absorbed_into_a_running_home`；⑩是 `a_background_task_reports_back_through_home` 的第 4、5 步与 `a_follow_up_absorbed_into_a_busy_task_reports_back_once`）与 `service::tests` 的委派一组（⑨，装上测试用的旧 `delegate` 在真实 Gateway 上重走收尾）。**未做**：真机上升级一个停在 `waiting + dependency` 的旧库。

**委派续跑验收（§4，2026-10-16 随同步委派删掉，不再做）**：主对话第一轮派一条子 Run 查 A，第二轮（另一条 Run）用 `resume` 让它接着查 B——第二条子 Run 的首个模型请求里有第一条的任务正文与最后回答、**没有**它的 `tool_calls` / `provider_blocks`，也没有父对话的任何一句；结果回到第二轮那次调用上。对同一条子 Run 续跑两次，第二次被拒且理由里写着末端是哪一条；续一条 `cancelled` 的、主对话的、边界之前的、别的 Session 的，都在 `prepare` 被拒并在账上有结果（不悬着）。续跑出来的子 Run 调不动 `delegate`。重启在续跑子 Run 跑到一半时，照 §8.4 接着跑，窗口与重启前逐字节相同。

**插话验收（2026-10-15，§6）**：TUI 里一条 Run 跑着工具时打一句话——它在那一轮的结果之后、下一次请求之前并进来（`run.absorbed`），下一次请求里那句话就在那个位置、只出现一次，宿主接着答；原输入终态 `absorbed`、不再开跑，后面排着的 Run 照常放行。最终回答那一轮、宿主被取消、模型不同、带契约的任务追问都不并，照常排队。崩在 `run.absorbed` 已同步、库未提交之间，重启后它是 `absorbed` 而不是再跑一遍。单元测试已覆盖（`komo-store` coordinator、`komo-runtime` `agent::tests::interjection`、`komo-agent` 回放、`komo-client` TUI）；**未做真机端到端**：在真实 Gateway 上跑监听时发消息、量出那句话等了多久。

**聊天渠道插话验收（2026-10-23，§6）**：飞书 / Telegram 里 home 忙着跑工具时说的第二句话，在那一轮的结果之后并进同一条 Run，原输入终态 `absorbed`，回答只由宿主给一次；被并走那条的飞书"处理中"卡片换成灰色"已并入正在进行的回答"，没有卡片就不发消息，Telegram / 微信不发任何消息；同一话题以外的 peer、带契约的任务追问、监听事件不并。测试：`komo-gateway` `service::tests::a_plain_chat_message_is_accepted_as_an_interjection`（Dispatcher 的普通消息带标记）、`tests/agents` 的 `a_chat_message_is_absorbed_into_a_running_home_and_its_channel_is_told`（端到端，渠道收到 `RunAbsorbed`）；`channels::feishu::send::tests` 的 `an_absorbed_run_*` / `a_failed_absorbed_card_update_is_not_resent_as_text`（卡片收尾、无卡不发、卡片在途先等、PATCH 失败不刷屏）；Telegram / 微信 `send::tests::an_absorbed_run_*`；`komo-kernel` `types::chat::tests::a_run_absorbed_delivery_round_trips_through_storage`（落盘与解回）。**未做真机端到端**：飞书上真发一句"稍等"，量排队时间并看卡片。

**资源命名空间验收（2026-09-22）**：`read("skill://<skill>/SKILL.md")` 与 `rg(path="skill://")`（多根 → 多条目标）端到端成立，且**审计里显示的是逻辑 URI**（`PlanTarget::describe()` 形如 `skill://review/SKILL.md（<真实路径>）`），当时读一份 skill **不产生审批**（skill 目录是只读根；审批 2026-10-11 删掉）；`tool://<工具>/schema|doc` 只在**这一次的能力面**里可读（面外写 `tool://write/schema` 在 `prepare` 就被拒、不进计划），`tool://` 是虚拟入口、没有磁盘目标；`..` / 空段 / 指向挂载点之外的链接 / 没有会话内容目录这几类同样在 `prepare` 被拒；超限正文给出的 `artifact://<run>/<call>/<attempt>/…` 与产物入口 `artifact://files/<run>/<名字>` **在 Gateway 重启之后仍读回同一份正文**；本地路径的用法与改造前逐字相同（计划里仍是 `{"path": …}`，旧计划的哈希不变）。

测试同时断言实际副作用次数、Run / ToolCall 身份、预算和事件配对；仅检查“恢复后状态变成 running”不算通过。每个断点做进程终止测试，并单独安排操作系统重启 / 存储持久性验证。

Memory 与模型验收覆盖：

- 同一偏好换一种中文表述仍可语义召回，同时保留原始来源；中文两字查询直接命中 bigram。
- 用户原话、工具观察、模型推断、用户确认在展示和上下文中均可区分；候选不因反复提取而升级。
- 切换聊天模型或 effort 不影响独立配置的记忆模型；记忆提取、冲突整理均使用自己的模型与 effort。
- 未设置 effort 不发送该字段；不支持的 effort 在请求前拒绝；模型 400 不触发静默删参重试。
- 同维度但不同模型 / 版本生成的向量不混用；修改记忆时旧 revision 不召回；重建中崩溃可以接续。
- 向量服务不可用时 hybrid 明示降级，vector-only 明确报不可用；不能把故障解释为“没有相关记忆”。
- confirm / forget 使用预期 revision，重复请求幂等；resume 和旧检查点不能重新注入已遗忘内容。
- 主动记录写入 Memos 后返回 ID / 链接，查询回到原文；删除或修改原文后更新关联摘要，写入未知时先核对。
- 在目标 NAS 与 Mac 上测量至少 1 千与 1 万条代表性记忆的索引时间、检索 P95 和内存，再决定是否需要近似向量索引；不预先宣称性能达标。

**待验证事项**——设计依赖但尚未在目标版本上核实的点。每一项在对应阶段开始前验证，结论写回本文：

| 项 | 影响 | 若不成立 |
|---|---|---|
| **OIDC 登录在真实的 Pocket ID 上跑通**（授权码 + PKCE、发现文档、ID token 的签名算法与 `email` 声明、`komo login` 的回环回跳、桌面端 `komo://` 回跳；2026-11-14 服务端落地，**全部未实测**，步骤见 `docs/clients.md`「操作者怎么实测」） | §13.1 登录；`docs/redesign.md` §2.9 | 按实测结果改：提供方用了 komo 不认的签名算法（只认 RS256 / ES256 / EdDSA）→ 加算法；ID token 不带邮箱而 userinfo 也没有 → 名单改用 `allowed_subjects`；Safari 对 `Secure` cookie 在 http 本机的行为 → 开发走 https 或回环 |
| Turso MVCC 模式提交是否 fsync；能否读回同步设置 | §8.2 权威边界 | **已核实（2026-09-16，spikes/store.md）：提交 fsync，MVCC 写 `state.db-log`、WAL 写 `state.db-wal`，默认 `synchronous=FULL` 且可读回可改写；`synchronous=OFF` 后 strace 里 fsync 全部消失，说明不是空实现。§8.2 的 outbox-先-确认保护不启用。** 附带：`state.db-log` 与主库同等重要；`data_sync_retry` 默认 false 时 fsync 出错是 panic，连接时设成 1。未核实：真正的断电 / 内核崩溃持久性（只做了 25/25 的进程 abort） |
| toasty 0.10 是否支持带条件的 UPDATE 并返回受影响行数 | §8.7 领取代次 | **已核实（2026-09-16，spikes/store.md）：条件能表达，行数拿不到——查询目标的 `.exec()` 恒 `Ok(())`。改用 toasty 自带的 `toasty::sql::statement -> Result<u64>`，`Transaction` 上也能用，所以不需要第二个 `turso::Database` 句柄（§8.2、§13.5 已改）。并发正确性已验：220 轮 × 2–4 竞争者恰好一个赢家。附带纠正：autocommit 单语句写在 4 写入器下 200 次只成 6 次，每个写都必须进 `db.transaction()`（§8.2 已改）** |
| `reqwest` `rustls-no-provider` 下没有其他依赖重新启用 `aws-lc-rs`；`openlark` 是否把它拉回来 | §13.4 冷编预算 | **已核实（2026-09-16，骨架实测）：拉回来了**，肇事者是 `openlark-core 0.20` 显式声明 reqwest 的 `rustls` 特性（= `__rustls-aws-lc-rs`），特性可加不可减，`default-features = false` 压不住，要挡只能 `[patch]` openlark-**core** 把该特性换成 `rustls-no-provider`。代价实测：`aws-lc-sys` 构建脚本 32s 但 8 核并行、不在关键路径，墙钟只 +1.7s（68.5s → 70.2s）。**决定：接受，不维护 patch。** |
| `instr` 全表关键词臂在 1 万条时的 P95 | §9.4 | 加 `memory_terms` 的按 token 倒排表（仍是普通表，仍可重建） |
| Turso 长读事务（SSE 游标补读）与并发写提交的快照语义 | §11.1 回复订阅 | 读路径改为短事务分页 |
| `toasty-driver-turso` 能否通过 `[patch]` 关闭 `turso` 的 `fts` 默认特性且链接正常 | §13.4 | **已核实并已做（2026-09-16）**：能链接，toasty 读写照常；冷编 −7.3s、−62 编译单元。见 §13.4 依赖表 |
| iLink 消息是否带稳定 `msg_id` 可作 `request_key` | §11.1 微信去重 | **已核实（2026-09-16，wechatbot 0.4.0 源码）：没有 `msg_id`。** 逐消息的唯一候选是 `client_id`——发送方客户端生成的 UUID，`String` 非 Option。**键改为 `wechat:{from_user_id}:{client_id}`**，`(from, 内容哈希, 60s 窗口)` 降级为 `client_id` 为空时的回退。已确认两条重投来源：拉取游标不持久化（重启从空游标开始）、「回了消息却回空游标」时 SDK 原地重取。**剩余未核实（需真机登录，步骤见 `spikes/wechat.md` §5）**：① 入站 `client_id` 的形态与是否恒非空；② 空游标对服务端意味着「重发未确认」还是「从现在开始」——后者是丢消息，比重复严重，会要求把游标持久化进 state.db；③ 重投时 `client_id` 是否不变；④ 旧 `context_token` 能否跨进程使用 |
| `wechatbot` 的 native-tls 在 Fedora 上链系统 openssl 是否顺利；与 `rustls-no-provider` 的 reqwest 0.13 共存 | §13.4 | **已核实（2026-09-16，源码 + 实测）：共存没有问题，但 native-tls 这条路整个不走了。** 共存侧：native-tls 走 openssl 自己的 `Once`，与 rustls 无共享状态，`CryptoProvider::install_default()` 仍只由 `main` 调一次；原文「一份 reqwest / hyper 重复」里 hyper 是错的，锁文件里 hyper / hyper-util / rustls / hyper-rustls 各只有一份。TLS 侧：上游让 reqwest 0.12 默认特性开着且自己没有 feature，工作区无法关掉。**决定并已做：`vendor/wechatbot` + `[patch.crates-io]`，reqwest 升 0.13 走 rustls**，openssl 整条链消失，reqwest 重复也消失，默认特性全量构建通过，Fedora 不必装 `openssl-devel`。vendored openssl 作为退路而非首选（估 2–3 分钟且在关键路径起点） |
| `lark-websocket-protobuf` 是否需要 `protoc` | 构建工具链要求 | **已核实（2026-09-16）：不需要。** 0.1.2 无 `build.rs`，依赖树里没有 prost-build / tonic-build / protobuf-codegen，本机无 protoc 编译通过。安装说明不加 `protobuf` |
| 飞书卡片回调的 `event_id`、Telegram `callback_query_id` 在重推时是否保持不变 | §11.3 按钮去重（2026-10-11 审批删掉，按钮不再产生，这一行留作记录） | **已核实（2026-09-16，官方文档）**：飞书对 2.0 事件与回调的官方去重建议就是「通过 `event_id` 字段判断事件唯一性」，配合「至少发送一次」与 15s/5min/1h/6h 最多 4 次重推，等价于保证重推携带同一 `event_id`；Telegram long polling 重投的单位是整个 `Update`（`offset` 未推进即原样再取），`update_id` 与其中的 `callback_query.id` 一并不变。**两个键都稳定，组合键退路作废**；去重键只挡平台重投，用户连点由当时的 `approval_id` 幂等承担（今天是介入答复的幂等，§11.3）。剩余未核实：① 卡片回调自身的重推间隔 / 次数（官方只在「事件」侧给表）；② ws 模式下卡片回调载荷与 HTTP 是否逐字段一致；③ openlark 的 ws 客户端能否回传卡片响应帧——设计已改用 PATCH 绕开，不阻塞 |
| ws 上 `card.action.trigger` 能不能到 komo（按钮回调） | §11.3 卡片按钮（2026-10-11 审批删掉，按钮不再产生，这一行留作记录） | **源码核实（2026-09-18，`openlark-client 0.20.0/src/ws_client/frame_handler.rs:106`）：不能。** 数据帧按 header 的 `type` 分发，`"event" \| ""` 进事件分发，**`"card"` 是 `debug!("Card frame received, skipping")` 后返回 `None`——丢掉，连 ack 都不回**；`"card"` 这个分支的存在本身就说明飞书把卡片回调归成 `card` 帧。所以按钮要么等上游支持，要么 vendored openlark 自己接上（`[patch.crates-io]` 已有 wechatbot / toasty 的先例）。**未定：** 是否值得为此维护一个 patch——在那之前，答复的路是文本命令（当时是 `/approve <短ID>`、`/approve all`，今天是 `/answer`），卡片正文已写出命令；卡片回调仍需在开放平台的事件订阅里配置，否则连 `card` 帧都不会来 |
| Telegram 把消息编辑成与现状相同内容时返回的错误（官方未文档化，且声明 `error_code` 内容会变） | §11.3 决定后去掉按钮的幂等重试（2026-10-11 审批删掉，按钮不再产生，这一行留作记录） | 不匹配错误文案；编辑失败一律当非致命，决定以 Ledger 为准 |
| 补发积压投递的真实代价（启动路径） | §3 第 4 步、§11.4 | **已核实（2026-09-18，本机实测）：它就是"重启好慢"的全部。** `komo gateway restart` 9.0s：bootout + 等待 launchctl 卸完 + bootstrap 只占 0.22s（分别 6ms / 220ms / 11ms），**约 5.1s 花在渠道起来时的按平台补发、2.9s 花在启动时的整体补发**——两者都在 "Gateway 就绪" 之前同步跑，每条 pending 一个平台往返（飞书 ~290ms），而当时积压的投递因为卡片被平台拒（下一行）永远送不出去。改成就绪之后后台跑之后：**2.7s**，其中进程启动到就绪 1.8s。剩余 1.25s 是启动时的 embedding 维度探测（本地 ollama 往返），与补发无关，**已做（2026-09-18，本机 Fedora 实测）**：探测移出就绪路径（§3「就绪也不等模型探测」）——把向量端点指向一个只收连接不回话的 socket 时，修复前发现文件与 `Gateway 就绪` **都在 120.12s**（等满模型超时），修复后 **0.16s**；探测改在后台，`docs/komo_bot.md` 的那 1.25s 同样不再落在重启上。回归测试 `komo-gateway/tests/memory/startup.rs`（预修版本 5s 超时失败） |
| 飞书卡片 2.0 支持哪些组件 | §11.3 卡片渲染 | **已核实（2026-09-18，官方不兼容变更 + 线上报文）：2.0 不再支持 `note` 组件与 `action` 模块**，且 2.0 对不认识的组件是**整张卡打回**而不是忽略。线上表现（当时）：每一个审批请求都被拒（`http 400 / code 230099`，`ErrCode 200861 unsupported tag note`），**审批一条都到不了聊天里**，而失败只落在网关日志的一行 WARN 上——审批的主入口（§11.3）整个是死的，操作者只看得到"等待审批"的 Run。今天这条约束管的是 Run 回复卡片。替代写法已按官方给的来：备注 = 普通文本组件 + `notation` 字号 + 灰色；按钮行 = `column_set` 每列一个 button，那一块带固定 `element_id` 供决定后整块摘掉 |
| 飞书 Run 回复卡片的真机行为（§11.3）：`Get` 表情与 reply 接口需要的权限 scope、markdown 组件对模型最终回复的排版 | §11.3 飞书的 Run 回复卡片 | **未真机验证（2026-09-25，只有假开放平台上的测试）。** 表情或回复被平台拒时按设计退化：表情失败只记 WARN，卡片没发出去则终态照旧发文本；排版不理想时改渲染，不改投递路径 |
| 飞书话题回复的真机行为（§11.3 飞书群里的话题） | 主流消息是否开出话题、话题内消息的事件是否带 `thread_id` + `root_id`、后台通知是否落进话题 | **私聊已验证（2026-10-22，会话 01a16243）**：主线第一条开出话题 `omt_19bc2202…`；话题里第二条的事件带回 `root_id`，落到同一个 `chat:feishu:{chat}#{om_root}`；两张处理中卡片都更新成结果；后台命令跑完的结果以文本回复进同一话题；用 `GET /im/v1/messages?container_id_type=thread` 读回，话题里 5 条齐全，主线没有机器人消息。**群未验证**：群里同一套路径，只多了 @提及过滤 |
| 飞书话题上下文（§11.3 话题上下文） | bot 身份能不能读话题全部消息、别的机器人发的卡片的原始 JSON 长什么样、发送者有没有名字 | **接口已验证（2026-10-23，话题 `omt_19bf4f97…`）**：bot 身份可读话题 15 条（含别的机器人的 interactive 卡片）；`card_msg_content_type=raw_card_content` 给 `{"json_card": "<JSON 字符串>", …}`（卡片 2.0），不带则是降级文本；`sender` 只有 `id` / `id_type`（机器人是 `app_id`），没有名字；`ByCreateTimeDesc` 可用。**用那条话题的真实数据跑过 拉取 + 选取 + 渲染**，评审正文（B1 / B2）都在上下文里。**发送者名字已验证（2026-10-23）**：bot token 调 `contact/v3/users/{open_id}` 与 `application/v6/applications/{app_id}` 都通，同一话题渲染出「Jeeson Bot」与用户真名，不再是 `cli_…` / `ou_…`。**未做 komo 在群里被 @ 的端到端** |
| 聊天里发图片的真机行为（§11.2 图片、§8.3 工具结果带图） | 三个渠道收到的图能不能下载下来、模型 `read` 之后看不看得到 | **未真机验证（2026-10-22，只有假服务端上的测试）**：微信、飞书、Telegram 各发一张截图（飞书再发一条「@机器人 + 截图 + 一句话」的富文本），看 `workspaces/inbox/<平台>/` 里有没有文件、Run 的第一轮是不是 `read` 那个路径、回答说没说对图里的内容。飞书要先确认应用开了 `im:resource`，没开时正文里是「没能下载：…」。富文本里 @ 的写法按 `{"tag":"at","user_id":"@_user_1"}` 处理，没拿真实事件核对——不对的话群里「@机器人 + 截图」那条会被当成没 @ 而忽略，私聊不受影响。模型侧已实测（2026-10-22，magpie `/v1/responses`，8×8 红色 PNG）：图片放在 `function_call_output` 的 `[input_text, input_image]` 里，`claude/claude-opus-5-5` 与 `codex/gpt-6.1-sol` 都答「红色」 |
| 飞书 `allow_tenant` 的真机行为（§11.3 同一企业都算操作者） | 事件 `header.tenant_key` 与同事的 `sender.tenant_key` 是否相等、内部群的 `external` 是否为 false | **未真机验证（2026-10-22）**：文档示例里两个 `tenant_key` 不同、没解释；判错时同事被拒（安全一侧）。清空 `allow_from` 只留 `allow_tenant` 发一条私聊与一条群 @ 即可验证 |
| reconcile 一拍的真实成本（目标：1 万 Run / 1 千 Session）与它该排在哪个周期 | §8.9 的周期兜底 | 从 `AUDIT_TICK` 那一拍拆出来，按更粗的间隔跑（例如 5 分钟），或只对"启动后还没对过账的那些"跑；启动时那一次无论如何都要跑 |
| `sessions.state` 之外是否还需要一个"回收进行中"的中间态 | §8.10 的 `purge` | 当前设计靠"墓碑先落、内容后删"取得幂等，不需要第四个状态；若实测发现"内容删到一半"无法与"内容被外部删掉"区分，再补一个状态列值（仍是加列/加值，不改 schema 形状） |
| **既有的 state.db 能不能加上新列**（§8.2 那句"schema 变化只增不改、`ensure_schema` 连上时补列"） | 升级路径：任何一个加了列的新版本在旧库上都起不来 | **已实测（2026-09-20，委派那两列 `runs.parent_run_id` / `runs.delegate`，本机 macOS + 真实 Turso MVCC 库）：补列会静默丢掉。** 现象：旧二进制建的库 → 新二进制启动 → 日志有 `补一列 table="runs" column="parent_run_id"` 两条 → 但同进程随后的每一条用到该列的语句都报 `Parse error: no such column: parent_run_id`（领取 SQL、待处理清单、对账、建会话全中），**重启也没用**；与此同时把 `state.db` 单独复制出来、由另一个进程打开时，同一段 `ensure_schema` 又能"补上"并打印出带新列的 DDL（所以库里没有落盘、那个进程看到的只是自己那份视图）。**新装的库完全正常**（真机端到端委派已验证），坏的只有"旧库 + 新列"这一条路。待办：查 Turso MVCC 下 DDL 的持久化语义（是否必须走非 MVCC 连接 / 是否要升级 turso），再决定补列是改成"用原始连接迁移"还是"表重建"。 **已定位并已改（2026-09-20，同日）：MVCC 连接上的 DDL 不落盘**（`Ok` + 日志照打，重开即无），所以补列改走**建池之前**——`Db::connect` 在 `toasty::Db::builder` 之前用**普通（非 MVCC）连接**把已存在的文件补到当前 schema（`migrate_file`：建缺失表 → `ALTER TABLE ADD COLUMN` → 建缺失索引），全部幂等；`ensure_schema` 退成**守卫**：文件库再缺列就**报错**（"补列必须走建池之前的迁移"），只有内存库（没有文件）还由它补。实现上还有个坑：turso 的读游标拖着一条读事务，**同一条连接上"边读边改"会 panic**在 `vdbe/execute.rs` 的 `SetCookie`（`invalid transaction state for SetCookie: TransactionState::Read, should be write`），所以那段是"一次读清 → 丢连接 → 只用一条只写连接改"。**已验证（真库副本，本机 macOS）**：副本 `sessions` 少 `state`/`state_changed_at`、`runs` 少 8 列 → `Db::connect` 之后 12/31 列齐全、另开一条连接读得回（确实落盘），按模型读 sessions 25 行（含 `origin`）、runs 正常。回归测试两条 `a_missing_column_is_added_on_reopen` / `the_delegate_columns_are_added_to_an_existing_runs_table`：**在普通连接上造旧形状、在另一条新连接上确认落盘**，原先那两条在池连接上造形状，两边都在空转——这正是真机上漏过去的原因。未核实：断电 / 内核崩溃下的持久性，以及升级 turso 后行为是否改变。 |
| 模型一轮里提了两个调用、其中一个没有结果时，会话后面的新 Run 会不会被毒住 | §8.3 回放窗口 | **已实测（2026-09-20，真实 provider）：会。** 旧二进制下模型一轮提了两个调用，一个被拒/没执行，那条 `message.assistant` 留在会话里；其后**同一会话的每一条新 Run** 首个模型请求都被 provider 400 拒（`No tool output found for tool call call_00_…`），且会连着重试。当时用"回放窗口按 Run 过滤"（`service/segment.rs` 的 `window(surface, Some(run))`）挡住了它——**那是拿对话连续性换的**（见本节末与下一行）。**已改（2026-09-21）**：窗口改回"这一段对话"，毒化由两件事挡住——① 正跑的那条 Run 之外的消息**不带协议**（历史 Run 只发布用户正文与它最后答的正文），"有调用、没结果"的半轮因此进不了新请求；② `fail_call` 与按引用恢复让每一次调用都真的有个结果（下面那句）。回归测试：`service::segment::tests::a_later_run_still_reads_what_the_earlier_one_said`（历史那轮的 `tool_calls` / `provider_blocks` 一条都不出现）、`the_running_run_keeps_its_whole_protocol`（正跑的那条一个都不能少）。**已修（2026-09-20，本机真实会话复盘）**：线上那次 400 的调用是两次 `delegate`——两个漏法都补上了。①`resumed()` 重建调用时不按引用读回外置的 `arguments` / `plan`（§8.3 原话要求"读取历史或恢复调用时按引用加载需要的内容"）：委派的任务正文 6 KB 被外置，重 `prepare` 拿到的是一份 `null` 参数，当场失败。②`execute_one` 的"未知工具 / prepare 失败 / 放行被拒 / 子代理不能再委派"四条分支把结论**只交给模型、不写账本**（`Ledger::fail_call` 就是补这一笔）：那次调用于是永远悬着，父的窗口里两个 `function_call` 一前一后，provider 报的是前面那个。回归测试：`service::segment::tests::an_externalized_argument_and_plan_come_back_by_reference`、`service::tests::a_delegated_task_over_the_inline_limit_still_settles_the_parent_call`（去掉任一处的回填就失败）、`service::tests::a_call_that_cannot_run_still_gets_a_result_in_the_ledger`（去掉 `fail_call` 就失败）。 |
| 超限的**正文**（`run.accepted.text` / `message.assistant.text` 过 4 KiB）在回放窗口里是不是也需要按引用读回 | §8.3 的"读取历史或恢复调用时按引用加载" | **已核实（2026-09-20，真实会话）**：会外置（本次会话里两条子 Run 的 `run.accepted` 与一条 `message.assistant` 都是 `text: null` + `text_ref`），而当时全仓**没有任何一处**读 `text_ref`——`replay()` 交给模型的用户消息因此是空的（没炸只是因为子代理的任务正文同时也在它的系统提示里，正常 Run 的用户输入很少过 4 KiB）。**已做（2026-09-21）**：`replay()` 现在按引用读回正文（`segment.rs` 的 `message_text`：内联优先、`text_ref` 次之，哈希由 `PayloadStore::open` 校验，读不出来或不是 UTF-8 都算会话缺内容 → 停下来报告而不是发一条空消息）。回归测试：`service::segment::tests::an_externalized_message_comes_back_by_reference`（用户输入与模型回复两条路）、`a_payload_that_cannot_be_read_stops_the_segment`。 |
| 内嵌 `grep` + `ignore` 之后冷编还在不在 60s 预算内 | §13.4 的编译预算 | **已实测（2026-09-21，本机 macOS M5，`cargo build --timings`、空 target 目录）：加之前 1m10s（`/tmp` 里 HEAD 的干净 worktree），加之后 1m10s——差值落在噪声里。** 新带进来的 13 个包（`globset` / `walkdir` / `termcolor` / `crossbeam-deque` / `memmap2` / `bstr` / `encoding_rs_io` 等）与 `turso_core` / `aws-lc-sys` 并行，不在关键路径上。**顺带发现：60s 这个预算当时就已经超了**（§13.4 记的 2026-09-16 是 64.2s），与这次改动无关——要么把预算调到实测值，要么回去找关键路径，待办。 |
| 工具结果的正文该给模型多少、由谁渲染 | §8.3 的投影与预算 | **已做（2026-09-21）**：`[execution] model_result_bytes`（默认 50 KiB，2000 行上限，按 RunSnapshot 冻结）+ `komo-kernel/src/projection.rs` 一处纯函数；事实只有落盘的（事件 + `output.json` 里的 `body.preview`），所以"刚跑完"与"回放"逐字节相同（`komo-gateway/tests/observation` 里有断言）。**已调（2026-10-26）**：默认从 50 KiB 降到 30 KiB 并成为上限，放不下只给开头 2 KiB 预览加裁剪说明（理由见 §8.3：模型后端超过约 25000 token 会把整条结果换掉）；**lean 阶段 2 起改为头 12 KiB + 尾 12 KiB + 完整输出的绝对路径**（见 §8.3）。**未核实**：30 KiB / 2 KiB 对真实任务是否最优——要等真实会话的 recall 次数（§49 的指标）出来再调。**已补（2026-09-21）**：那四个数现在有得数了——每份观察落盘多少字节（`tool_output_bytes`）、产物多少（`artifact_bytes`）、投影给模型多少（`projected_bytes`），以及"模型回头 `read` 我们落盘的观察"的次数（`observation_recall_count`，判据是路径落在本 Session 的 `tool-output/` 或 `artifacts/` 底下）。四者都只进 trace（`komo::observation`），不进事件流（§47）；抓取与断言见 `komo-tools/src/executor/tests.rs` 里那两条（`the_projection_reports_how_many_bytes_it_kept_and_stored`、`reading_back_an_observation_counts_as_a_recall`）。**已接（2026-09-24）**：§6 同句里的"活动执行时限"进了配置——`[execution] call_timeout_secs`（默认 1800，热生效，走 `CallEnv` / `ToolContext`）。起因是一次真实会话：模型给 `cargo test --workspace && cargo build --release` 传了 `timeout_secs: 1800`，执行器写死的 300s 先到点，shell 判成 `uncertain`，Run 停下等人核对。现在 shell 的超时取 `min(请求, 上限)`，由工具自己杀进程组报 `Timeout`；执行器的兜底计时器在上限之外多等 15s（进程组 TERM/KILL 回收各 5s），不再与工具抢同一个时刻。回归测试：`tools::shell::tests::a_requested_timeout_beyond_the_call_limit_is_clamped_to_it`、`config::tests::the_call_timeout_is_read_from_the_execution_section`。2026-10-11 那条 `python` 沿用 `call_timeout` 的改动随 `python` 工具于 2026-10-15 删除，对应的两条回归测试一并删掉；`bash` 的时限仍取 `call_timeout`（上一句）。 |
| `read` 一次读回来的正文够不够模型用 | §4 与 §8.3 | **已做（2026-09-21）**：`read` 交给模型的那一段从 400 字符改到 8 KiB（`read::PREVIEW_BYTES`），投影再按预算收。**未核实**：真实仓库里"读一个文件要几次 `read`"——如果还是很多次，说明该按结构切（一次给整段函数）而不是按字节。 |
| 记忆召回的重排值不值（一次判断请求换来的排序） | §9.4 的可选重排 | **已做（2026-09-21）**：`[typesafe]` + `memory.retrieval.rerank` / `rerank_shortlist`——短名单（比 `top_k` 宽，校验拦「一样宽」的组合）交给一条 `Choice`，按回来的概率表排序，再照旧按 `top_k` 截；**只重排不增删**，挑中 `none` 或后端不可用都保持融合顺序。**已实测（2026-09-21，本机真机，4 条候选 / 中文输入）**：`jev-1.13.0` 一次 0.6s、约 650 输入 token，顺序 `[m-4, m-1, m-2, m-3]`——热水器与空调那两条排到了前面。离线验收在 `komo-memory/src/tests.rs`（抬高本来排不进的条目、`none` 不采纳、后端坏了照常召回、开关关着不发请求），真机那条是 `komo-memory/src/rerank.rs` 里的 `mod live`（`--ignored`，要 `TYPESAFE_API_KEY`）。**未核实**：真实规模（成百上千条）下短名单取多宽、这一次请求值不值——按真实会话的命中率调，别凭感觉改 |
| 系统提示里的 skill 目录行够不够用（166 个 skill 的机器） | §5.6 的目录行 | **已实测（2026-09-21，本机真实语料 + `komo skills list`）：不够，而且坏在两处。** ① `description: >` / `|` 这些 YAML 块标量没有解析——取值是字面量 `>`，325 份 `SKILL.md` 里 111 份的描述是这么写的，目录行长成 `- log-diagnosis：>`；② 2000 字符的预算按目录序 `continue` 丢弃，166 个不同名字里只剩 16 条进提示。真实会话里模型的第一批调用是读 `cart-loong-diff` / `ask-user`（正是那 16 条里的两条），找 `log-diagnosis` 靠的是 `ls` 整个目录，多花了好几轮。**已做（2026-09-21）**：frontmatter 支持块标量（`>` 折行 / `|` 字面，含 chomping，描述里的冒号不再被当成键）；目录改成**整批**定形状——描述装得下就是"名字 + 一句描述"，装不下就只留名字（166 条名字 2752 字符），名字都装不下时末尾写"另有 N 条没列出来"；默认上限 2000 → 4000。回归测试：`frontmatter::tests::a_folded_description_is_joined_into_one_sentence`、`skills::tests::every_skill_keeps_its_name_when_the_descriptions_do_not_fit`、`a_folded_description_becomes_one_catalog_line`。**未做**：按当前输入排序的 top-K——排序块不能进 system 前缀（§9.4 的前缀缓存），先看补全之后还错不错。 |
| 在线压缩在真实会话上多久触发一次、省下多少（§6 的 `[compaction]`） | 默认值（`keep_recent_tokens` 20000、`window_ratio` 0.85）合不合适 | **未验证（2026-10-09 落地，2026-12-28 起默认开）。** 要看的数都在 `context.compacted` 里：每次的 `decision`（`archive_tokens`、`post_compaction_tokens`、`breakeven_requests`、`reason`）、`skipped` 的理由分布、摘要请求的 `usage`；对照同一会话之后几次请求的 `cache_read` / `cache_write`（`message.assistant` 逐轮记着）算实际回本。触发太频繁就调 `window_ratio` 或 `keep_recent_tokens`；主会话另有空闲触发，按 `komo.compaction` 的 `data.reason = idle` 单独统计。**缓存读数在主力模型上拿得到（2026-10-11 实测）**：DeepSeek 的 Responses（`input_tokens_details.cached_tokens`）与 Chat Completions（`prompt_tokens_details.cached_tokens`，另有 `prompt_cache_hit_tokens` 同值）都报，同一前缀第二次请求命中 1280/1479，现有解析两条路都读得到；10-09 之前的会话没有这一格只是因为字段那天才加 |
| 在用的 provider 超长时报什么、溢出恢复认不认得出 | §6 的溢出恢复（`is_context_overflow`） | **未验证（2026-10-21 落地）。** 模式表照搬 pi，只用单测里的样例文本核对过；magpie、DeepSeek、opencode relay、Codex ChatGPT 后端真实超长时的状态码与措辞没有实测。认不出时 Run 照旧失败、不退避重试（只有 5xx 包装的超长会被白白退避）；看日志里失败 Run 的 `run.failed` 理由，有漏网的措辞就补进表里。另外要看救回来之后压一次够不够：`context.compacted` 里 `context_overflow: true` 之后紧跟一次失败，说明 `keep_recent_tokens` 留的近期段本身就超窗口 |
| 各 provider 的 `/models` 报不报上下文窗口、字段叫什么 | §13.3 的窗口来源、§6 的窗口保护 | **已实测（2026-10-15，本机 curl + `komo config check`）**：magpie（`127.0.0.1:3425/v1`）每条都带 `max_input_tokens` / `context_window` / `context_length` / `max_output_tokens`（`claude/claude-opus-5-5` 1000000、`codex/gpt-6.1-sol` 500000、`codex/gpt-6-sol` 272000）；DeepSeek 带 `context_window`（`deepseek-flash` 1048576）；opencode relay 只回 `id`，得靠配置。Codex ChatGPT 后端回 `models[].slug` + `context_window`（`gpt-6-sol` 272000、`gpt-6.1-sol` 500000），但**按 `minimal_client_version` 过滤**——`client_version=0.8.0` 只回 `{"models":[]}`，所以探测固定报 `99.0.0`；装机后 `komo config check` 实测七个 alias：deepseek / gpt6-sol / magpie-gpt-6.1-sol 来自 provider，relay 三个未知。**未核实**：Anthropic 原生 `/v1/models` 是否带 `max_input_tokens`、默认分页（20 条）会不会漏掉目标模型 |
| 字节 / 4 的 token 估计对中日韩正文偏多少 | §6 的估价与窗口保护（`estimate_tokens`） | **未验证。** 一个汉字 3 字节、估 0.75 token，实际常是 1–2 个——中文为主的会话估低，窗口保护会晚到。窗口判断已经与实报的 `input` 取大，残余风险是"这一轮新加的中文结果"；偏得多就按字符类别分别估，或改用 provider 的计数接口 |
| Anthropic 修订工具结果时补的第 4 个缓存断点实际命中率 | §8.3 的衰减与提示缓存 | **Responses 后端已有实测（2026-10-10，会话 01a12475-…，magpie、claude-opus-5-5）**：首版按次数逐条改写，10 轮 run 里 `cache_read` 四次退回 13317（只剩系统提示 + 工具表），全价输入 85k（约 53k 是失效重写），折算成本与 Claude Code 持平——自动前缀缓存下改写中间一条就是整段失效，由此改成缓存优先（§8.3）。**Anthropic 的未验证。** 补在被改结果之前那条 user 消息末块——它正是更早某次请求的末尾断点；命中要看 `cache_read` 是否覆盖到那里。命中不了就退回"系统提示 + 工具表"两级，衰减省下的读取要重新算账 |
| 工作目录里的项目规范（`AGENTS.md` / `CLAUDE.md`）进不进提示、怎么找 | §4.3 冻结、`docs/agent.md` §10 的提示顺序 | **已做（2026-10-13），真实会话未验证。** 起因：pi 会话 01a132e5 在 komo-bot 目录里启动，第一轮就带着 `AGENTS.md`；komo 会话 01a11fda 的工作目录是 `workspaces/`，前 3 轮花在找源码、之后手动 `cat AGENTS.md`。规则照 pi 的 `loadProjectContextFiles`：从工作目录一直往上走到 `/`（不停在 git 根或家目录），每层按 `AGENTS.override.md` → `AGENTS.md` → `AGENTS.MD` → `CLAUDE.md` → `CLAUDE.MD` 取第一个读得出来的普通文件，外层在前、提示里说明冲突以靠后的为准；不加全局文件（Profile 的 `instructions` 就是那一份），不做 git worktree 去重。每条 Run 受理时找一次，正文冻结进 `payloads/`（`RunSnapshot.project_files_ref`），续跑按引用读回、读不出来按会话缺内容停下；Cron 与旧行没有快照，兜底身份现场找。只进主 Agent 的提示（komo 自查之后、Skills 之前）；子代理继承父快照但不渲染。**没有大小上限**（pi 也没有）：大文件整份进每一段的提示前缀，改了文件下一条 Run 的前缀缓存从这一块起失效——真实会话的 token 代价待看。测试：`service::project_files::tests`、`context::prompt::tests` 的两条 project_files、e2e `project_files_are_frozen_at_acceptance_like_the_profile`。**改为会话级沿用（2026-10-14）**：起因是 komo 会话 01a13a9e 里 agent 改了 vault 的 `AGENTS.md`，之后两条 Run 的系统提示前缀从这一块起失效，缓存读从 11.7K 掉到 7.7K。现在同一会话（同一 Agent、同一工作目录）的新 Run 沿用上一条主 Run 的 `project_files_ref`，系统提示逐字不变；受理时现场找到的不一样就另存为 `RunSnapshot.project_files_update_ref`，回放时补在这条 Run 的任务消息后面（`prompt::project_update_block`，全删了也明说）。做在 Gateway 的冻结与装配两层，三个 provider 适配器不动。e2e 同名测试改为断言三次请求的系统提示逐字相同、新版只出现在新 Run 的任务后面 |
| 在 Gateway 自己的 `bash` 里 `komo gateway restart` / `stop` 推迟执行（§3） | TUI 的 `!` 与模型发起的重启不再卡住、不再把那条 Run 停在等人上 | **单元测试已过，真机未验证（2026-10-13）。** launchd 一支要在 Mac 上装新二进制后跑一次 `!komo gateway restart`：命令立刻返回、Run 正常结束、约 1.5 秒后 Gateway 换了实例、TUI 说"事件订阅已恢复"，`logs/gateway-restart.log` 里是"Gateway 已重启"。systemd 一支（`systemd-run --user --on-active=2`）要在 Fedora 上同样跑一次；`systemd-run` 起不来时命令直接报错，不会退回同步重启 |
| TUI 的 `!` 命令转后台（决定 9，`docs/monitor.md` §8，2026-11-01） | `!scripts/install-local.sh` 这类超过阈值的命令不再被杀；结果落进历史后 TUI 的待确认行消失 | **测试已过（`run_tests::a_bang_command_past_the_threshold_detaches_and_lands_when_it_ends`、`…stopping_the_gateway_ends_a_detached_bang_command…`），真机未验证。** 装机后在 TUI 里跑一次 `!sleep 150; echo ok`：约 120 秒显示「已转后台」，输入框可用，150 秒左右 `!sleep…` 与 `ok` 进历史；再跑一次 `!cd ~/code/komo-bot && scripts/install-local.sh`：构建跑完、装上、Gateway 推迟重启，重启后历史里有那条命令的结果 |
| 监听（`monitor`）在 Linux 与真实会话上的行为（§6.1「监听」） | `docs/monitor.md` §5 的停机 / 遗留进程组回收；事件经 home 转告到聊天的打扰程度 | **macOS 上测试已过，Linux 与真实会话未验证（2026-10-14）。** 四条端到端测试（`komo-gateway/tests/monitor`）只在 macOS 上跑过，那里没有 bwrap。Linux 上要核实两件：bwrap 的 `--die-with-parent` 让 Gateway 崩溃时脚本随之退出（遗留进程组那一支走不到）；systemd `stop` 时进程组在 `Running::stop` 里先被终止、登记留给下一代。真实会话要看：盯一条 MR 流水线时每条事件的转告是否太吵——太吵就加"这条不用说"的出口，而不只靠脚本过滤 |
