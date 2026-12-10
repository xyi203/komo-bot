# 历史修复 → 属性测试

把仓库里每一个修复提交都过一遍：能写成**性质**的，写成 proptest，性质概括的是那一类 bug，不只是当时那一个输入；
再把修复**撤回**（或按原 bug 的样子注入），确认测试会失败——撤回不失败的测试只是装饰。

- 统计口径：`git log --no-merges 8224235a` 里标题含「修 / fix / bug / 回归」的 59 个提交，外加这次写测试时新发现的 1 个 bug。
- 测试都在被测模块旁边的 `props.rs`（`#[cfg(test)] mod props;`），跑：`cargo test --workspace -- props`。
- proptest 只作 dev 依赖，关掉了 fork / timeout 特性；失败时生成的 `proptest-regressions/` 不提交。
- 「撤回核对」一列：**失败✓** = 撤回 / 注入后该测试失败（测试有效）；**未核对** 写明原因。核对日志与注入点见文末。

## 一、写成了属性测试的

| 提交 | bug | 根因 | 性质（测试名） | 撤回核对 |
|---|---|---|---|---|
| 8cc77544 | 模型流式回复偶发乱码 | SSE 解码按网络分段各自 `from_utf8_lossy`，分段切在汉字中间就成 U+FFFD | 任意切块喂给解码器与一次喂完结果相同（`sse_decoding_is_independent_of_how_the_bytes_are_chunked`）；流在字符中间断掉时报出残留字节而不是吞掉（`a_stream_cut_inside_a_character_reports_trailing_bytes`） | 撤回 sse.rs：失败✓ |
| 60530989 | 用量行常显示 context 0、in 0 | 中转在后续帧补全 0 的 usage，「后到为准」把真数盖成 0 | 一轮里每项用量是所有帧报告值的最大值、与帧序无关：通用合并（`merged_usage_is_the_maximum_of_what_was_reported`）、Anthropic（`every_usage_field_is_the_largest_reported_in_the_round`）、Chat（`every_usage_field_is_the_largest_reported_in_the_stream`） | 撤回 anthropic+chat：失败✓；merge_reported 改回后到为准：失败✓ |
| 2b6c8b7d | 轻量模型的工具参数被拒、截断回复被执行 | 参数只做严格 JSON 解析、不按 schema 转换；截断的参数被补全后当真执行 | 严格合法的参数原样通过（`strict_arguments_pass_through_unchanged`）；字符串里的裸控制字符能修复（`raw_control_characters_inside_strings_are_repaired`）；流没收完时截断的参数一律不收（`a_truncated_argument_is_never_accepted_from_an_incomplete_stream`）；完整成员之后被截时补闭合恰好保留那些成员（`closing_a_cut_after_a_whole_member_keeps_exactly_those_members`）；schema 转换：写对的不动且幂等（`valid_arguments_are_left_alone`），数字 / 布尔写成字符串、可选字段填 null 能转回原参数，声明 string 的不动（`stringified_scalars_and_optional_nulls_coerce_back`） | json_repair 只严格解析：失败✓；截断也补闭合：失败✓；coerce 三处注入：见文末 |
| 91b30799 | 7 处执行摩擦，其中 ① prompt_cache_key 超长被 provider 拒 ② Gateway fd 上限抬不上去（macOS 停在 256） | ① key 不截断 ② 一次要 TARGET 被拒就放弃 | ① key 是原 key 按字符截到 ≤64 字节的前缀（`the_prompt_cache_key_is_a_char_prefix_within_the_limit`）② 任意硬上限下候选档位非空、首档 min(硬上限, TARGET)、严格递减、不超硬上限（`open_file_candidates_descend_within_the_hard_limit`） | ① 不截断：失败✓ ② 只试 TARGET：见文末 |
| ec44e017 | 就地修订工具结果后 Anthropic 报缓存断点超限 | 修订时在被改的每条消息上都打断点，超过协议的 4 个 | 任意消息与修订组合下 messages 上的断点 ≤2（加 system/tools 不超 4），去掉断点后与原消息逐字相同（`message_breakpoints_stay_within_the_protocol_limit`） | 每条 user 都打断点：失败✓ |
| 55beb8e8 | 回放历史时 DeepSeek 报 400 | 回放把 assistant 的 thinking / text / tool_use 块按类型重排 | 回放保留每个块的原始顺序，角色严格交替（`replay_keeps_every_block_in_order_and_roles_alternate`） | 三种注入（重建时重排、相邻同角色不合并、存下的块排序）：均失败✓ |
| f215fcff | 客户端收不到任何 SSE 事件 | Gateway 的 `data:` 只写事件负载，客户端按完整 SseFrame 解 | 任意 SseFrame 经 `encode_frame` 写出、任意切块后经客户端 `FrameParser` 读回完全相同（`every_encoded_frame_reads_back_through_the_client_parser`） | 失败✓（见文末） |
| b48bd278 | API bearer 比较有时序侧信道 | 用 `==` 比较令牌 | 常数时间比较与 `==` 结论一致，差一位、前缀都不算相等（`constant_time_eq_agrees_with_equality`） | 失败✓（见文末） |
| d085d21e | 定时触发期间的暂停 / 改时间被冲掉 | 触发完无条件写回下一槽 | 任意一串并发的暂停 / 恢复 / 改时间 / 改定义之后，`advance_from` 只在调度状态未变时写，不写时 Job 一字不变（`advancing_never_overwrites_a_change_made_while_firing`） | 失败✓（见文末） |
| 8cbdd71e | 会话消息同一秒内顺序错乱 | 按秒级时间戳排序 | 不同毫秒生成的 UUIDv7 id，字符串序就是时间序（`ids_from_different_milliseconds_sort_in_time_order`） | 失败✓（见文末） |
| 0233a1e7 | codemode 子调用显示（含摘要截断） | 原实现已重写；同类风险：按字节截到半个字符会 panic | 子调用摘要按字节 / 字符截都落在字符边界、被截时以 … 收尾、不超上限（`nested_summaries_cut_on_char_boundaries`） | 失败✓（见文末） |
| c8084218 | 大结果反复全文发送 | 没有短视图 | 短视图的头尾摘录是原文前缀与后缀、各不超预算、头+省略+尾=原文长度、放得下整段给（`the_decayed_excerpt_is_a_prefix_and_a_suffix_within_budget`）。注：只覆盖摘录这一环，「给过 N 次后换短视图」的计数逻辑依赖日志回放，未写成性质 | 失败✓（见文末） |
| （同类）| 事件预览 ≤1 KiB 截断 | 按字节截会切出半个字符 | 预览是原文按字符边界截到上限的最长前缀（`the_preview_is_the_longest_char_prefix_within_the_limit`） | 失败✓（见文末） |
| **新发现** 15556a34 → 89fc8563 | 子进程输出摘录把汉字截成半个（`komo-tools/src/tools/process.rs`） | 头尾按字节截，预览里出 U+FFFD | 输出按任意分段到达都不把字符截成半个；放得下是原文，放不下是原文前缀 + 省略说明 + 原文后缀，长度对得上（`the_excerpt_never_splits_a_character`） | 先提交测试（失败，输出出现 `一���`），再单独提交修复：失败✓ |

