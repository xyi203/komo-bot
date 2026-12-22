# 应用层 komo-app 与 crate 收敛（定稿）

2026-12-18 定稿，**2026-12-20 步骤 1–6 全部完成**（`7a11606d`）。11 个 crate 收敛到 **9 个**，并补上缺失的应用层：

```text
Gateway   如何访问 Komo（HTTP / SSE / 网页 / 登录 / Telegram / Web Push / 进程）
App       Komo 能做什么（bot、对话、事项、worker、自动化、记忆、Agent 策略、配置）
Runtime   如何可靠地执行（Durable Task 引擎 + harness）
Kernel    基础类型与契约
```

llm / tools / store 是独立的能力实现，client 与 bin 是用户入口。以后加产品能力默认在 app 加模块；
只有真需要独立的依赖、编译或复用边界才加 crate。

本文替代当天早些时候的"产品能力全部并入 gateway"版本；问题清单见 `docs/architecture-review.md`。

## 1. 为什么要 App

现在 gateway 同时承担网络接入、产品逻辑、运行时装配三件事，而且互相直接引用（均已核对）：

- `service/items.rs` 的 `notify_question`：Item 提问直接拼 `PushMessage`，写死网页路径 `/goals/{id}`。
- `service/state.rs` 的 `notify_operator`：直接调 `telegram.notify` 与 `push.notify`。
- `GatewayState`：二十多个 pub 字段（config、db、durable、hub、cron、items、memory、llm、mcp、tool_executor …），
  就是全局对象；`service/durable/assemble.rs` 靠 `Weak<GatewayState>` 断开 GatewayState → DurableCore → Hooks → GatewayState 的环。
- `service/durable/feed` 用 `crate::sse::SharedHub`；`service/mod.rs` 直接起 axum；`durable/background` 起 Telegram 与配置监听。
- `http/v2/automations.rs` 791 行，参数之外的校验、Wake / Cron 选择、幂等都在 handler 里。

模块边界只能靠自觉；拆成 crate 后，app 一旦引用 axum / Telegram / Push 就编译不过。这是选 crate 而不是只在
gateway 里分目录的原因。**编译上不图收益**：app → gateway 串行，冷编大致持平；只改 handler 时增量更快，改产品逻辑不变。

## 2. 最终 9 个 crate

| Crate | 一句话 | 依赖 |
|---|---|---|
| `komo-kernel` | 基础类型与契约，无 I/O | — |
| `komo-llm` | 模型协议 | kernel |
| `komo-tools` | 工具与 codemode | kernel, llm |
| `komo-store` | Turso / toasty 重依赖的隔离层 | kernel |
| `komo-runtime` | 让任务可靠地执行 | kernel, llm, tools（store 只剩 dev 依赖，见步骤 6） |
| `komo-app` | Komo 是一款什么产品 | kernel, runtime, store, llm, tools |
| `komo-gateway` | 让外部能访问 Komo | app, kernel，以及鉴权、推送等确需的依赖 |
| `komo-client` | HTTP + SSE 客户端（bin 不连 gateway 一起编） | kernel |
| `komo` | CLI 入口 | client, gateway, tools（`__codemode-worker`） |

去掉的：**komo-items**（已并入）、**komo-config**、**komo-agent**（都并入 app）。

- config：生产代码只有 gateway 用；bin 经 `komo_gateway::config` 拿（改为 gateway 转导 `komo_app::config`）；
  runtime 对它的 `test-support` dev 依赖代码里零引用，删掉。
- agent：不是执行引擎，是 Komo 自己的上下文装配、skills 与 surface；调用方全在将进 app 的代码里
  （`durable/hooks`、`submit`、`orchestration`、`state.rs`）。并入后不涉及 Agent Loop 搬迁，不改 Durable 事务，
  也不产生 runtime → app 依赖。代价：原本能和 turso 并行编的约 2.8k 行改为 app 内串行，可接受。
- 不合并：kernel + runtime、runtime + store / tools、llm + tools、client + bin、config + kernel（理由同前：重依赖、
  不内聚、薄二进制、基础层不碰文件与环境变量）。

## 3. 目录

