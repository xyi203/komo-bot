# Freehand 和 hermes：agent loop 与上下文管理对比（2026-12-03）

源码版本：Freehand 用 microsoft/FreeHand main；hermes 用 /Users/xyi/oss/hermes-agent @ 82d59654dd（v0.23.6 之后）。
hermes 的依据：`agent/AGENTS.md`、`agent/conversation_loop.py` 加 `agent/turn_*.py`、`website/docs/developer-guide/context-compression-and-caching.md`。

## 一句话
- **Freehand**：harness 只保证请求合法，上下文的增删全部交给模型（模型直接编辑 transcript 文件），压缩默认关闭。
- **hermes**：harness 全面管理上下文。它的核心约束是"不能破坏 prompt cache"，所以压缩是唯一允许修改上下文的操作，并且有两层阈值、四个阶段、可插拔引擎。

## Agent loop

| | Freehand | hermes |
|---|---|---|
| 主循环 | `run_turn` 一个 while 循环，约 170 行（agent.py 共 1854 行） | 同样是同步 while 循环，拆成 36 个 phase 文件，共约 16.4k 行（`conversation_loop.py` 1994 行加 `turn_*.py`） |
| 结束条件 | 回复里没有 tool call；`max_turns`；`max_cost_usd` | 没有 tool call；`max_iterations`（默认 500，子 agent 50）、迭代预算，超出后还额外给一次收尾调用；`execute_code` 内部的调用不计入预算 |
| 工具 | 只有 bash，按顺序执行 | 几十个工具，约 19 个按需加载；`todo`、`memory` 这类 agent 级工具在 `inline_tool_executors` 里截获处理 |
| 中途插话 | 用户消息先入队，下次调模型时投递；Responses WebSocket 模式可注入正在生成的响应 | `/steer` 作为一条独立的 user 消息，插在 tool result 之后（这是唯一允许的插入方式），坚持 role 严格交替 |
| 出错处理 | 修复协议，再追加一条 `[harness]` 提示：回滚上次被接受的版本、补齐 tool 配对、删图片、删 reasoning | 每种错误一个 phase 文件：`turn_api_error`、`turn_overflow`、`turn_truncation`、`turn_empty_response`、`turn_recovery_autorecover`（耗尽后等待再重试的阶梯）等 |
| 卡死保护 | 不处理（bash 超时由模型自己定） | `turn_liveness`：600 秒没有进展就中断，释放会话 |
| 崩溃恢复 | 每轮落盘；重启时给没有结果的 tool call 补一个错误结果 | state.db 加 session 租约（lease/fence），压缩带 checkpoint；一个 gateway 独占所有会话 |

## 上下文管理

| | Freehand | hermes |
|---|---|---|
| 谁决定删什么 | **模型**：编辑 `transcript.json`，按 sha 检测到修改后采用；API 拒收就回滚到 last_good | **harness**：`ContextEngine` 的 `should_compress` / `compress`，可换成插件（例如无损的 LCM，并提供 `lcm_grep` 给模型用） |
| 自动压缩 | 默认关闭，可选开启（改自 pi-mono 的滚动摘要，保留最近 20k token） | 两层：gateway 卫生线 85%（每条消息进来前检查，兜底用）；agent 压缩器 50%（在循环里检查，用真实 token 数） |
| 压缩算法 | 一次 LLM 摘要 | 四个阶段：① 不调 LLM，把旧 tool 输出（超过 200 字）替换为占位；② 定边界：保护开头几条，尾部按 token 预算保护（上限是窗口的 20%），不拆开 tool 组；③ 用辅助模型写结构化摘要，下次压缩时在上次摘要的基础上更新；④ 组装，并清理孤立的 tool 配对 |
| 被压掉内容的补救 | 不需要，模型自己删的自己清楚 | 被压掉的 skill 留下 `[SKILL_PRUNED…]` 标记，摘要末尾加一条"用之前先重新加载"的规则；不确定的内容标 `UNVERIFIED:` |
| 提前准备 | 无 | 可选开启：快到阈值时在后台先写好摘要，到点直接拼上，不卡住当前这一轮 |
| token 计数 | 用上次响应的真实 usage，模型编辑后先按估算显示 | usage anchor：上次 API 的真实数加上之后新增消息的估算；按内容指纹识别，持久化在会话行上，跨进程有效 |
| 缓存 | provider 在发送时打 cache breakpoint，存储时不带标记 | 第一原则：会话期间系统提示字节不变，不换工具集、不重新加载记忆，压缩是唯一被允许的破坏缓存的操作；需要中途注入的内容（skill、子目录 AGENTS.md 提示、记忆召回）只能放进 user 消息或 tool result；Anthropic 用 system_and_3 断点，TTL 自动在 1h 和 5m 之间选 |
| 大 tool 输出 | 写进文件，返回时截掉中间、附上路径（上限 40k 字符） | 超长的部分写进文件，返回时附上引用；terminal 工具说明里写明"输出会截断，完整内容在文件里，别用 head/tail 自己截" |
| 模型能看到的计量 | 每轮一行：上下文、token、成本、耗时 | 没有让模型看的计量；`context_breakdown` 和用量只给人看 |

## 规模
- Freehand 运行时核心（agent、providers、compaction、calltrace 等）约 4k 行，其中 loop 约 170 行。
- hermes：loop 约 16.4k 行，压缩约 14.4k 行，prompt cache 约 3.3k 行，`prompt_builder` 1.8k 行。v0.22 整体已经瘦身 34%，仍有约 70 万行。

## 对 komo 的取舍建议
1. **基本模型选 Freehand 的"模型自己管 + 计量"，兜底选 hermes 的"压缩是唯一允许破坏缓存的操作"。** komo 是常驻服务，会话很长，完全不压缩不现实；保留一个阈值兜底（相当于 hermes 的 85% 卫生线），平时交给模型自己处理。
2. **hermes 的第 ① 阶段"清掉旧 tool 输出"几乎零成本，可以直接借鉴。** komo 已有的衰减（decay）就是这个思路，保留。
3. **hermes 的缓存纪律值得原样照搬**：系统提示在会话内字节不变；中途注入的内容只能走 user 消息或 tool result。这条和 Hindsight 召回直接相关：如果做自动召回，结果也只能放在这两个位置。
4. **tool 输出写文件加附路径**，两家做法一致，可以照做。
5. **不要学 hermes 的规模。** 它的复杂度来自多 provider、多入口、多 profile 的产品面；komo 精简的目标正好相反。
