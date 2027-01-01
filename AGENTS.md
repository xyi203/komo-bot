# AGENTS.md

Komo 是 Rust 个人 Agent 框架。`CLAUDE.md` 是本文件的符号链接，只编辑 `AGENTS.md`。
现行规格是 `docs/komo_bot.md`，与本文件冲突时以规格为准。分层依据见 §13.4 和 `docs/crate.md`。

## 先决定改哪一层

**产品逻辑默认写在 `komo-app`，保持 `komo-kernel` 和 `komo-runtime` 稳定。**

1. 找到负责这条业务规则的 App 模块，检查入口、调用方、持久化和已有测试。同一条规则只在一处实现。
2. 优先复用现有方法和 hook。产品需求涉及核心层时，动手前简要说明 App 为什么做不到、哪条共享契约或执行保证必须改变。
3. 只改必要的边界。已有业务类型放在 Kernel 中，不代表新业务规则也该放进去。不要为绕开核心改动在 App 复制状态机、拆开事务或另存一份事实。

| 需求 | 修改位置 |
| --- | --- |
| Bot、对话、事项、Worker、自动化、记忆、活动、配置、Agent 策略 | `komo-app/src/` 下对应模块。通过 `komo-app/src/runtime/` 的 hook 和装配代码接入执行引擎 |
| HTTP、SSE、鉴权、静态资源、Telegram、推送 | `komo-gateway`。handler 解析请求、调用 App、转换响应。App 返回 `OperationError`，Gateway 映射为 `ApiFailure` |
| 模型适配、工具执行、存储实现 | 分别在 `komo-llm`、`komo-tools`、`komo-store` |
| Bot 操作 Komo 自己 | `komo-app/src/runtime/bot_tools/` 的四个工具：`memory`、`item`、`task`、`context`。只做参数转换，规则留在业务模块。新能力优先加成其中一个的动作，不加 `komo` 子命令 |
| 启动与界面 | `komo` 只有 `komo gateway` 的起停。网页、iPhone 壳和安卓壳在 `apps/client/`、`apps/ios/`、`apps/android/` |
| Task 调度、Agent Loop、检查点、重试与恢复 | `komo-runtime`。保持执行、提交和恢复语义一致 |
| 共享值类型、Task 状态机、上下文推导、存储契约、跨端协议 | `komo-kernel`。协议在 `src/protocol/`，只改展示时先检查客户端能否用已有字段完成 |

例如，App（`item/notes.rs`）决定用户答复 Item 后如何处理事项，Runtime 只留 `wake_with_user_answer` 与 `OrchestrationHooks::worker_reported` 两个入口。Runtime 保证写入答复和唤醒提问会话在同一次提交中完成。
给自动化列表增加 Bot 归属时，由 App 判断归属。若现有响应缺少该字段，再更新共享协议和客户端，无须改 Task 状态机。

### 依赖方向

箭头表示左侧依赖右侧。完整依赖见各 crate 的 `Cargo.toml`。

- `gateway → app → runtime → tools → llm → kernel`，另有 `app → store → kernel`。
- Kernel 无 I/O、无 tokio，`lib.rs` 只声明模块。Runtime 不依赖 App，仅在测试中依赖 Store。
- 只有 Store 接触 toasty / turso。App 不依赖 Gateway、axum、ring 或 flate2。接入层负责把业务通知渲染成渠道消息。
- 子系统只取所需资源，默认用 `pub(crate)`。有独立依赖、编译或复用需求时才新增 crate。
- `komo-app` 内部是线性分层：`chat → worker → automation → memory → item、card → bot → activity → 装配层`，叶子（`Base`、`config`、`durable` 等）在最下面，
  依赖只能指向更低的层，`layering.rs` 单测守着，新增顶层模块要先在那里登记。各子系统结构体（`Chats`、`Workers` …）只持有下层，
  只有装配层（`app`、`boot`、`reload`、`config_ops`、`runtime/`）能引用 `App`。业务启动序列在 `boot.rs`，Gateway 与 App 测试共用。

## 不可破坏的约束

### 状态与恢复（§6、§8，`docs/storage-durable.md` §5）

- 生产环境只有 Gateway 进程打开状态。网页走 HTTP/SSE。会话内容、执行状态和生命周期以 `durable.db` 为准。
  `events.jsonl` 只用于导出。不读取旧 `state.db*`、旧会话日志或遥测来恢复状态。
