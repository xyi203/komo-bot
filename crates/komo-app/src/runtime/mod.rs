//! 装配层：把 `AgentHooks` / `OrchestrationHooks` 接进 harness、起后台循环（`docs/storage-durable-d5.md`）。
//!
//! Gateway 只有这一套存储（D7a 删掉了旧的 `state.db` 路径）：`GatewayState.durable` 恒在，启动不打开
//! `state.db`，没有 scheduler / reconcile / audit outbox / `reattach_unfinished`。
//!
//! 本模块在 komo-app 的依赖顺序里是最上层（见 `lib.rs` 的分层表），可以用下面所有的业务模块；
//! 业务模块不许反过来依赖它。会话解析、执行环境、看客这些被业务共用的东西在 `chat`
//! （`chat::agent_env`、`chat::watch`），`DurableCore` 在顶层 `durable`。
//!
//! 按职责分子模块；表里的"包"是 `docs/storage-durable-d5.md` §4 的工作包：
//!
//! | 模块 | 内容 | 包 |
//! |---|---|---|
//! | `assemble` | 钩子与编排的装配、与 `App` 的断环（槽类型 `AppSlot`） | W0b（W1b 填） |
//! | `hooks` | `AgentHooks`：系统段 / 召回 / 压缩 / 工具表（按当前配置现解析，解析本身在 `chat::agent_env`） | W1b |
//! | `orchestration` | `OrchestrationHooks`：`check_effort`、契约段、后台作业委托 `JobRunner` | W1b |
//! | `bot_tools` | Bot 操作 Komo 自己的工具：`memory` / `item` / `task` / `context` | — |
//! | `agents` | `tools.agent`：把活交给别的 agent（`docs/acp.md`） | — |
//! | `driver` | 由外部 agent 驱动的对话（`docs/acp.md` §6） | — |
//! | `changes` | 一轮改了哪些文件（工具包装与 `App::changes`） | — |
//! | `guard` | 先问再做：工具执行前后接上 `card` 的卡片 | — |
//! | `vault` | `bash` 按名字拿保险库密钥的那一头（`docs/vault.md`） | — |
//! | **`background`** | Durable 模式的后台循环 | W0b（W2b/W3 往里加） |
//! | `background::jobs` | `JobRunner`：转后台命令与让出脚本的进程、泵、停、遗留进程核对 | W2c |
//! | `background::global_watch` | 全局事件流的清单指纹比对（worker / 作业 / 定时 / 事项） | — |
//! | `background::hidden_runs` | 看不见的后台会话：存量迁移与保留期清理 | — |
//! | `background::idle` | 闲置压缩 | — |
//!
//! 会话与树（`sessions`）、提交受理（`submit`）、介入（`interventions`）、对话列表（`chats`）、
//! 事件帧投影（`feed`）、看客（`watch`）在 `chat`；cron 的 `CronTarget` 与终态回写在 `automation`；
//! 记忆的装配（`MEMORY_TICK`）在 `memory::tick`。

pub(crate) mod agents;
pub mod assemble;
pub mod background;
pub(crate) mod bot_tools;
pub mod changes;
pub mod driver;
pub(crate) mod guard;
pub mod hooks;
pub mod orchestration;
pub(crate) mod vault;

#[cfg(test)]
mod perf_bench;
