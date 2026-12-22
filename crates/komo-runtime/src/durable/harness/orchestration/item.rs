//! 用户答复唤醒提问会话的执行原语（`docs/lean.md` §7.3）。
//!
//! Item 的评论日志、提问与答复的产品规则（一个 Item 一个未答问题、`--replace`、句柄、文案）在 komo-app 的
//! `item::notes`；runtime 只保留必须由它做的那一件事：在**调用方的同一次提交里**往提问的会话放唤醒输入，
//! 所以答复评论与唤醒才能原子。
//!
//! 输入的 entry kind 是 [`ITEM_ANSWER_ENTRY`]，不在 [`is_trigger_input`](super::super::confirm::is_trigger_input)
//! 里——用户亲自答的，所以那一轮按有人值守处理（被点名的对外工具直接放行，`confirm::attended`），
//! 也据它选 `FollowUp`（[`wake_input`](super::wake_input)）。

use komo_kernel::durable::ConversationId;
use serde_json::Value;

use crate::durable::error::DurableError;
use crate::durable::harness::inbox;
use crate::durable::harness::submit::Harness;
use crate::durable::tx::Tx;

/// 用户答复唤醒提问会话的输入的 entry kind。
pub const ITEM_ANSWER_ENTRY: &str = "item.answer";

impl Harness {
    /// 在 `tx`（调用方的提交）里往 `conversation` 放一条用户答复的唤醒输入：会话已不能唤醒（不在、
    /// 所属 Session 不是 Active、任务已停）时什么都不放，返回 `false`；放了返回 `true`。
    ///
    /// `data` 是 entry 的附加数据，`request_id` 在该会话里去重（调用方约定为 `item-answer:{item}:{question}`）。
    /// 输入是 `internal`、忙时排成 `FollowUp`：答复单独起一轮，不沿用当前 Run 的无人值守身份。
    pub async fn wake_with_user_answer(
        &self,
        tx: &mut Tx,
        conversation: ConversationId,
        data: Value,
        text: String,
        request_id: String,
    ) -> Result<bool, DurableError> {
        if !super::can_wake(tx, conversation).await? {
            return Ok(false);
        }
        let generation = self.generation_task();
        let draft = super::wake_input(ITEM_ANSWER_ENTRY, data, text, request_id);
        inbox::admit(tx, generation, conversation, &draft, generation.modes()).await?;
        Ok(true)
    }
}
