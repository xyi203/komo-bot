//! Item（原目标与领域，`docs/slim.md` §6）：[`ItemManager`] 把请求规整成一次 `ItemChange`、
//! 按调用方决定要不要用户原话作证据，再带着预期版本读改写；[`Items`] 是对外门面，
//! 工作模型（评论、提问、答复、worker 归属）在 [`items`]，业务操作（列表、详情、绑定支线、
//! 结案收尾等）在 [`ops`]。仓储在 kernel 的 `ItemRepo`（实现在 komo-store），
//! 状态机在 kernel 的 `types::item`。2026-12-18 由 komo-items crate 并入，步骤 4 迁入 `app/item/`。

pub mod items;
mod manager;
pub mod ops;

pub use manager::{Caller, ItemFailure, ItemManager};

pub(crate) use items::{
    ActivityData, asks, attention, check_worker_send_item, find_worker_session, item_brief,
    open_item, show_open_asks,
};
pub use items::{answer_question, notes_of};
pub use ops::Items;
pub(crate) use ops::failure;

/// 事项文字的长度上限（字符）。
pub(crate) const MAX_CONTENT_CHARS: usize = 300;
/// 说明的字数上限（字符）。说明不进注入行，可以写成几行；到点（定时）做的事就取它。
pub(crate) const MAX_DESCRIPTION_CHARS: usize = 8000;

impl crate::App {
    /// 事项子系统的门面（`docs/crate.md` §4.2）。
    pub fn item_ops(&self) -> Items<'_> {
        Items::new(self)
    }
}