- Entry 不可变。取消、插话、压缩、衰减都追加记录。用 `edits` 改模型视图，用 `head` 改上下文起点。
- 一条提交线，一次提交一个事务，提交前不可见。提交闭包内不等待模型、子进程、文件或用户。存储错误使整条提交线失败。
- 工具先提交意图（`komo.live` 和含完整 `ExecutionPlan` 的 `execute` 检查点），再执行。
  大正文先同步文件、改名、同步目录，再提交引用它的结果。任务派生、后台登记、定时触发和检查点推进在同一次提交内完成。
- 重启后 `running` 回到 `pending`，从检查点继续。连续 5 次异常重启后阻塞，等操作者 `resolve` 或 `abandon`。
  启动对账检查引用的 blob 是否可读，缺失时让对应任务报错。
- 工具恢复先探测已登记的子进程，`Unknown` 按仍存活处理。优先复用完整且通过哈希校验的 `output.json`。
  只有落盘和当前的 replay 策略均为 `Safe` 才允许重跑，否则按 `uncertain` 交回模型并附上 `.partial` 尾部。
- `durable.db` 使用 Turso WAL。裸 SQL 限于 `komo-store/src/durable/{schema,write,line,storage}.rs`。
  结构提交用 `FULL`，显式进度提交用 `OFF`，`data_sync_retry=1`。ID 按持久化高水位单调分配，禁止复用。
  每张表维护 `*_TABLE_DDL` 与逐字节一致性测试，首次发布后只做增量变更。
- `aux.db` 使用 toasty + Turso MVCC。建池前用普通连接执行 DDL，写事务放在 `with_write_retry` 内。
  主键用 UUIDv7 字符串，退役列继续写空值。

### 工具、模型与配置（§3、§4、§7、§8.3）

- 模型只看到 `codemode`。djs 在可终止的 `komo __codemode-worker` 子进程中执行，外部 I/O 走 `tools.*`。
  编排走 `memory` / `item` / `task` / `context` 四个工具。`edit` 禁写数据目录下的会话、数据库、运行时状态和密钥文件。此限制不隔离 bash。
- 工具通过能力检查和 `prepare` 后按 `ExecutionPlan` 执行。收不回或对外的动作按 `docs/confirm.md` 先问用户：
  App 在 `prepare` 拦下并出卡片，用户点了再叫醒 Bot 照原样做一次。规则写在 `komo-app/src/card/`，不改 Runtime，不阻塞等待。
  Bot 不能自己加「不用问」的规则。
- 工具结果只在 `komo-kernel/src/projection.rs` 投影一次，收尾时把 `model` 存入结果 Entry，回放直接读取。
  全文上限 30 KiB、2000 行，超限时默认保留头尾各 12 KiB，标明省略量和可读回原文的路径或 `artifact://` 引用。
  `model_result_bytes` 只能调小，且只影响新结果。衰减只改视图，完整 blob 保留。
- 热重载原子替换 `Arc<ConfigSnapshot>`。拒绝无效配置，明确报告需重启的键。每阶段按名称解析 Agent 和模型，
  已开始的请求沿用检查点中冻结的模型与 effort。

## 开发与验证

- 修复前先复现，行为变更先定义可验证结果。业务测试优先通过 App 直接运行（`komo-app` 的 `test_support/harness.rs`，与 Gateway 走同一份 `boot`），无需监听端口；gateway 只留 HTTP 级测试。
  修改核心时补相应的不变量测试，涉及持久化时覆盖旧数据、回放或重启恢复。参见 `docs/invariants.md`、`docs/regression-properties.md`。
- 使用小模块和 `cargo fmt` 默认格式。跨模块接口用 `dyn`，异步 trait 用 `async_trait`。测试放在代码旁的
  `#[cfg(test)] mod tests`，按行为命名。跨 crate 测试替身通过开发依赖开启 `test-support`。
- 使用 serde、thiserror、Store 的 toasty 和 bin 的 clap 派生宏。不要引入 strum、derive_more、bon。
  新依赖及 feature 同步到 §13.4 的依赖表。运行 `cargo tree -d`，说明重复版本由谁引入。