```text
komo-app/src/
├── lib.rs  app.rs（App：只做装配，Deref<Target = Base>）  boot.rs（业务启动序列）  reload.rs  config_ops.rs  layering.rs（分层单测）
├── base.rs       Base：无业务规则的共用资源（home、clock、config、db、durable、hub、notifier、llm …）
├── config/       原 komo-config + 热重载（`reloader.rs` 的 ConfigReload）
├── agent/        原 komo-agent（context/ skills/ surface.rs）
├── chat/         对话：Chats；会话、提交、订阅、介入、agent_env（conversation 的 Agent 解析与执行环境）、watch（看客）、state
├── worker/       Workers / Jobs：后台 Agent
├── automation/   Automations：一次性唤醒、重复定时、触发后的收尾、内置的 look_around / tidy_up
├── memory/       Memories：Hindsight 记忆
├── item/         Items：事项的业务操作（含 notes）
├── bot/          Bots：bot 设置与文档、bot 间消息、开局模板
├── activity/     Activity：只读聚合（动态页、用量）
├── events/       原 SharedHub：每个会话一个广播、游标是 seq
├── notify/       业务通知（哪个 Item 问了什么、有哪些选项），不含 URL 和按钮
├── runtime/      装配层：AgentHooks / Orchestration 实现、后台循环（含 global_watch）、changes
└── 叶子          durable.rs（DurableCore）  llm.rs  bot_files/  owner_time.rs  item_manager.rs  builtin_jobs.rs  read_cache.rs
                  secrets.rs  evidence.rs  idempotency.rs  attachment.rs  error.rs

komo-gateway/src/
├── lib.rs  server.rs（GatewayState = App + 接入层资源）
├── http/  sse/（把 events 写成 HTTP SSE）  web.rs  auth/  oidc.rs  inbox.rs
├── telegram/  push/（各自把 notify 渲染成渠道消息）
├── lock.rs  units.rs  telemetry.rs
└── test_support/
```

现有模块的初步归属（搬迁时按"事实归谁"逐个核对，可调整）：

| 目标 | 现有模块 |
|---|---|
| app `item/` | gateway `item/`、`service/items.rs`、`service/item_ops.rs` |
| app `worker/` | `service/background_runs.rs`、`service/jobs.rs`、`service/activity.rs` 里的 Worker 详情 |
| app `automation/` | `service/automations.rs`、`service/schedule.rs`、`service/cron_watch.rs`、`http/v2/automations.rs` 里的产品逻辑 |
| app `chat/` | `service/durable/{chats,sessions,submit,feed,interventions}`、`service/sessions.rs`、`service/interventions.rs` |
| app `bot/` | `service/bots.rs`、`bot_files/`、`service/bot_messages.rs`、`service/starter.rs`、`service/look_around*.rs`、`service/owner_time.rs` |
| app `memory/` | gateway `memory/` |
| app `activity/` | `service/activity.rs`、`service/usage_report.rs`、`service/read_cache.rs` |
| app `runtime/` | `service/durable/{core,assemble,orchestration,hooks,background}`、`service/project_files.rs`、`service/windows.rs`、`service/changes/` |
| app `events/` | `sse.rs` 里的 `SharedHub` |
| app 其他 | `secrets.rs`、`evidence.rs`、`service/error.rs`、`service/idempotency.rs`、`migrate_bots.rs`、`reload.rs` → `config/` |
| gateway | `http/`、`sse/`、`web.rs`、`auth*`、`oidc.rs`、`inbox.rs`、`telegram/`、`push/`、`lock.rs`、`service/units.rs`、`service/mod.rs` 的起服务部分、`telemetry.rs`、`service/test_support/` |

## 4. 规则

1. **一个事实只归一个子系统**：Item 状态只由 `item/` 改，Worker 归属只由 `worker/` 定，别处要改就调它的接口。
2. **子系统接口是带方法的结构体**（`Chats / Workers / Jobs / Automations / Memories / Items / Bots / Activity`，各持有 `Base` 与更下层的子系统），
   各取所需，不拿整个 `App` 或 `GatewayState`；接口 `pub(crate)`，实现私有；`pub` 只给 gateway 和测试要的东西。
3. **依赖单向**：gateway 持有 app，app 不知道 gateway；app 内线性分层 chat → worker → automation → memory → item → bot → activity → 装配层，
   依赖只指向更低的层，叶子清单与检查在 `layering.rs`，新增顶层模块要登记。只有装配层（`app`、`boot`、`reload`、`config_ops`、`runtime/`）能引用 `App`，
   可以回调各子系统；`DurableCore` 只持有 `Weak<Base>`；确有双向生命周期的执行机制可暂留局部 `Weak`，不为消灭 `Weak` 破坏初始化与恢复。
4. **handler 只做协议转换**：解析请求 → 调 app 一个方法 → 写响应。业务校验、调度选择、幂等都在 app。
   app 方法可以用 kernel `protocol` 里的请求 / 响应类型，那是共享契约，不算知道 HTTP。

## 5. 执行步骤

每步独立验证、独立提交；行为修复不和大面积移动混在同一个提交里。

