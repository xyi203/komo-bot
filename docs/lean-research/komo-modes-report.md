# komo：Code Mode / Shell 模式可行性评估

调研对象：`/Users/xyi/01-code/komo-bot`，即 komo bot 本体（Rust 个人 agent 框架，komo v0.8，HEAD `e6034ad5`，2026-12-02）。
bot 的 agent 循环以 `crates/komo-runtime/src/durable/harness/` 为准；`/Users/xyi/01-code` 下没有其他 komo 目录，
`komo-bot/.claude/worktrees/*` 是旧分支的工作树副本（含已废弃的 crate 布局），未采用。只读，未改代码。
Freehand 参考：`microsoft/FreeHand` main（README、`src/freehand/prompt.md`、`runtime/agent.py`）。

## 结论

1. **Code Mode 的核心已经做完了，缺的只是"把它设成默认执行方式"的开关。** komo 已有 `codemode` 工具：模型写
   TS/JS，跑在 `komo __codemode-worker` 子进程里的 djs（纯 `no_std` JS VM，无 fs/网络/env/子进程），
   `tools.<name>()` 返回 Promise、流式并行、每个子调用持久化成嵌套任务、崩溃后确定性重放。MCP 工具默认就是
   `exposure = codemode`（只在脚本里可调）。要做的是"Code-only 模式"：内置工具也不直接给 schema，只给
   `codemode`（加上脚本里禁用的编排工具），并换一套提示。**工作量：小。**
2. **Shell 模式里"只给 bash + 短提示"现在用配置就能做到大半**（`[agents.x] tools = ["bash"]`、
   `instructions`、`project_files = false`、`skills = []`），但 komo 的 `base` 系统段、记忆召回、自动压缩/衰减仍会
   强加进来；**"模型自己编辑上下文"与 komo 的"entry 不可变 + durable 单一权威"直接冲突**，需要设计一条
   "外部编辑 → `edits`/`head` 写入 entry" 的转换；成本计量需要新增价格表。**工作量：中（上下文自管理部分偏大）。**
3. **先做 Code-only 模式**。理由：基础设施已完成且有完整验收（沙箱、持久化、恢复、版本握手），改动集中在
   能力面暴露与提示两处，可回退、与现有模式共存简单；而 Shell 模式的价值主要来自"模型自管上下文"，这是
   komo 存储模型里最硬的约束，应作为第二步单独设计。注意：Freehand 自己的结论是这套只对前沿模型有效，弱模型
   在传统 harness 下更好——komo 的模式选择应做成按 Agent Profile 切换，而不是全局替换。

## 一、komo 现状（关键路径）

