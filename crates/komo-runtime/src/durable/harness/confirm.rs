//! 无人值守的对外动作（`docs/confirm.md`、`docs/lean.md` 第二次修订 §2）：被点名的对外工具在无人
//! 值守的 Run 里不执行，报错让模型先 `komo item ask`；用户答复（`item.answer`）唤醒的那一轮按有人
//! 值守处理。没有确认卡、也不挂起等批准。

use komo_kernel::durable::{InputState, SubmissionKind};

use super::hooks::ToolEnv;
use super::live;
use super::orchestration::TASK_RESULT_ENTRY;
use super::orchestration::item::ITEM_ANSWER_ENTRY;
use super::orchestration::monitor::{MONITOR_END_ENTRY, MONITOR_EVENT_ENTRY};
use crate::durable::error::TaskError;
use crate::durable::runtime::TaskRuntime;

/// 不是人打的字起的 Run。`cron.input`、`tidy.apply`（每日整理交代 bot 挪记忆的唤醒）是 gateway 的 kind，
/// 这里只认名字。别的 bot 发来的提问、交办与答复（`docs/redesign-bots.md` §3.3）起的轮次也不是用户说的。
const UNATTENDED_INPUTS: [&str; 8] = [
    "cron.input",
    "tidy.apply",
    super::orchestration::automation::AUTOMATION_FIRE_ENTRY,
    MONITOR_EVENT_ENTRY,
    MONITOR_END_ENTRY,
    TASK_RESULT_ENTRY,
    komo_kernel::protocol::http::BOT_MESSAGE_ENTRY,
    komo_kernel::protocol::http::BOT_REPLY_ENTRY,
];

/// 这种输入 entry 起的 Run 是不是触发器起的（不是人打的字）。与 [`attended`] 同一张表。
pub fn is_trigger_input(kind: &str) -> bool {
    UNATTENDED_INPUTS.contains(&kind)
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
    // 用户答复（`item.answer`）唤醒的 Run 有人值守，任务会话里提问、被答复唤醒的那一轮也算
    // （`docs/lean.md` 第二次修订 §2）；其余只有对话会话里人打的字才算。
    if entry.kind == ITEM_ANSWER_ENTRY {
        return Ok(true);
    }
    Ok(env.conversation && !is_trigger_input(&entry.kind))
}

/// 被点名的对外工具在无人值守的 Run 里不执行（`docs/lean.md` 第二次修订 §2）。
pub(super) fn needs_owner(tool: &str) -> String {
    format!(
        "{tool} 需要用户同意。先 komo item ask <item> --question \"…\" --option 同意 --option 不同意；\
         答复会唤醒你，那一轮可以直接调用。"
    )
}
