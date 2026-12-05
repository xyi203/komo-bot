//! 对外动作确认（`docs/confirm.md`）：无人值守的 Run 调对外工具，`prepare` 之后、提交意图之前停在
//! `confirm` 阶段，等操作者的答复。
//!
//! 答复只写一份 conversation 级 document（`komo.confirm`，key = 工具任务 ID），不碰任务；工具任务
//! 等它被提交（[`TaskRuntime::wait_document`]，写入即醒）。任务结束后 document 留着，事后能查谁、什么时候、答了什么。

use komo_kernel::durable::{
    ConversationId, DocumentAddress, DocumentScope, InputState, SubmissionKind, TaskId,
};
use serde::{Deserialize, Serialize};

use super::hooks::ToolEnv;
use super::live;
use super::orchestration::TASK_RESULT_ENTRY;
use super::orchestration::item::ITEM_ANSWER_ENTRY;
use super::orchestration::monitor::{MONITOR_END_ENTRY, MONITOR_EVENT_ENTRY};
use crate::durable::error::TaskError;
use crate::durable::runtime::TaskRuntime;

pub const CONFIRM_KIND: &str = "komo.confirm";
/// 不是人打的字起的 Run（`docs/confirm.md` §3）。`cron.input` 是 gateway 的 kind，这里只认名字。
const UNATTENDED_INPUTS: [&str; 5] = [
    "cron.input",
    super::orchestration::wake::WAKE_FIRE_ENTRY,
    MONITOR_EVENT_ENTRY,
    MONITOR_END_ENTRY,
    TASK_RESULT_ENTRY,
];

/// 这种输入 entry 起的 Run 是不是触发器起的（不是人打的字）。`intervention.answer` 用它挡掉触发器 Run：
/// 与 [`attended`] 同一张表。
pub fn is_trigger_input(kind: &str) -> bool {
    UNATTENDED_INPUTS.contains(&kind)
}

pub fn confirm_address(conversation: ConversationId, task: TaskId) -> DocumentAddress {
    DocumentAddress {
        kind: CONFIRM_KIND.to_owned(),
        scope: DocumentScope::Conversation { conversation },
        key: Some(task.to_string()),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfirmVerdict {
    Approve,
    Reject,
}

/// `komo.confirm` 的值。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfirmAnswer {
    pub verdict: ConfirmVerdict,
    /// 谁答的：渠道删除前是渠道 peer（`feishu:ou_…`），现在是 `cli`。
    pub by: String,
    /// 答复时刻（Unix 毫秒）。
    pub at: i64,
}

/// 这次 Run 有没有人在看：对话会话里、第一条输入是人打的字。出身看第一条，后来的插话不改它。
/// 只读已提交的事实，重启后算出来一样。
pub(super) async fn attended(env: &ToolEnv, rt: &TaskRuntime) -> Result<bool, TaskError> {
    let conversation = rt.conversation();
    let Some(document) = rt.find_document(&live::live_address(conversation)).await? else {
        return Ok(false);
    };
    let live: live::LiveState = serde_json::from_value(document.value)
        .map_err(|error| TaskError::new(format!("invalid live Run: {error}")))?;
    let Some(first) = live.run.and_then(|run| run.inputs.first().copied()) else {
        return Ok(false);
    };
    let entry = match rt.submission(first).await?.map(|record| record.kind) {
        Some(SubmissionKind::Input {
            state: InputState::Placed { entry } | InputState::Done { entry, .. },
        }) => entry,
        _ => return Ok(false),
    };
    let Some(entry) = rt.entry(entry).await? else {
        return Ok(false);
    };
    // 主人答复（`item.answer`）唤醒的 Run 有人值守，任务会话里提问、被答复唤醒的那一轮也算
    // （`docs/lean.md` 第二次修订 §2）；其余只有对话会话里人打的字才算。
    if entry.kind == ITEM_ANSWER_ENTRY {
        return Ok(true);
    }
    Ok(env.conversation && !is_trigger_input(&entry.kind))
}

/// 等操作者的答复，至多到 `deadline`（到点没答是 `None`）。答复一提交就醒。
pub(super) async fn wait_answer(
    rt: &TaskRuntime,
    deadline: i64,
) -> Result<Option<ConfirmAnswer>, TaskError> {
    let address = confirm_address(rt.conversation(), rt.task_id());
    let Some(document) = rt.wait_document(&address, deadline).await? else {
        return Ok(None);
    };
    serde_json::from_value(document.value)
        .map(Some)
        .map_err(|error| TaskError::new(format!("invalid {CONFIRM_KIND}: {error}")))
}

pub(super) fn rejected(tool: &str) -> String {
    format!("操作者拒绝了这次 {tool} 调用，没有执行。")
}

pub(super) fn timed_out(tool: &str, minutes: i64) -> String {
    format!("{tool} 是对外动作，等了 {minutes} 分钟没有确认，没有执行。")
}

/// 被点名的对外工具在无人值守的 Run 里不执行（`docs/lean.md` 第二次修订 §2）。
pub(super) fn needs_owner(tool: &str) -> String {
    format!(
        "{tool} 需要主人同意。先 komo item ask <item> --question \"…\" --option 同意 --option 不同意；\
         答复会唤醒你，那一轮可以直接调用。"
    )
}
