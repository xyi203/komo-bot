# codemode 参考（tool://codemode/doc）

工具参数：`description`（一句人话，界面当步骤标题）、`code`（TypeScript 或 JavaScript，按 async 函数体执行，顶层可直接 `await` / `return`，报错行号与 `code` 逐行对齐）、`timeout_s`（可选）。

脚本跑在纯内存的 djs 沙箱里：语言本身没有文件、网络、子进程、环境变量，一切外部操作都经下面的入口。脚本之间不共享状态。

## 入口

| 名字 | 作用 |
|---|---|
| `` $`命令` `` | 跑 bash。`${}` 插进去的值自动按 shell 单词转义（数组逐项转义、空格连接），模板里的反斜杠原样交给 shell。返回 `{ status, text, result }`：`text` 是 stdout，stderr 非空时接在 `[stderr]` 后，非零退出时开头一行 `exit=N`。非零退出不抛错、不算工具失败：`status: "failed"`，退出码在 `result.exit_code` |
| `read(path, options?)` | 读文件，能看图；返回 `{ status, text, result }`，文件不存在时 `status: "failed"`、不抛错；读图片时 `text` 是一行说明，图片附在结果里（宽于 1280 像素的默认缩到 1280 宽；看细节用 `read(p, { crop: { x, y, width, height } })` 裁一块，或 `{ maxWidth: 0 }` 看原图）；大文件截断并列出没读的行范围。除了本地路径还认资源入口：`skill://`（列 skills）、`skill://<名字>[/文件]`（默认 SKILL.md）、`tool://`（列工具）、`tool://<工具>[/doc\|/schema]`、`artifact://…`（本会话的工具输出与产物） |
| `edit({ path, edits: [{ match_text, replace_text }] })` | 改文件。同一文件多处放进一次 edit；**原子**：有一处不匹配就整批不改 |
| `await tools.<名字>(args)` | 调外部服务（MCP 等）和 komo 自己的四个工具 `item`、`task`、`memory`、`context`。参数是单个对象；名字里的 `-` 写成 `_`；写错名字立即抛带候选的 `ToolError` |
| `await api(...)` | 查工具签名，见下节 |
| `text(value)` | 加一段输出：字符串原样；子调用结果 `{ status, text, result }` 只打它的 `text`（失败前加 `[失败] `，bash 非零退出不加）；其他值转缩进 2 的 JSON（支持 Map / Set / BigInt / Error）。没调过 `text()` 时，非 undefined 的顶层 `return` 值当输出 |
| `console.log / warn / error / info / debug` | 附在输出末尾 |
| `ToolError` | 工具调用失败或被拒时抛的 Error 子类，可 `try/catch` |
| `TOOLS` / `ALL_TOOLS` | 能调的工具名列表 / `[{ name, description }]` |
| `searchTools(q, limit=8, ns?)` / `describeTool(name)` / `describeNamespace(name)` | 旧的发现函数，返回对象而不是文本；要原始 JSON Schema 时用 `describeTool` |

新建或整体覆盖文件、搜索，都用 shell（`` $`rg …` ``、`` $`cat > f <<'EOF' …` ``）。

## api()：查工具

返回一段精简的 TypeScript 签名文本，直接 `text(await api(...))` 看。

- `api("github")`：服务名，写法随意（`github` / `mcp__github` / `mcp__git-hub`）。给该服务所有工具的签名；超过约 6000 字符只列工具名，再按工具名查。
- `api("create_issue")`：工具名（全名、`服务.短名`、短名都行；短名重名最多给 5 个）。给完整描述加签名。
- `api({ query: "建 issue", namespace?, limit? })`：按功能搜，默认 6 个；前两个给签名，其余一行一个。限定的服务够小就整个给出。
- 其他字符串当 query；`api()` 不带参数给服务总览；一次可传多个参数，结果按顺序拼起来。
- 签名里描述只留第一句（后面还有标 `…`），参数说明截到 120 字，嵌套对象展开两层，必填在前。

系统提示里列的是会话开始时的服务清单；中途变了会在某一轮输入后面补一条说明，以补的为准。

## 子调用的返回

所有子调用（`$`、`read`、`edit`、`tools.*`）都返回 `{ status: "completed" | "failed", text, result }`，先查 `status`。

- MCP 的 `result` 是原生 CallToolResult：数据在 `structuredContent`，或 `JSON.parse(content[i].text)`；外层没有 `data`。
- `text` 放得下（30 KiB / 2000 行以内）给全文；放不下给头尾各一段并附 `artifact://…/result`，要全文用 `read("artifact://…")` 读回。
- `text` 是干净正文，不带 `[bash · 完成 · …]` 抬头和 `exit=0 stdout=…B` 那行，可以直接 `JSON.parse(r.text)`。
- 参数错、执行失败会 reject 成 `ToolError`；bash 非零退出（看 `status` 与 `result.exit_code`）和 `read` 找不到文件不算，`edit` 对不上照旧抛。

