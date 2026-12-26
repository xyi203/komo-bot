//! 备用模型（`docs/komo_bot.md` §8.5）：主模型这会儿用不了（额度用完、连着失败）时，这条 run 改用
//! 备用模型接着跑，不挂几小时、也不直接失败。
//!
//! 这里只决定**什么时候换**，并把"换了"记进 `komo.live.run`：和这次失败、下一个 checkpoint 同一次
//! 提交，重启后接着用备用的。换成**哪个**由钩子答（`AgentSetup::fallback` 说有没有；下一次
//! `prepare` / `compaction` 看到标记就交回备用模型），每条 run 最多换一次，下一条 run 先回主模型。

use komo_kernel::durable::ConversationId;
use komo_kernel::durable::legacy_events::MAIN_REPLY_ENTRY;
use serde_json::json;

use super::hooks::RetryPolicy;
use super::live::LiveState;
use crate::durable::error::DurableError;
use crate::durable::tx::{EntryDraft, Tx};

/// 连着失败几次就换：偶发的一两次 5xx 退避几秒就好，不值得换模型、丢掉提示缓存。
pub(super) const SWITCH_AFTER_FAILURES: u32 = 3;

/// 第 `attempt` 次请求又失败了（能重试的那类）：该换了吗。重试预算比这还小就用完再换。
pub(super) fn due(attempt: u32, retry: &RetryPolicy) -> bool {
    attempt >= SWITCH_AFTER_FAILURES || !retry.allows_another(attempt)
}

/// 记下"这条 run 用备用模型"，并在对话里说一句。没有 `model`：只给人看，不进模型上下文。
/// 调用方先确认过有 run。
pub(super) async fn switch(
    tx: &mut Tx,
    conversation: ConversationId,
    live: &mut LiveState,
    name: &str,
    why: &str,
    now: i64,
) -> Result<(), DurableError> {
    if let Some(run) = live.run.as_mut() {
        run.fallback = true;
    }
    let text = format!("{why}，这一轮改用备用模型 {name} 接着跑，下一轮再先试原来的模型。");
    tx.append_entry(
        conversation,
        EntryDraft::new(MAIN_REPLY_ENTRY).with_data(json!({
            "text": text,
            "at": now,
            "source": "fallback",
        })),
    )
    .await?;
    Ok(())
}