| 关注点 | 位置 | 要点 |
|---|---|---|
| 设计权威 | `docs/komo_bot.md`、`AGENTS.md` | 设计文档优先于 AGENTS.md |
| crate 分层 | `AGENTS.md` Crate layout | kernel ← llm ← config ← tools ← runtime ← gateway；agent 只依赖 kernel，由 gateway 拼 |
| agent 循环 | `crates/komo-runtime/src/durable/harness/mod.rs:1-27`（总图）、`generation.rs`（1833 行） | 不是长跑 async 循环，而是 `komo.generation` 任务在 checkpoint 间推进：prepare → request → tools → 下一个 generation |
| 每轮注入点 | `generation.rs:340-349`（重复调用 nudge 的 `EntryDraft`）、`generation.rs:351-400`（压缩/衰减判断） | 每轮可往上下文追加 entry——meter 行可以走这里 |
| 钩子接缝 | `harness/hooks.rs:254` `AgentHooks`（`setup`/`context_entries`/`tools`/`compaction`）；`hooks.rs:230` `AgentSetup`；`hooks.rs:101` `RunBudget`（只有轮数与 token 上限） | runtime 不知道 Agent，系统段、工具表、模型、预算都由 gateway 经钩子给 |
| 钩子实现 | `crates/komo-gateway/src/service/durable/hooks/mod.rs:98`；`hooks/sections.rs:39`、`hooks/tools.rs`、`hooks/compaction.rs`、`hooks/recall.rs` | |
| 系统段装配 | `crates/komo-agent/src/context/mod.rs:68` `system_sections`（纯函数）；`context/prompt.rs`（规则跟着工具走，`:55-70` codemode 规则） | 段 = instructions / base / project / skills |
| Agent Profile | `crates/komo-kernel/src/types/agent.rs:52` | `instructions`、`model`、`tools`（能力面）、`skills`、`workspace`、`memory`、`project_files` |
| 能力面 | `crates/komo-agent/src/surface.rs:21`；`hooks/tools.rs:79` `surface_for` | |
| 工具定义/注册 | `komo_kernel::traits::Tool`（`prepare`/`execute`/`replay`，`traits.rs:500` `exposure()`）；`crates/komo-tools/src/tools/*`；目录 `crates/komo-tools/src/executor/mod.rs` | |
| schema 暴露 | `executor/mod.rs:213` `definitions_for`、`:262` `surface_definitions`（只放 `ToolExposure::Direct`）、`:254` `can_run_codemode` | `ToolExposure` 在 `komo-kernel/src/types/tool.rs:32`（Direct / Codemode） |
| 工具执行 | `harness/tool.rs`（`call → execute → probe → 结果`，effect sandwich） | 结果投影只在 `komo-kernel/src/projection.rs` 算一次 |
| Code Mode | 规格 `docs/codemode.md`、`docs/codemode-bash.md`；`komo-tools/src/codemode/{mod,engine,djs,worker}.rs`、`prelude.js`；`tools/codemode.rs:22` `NOT_IN_SCRIPTS`；`komo-runtime/.../harness/codemode.rs`、`nested.rs` | 已上线（2026-11-24 换 djs），全量测试通过 |
| 上下文/压缩 | entry 不可变；改写只能靠 `edits`（`komo-kernel/src/durable/records.rs:85` `EditAction::{Omit,Replace}`）与 `head`（`records.rs:121`）；衰减 = `komo.decay` entry；压缩经济账 `komo-kernel/src/compaction/economics.rs`、`harness/compaction/plan.rs`、设置 `compaction/setup.rs:19` | 按缓存账决定压/衰减/后台压缩 |
| 计量 | `komo-kernel/src/types/model.rs:356` `TokenUsage`（input/output/reasoning/cache_read/cache_write）；`compaction/state.rs:28` `last_context_tokens` | **没有价格/成本**，模型看不到任何 meter |
| 沙箱/权限 | `AGENTS.md`「Rules that are structural」：无 Policy、无审批；唯一硬限制是 write/edit 拒绝改 komo 状态；**bash 不设防**；唯一真隔离是 codemode 的 djs；无人值守 Run 调 `outward` 工具走 `confirm`（`docs/confirm.md`） | |
| bash | `komo-tools/src/tools/bash.rs:291`（定义）、`:312` `timeout_secs` 由模型给、上限 `call_timeout_secs`；支持转后台 detach | 已满足 Freehand"模型自定超时、可后台"的要求 |

## 二、Code Mode（Code-only 模式）

**现状**：`codemode` 是和 read/rg/bash 并列的一个工具；`prompt.rs:61` 注释记录"2026-10-09 统计：codemode 挂上了也
几乎没人用"。也就是说能力在，但模型默认还是逐个发 tool call。Cloudflare 式 Code Mode 要求"只给脚本入口"。

**需要改的**

| 模块 | 改动 |
|---|---|
| `komo-kernel` `types/agent.rs` | `AgentProfile` 加 `mode`（`direct` 默认 / `code` / 后面的 `shell`），或 `tool_exposure = "codemode"` 一类开关 |
| `komo-tools` `executor/mod.rs:262` | `surface_definitions` 按 mode 把内置工具当作 Codemode 暴露：只给 `codemode` + `NOT_IN_SCRIPTS` 里的编排工具（`task`/`monitor`/`monitor_stop`，它们不能在脚本里调） |
| `komo-agent` `context/prompt.rs` | code 模式的规则段：说明 `tools.*` / `searchTools` / `describeTool`，去掉"用 read 别用 bash cat"这类针对直接调用的规则 |
| `komo-gateway` `hooks/tools.rs`、`hooks/sections.rs` | 把 mode 透传到暴露与段装配 |
| `docs/komo_bot.md` §4、`docs/codemode.md` | 文档先行（设计文档是权威） |

**可复用**：worker/djs/协议、嵌套任务持久化与恢复、发现函数（BM25+CJK）、`tool://codemode/doc`、
`confirm` 对无人值守对外工具的兜底（`docs/confirm.md` 第 1 种方案已把对外工具在无人值守 Run 里直接声明）。

**工作量：小**（约 4-6 个文件，主要是暴露过滤 + 提示 + 测试）。