| 改动 | 验证 |
| --- | --- |
| Rust | `cargo fmt --check`、`cargo check --workspace`、`cargo test --workspace`。单包测试不能代替全工作区测试。通过 Komo 的 bash 工具跑全量测试时设 `timeout_secs ≥ 900` |
| 共享协议 | `cargo test -p komo-kernel --features ts`。需要更新时加 `KOMO_UPDATE_TS=1` 生成 `packages/protocol/src/generated/`，再去掉变量复验并提交生成物 |
| 网页与共享包 | 根目录用 `pnpm install` 安装依赖，运行 `pnpm lint`、`pnpm typecheck`、`pnpm test`、`pnpm build`。`pnpm dev` 代理到本地 Gateway |
| iPhone App | `apps/ios/tailnet` 里跑 `go vet ./...`、`go test ./...`。要 macOS 与 Xcode：`apps/ios/scripts/simulator-check.sh` 在模拟器里走完打开网页、退到后台再回来、杀掉重开 |
| 安卓 App | 联网部分与 iPhone 共用，照上一行测。`apps/android` 里跑 `./gradlew lintRelease assembleRelease`，要 Go 与 Android SDK |
| 阶段验收 | `cargo build --timings`，冷编预算 ≤ 60 秒。将结果记入 §13.4，已核实的验收结论写回 §14 |
| 纯文档 | 检查引用路径、命令与实现是否一致，运行 `git diff --check` |

提交信息用简洁的中文动词短句，不加 `Co-Authored-By`。PR 写明改动和验证命令。
报告时分清已验证、未验证和失败项。

## 安装与发布（§13.6）

- `scripts/install-local.sh` 构建并替换本机二进制、网页，默认重启 Gateway。`--web-only` 仅更新网页，`--no-web` 跳过网页。
- 发布标签必须匹配 `[workspace.package].version`。仓库名、`komo-<os>-<arch>.tar.gz` 和 `SHA256SUMS` 在
  `.github/workflows/release.yml`、`scripts/install.sh` 两处保持一致。升级就是重跑 `install.sh`，再 `komo gateway restart`。
  压缩包只含 `komo`、`komo-direct` 和 `web/`。`komo-direct` 是 Go 程序（手机直连用的 EasyTier），源码在 `direct/`，用 `scripts/build-direct.sh` 编译，改了跑 `go vet`，再跑 iPhone App 那行的 `go test`。

## 按需查阅

文档开头注明状态。区分现行规格、实施记录和草案。已废弃的设计由 Git 历史保留，代码仍引用的路径除外。

- 启动、配置和 Bot 工具见 `docs/komo_bot.md` §3。架构和 App 验收见 `docs/crate.md` §4、§6。
- 写代码的任务的沙箱见 `docs/sandbox.md`。宿主不能直接在任务的代码副本里跑 git 或按路径读文件，做法在 §2、§3。
- 保险库（Komo 自己用的和给 Bot 用的密钥，加密存放）见 `docs/vault.md`。密钥的值不进日志、记录、错误信息和任何接口的响应。
- 资料库（bot 交付的文件和链接）见 `docs/library.md`。bot 写的网页只能隔离打开。
- 事项、自动化、Worker 和后台作业以 `docs/slim.md` 为准，优先于 `docs/redesign*.md` 中的旧方案。长 bash 转后台见 `docs/background-tasks.md` §7。
- 会话树和读写优化见 `docs/session-tree.md`、`docs/session-optimization.md`。工具见 `docs/codemode.md`、`docs/codemode-bash.md`、`docs/mcp.md`。
- Agent 装配见 `komo-app/src/agent/`，记忆后端见 `komo-app/src/memory/`。旧文档中的 Gateway 路径可能已迁入 App。
- 网页、手机与视觉规范见 `docs/web.md`、`docs/clients.md`、`DESIGN.md`。Telegram 备用入口见 `docs/telegram.md`。
- 可观测性见 `docs/observability.md`。部署见 `docs/deploy.md`。
- Lean 设计见 `docs/lean.md`，里面的 `komo …` 命令已换成工具。涵盖常驻个人助手的编排、同一 Gateway 上的 Bot 协作、
  Hindsight 与 MEMORY.md / SOUL.md。后台会话用 Worker，承诺用 Item，定时和一次性唤醒用 Automation。未落地的设想不视为已批准的任务。
- 多机方案 `docs/nodes.md` 是未批准草案，依赖已删除的命令行，恢复前要重做。节点主动连接 NAS 上的 Gateway，在本机执行完整任务会话并回传结果，进度同步留待后续。
