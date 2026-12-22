//! Item（原目标与领域，`docs/slim.md` §6）：[`ItemManager`](crate::item_manager::ItemManager) 把请求规整成一次 `ItemChange`、
//! 按调用方决定要不要用户原话作证据，再带着预期版本读改写；[`Items`] 是对外门面，
//! 工作模型（「等你」清单、worker 归属）在 [`items`]，评论日志与提问、答复的规则在 [`notes`]
//! （与 runtime 的提交内原语配合，保证答复与唤醒、report 与 `task.result` 各在同一次提交），业务操作（列表、详情、绑定支线、
//! 结案收尾等）在 [`ops`]。仓储在 kernel 的 `ItemRepo`（实现在 komo-store），
//! 状态机在 kernel 的 `types::item`。2026-12-18 由 komo-items crate 并入，步骤 4 迁入 `app/item/`。

pub mod items;
#[cfg(test)]
mod items_tests;
pub mod notes;
pub mod ops;
#[cfg(test)]
mod ops_tests;

pub(crate) use items::{ActivityData, asks, attention, item_brief, show_open_asks};
pub use items::{answer_question, notes_of};
pub use ops::Items;
