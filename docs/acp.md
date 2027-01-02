# ACP：把活交给别的 agent，或者让它驱动 Bot

> 状态：现行规格（2027-01-02）。不带文件名的章节号指本文。

Bot 可以把一件事交给这台机器上的另一个 agent（只要它会说 ACP，比如 `agy`、Gemini CLI、OpenCode），等它做完拿回结果；也可以直接由它来驱动，用户说的每句话都由它答（§6）。两边说
[Agent Client Protocol](https://agentclientprotocol.com) v1：Komo 是客户端，agent 是 stdio 上的子进程。

## 1. 添加和打开

在设置页「模型」的 Agent 一组里做，不用碰配置文件：

- 这台机器上装了的常见 agent 自己列出来（`komo-app/src/config/edit.rs` 的 `KNOWN_AGENTS`，参数照 ACP 登记表），拨开关就行。
- 别的点「添加 Agent」，填名字和启动命令（比如 `npx -y some-agent --acp`）。说明给 Bot 挑的时候看；环境变量只写名字，值在保险库里填。
- 打开或保存之后当场试连：起一次、开个空会话就收掉，写明能用、没登录还是起不来。

页面写进 `config.toml`：

```toml
[acp.agents.agy]
command     = "agy"
args        = ["acp"]
description = "Google Antigravity"
# env     = ["MY_KEY"]
# models  = ["gemini-4-carbon-high"]  # 驱动 Bot 时能选的（§6），在「编辑」里点「列出模型」挑
# enabled = false
```

- 一个开着的都没有时没有 `tools.agent` 这个工具。改了下一次调用就生效，不用重启。
- 命令不经过 shell：认引号和反斜杠，不展开变量，不认管道。在 Gateway 的 PATH 和 `~/.local/bin` 里找，装在别处写绝对路径。
- 登录用 agent 自己的命令，在跑 Gateway 的机器上、用跑 Gateway 的用户登录一次。Komo 不碰它的凭证。
- 子进程不继承 Gateway 的环境，和 `bash` 拿到的一样，再加 `env` 列出的。
- 交给它的活用它自己的默认模型；权限模式总是用它自己的设置。**权限模式要留在「先问」**：它自己放行的动作不会来问，§3 的规则就管不到。

接口：`GET /v1/acp`；`PUT /v1/acp/{name}` 加或改，没带的不动；`DELETE /v1/acp/{name}`；`POST /v1/acp/{name}/check` 试连，顺便列出它的模型。

## 2. 怎么用

```js
const r = await tools.agent({ agent: "agy", prompt: "……", cwd: "/path/to/repo" });
// r.status、r.text（它说的话）、r.result.session
await tools.agent({ agent: "agy", session: r.result.session, cwd: "/path/to/repo", prompt: "接着……" });
```

- 一轮一个进程，说完就退。上下文存在 agent 自己那里，带上 `session` 就接着说（`session/resume`，没有就用 `session/load`）。
- 慢的随脚本转后台，跑完叫醒 Bot（`docs/codemode.md` §8）。一轮的时限和脚本里的别的调用一样，到点叫停，会话还能接着说。
- 取消、超时、Gateway 停机都收掉整个进程组。
- Gateway 中途重启：不重跑，按「结果不明」交回，会话编号在已有输出的第一行。

代码：协议与进程在 `komo-tools/src/acp.rs`，工具在 `komo-app/src/runtime/agents.rs`。

## 3. 它要动手时

agent 来问权限，由 `komo-app/src/runtime/guard.rs` 的 `agent_asks` 当场答，规则和 Bot 自己的一样（`docs/confirm.md` §1）：

| 它要做的 | 怎么答 |
| --- | --- |
| 跑命令 | 照命令那张表：没列出来的放行，`git push` 这类要问用户 |
| 删文件 | 当成 `rm`：工作目录、临时目录以外的要问 |
| 改文件、移动文件 | 放行；Komo 自己的状态和密钥文件一律不行，不出卡片 |
| 读、搜索、抓网页 | 放行 |
| 别的、看不懂的 | 每次都问 |

要问用户时**不挂着等**：先叫停这一轮，出卡片，把会话编号交回 Bot。用户点了允许，Bot 带上 `session` 让它把那一步再做一次，
这回放行。允许只管用户看到的那一条、那一回；「以后都允许」和 Bot 自己的命令共用同一份规则。
**Bot 是只读的**（只有 §6 的驱动会碰到）：只放行读、搜索、抓网页和名单里的查看命令（`docs/confirm.md` §1.1），别的叫停这一轮，
不出卡片，把原因告诉用户。只读这件事每轮写在系统提示里告诉它。

答复只选「允许这一次」，不选 agent 自己的「以后都允许」，否则会记进它的设置、绕过这里。

## 4. 谁不能用

- 只读的 Bot（不能派活给它；由它驱动可以，§6）和「主动看看」。
- 沙箱里的写代码任务（`docs/sandbox.md`）：agent 在 Gateway 这边跑，不在沙箱里。别的 Bot 也不能把 `cwd` 指进任务的代码副本。

## 5. 挡不住的

和 `bash` 一样，这是防手滑，不是隔离：它用跑 Gateway 的用户身份，脚本里做的事看不到，不来问的动作也管不到。
只读的 Bot 由它驱动时也是这样：它的权限模式要是设成了自己放行，只读就拦不住它；agy 默认写临时目录不来问。

## 6. 由 agent 驱动 Bot

开着的 agent 也出现在模型目录里：`agy` 用它自己的默认模型，`agy/<模型>` 指定一个。Bot 或一段对话选了它，用户的话就整个交给它，
Komo 负责界面、记录、卡片、记忆和待办。代码在 `komo-app/src/runtime/driver/`。

### 6.1 一轮

生成任务照旧跑，只是「模型」换成一个按记录决定的函数（`stream.rs`），不请求任何接口：有新的话就发起一次 `agent_turn` 工具调用，
有了结果就把 agent 的话原样说出来。agent 的一整轮就是这一次调用，所以：

- **重启不重做。** 先记意图再开口；断在半路按「结果不明」收场，告诉用户断之前在做哪几步，说「继续」就接着原来的会话做。
- **随时能停。** 取消时收掉整个进程组，会话还在。
- **看得到步骤。** 跑着的时候每一步从输出尾巴里认出来，走脚本子调用的同一条直播帧；做完留在结果里。
- 一轮最多两小时。中途说的话排着，这一轮完了再交给它。

Runtime 为此只多了一样：`ToolSet::driven`，除 `codemode` 外允许直接调指定的那一个工具，并把它的结果留在 `details` 里。App 绕不过去，
因为「模型只能直接调 `codemode`」是 Runtime 定的。这个工具不声明给任何模型。

### 6.2 它知道什么

- **人设和记忆**：系统提示里 `base` 换成一份给 agent 的（`agent_base`），SOUL、项目规范、共享记忆、MEMORY 照旧。agy 能接在自己的
  系统提示后面，每轮都带；别的 agent 在开新会话时写在第一句话前面。
- **对话**：它存着自己参与过的，平时只说新的。会话编号在上一轮的结果里，不另存。换过模型、上一轮没起来，把它没听到的补给它；
  第一次接手、换了工作目录、旧会话打不开，就开一个新会话，带上之前的对话（最多 4 万字，留最近的）。
- **Komo 的工具**：`memory`、`item`、`task`、`context` 和接入的应用，经 `POST /mcp/agent`（MCP，HTTP）给它。凭证每轮新发一张，只认
  这段对话，这一轮结束就作废。每次调用照样过 `guard`。它不支持 HTTP 的 MCP 就没有这些。

换回普通模型时记录都在，接着聊就行。

### 6.3 它要动手时

规则同 §3。要用户点时停下这一轮，把等什么告诉用户；点了卡片会叫醒它，在同一个会话里接着做。调 Komo 自己的工具不重复问。

### 6.4 什么时候不用它

- 派出去的任务、定时、「主动看看」、沙箱里的对话仍用普通模型。默认 Bot 选了 agent 时，这些和起标题、写摘要用目录里按名字排的
  第一个普通模型，所以普通模型至少要留一个。
- 不自动换到备用模型，也不自动压缩：上下文是它自己的。Komo 不知道它的用量。
- 还有 Bot 在用的 agent 关不掉、删不掉，它用着的模型也去不掉。
