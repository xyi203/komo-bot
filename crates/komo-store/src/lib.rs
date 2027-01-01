//! 持久化层：新存储（`durable`）、`aux.db` 上的 cron / 记忆仓储，以及 Session 目录的
//! 内容（docs/komo_bot.md §8.2、§13.4）。
//!
//! 两个库文件、一个目录，各管各的：
//!
//! - **`durable.db`**（[`durable`]）：会话、提交、收件箱、任务——串行提交线，WAL，提交即 fsync。
//! - **`aux.db`**（[`db::Db`] + toasty，[`models`] / [`repos`]）：cron、记忆、事项（`deliveries` 表还在库里，不再读写）。
//!   跨库靠预分配 ID 与请求键幂等。
//! - **Session 目录**（[`session_dir`] / [`tool_output`]）：工具输出与产物的内容文件。
//!   写入顺序是 §8.5 的箭头：**外置正文 → 数据库提交**，崩溃后靠对账收尾。
//!
//! ```text
//! durable::TursoStorage   durable.db：Line（串行提交线）+ blob 先落后引用
//! db::Db ─ models/        aux.db：Turso + toasty；repos/ 是各 trait 的实现
//! FileToolOutputStore     tool-output/<conversation>/<task>/<attempt>/
//! sealed                  env.sealed：Komo 自己用的密钥，整份加密
//! vault::VaultFile        vault.json：加密的密钥（`docs/vault.md`），不在数据库里
//! ```

pub mod db;
pub mod durable;
pub mod models;
pub mod purge;
pub mod repos;
pub mod sealed;
pub mod session_dir;
pub mod tool_output;
pub mod vault;

pub use db::{Db, DbOptions, RetryConfig};
pub use repos::auth::{AuthSessionRecord, NewAuthSession, TursoAuthRepo};
pub use repos::automation::{
    AuxBotRewriteCounts, TursoAutomationRepo, migrate_schedules_into_automations,
    rewrite_bot_ids_in_aux_db,
};
pub use repos::bot_document::TursoBotDocRepo;
pub use repos::item::{TursoItemRepo, backfill_numbers};
#[cfg(any(test, feature = "test-support"))]
pub use repos::legacy_memory::seed_legacy_memory;
pub use repos::legacy_memory::{LegacyMemory, list_legacy_memories};
pub use repos::library::{
    DeliveryOutcome, LibraryFile, NewDelivery, StoredLibraryItem, TursoLibraryRepo,
};
pub use repos::push::{NewPushSubscription, PushSubscription, TursoPushRepo};
pub use repos::run_receipt::{NewRunReceipt, StoredRunReceipt, TursoRunReceiptRepo};
pub use repos::suggestion::TursoSuggestionRepo;
pub use session_dir::SessionPaths;
pub use tool_output::FileToolOutputStore;

#[cfg(feature = "test-support")]
pub mod test_support;
