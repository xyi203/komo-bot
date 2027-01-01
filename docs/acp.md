# ACP：把活交给别的 agent

> 状态：现行规格（2027-01-01）。不带文件名的章节号指本文。

Bot 可以把一件事交给这台机器上的另一个 agent（只要它会说 ACP，比如 `agy`、Gemini CLI、OpenCode），等它做完拿回结果。两边说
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
# enabled = false
```

- 一个开着的都没有时没有 `tools.agent` 这个工具。改了下一次调用就生效，不用重启。
- 命令不经过 shell：认引号和反斜杠，不展开变量，不认管道。在 Gateway 的 PATH 和 `~/.local/bin` 里找，装在别处写绝对路径。
- 登录用 agent 自己的命令，在跑 Gateway 的机器上、用跑 Gateway 的用户登录一次。Komo 不碰它的凭证。
- 子进程不继承 Gateway 的环境，和 `bash` 拿到的一样，再加 `env` 列出的。
- 用什么模型、权限模式用 agent 自己的默认设置。**权限模式要留在「先问」**：它自己放行的动作不会来问，§3 的规则就管不到。

接口：`GET /v1/acp`；`PUT /v1/acp/{name}` 加或改，没带的不动；`DELETE /v1/acp/{name}`；`POST /v1/acp/{name}/check` 试连。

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

代码：协议与进程在 `komo-tools/src/acp.rs`，工具在 `komo-app/src/runtime/agents.rs`。Runtime 没有改。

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
答复只选「允许这一次」，不选 agent 自己的「以后都允许」，否则会记进它的设置、绕过这里。

## 4. 谁不能用

- 只读的 Bot 和「主动看看」。
- 沙箱里的写代码任务（`docs/sandbox.md`）：agent 在 Gateway 这边跑，不在沙箱里。别的 Bot 也不能把 `cwd` 指进任务的代码副本。

## 5. 挡不住的

和 `bash` 一样，这是防手滑，不是隔离：它用跑 Gateway 的用户身份，脚本里做的事看不到，不来问的动作也管不到。