**风险**
- 安全沙箱：djs 本身是真隔离，但 `tools.bash` 可调，脚本整体安全等级 = bash 的等级。要真隔离需在 code 模式下把 bash 从能力面拿掉，或另做执行环境。
- schema → API：已解决（`tools` Proxy + `describeTool` 返回 JSON Schema）。缺的是 TS 类型声明：可选地从 schema 生成 `.d.ts` 风格摘要放进 `tool://codemode/doc`，提升模型写对参数的概率。
- 流式输出：脚本内子调用的输出尾巴没接到 SSE（`docs/codemode-bash.md:132-135`），在 code-only 下用户看到的会是"一个长时间无进度的工具调用"。这是 code-only 体验上最明显的缺口。
- 错误恢复：已有（uncertain 锁定、分歧检测、确定性重放）；但整段脚本受 `call_timeout_secs` 约束，嵌套 bash 不能转后台（`codemode-bash.md:129`），长任务在 code-only 下需要把 bash 保留为顶层工具或放宽。
- 共存：按 Profile 切换即可；切换会改变工具表 → 打断前缀缓存，只在新会话/新 Run 生效即可。
- 效果：komo 自己的数据显示模型不爱用 codemode；code-only 是否比"直接调 + 并行"更好需要用真实任务做 A/B（token、轮数、成功率），否则只是换了形态。

## 三、Shell 模式（Freehand 式）

Freehand 的四件事与 komo 的对应：

| Freehand | 机制 | komo 现状 | 差距 |
|---|---|---|---|
| ~200 词描述性提示，无规则 | `prompt.md` 共 7 行 | Profile `instructions` 只能**前置**，`base` 段（RULES、komo 工具说明）仍在 | 需 mode=shell 时跳过 base/skills/项目文件/记忆召回 |
| 只有一个 bash | 模型自定 `timeout_s`，可 `nohup` 后台 | `tools = ["bash"]` 已可；bash 自带 `timeout_secs` 与 detach | 基本无差距；`edit`/`write` 的 `then_run` 自动摘掉 |
| 模型自管上下文 | 每轮把 transcript 写成 `transcript.json`，模型用 bash 改文件；下一轮前按哈希检测修改并采用，API 拒收则回滚到 `last_good` | entry 不可变；改写只能是新 entry 的 `edits`/`head`；自动压缩 + 衰减按缓存账触发 | **最大差距**（见下） |
| meter | 每轮末追加一行：turn、context tokens/窗口、累计 in(cached)/out、cost、耗时；可设 `max_cost_usd` | 有 `TokenUsage` 与 `last_context_tokens`；无价格、无成本上限、模型看不到 | 加价格表 + 每轮 meter entry + `RunBudget.max_cost` |

**上下文自管理的落地方式（建议）**：不让模型直接改 durable.db，而是
1. 每轮结束后把当前上下文视图投影成一个可编辑文件（放在工作区或专用目录，**不能放在 `sessions/` 下**——write/edit 会拒绝，bash 虽能写但违背规则意图）；
2. generation `prepare`（`generation.rs:340` 附近，和 nudge/decay 同一处）检测文件哈希变化，把差异翻译成一条
   write entry：`head` 指到新起点 + `Replace`/`Omit` edits，同一次提交落账；
3. 校验失败（tool_use/tool_result 配对断开、JSON 坏）就不采用并追加一条说明 entry；API 拒收则下一轮回退（对应 Freehand 的 `last_good`）。

这样不可变日志、导出、恢复都不破，但需要：消息 ↔ 文件格式的双向映射（含图片、tool 调用 id）、与压缩/衰减的互斥（shell 模式下关掉自动压缩，Freehand 也是默认关、可选开）、缓存账（模型每次改上下文都会打断前缀缓存，komo 的 `compaction::decide` 不再适用）。

**需要改的**

| 模块 | 改动 |
|---|---|
| `komo-kernel` `types/agent.rs` | `mode = "shell"` |
| `komo-agent` `context/prompt.rs` + `mod.rs:68` | shell 模式只出一段短描述（含上下文文件路径与 meter 说明） |
| `komo-gateway` `hooks/sections.rs`、`hooks/recall.rs`、`hooks/compaction.rs` | shell 模式跳过 base/skills/记忆召回，关闭自动压缩/衰减 |
| `komo-runtime` `harness/generation.rs` | prepare 里：采用外部编辑（→ `edits`/`head` entry）、追加 meter entry、成本预算检查 |
| `komo-config` | 模型价格（input / cached_input / cache_write / output）；`[agents.x]` 或 `[execution]` 下的成本上限 |
| `komo-kernel` 新模块 | 上下文 ↔ 文件的投影与反投影、校验（纯函数，便于测试） |
| `komo-runtime` `hooks.rs:101` `RunBudget` | 加 `max_cost_usd` |