## 二、没写成属性测试的

**A. 改的代码已经不存在（旧实现整体重写或删除）**——修复本身无处可撤回；同类性质在新实现里有的已列入上表。

| 提交 | bug | 为什么不写 |
|---|---|---|
| 00aa22d8 | 合并后分层变量遮蔽、两条断言 | 改的文件已删除；修的是测试本身 |
| cc5744c0 | TUI 空闲时光标乱闪 | TUI 已删 |
| 60eeffba | TUI 清单不刷新外部答复 | TUI 已删 |
| 108d2ac9 | TUI 草稿回滚区 | TUI 已删 |
| def1c543 | TUI 连接更新时空转占 CPU | TUI 已删 |
| 3e97e99f | rg 写满上限后空转到超时、长行 | rg 工具已重写（现在走 bash），旧代码不在 |
| 9e31cb59 / 870c7014 / f5d55363 | 注释、文档里的过期说法 | 文案 |
| 47df30f4 | 稀疏 retention base 读不出来（要求 seq 连续） | komo-core / komo-infra 已删，存储改为 durable 日志 |
| 0b2a7290 | 记忆反查字段没落库 | 旧 runtime 已删，记忆改造后无此字段 |
| ac9f5365 | 轮间 hook | 功能，不是修复；插件机制已删 |
| 5d0df576 | 无人值守 turn 的权限分支从未生效 | 旧权限策略已删 |
| 880324e3 | L3 回忆对中文失效 | 旧记忆实现已删（feb8b7a9 重做） |
| fedaf6ed | todo 工具门槛 | 提示词文案；todo 工具已删 |
| a87fe858 / 5e10353a / b331d37b | Electron / 旧前端布局 | 旧前端已删，且是布局 |
| 4a8ab391 | LLM 调用没有超时、缺失会话报错 | rig 已移除，现在超时在 komo-llm 的连接层；行为依赖网络，属集成测试范畴 |
| efae878a / 7a75acc7 | 技能检查、旧改名的优先级 | 对应模块已删 |
| 53ca857b | 飞书 ws：rustls provider panic、null 字段 | 外部服务与依赖特性选择 |
| 9e53e916 | GUI 跨域被拦 | 外部（浏览器 CORS）行为，HTTP 路由已重写 |
| d7956b82 | turn panic 后会话卡死 | 旧 runtime 已删；现在由 durable 执行器的恢复路径负责，已有集成测试 |
| 14c99896 | 回放不恢复轮次计数、计数可被旧事件拉低 | 派生写入（`repos/derive.rs`）已被后续存储重写替换，原函数不在 |

