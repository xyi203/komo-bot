//! Komo 应用层（`docs/crate.md` §3–§5）：Komo 能做什么，与 HTTP / SSE / Telegram / Web Push 无关。
//!
//! 并入原 `komo-config`（[`config`]）与 `komo-agent`（[`agent`]）。本 crate 不依赖
//! `axum`、`ring`、`flate2` 或 `komo-gateway`。
//!
//! # 模块分层
//!
//! 顶层模块之间的依赖是线性的，只能指向更低的层；`layering.rs`（单测）按这张表检查，新加的顶层模块
//! 要先在那里登记：
//!
//! | 层 | 模块 |
//! |---|---|
//! | 9 装配 | `app`、`boot`、`reload`、`config_ops`、`runtime`（钩子、后台循环、编排、装配） |
//! | 7 | `activity`（动态与用量的只读聚合） |
//! | 6 | `bot` |
//! | 5 | `item`（事项的业务操作）、`card`（等用户点的卡片） |
//! | 4 | `memory` |
//! | 3 | `automation`（含内置的主动看看、每日整理） |
//! | 2 | `worker`、`library`（bot 交付的文件和链接） |
//! | 1 | `chat`（会话、提交、feed，以及 conversation 的 Agent 解析 `agent_env`、看客 `watch`） |
//! | 0 叶子 | `base`（共用资源）、`llm`、`config`、`agent`、`durable`、`bot_files`、`owner_time`、`item_manager`、`builtin_jobs`、`read_cache`、`events`、`notify`、`error`、`secrets`、`vault`、`evidence`、`idempotency`、`attachment` |

#[allow(clippy::module_inception)]
pub mod activity;
pub mod agent;
pub mod app;
pub mod attachment;
pub mod automation;
pub mod base;
pub mod boot;
pub mod bot;
pub mod bot_files;
pub mod builtin_jobs;
pub mod card;
pub mod chat;
pub mod config;
pub mod config_ops;
pub mod durable;
pub mod error;
pub mod events;
pub mod evidence;
pub mod idempotency;
pub mod item;
pub mod item_manager;
#[cfg(test)]
mod layering;
pub mod library;
pub mod llm;
pub mod memory;
pub mod notify;
pub(crate) mod owner_time;
pub(crate) mod read_cache;
pub mod reload;
pub mod runtime;
pub mod secrets;
pub mod telemetry;
#[cfg(test)]
mod test_driver;
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;
pub mod vault;
pub mod worker;

pub use app::ConfiguredStream;
#[cfg(any(test, feature = "test-support"))]
pub use app::enable_auto_title;
pub use app::{AUX_DB_FILE, App, AppAssembly, SystemClock, protected_paths};
pub use base::Base;
pub use llm::{SwappableLlm, UnconfiguredLlm};
