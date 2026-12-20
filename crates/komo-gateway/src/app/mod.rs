//! 应用层骨架（`docs/crate.md` §3–§5）：Komo 能做什么，与 HTTP / SSE / Telegram / Web Push 无关。
//!
//! 步骤 3 先立起 `App`、`events`、`notify` 与纯文本辅助；后续步骤 4 把 8 个业务子系统逐个迁入，
//! 步骤 5 再把本模块整体抽成独立的 `komo-app` crate。本目录下禁止依赖 `axum`、`crate::http`、
//! `crate::sse`、`crate::telegram`、`crate::push`、`crate::web`、`crate::auth`、`crate::oidc`、
//! `crate::inbox`。

#[allow(clippy::module_inception)]
pub mod activity;
pub mod app;
pub mod attachment;
pub mod automation;
pub mod bot;
pub mod chat;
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
pub mod worker;

pub(crate) use app::build_stream;
#[cfg(any(test, feature = "test-support"))]
pub use app::enable_auto_title;
pub use app::{
    AUX_DB_FILE, App, AppAssembly, SwappableLlm, SystemClock, UnconfiguredLlm, protected_paths,
};