**B. 不是逻辑 bug：文案、配置、依赖、测试本身、外部服务**

| 提交 | 内容 | 原因 |
|---|---|---|
| c9b9fa38 | 菜单项撞上 .danger 样式 | CSS |
| e129ecd1 | 设计规范与 PRODUCT.md 过时内容 | 文档 |
| 8a902304 | 附件按钮、侧栏不显示空会话、desktop 打包误跑 pack | 界面 + 构建脚本；「空会话不显示」是一行过滤，没有可概括的输入空间 |
| 9d806677 | 依赖升级后编不过（turso 链进两份） | 依赖 / 构建 |
| d0b6708d | 两个测试在 macOS 必挂 | 测试本身的平台假设 |
| d84f7681 | 不稳测试（task 与 gate 分两轮） | 测试脚本，产品行为正确 |
| 229fcb30 | 两个偶发失败：工具抢先返回 Cancelled、临时库首写 | 竞态时序；结论（取消算赢）是一个分支选择，已有单测 |
| 4c717ae3 | 周期任务空转日志降到 DEBUG | 日志级别配置 |
| 87d84bb7 | 精简后遗留的过期测试、拒绝 Run 内答复介入、改名 | 测试与改名；「拒绝 Run 内答复」是权限判定的单一分支，已有单测 |
| d3744ce8 | 定时提示词被冻成说明快照 | 一次性的数据流接错（快照取错字段），已有单测；没有可变的输入空间 |
| feb8b7a9 / 186982a2 / f60e769b | 记忆改造、客户端迁移、改动记录 | 功能提交，标题里的「修」是顺带的界面 / pattern |

**C. 有逻辑但需要整套运行时（重启、调度、子进程），属于集成 / 端到端测试，不适合属性测试**

