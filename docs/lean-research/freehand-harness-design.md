# Freehand harness 设计拆解（2026-12-03，读 microsoft/FreeHand main 源码）

主要文件：`src/freehand/runtime/agent.py`（1854 行，含 loop）、`providers.py`、`compaction.py`、`calltrace.py`、`progress.py`、`hooks.py`、`snapshots.py`、`prompt.md`、`docs/config.md`。

## 1. Agent loop：一个 while True（`run_turn`，agent.py:1662，约 170 行）

每圈固定顺序：
1. 停止条件：`max_turns`、`max_cost_usd`（成本上限在调模型前后各查一次）
2. 采用模型对 `transcript.json` 的编辑（按 sha 比对）
3. 把积压的 harness 提示（notes）合并成一条消息
4. 投递用户中途发来的消息（inbox 队列）
5. （可选，默认关）压缩
6. 调模型
7. 出错按"修复后继续"的阶梯处理（见第 3 节）
8. 拆出 tool calls，**按顺序逐个**执行（没有并行）
9. 再查一次本轮里通过 bash 做的上下文编辑
10. 追加一行计量（status line）
11. 落盘 transcript + meta
12. 本轮回复里没有 tool call，turn 就结束；被输出上限截断的不算结束

没有 done 工具、stop hook、计划步骤、反思、子 agent 或工具路由。是否结束完全看模型还发不发 tool call。

## 2. 状态全部是文件，崩溃恢复很粗
- `transcript.json`：发给 API 的 items 原样存放，用的是**各家 API 的原生格式**，所以模型编辑的就是实际要发出去的内容
- `.state/meta.json`：计数器、成本、sha；`transcript.last_good.json`：API 最近一次接受的版本
- 每轮结束整体重写一次。重启时 `load_state` 之后调 `repair_tool_pairs`：凡是没有结果的 tool call，补一个"进程中断、没有结果"的错误结果，让模型自己判断要不要重跑
- **不做确定性重放**，代价就是崩溃时正在执行的那条命令要模型自己重做

## 3. 出错时：修好协议，再告诉模型
harness 只负责让请求重新变得合法，不替模型决定策略。每种修复都追加一条 `[harness] ...` 提示，用 developer/system 消息告诉模型：
- 模型编辑过的 transcript 被 API 400 拒绝 → 回滚到 last_good，并告知
- tool call 和 result 配不上对 → 补错误结果
- 图片被拒 → 删掉所有图片，并告知
- reasoning 签名失效（比如换了模型）→ 删掉 reasoning
- 上下文溢出 → 开了压缩就强制压一次，否则以 `context_full` 结束
- 连续 3 次空回复 → 报错结束
- 网络和限流：`call_model` 里分层重试（请求、流、连接各有预算），另有一张不可重试错误码表

## 4. bash 工具（agent.py:1475）
- `bash -lc`，独立进程组，超时到了杀整个进程组；`timeout_s` 由模型指定，范围 1–86400 秒，默认 120
- **每次调用的完整输出写入文件** `log/outputs/t{turn}_c{k}.txt`。返回给模型时超过 40k 字符就截掉中间，并附上完整文件路径，模型需要时自己 `sed` 或 `grep` 去读
- 末尾附 `[exit N, Xs]` 或 `[killed after Ns timeout]`
- 子进程环境变量过滤：可以去掉 `*KEY*`、`*SECRET*`、`*TOKEN*`
- 不提供后台工具：说明里只写一句 nohup 加日志文件

## 5. 计量（status line）
每轮追加一行：`turn | context X / window | total in (cached) out | $cost | 分钟`。内置价格表（按模型，区分长上下文档位），`config.json` 可以覆盖；价格未知时不显示成本，不显示错误的数字。

## 6. Provider 抽象（providers.py 文件头）
约 10 个方法：`user / note / tool_result / digest / open_calls / pair_calls / strip_images / strip_reasoning / send`。
transcript 保持各家原生格式，不做统一中间格式。Claude 的 cache breakpoint 由 provider 在发送时打上，存储时不打标，所以断点位置变化不会被当成内容修改。

## 7. 不给模型看的那一侧（人用的机制，不进提示也不进工具）
- **calltrace**：每次请求和响应、每次上下文编辑，都以内容寻址的方式无损记录（blobs.jsonl + requests.jsonl），放在模型读不到的目录。模型删掉的上下文能审计，但模型自己找不回来
- **hooks**：`pre_bash / post_bash / post_turn / on_session_start`，只能写在用户配置里，项目配置加不了；`pre_bash` 返回非 0 就拦下命令，并把原因告诉模型。安全策略放在这里，不写进提示
- **snapshots**：每轮开始前用一个私有 git 仓库给工作目录做快照，供 `/undo` 使用，不动项目自己的 git
- **session lock**：用 flock 防止同一会话被两个进程同时写
- **插话（steering）**：用户在模型工作时发来的消息先进队列，下一次调模型时投递；Responses WebSocket 模式下可以直接注入正在生成的响应

## 8. 默认关闭的可选功能
- 压缩：改编自 pi-mono 的滚动摘要，保留最近 20k token 原文
- 进度提醒：模型长时间不说话就提醒它报一下进度

## 对 komo 的启发
1. **loop 可以压成一个函数**：停止检查、采用编辑、投递消息、调模型、修复、执行工具、计量、落盘。komo 现在 generation 有 1833 行，主要复杂度来自 checkpoint 推进、嵌套任务和压缩经济账。
2. **恢复机制可以降级**：从"确定性重放"降到"每轮落盘 + 给没结果的 tool call 补错误结果"，这是代码量减少最多的一项。但 komo 有无人值守和对外发送的场景，崩溃后重跑可能导致消息重复发出，要先判断能不能接受。这一点需要主人拍板。
3. **出错统一用 `[harness]` 提示告诉模型**，不在提示里预先写规则。
4. **工具输出落文件 + 截掉中间 + 附路径**：可以替代 komo 的 read 分页、结果投影这类机制。
5. **安全和审计放到人这一侧**（hooks、trace、快照），不放进工具或提示。
6. **每个 provider 用原生格式**，省掉统一格式的转换层。前提是 komo 也要支持模型编辑上下文，否则这一条收益不大。
