//! Item（原目标与领域，`docs/slim.md` §6）：[`ItemManager`] 把请求规整成一次 `ItemChange`、
//! 按调用方决定要不要用户原话作证据，再带着预期版本读改写。仓储在 kernel 的 `ItemRepo`
//! （实现在 komo-store），状态机在 kernel 的 `types::item`。2026-12-18 由 komo-items crate 并入。

mod manager;

pub use manager::{Caller, ItemFailure, ItemManager};

/// 事项文字的长度上限（字符）。
pub const MAX_CONTENT_CHARS: usize = 300;