| 提交 | bug | 现有保护 |
|---|---|---|
| 24ebb1a9 | 后台命令完成通知没及时并入宿主 | 提交自带可控子进程回归测试 |
| 01f4ece1 | Gateway 里重启自己卡住、旧执行者上的 Run 不接续 | lifecycle 集成测试 |
| 1f03eaf7 | 重启续跑时核对不出结论就停下等人 | durable harness 测试 |
| 865c8ffa | 重启后聊天 watcher 没重挂 | run_watch 测试 |
| 4a5aa318 | W5 验收缺陷（挂起交还 claim、启动回收、坏会话停自己等） | durable 恢复测试 |
| 0b334aa6 / 6c543ade | 续跑段的 skills / 记忆注入与受理时不一致 | 「快照逐字复用」——是性质，但输入是整段 Run 状态，用现有快照测试守着；可作为后续候选 |
| 2a0dff49 | codemode 子调用不落账、中断后整段重跑 | codemode 持久化测试 |
| c5f0e022 | 插话让前台 bash 提前转后台；read 印出版本 | 行为改动，已有单测 |
| d085d21e（其余三项） | 重叠检查受最近 50 条限制、MCP 回调、skills 预载 | 前一项需要库与外部 OAuth，后两项是接线；第一项已写成性质（见上表） |

## 三、撤回核对日志

`/tmp/regress/verify.py` 逐条：把注入点替换掉 → 只跑对应的 props 测试 → 记结论 → 还原文件。结论里同时记了跑到的测试数，0 个不算数。

| 注入 | 结论 | 测试 |
|---|---|---|
| 8cc77544 sse 撤回 | 失败✓ |  |
| 60530989 llm anthropic+chat 撤回 | 失败✓ |  |
| 60530989 merge_reported 后到为准 | 失败✓ |  |
| 2b6c8b7d json_repair 只严格解析 | 失败✓ |  |
| 2b6c8b7d 截断也补闭合 | 失败✓ |  |
| 91b30799 prompt_cache_key 不截断 | 失败✓ |  |
| ec44e017 修订时每条 user 都打断点 | 失败✓ |  |
| 55beb8e8类 重建时块重排 | 失败✓ |  |
| 55beb8e8类 相邻同角色不合并 | 失败✓ |  |
| 55beb8e8类 存下的块回放时排序 | 失败✓ |  |
| process.rs 15556a34 修复前测试失败（输出出现 U+FFFD），89fc8563 修复后通过 | 失败✓ |  |
| 同类(半个字符) 投影摘录按字节截 | 失败✓ | projection::props, ran=1 |
| 同类(半个字符) 事件预览按字节截 | 失败✓ | types::refs::props, ran=1 |
| 0233a1e7 子调用摘要按字节截 | 失败✓ | protocol::nested::props, ran=1 |
| 2b6c8b7d coerce 不丢可选字段的 null | 失败✓ | types::coerce::props, ran=2 |
| 2b6c8b7d coerce 不转字符串标量 | 失败✓ | types::coerce::props, ran=2 |
| 2b6c8b7d coerce 声明 string 的也转 | 仍通过(无效) | types::coerce::props, ran=2 |
| 2b6c8b7d coerce 允许 string 的联合类型也转 | 失败✓ | types::coerce::props, ran=2 |
| 8cbdd71e id 只到秒（丢掉秒内部分） | 失败✓ | types::ids::props, ran=1 |
| 91b30799 fd 上限只试 TARGET 一档 | 失败✓ | limits::props, ran=1 |
| d085d21e 推进时不核对触发前状态 | 失败✓ | automation::tests::props, ran=1 |
| f215fcff data: 只写事件负载 | 失败✓ | sse::props, ran=1 |
| b48bd278 只比公共前缀 | 失败✓ | auth::props, ran=1 |

两条起初**撤回不失败**，已加强后重核：

- `stringified_scalars_and_optional_nulls_coerce_back` 对「声明 string 的也转」不敏感——纯 string 字段本来就不会被当数字转，守卫只在 string|integer 这类联合类型上起作用；补了联合类型字段后失败✓（上表「允许 string 的联合类型也转」）。
- `ids_from_different_milliseconds_sort_in_time_order` 起初随机取两个时刻，几乎从不落在同一秒，撤回到「只到秒」也通过；改成一半用例落在一秒以内后失败✓。

合计：撤回 / 注入 23 项，22 项失败（测试有效）；剩下 1 项是对纯 string 字段的注入，本来就测不到（理由见上），已用联合类型那一项替代。
属性测试覆盖 12 个历史修复提交，另有 1 个这次新发现的 bug；59 个修复提交全部进表。

