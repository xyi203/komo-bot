//! "这个 Run 里用户说的话"：事项的承诺类操作拿它作证据，retain 泵与 Tidy-up 按
//! [`HANDBACK_KEY_PREFIXES`] 认出系统交回的内容、不把它当用户原话。2026-12-18 随 komo-items 并入 gateway。

use std::collections::BTreeSet;

use jiff::Timestamp;
use komo_kernel::events::{Event, EventPayload};
use komo_kernel::traits::{SessionEvents, StoreError};
use komo_kernel::types::ids::{RunId, SessionId};
use komo_kernel::types::memory::{Evidence, EvidenceRef, Provenance};
use komo_kernel::types::plan::PlanSource;

/// 系统交回会话的内容在 `run.accepted` 里的请求键前缀（`komo-runtime` 的 orchestration、`automation/tidy_up.rs`）：
/// 任务结果、旧监听事件与后台作业结束、转后台命令的结束、每日整理交代 bot 挪记忆的唤醒。
/// 这些**不是用户说的话**。
pub const HANDBACK_KEY_PREFIXES: [&str; 5] = [
    "task-result:",
    "monitor:",
    "monitor-end:",
    "bash-done:",
    "tidy-apply:",
];

/// 这个 Run 里用户说的话，一条一份证据（[`user_inputs`] 的口径）；一句都没有是空表，由调用方决定怎么拒。
/// 事项的承诺类操作用它：Agent 在 Run 里替用户改用户的东西，凭的只能是用户原话。
pub async fn run_user_evidence(
    events: &dyn SessionEvents,
    session: &SessionId,
    run: &RunId,
    now: Timestamp,
) -> Result<Vec<Evidence>, StoreError> {
    let events = events.events_of(session).await?;
    Ok(user_inputs(&events, run)
        .into_iter()
        .map(|event| Evidence {
            reference: EvidenceRef::Event {
                session: session.clone(),
                event: event.event_id.clone(),
                seq: event.seq,
            },
            provenance: Provenance::UserStatement,
            observed_at: now,
            extracted_from_run: Some(run.clone()),
        })
        .collect())
}

/// 这个 Run 里用户说的话：它自己受理的那句、并进它的插话（插话带着自己的 Run id，由 `run.absorbed`
/// 指向宿主），以及 `message.user`。任务 / 监听 / 后台命令交回的内容、Cron 的提示词、子 Run 的委派正文
/// 都不是用户说的。
pub fn user_inputs<'a>(events: &'a [Event], run: &RunId) -> Vec<&'a Event> {
    let absorbed: BTreeSet<&RunId> = events
        .iter()
        .filter_map(|event| match &event.payload {
            EventPayload::RunAbsorbed(body) if &body.into == run => event.run.as_ref(),
            _ => None,
        })
        .collect();
    events
        .iter()
        .filter(|event| {
            let Some(owner) = event.run.as_ref() else {
                return false;
            };
            if owner != run && !absorbed.contains(owner) {
                return false;
            }
            match &event.payload {
                EventPayload::RunAccepted(body) => {
                    !HANDBACK_KEY_PREFIXES
                        .iter()
                        .any(|prefix| body.request_key.as_str().starts_with(prefix))
                        && !matches!(body.source, PlanSource::Cron { .. })
                        && body.delegate.is_none()
                }
                EventPayload::MessageUser(_) => true,
                _ => false,
            }
        })
        .collect()
}
