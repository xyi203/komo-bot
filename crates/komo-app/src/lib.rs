//! Komo 应用层（`docs/crate.md` §3–§5）：Komo 能做什么，与 HTTP / SSE / Telegram / Web Push 无关。
//!
//! 并入原 `komo-config`（[`config`]）与 `komo-agent`（[`agent`]）。本 crate 不依赖
//! `axum`、`ring`、`flate2` 或 `komo-gateway`。

#[allow(clippy::module_inception)]
pub mod activity;
pub mod agent;
pub mod app;
pub mod attachment;
pub mod automation;
pub mod bot;
pub mod chat;
pub mod config;
pub mod error;
pub mod events;
pub mod evidence;
pub mod idempotency;
pub mod item;
pub mod memory;
pub mod notify;
pub mod reload;
pub mod runtime;
pub mod secrets;
#[cfg(test)]
mod test_driver;
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;
pub mod worker;

pub use app::build_stream;
#[cfg(any(test, feature = "test-support"))]
pub use app::enable_auto_title;
pub use app::{
    AUX_DB_FILE, App, AppAssembly, SwappableLlm, SystemClock, UnconfiguredLlm, protected_paths,
};
