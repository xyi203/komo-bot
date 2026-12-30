# 先问再做：对话里的卡片

> 状态：现行规格（2026-12-30）。取代 lean 阶段 6 的「无人值守时拒绝，先用 item.ask 问」。
> 不带文件名的章节号指 [`komo_bot.md`](komo_bot.md)。

用户在对话里点一下，Bot 才做收不回的事。三种卡片：**确认**（命令和应用里的动作）、**邮件**（草稿，用户改完自己发）、
**连接应用**（没登录或登录失效）。代码在 `komo-app/src/card/`（规则、存储、点击）和 `komo-app/src/runtime/guard.rs`（工具前后的接入点）。

## 1. 什么要先问

有没有人值守都一样：定时、后台任务、用户自己发起的 Run 用同一张表。没列出来的直接做。

| 类别 | 要问的 | 能不能「以后都允许」 |
| --- | --- | --- |
| Git 与发布 | `git push`、`git reset --hard`、合并 PR、发布 | 能，按仓库；**强推不能** |
| 往外发数据 | `curl` / `wget` 的 POST、PUT、PATCH、DELETE 和上传 | 能，按主机 |
| 别的机器 | `ssh`、`scp`、远程 `rsync` | 能，按主机 |
| 服务与容器 | `systemctl` 停止和重启、`docker` / `incus` 里会改东西的 | 能，按动作 |
| 删除 | 删工作目录、临时目录以外的文件 | **不能** |
| 提权与 Komo 自己 | `sudo`；安装或更新 Komo、停止或重启 Komo | **不能**；停止和重启能 |
| 应用（MCP） | 名字里有删除、发送、花钱的动作，或配置里写了 `outward` 的工具；声明 `read_only` 的不问 | 能，按应用加工具 |

应用的每个工具可以在它的详情页里单独定一档（`card/apps.rs`）：

| 档 | 意思 | 存在哪 |
| --- | --- | --- |
| 直接做 | 有风险也不问 | 「不用问」里的一条规则，和卡片上选「以后都允许」是同一条，在权限页删掉就回到默认 |
| 有风险先问 | 默认，照上面的表 | 不存 |
| 每次先问 | 只读的也问，卡片上没有「以后都允许」 | `komo.card_rules` 的 `ask` |
| 不许用 | 不进 Bot 的工具表，也调不了 | `config.toml` 的 `disabled_tools` |

详情页把工具分成「查看」和「修改」：`read_only` 里写了的、或服务器自己标了只读的算查看；名字里带上表动作的、写了 `outward` 的，
服务器标了只读也算修改；没标的都算修改。查看的默认就是直接做。

- 命令由 `card/lexer.rs` 拆开再认（`card/shell.rs`）：连接符、子 shell、`$(…)`、`bash -c`、`xargs`、`find -exec` 里的都算，引号和 heredoc 里的文字不算。
- 本机地址（`localhost`）的请求不问，Komo 自己的端口除外。
- **挡不住的**：`python`、`node` 和脚本文件里面做的事看不到。这是防手滑和防误判，不是沙箱；边界靠执行环境（`docs/sandbox.md`）。
- 用户自己敲的 `!` 命令不问。
- 定时的 `precheck` 到点自己跑，没人能点，所以登记时就拒绝含上表动作的 precheck。

## 2. 拦下、点击、放行

1. 工具的 `prepare` 之后、执行意图提交之前判断。要问就返回 `ToolError::Denied`：**没有执行**，卡片落进 `durable.db`，
   Bot 收到「卡片已经给用户了，用户点了会叫醒你」。这一轮照常结束，不挂起、不等。Runtime 的执行、提交和恢复语义没有变。
2. 用户点了之后，同一次提交里收起卡片、记下放行（或规则），并用 `Harness::wake_with_user_answer` 叫醒那个会话。
3. Bot 照原样再做一次。**允许的只是用户看到的那一件**：同一会话、同一条命令加目录（或同一个工具加参数）的摘要，一小时内有效，用一次就没了。
   用掉它的调用记在卡片上，执行前重启再问一遍也认得。
4. 同一件事重复问不会出第二张卡片；一张卡片只能点一次，第二次是 409。

「不允许」也叫醒 Bot，让它换个办法或停下。

## 3. 邮件和连接应用

**邮件**：Bot 没有发信的工具，只能写草稿。`create_draft`、`create_reply_draft`、`update_draft` 成功后读回草稿，出卡片或更新原来那张。
主题、收件人、抄送、正文可以在卡片里改，发件人固定；带格式的正文改了会丢东西，只能看。

- 发之前重新读草稿，和用户看到的不一样就不发，换成新内容请用户再看（409）。连点两下只发一次。
- 发出去后在对话里留一行回执，不叫醒 Bot。放弃只收起卡片，草稿留在邮箱。
- 结果不明（断线、服务端 5xx，或正在发时停机）时收起卡片，回执请用户去「已发送」里看，不重发。
- 「以后发给这个人不用问」记下全部收件人。之后 Bot 写的草稿**收件人、抄送、密送全在里面**时，可以用
  `tools.context({ action: "send_mail", card })` 自己发。写草稿本身不会触发发送。

**连接应用**：Bot 用 `tools.context({ action: "connect", app })` 请用户连，调用时发现登录失效也会自动出。连上之后卡片自己收起并叫醒 Bot。

## 4. 存储与接口

- `komo.cards` 和 `komo.card_rules` 两份 session 域的 document，最多留 200 张卡片。会话删除后它的卡片不再显示。
- 未处理的卡片随 `GET /v1/bots/{id}/activity` 的 `cards` 返回，计入 Bot 列表的待处理数。变化走全局事件流的 `items` 帧。
- `POST /v1/cards/{id}`（`{ choice: once | always | no, mail? }`）、`GET /v1/permissions`、`DELETE /v1/permissions/{id}`。
  规则从卡片上或应用的详情页里加，在设置的「权限」里删；Bot 改不了。
- `PUT /v1/mcp/{name}/permissions`（`{ tools, permission: allow | risky | ask | off }`）一次改几个工具，`GET /v1/mcp` 的每个工具带 `reads` 和 `permission`。
- 网页推送和 Telegram 只提醒，在网页上点。

## 5. Runtime 里剩下的

`Tool::outward()` 与 `harness/confirm.rs` 的 `attended` 还在 Runtime 里；App 包的工具一律报 `outward() == false`，
由上面的规则接管，所以「无人值守就拒绝」这条不再触发。`attended` 仍用来判断对话列表里哪些 Run 是人说的话。
