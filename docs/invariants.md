# 不变量总表

代码库要能自我验证：这里每一条都对应一段能跑的证据（测试或证明），审的是证据而不是 diff。
跑法：`cargo test -p <crate> --lib props`（proptest）；Kani 证明见下表的跑法一栏。

结论三类：**已证明**（Kani 有界模型检查，在给定界内穷举）/ **已大量测试验证**（proptest 随机
化，失败自动缩到最小反例）/ **找到反例**（先提交复现测试，再单独提交修复；会改行为或存储格式的
不修，记在这里）。

proptest 的失败种子目录 `proptest-regressions/` 不入库（.gitignore）；找到的反例都改写成了
具名测试，跟着代码走。

## 总表

| 编号 | 不变量 | 位置 | 核实方法 | 结论 |
|---|---|---|---|---|
| T-1 | Task 状态边：terminal 之后不再变；终态只能经 completing 或直达；pending/running/waiting/completing 的合法后继与 §5 的表一致 | `komo-kernel/src/durable/task/state.rs` `legal_transition` / `edge_properties_hold` | Kani `proofs::every_edge_keeps_the_task_lifecycle`（枚举全部状态对）；proptest `the_transition_table_has_the_lifecycle_properties` | **已证明** |
| T-2 | completing 握着的结局到收尾为止不能换；结局已定（completing/terminal）的记录不带 memo | 同上 `check_replacement` | proptest `accepted_replacement_chains_keep_the_lifecycle`（随机替换链，只保留被接受的） | **找到反例，已修**：① completing → completing 自己到自己时可以换结局（最小序列 State(3,0)→State(3,2)→State(4,2)）；② 结局已定的记录还能被 `put_memo` 式的替换带上 memo。runtime 的 `gated` 只放行 running，所以生产路径上 ② 碰不到；修法是把这条约定收进 `check_replacement`。runtime 321 项测试全过 |
| I-1 | 事项：种类与状态相容；`waiting_for` ⇔ waiting；`closed_at` ⇔ 已结案；触发器不重且形状合格；结案后只能重开；每次变更 revision 恰好 +1、没变不升版；id/kind/created_at/evidence 不变 | `komo-kernel/src/types/item.rs` `transition` | proptest `random_change_sequences_keep_every_item_invariant`（2000 条随机 `ItemChange` 序列） | 已大量测试验证 |
| P-1 | 工具结果投影：同一输入同一视图（确定）；全视图不超字节预算、切点在字符边界、诚实标出截掉了多少；衰减视图比全视图短且是原文片段 | `komo-kernel/src/projection.rs` `head_end` / `tail_start` / `excerpt` | proptest `the_full_view_is_deterministic_bounded_and_honest`、`the_decayed_view_is_shorter_and_cut_from_the_facts` | 已大量测试验证（原有一个 Kani harness 证切点，CBMC 在这台共享机器上吃内存过多、拖垮同机进程，已撤下） |
| P-2 | 投影视图行数不超过 `MODEL_RESULT_LINES`（2000） | 同上 | 具名测试 `many_short_lines_stay_within_the_line_limit`（`#[ignore]`） | **找到反例，未修**：`"x\n".repeat(5000)` 投影出 2003 行（`push_middle_cut` 让头尾各受行数上限的一半约束，但抬头、省略说明与「完整输出」三行另算）。修它会改变之后落盘的模型视图，按约定不修 |
| S-1 | 凭证遮挡对任意输入不 panic | `komo-gateway/src/secrets.rs` `redact_secrets` | proptest `redaction_is_total_idempotent_and_leaves_no_marked_word`；具名 `a_case_folding_that_changes_byte_length_does_not_panic` | **找到反例，已修**：`to_lowercase` 改变字节长度（如 `\u{212A}`、`\u{130}`），拿小写串的下标切原串会切到字符中间而 panic。改为 `to_ascii_lowercase` |
| S-2 | `Bearer` 后面那个词一定被遮，即使 Bearer 粘在引号、冒号、括号后面 | 同上 `after_bearer` | proptest `the_word_after_bearer_is_always_redacted`；具名 `a_token_after_a_glued_bearer_is_redacted` | **找到反例，已修**：`"Authorization": "Bearer abc123"`、`Authorization:Bearer abc123`、`(Bearer abc123)` 漏遮令牌 |
| S-3 | 遮挡幂等（相邻占位合并不算变化）、带标记的词不留原文 | 同上 | proptest（同 S-1） | 已大量测试验证 |
| U-1 | 用量：分段累加再合并 = 一次累加 | `komo-gateway/src/service/usage_report.rs` `Acc` | proptest `merging_partial_sums_is_the_same_as_summing_once` | 已大量测试验证 |
| U-2 | 用量：一次都没报的项是未知（None）不是 0；报了的请求数不超过请求数 | 同上；llm 侧 `merge_reported`/`accumulate` 只在 Some 时加 | proptest `unknown_is_not_zero_and_the_hit_rate_is_a_rate` | 已大量测试验证 |
| U-3 | 缓存命中率在 [0, 1] | 同上 `totals` | proptest（同 U-2）；具名 `a_cache_read_without_its_input_does_not_inflate_the_hit_rate` | **找到反例，已修**：报了 `cacheRead` 没报 `input` 的请求，分子计入缓存读、分母记 0，命中率可到 9.5。改为分子分母同一批请求；缓存读合计不变 |
| D-1 | 模型流 SSE 解码与网络分段无关（任意切开喂 = 一口气喂，尾巴判断也一致） | `komo-llm/src/sse.rs` `SseDecoder` | proptest `any_chunking_decodes_the_same_frames`（含坏字节、半个汉字、CRLF） | 已大量测试验证 |
| D-2 | 客户端 SSE 解析与分段无关，且一个坏字节不卡住后面的流 | （代码已随 `komo-client` 于 2026-12-30 删除）`FrameParser::push` | proptest `any_chunking_parses_the_same_messages`；具名 `a_broken_byte_does_not_stall_the_stream` | **找到反例，已修**：不合法的 UTF-8 字节（不是被截断的半个字）一直留在 `pending` 头上，之后每一片都解不出东西，这条连接再也收不到帧。改成和 llm 侧一样换成 U+FFFD 往下走 |
| C-1 | codemode 输出截断：不 panic、切在字符边界、保留前缀不超预算、没超就原样 | `komo-runtime/src/durable/harness/codemode_text.rs` `truncate` | proptest `truncation_keeps_a_whole_char_prefix_within_the_budget` | 已大量测试验证 |
| C-2 | Telegram 分段：每段非空、不超字数上限；只在切口吃空白 | `komo-gateway/src/telegram/mod.rs` `chunks` | proptest `chunks_are_bounded_and_lose_only_whitespace` | 已大量测试验证。前提 `limit > 0`：`limit == 0` 会死循环，调用方只用常量 `MESSAGE_CHARS`，记为前提不改 |
| K-1 | cron 下一次触发：严格晚于起点、本身是计划时间、与逐分钟暴力搜索的第一个匹配相同（夏令时缺口跳过、回拨两次都算） | `komo-kernel/src/cron/mod.rs` `next_occurrence` | proptest `the_next_occurrence_is_the_first_matching_minute`（欧洲 2026 两次切换前后各 ±2 天，7 种表达式）、具名 `a_start_inside_the_later_half_still_gets_the_later_twin` | **找到反例，已修**（集成时发现，随机种子不总命中）：起点已在回拨重复段的后一半（如柏林 02:00 CET）时 `30 2 * * *` 跳到第二天——`later_fold` 只认前一半、croner 只给较早的孪生；改为后一半也返回这一段，孪生从起点的前一半孪生之后搜。之后已大量测试验证 |
| F-1 | 工具路径解析：结果没有 `.`/`..`；再解析一次不变；操作系统答得出的地方与操作系统一致；经链接绕进受保护目录也会被拦 | `komo-tools/src/tools/paths.rs` `real_path`，`protect.rs` `covers` | proptest `resolution_agrees_with_the_os_and_lands_protected_paths_in_the_list`（真实临时目录树，含指向目录和指向文件的链接）；具名 `a_file_symlink_followed_by_a_dot_still_resolves_to_its_target` | **找到反例，已修**：指向文件的链接后跟 `/.` 或 `/`（如 `link/.`）时 `canonicalize` 报 ENOTDIR，回退分支把链接名原样接在父目录后面，"真实路径"里留着没解析的链接；read 按它判范围（在工作区里），实际读的是工作区外的目标。edit 走临时文件 + rename，换掉的是链接本身，受保护文件没被写到。改为先去掉中间与尾部的 `.` 再解析 |
| F-2 | Session 目录引用不越界：解析成功一定在 Session 目录下、不含 `..`；只有普通段与 `.` 的引用一定成功 | `komo-store/src/session_dir.rs` `SessionPaths::resolve` | proptest `a_reference_never_escapes_the_session_directory` | 已大量测试验证 |

## 观察到但没有当作 bug 的

- `Protected::covers` 对"同名前缀兄弟"（`state.db-wal`、`sessions.old`）整个拦，但不拦兄弟**底下**的东西（`sessions.old/x`）。
  拦法不是单调的，但受保护的真实状态（`sessions/`、`state.db*`）本身始终被拦，所以不算漏洞。

## 没覆盖的（留给后续）

- store 的删除 / purge / 归档 / id 唯一 / 父子会话：要在 SQLite 上做状态机测试，本轮没做。
- 调度器（automation、monitor、watchdog）不重入、不丢任务；锁与通道：适合 loom 或 TLA+，本轮没做。
- 记忆文件（MEMORY / SOUL / journal）原子写：没做。
- TLA+：没写规范。Task 状态机的核心已由 Kani 穷举（T-1）。
- Kani 只留了 T-1 一个 harness：跑法 `cd crates/komo-kernel && cargo kani --harness every_edge_keeps_the_task_lifecycle`（Kani 0.68.0，CBMC 6.11.0）。