## 并发与上限

- 所有子调用都是异步的：`Promise.all` 并发、任一失败整体 reject（其余照常跑完）；`Promise.allSettled` 逐个看结果。没 await 的调用也已发出，脚本结束后会等它们落下。
- 一次脚本最多 256 次子调用，超了的调用直接抛 `ToolError`。
- 脚本里不能再调 `codemode`。
- `timeout_s` 是**让出时间**，不是杀掉的时限。默认：用户开的对话 45 秒、worker 600 秒；上限：对话 600 秒、worker 7200 秒（以系统提示里的数为准）。
- 到点脚本不被杀：这次调用带着已有输出和「[脚本到点 Ns，已转后台 #短号]」结束，JS 和在跑的子调用继续跑，跑完作为一条「[后台脚本 #短号 …结束]」消息唤醒你，里面是让出之后的输出和调用摘要（让出后读到的图不附，要看再 read）。转后台的脚本最多再跑 30 分钟。
- 用户插话时不等到点：对话里的脚本跑过 3 秒还没完，就同样转后台，让你先回用户。
- 慢的就让它转后台，不要 sleep 轮询，也不用重跑。同一轮就要结果：`tools.task({ action: "wait", id: 短号, timeout_s })`（对话会话最多等 9 秒，worker 600 秒）；拿到了就不会再作为消息交回，没等到就说还在跑，结束时照常交回。不要循环反复 wait。
- 要停：`tools.task({ action: "stop", id: 短号 })`。结果回来之前不要改它正在写的文件。
- Gateway 重启时转后台的脚本没法续跑：唤醒里列出已执行的子调用，不会自动重跑。

## 结果与失败

- 正常：各段 `text()` 按顺序，`console` 随后。只在失败、结果不明、跑满 10 秒或要截断时有 `[codemode · 状态 · 耗时]` 抬头；末尾调用摘要（如「调用了 3 次工具：bash×2、read×1；bash 非零退出 1 次（exit 1×1）」）只在有 bash 非零退出、调用超过 5 次或正文要截断时给。
- 到点让出：开头一行「[脚本到点 Ns，已转后台 #短号]」（因插话让出时是「[用户插话了，脚本跑了 Ns 还没完，已转后台 #短号]」），接着是让出前的输出；最终输出在之后的唤醒里。
- 子调用失败但脚本处理掉了：失败计数放在开头，整体仍算完成。
- 脚本抛错：先给异常首行和调用摘要，再接已有输出、console 与堆栈（行号即脚本行号）；最多列 8 个子调用的编号、工具名、状态与 `artifact://…/result`。

## store / load：跨调用的小状态

- `store(key, value)` / `load(key)` 同步，在同一会话的多次 codemode 调用之间保存 JSON 值；每个对话会话、每个 worker 各一份，Gateway 重启后仍在。`key` 必须是字符串。
- `load` 返回副本（改它不动 store）；没有这个键时是 `undefined`。`store(key, undefined)` 删键。
- 写入只在脚本**成功结束**时提交：抛错、被 stop、被 Gateway 重启打断的脚本一个都不提交。到点让出的脚本跑完成功才提交，让出那一刻别的脚本还看不到。同一会话并发的脚本按键后写的赢。
- 上限：单值 JSON ≤ 262144 字符，全部键 + 值 ≤ 1048576 字符；超了在脚本里抛 RangeError；不可序列化（函数、BigInt、循环引用）抛 TypeError。store 只放 ID、摘要这类小状态；大数据留在变量里或用工具写进文件。
- 存函数：存源码字符串，下次 `eval(load("f"))` 取出来调用。djs 的 `eval` 是间接 eval（严格模式、全局作用域）：取出的函数能用 `tools`、`$`、`read`，看不到脚本里的局部变量。

```ts
store("helper", "(async (p) => (await read(p)).text.length)");
// 下一次调用：
const size = eval(load("helper"));
text(await size("README.md"));
```

## 被打断（Gateway 重启、超时）之后

脚本**不会重放**：只告诉你已经执行了哪些子调用、各自的原始输出在哪。

1. 先按给出的 `artifact://` 读回已执行的子调用结果，核对做到了哪一步。
2. 写操作（改文件、发消息、MCP 写）已经执行过的不要再做一遍；只补剩下的步骤，不要整段重跑。

## 常见坑

- `read()`、`` $`…` `` 返回的是对象 `{ status, text, result }`，不是字符串：要正文用 `r.text`；`read` 找不到文件不抛错，先看 `r.status`。
- 用 `` $`cat …` `` 的 `text` 读文件再写回之前，确认 `text` 里只有文件内容；读文件优先用 `read()`。
- `edit` 是原子的：批量改时一处 `match_text` 对不上就全部没改，改完要核对。
- 模板字符串里写 shell 时注意反引号与 `${`：要原样给 shell 的 `$` 写成 `\$`。