| 步 | 内容 | crate 数 |
|---|---|---|
| 1 | **提交 items 并入 gateway**：`item/`、`secrets.rs`、`evidence.rs` 与文档同步（已完成，`5893505c`） | 10 |
| 2 | **`docs/architecture-review.md` 行为修复**，各自带测试：手动关联 Worker 时校验目标；Automation 创建幂等改为持久化；Item 状态更新失败不再只打 warn（已完成，`8bc433af`） | 10 |
| 3 | **在 gateway 内建 `app/` 模块并解开接入层耦合**：`SharedHub` 移入 `app/events`；通知改为业务通知，URL / 按钮由 push、telegram 各自渲染；拆 `GatewayState` 为 App 与 GatewayState（已完成，`f8c27fe9`） | 10 |
| 4 | **子系统逐个搬进 `app/`**：memory → item → automation → activity → worker → bot → chat → runtime，同时收接口、收回 handler 里的产品逻辑并补上 app 级无端口测试驱动（已完成，`5fd32b96`..`db7c3d95`） | 10 |
| 5 | **提取 `komo-app` crate，并入 config 与 agent**：`app/` 对接入层引用为零；整体搬成 crate，`crates/komo-config/src` → `config/`，`crates/komo-agent/src` → `agent/`；gateway 转导 `config` / `skills`；删 runtime 死 dev 依赖（已完成，`49fd1e65`） | 11 → 9 |
| 6 | **runtime 去掉对 store 的生产依赖**：生产代码不再依赖 `komo-store`（仅留 dev-dependency 跑一致性/恢复测试）；runtime `src/scheduler/` 改名 `cron/`（已完成，`7a11606d`） | 9 |

步骤 5–6 完成后已同步 `AGENTS.md` 与 `docs/komo_bot.md` §13.4，并按 §7 条件重测编译（见下）。

### 已知约束

- 集成测试（`tests/`）只能用 `pub`：绝大多数经 `service::test_support`（约 90 处），少数直接用
  `durable::sessions`、`durable::submit`、`reload`、`push`、`memory`、`bot_files`。`test_support` 保持 pub 作门面，
  直接引用随对应子系统搬迁改走门面或改成 crate 内测试。
- `service/` 共 37k 行（`service/durable/` 24k），是步骤 3、4 的主要工作量；`runtime/` 和 `chat/` 搬完仍是最大的两块，暂不再拆。

## 6. 验收

- 不启动 gateway，在进程内用测试存储、假模型和现有 runtime 走完：建 bot → 对话 → 建 Item → 派 Worker → 建 Automation
  → 收 Worker 结果 → 回答 Item 的提问 → 结案。全程不监听端口、不需要 Telegram 和 OIDC。
  测试驱动（`test_driver.rs`、`test_support/harness.rs`）与 Gateway 的 `service::start` 共用 `boot.rs` 的业务启动序列；app 行为测试在 komo-app，gateway 只留 HTTP 级测试。
- 生产仍只有 gateway 进程打开状态，不增加新的本地数据库访问入口。
- 不改数据库结构、不改 HTTP 协议、不重写 Agent Loop、不拆散 Durable 原子提交。

做不到第一条，说明 app 还没真正独立，不进入步骤 5。

## 7. 编译基线

2026-12-18、`f515ce9d`、独立空 target 冷编：109.1s，关键路径 turso_core 36.8s → store 8.8s → runtime 5.2s →
gateway 23.5s → bin 9.1s；items 1.2s、config 3.7s、agent 不在关键路径上。增量 check：runtime 2.6s、gateway 1.7s、kernel 4.2s。

**2026-12-20 步骤 1–6 完成后重测**（`7a11606d`，macOS Apple M5 Pro 15 核，rustc 1.100.0，load average 2.0–2.8；基线为 10 核、load ~13，绝对墙钟不可直接等比比较，详见 `docs/komo_bot.md` §13.4）：

- 独立空 target 冷编：**53.31s**（532 编译单元，`Cargo.lock` 486 包）。
- 关键路径：`turso_core` 14.07s → `turso_sdk_kit` 0.97s → `turso_sync_sdk_kit` 0.91s → `turso` 0.24s → `toasty-driver-turso` 3.82s → `toasty` 2.15s → `komo-store` 7.13s → `komo-app` 9.58s → `komo-gateway` 7.64s → `komo`（bin）1.86s。`komo-runtime`（4.62s）不再依赖 `komo-store`，已移出关键路径并与 `turso_core` 并行编完。
- 增量 `cargo check --workspace`：`komo-runtime` **1.43s**、`komo-app` **1.09s**、`komo-gateway` **0.55s**、`komo-kernel` **2.78s**。

## 8. 不做

- 拆分 kernel 的 protocol、移动 Agent Loop、重组 runtime 目录（步骤 6 的改名除外）。
- 通用事件总线：复用现有订阅机制（events）。
- `komo-service` / `komo-common` 之类再加一层的 crate。