**可复用**：bash 工具（超时、后台、probe 恢复）、`edits`/`head` 机制、`TokenUsage` 与 `online_state`、每轮追加 entry 的位置、Profile 切换、导出（pi 树形 JSONL）。

**工作量：中。** 拆开看：短提示 + 只给 bash + 关压缩 = 小；meter + 成本预算 = 小到中；模型自管上下文 = 中到大（格式映射、校验、回退、与缓存/恢复的交互、测试）。

**风险**
- 安全：完全无沙箱（Freehand 同样明说无沙箱，建议容器/VM）。komo 是常驻 Gateway、还跑无人值守的 Cron/任务；shell 模式应限制在交互会话或配合容器执行环境，否则 bash 能改 komo 自身状态（AGENTS.md 已承认 bash 拦不住）。
- 上下文编辑破坏协议：删掉 tool_use 不删 tool_result、改 id，都会被 API 400；必须有校验 + 回退。
- 缓存成本：模型频繁改上下文会反复写缓存；komo 走 magpie 时强制 1h 缓存写，写贵读便宜，改前缀的代价比 Freehand 场景更高，需要 meter 里显示 cache_write，让模型自己权衡。
- 与 durable 恢复的交互：采用编辑必须和对应 generation 的 checkpoint 在同一次提交里，否则重启后可能重复采用或丢失。
- 流式：没有新问题（与现有工具相同的 feed）。
- 模型能力依赖：弱模型下效果更差（Freehand 自己的数据），默认 Agent 不应切过去。

## 四、建议顺序与最小可行改造

**先做 Code-only 模式**（小，复用度最高），再做 Shell 模式的"短提示 + 单 bash + meter"（小到中），
"模型自管上下文"放最后单独出设计稿。

### 第 1 步：Code-only 模式
1. 在 `docs/komo_bot.md` §4 / `docs/codemode.md` 写清 `mode = "code"` 的语义与工具表 —— 验证：文档评审。
2. `AgentProfile` 加 `mode` 字段（serde 默认 direct，旧配置不变）—— 验证：`komo-config` 解析测试 + `cargo test -p komo-kernel --features ts`（TS 绑定更新）。
3. `executor::surface_definitions` 在 code 模式只放 `codemode` + `NOT_IN_SCRIPTS` 中的编排工具，其余工具保留在能力面（脚本可调）—— 验证：`executor/tests.rs` 新增"code 模式只声明 codemode，脚本仍能调 read/bash"。
4. `prompt.rs` 加 code 模式规则段 —— 验证：`context/tests.rs` 段快照。
5. 无人值守 Run 的对外工具仍按 `docs/confirm.md` 方案 1 直接声明 —— 验证：已有 `tests/cron/confirm.rs` 在 code 模式下跑一遍。
6. 真 Gateway 端到端：配一个 `[agents.coder-code] mode = "code"`，跑同一组任务对比 direct 模式的轮数 / token / 成功率 —— 验证：`komo-gateway/tests/codemode` 新增用例 + 手工 A/B 记录。
7. （可选、体验关键）把嵌套调用进度接到 SSE。

### 第 2 步：Shell 模式（不含自管上下文）
1. `mode = "shell"`：段装配只出短描述，跳过 base/skills/项目文件/记忆召回；能力面固定 `["bash"]` —— 验证：段测试 + 请求体快照里系统提示 < 400 token、tools 只有 bash。
2. 关掉该模式下的自动压缩/衰减（溢出恢复保留）—— 验证：`harness/tests` 中 shell 模式不产生 `komo.decay`/压缩任务。
3. 配置加模型价格；generation prepare 每轮追加 meter entry（turn、context、in/cached/cache_write/out、cost、耗时）—— 验证：harness 测试断言 meter 文本与累计值；重启后累计不重置（计数放 `komo.live.run`）。
4. `RunBudget.max_cost_usd`，超限以明确原因结束 Run —— 验证：harness 测试。

### 第 3 步：模型自管上下文（单独设计）
上下文 ↔ 文件投影、哈希检测、翻译成 `head` + `edits` entry、校验与回退、与 checkpoint 同提交 —— 先写设计稿再动手。
