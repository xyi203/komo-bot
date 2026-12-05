//! Item 的工作模型（`docs/lean.md` §7）：展示状态、"等你"清单、waiting 的唤醒核对、评论日志。
//!
//! 存储状态不加新值：展示状态（planned / in-progress / waiting / needs-you / …）都是从登记里读出来的——
//! 有没有未答的问题（`komo.item_asks`）、有没有活着的 worker 或 Run 带着它、waiting 挂着的唤醒还
//! 有没有效。这里只读，不写。

use std::collections::{BTreeMap, HashMap};

use komo_kernel::cron::JobStatus;
use komo_kernel::durable::ConversationId;
use komo_kernel::protocol::http::{
    ErrorCode, MatterAsk, MatterDisplay, MatterNote, MatterStatus, TaskSource, TaskState,
};
use komo_kernel::types::handle::{parse_handle, short_handle};
use komo_kernel::types::ids::{CronJobId, MatterId, SessionId};
use komo_kernel::types::matter::{Matter, MatterState, MatterTrigger};
use komo_runtime::durable::harness::Answered;
use komo_runtime::durable::harness::orchestration::item;
use komo_runtime::durable::harness::orchestration::monitor;
use komo_runtime::durable::harness::orchestration::wake;
use komo_runtime::durable::harness::task_doc;

use super::durable::DurableCore;
use super::durable::sessions::SessionError;
use super::error::{OperationError, OperationResult};
use super::state::GatewayState;
use crate::push::{PushMessage, PushQuestion};

fn store<T>(result: Result<T, komo_runtime::durable::error::DurableError>) -> OperationResult<T> {
    result.map_err(|error| OperationError::from(SessionError::from(error)))
}

/// 评论日志，最早的在前。
pub(crate) async fn notes_of(
    core: &DurableCore,
    id: &MatterId,
) -> OperationResult<Vec<MatterNote>> {
    store(item::notes_of(&*core.storage, id.as_str()).await)
}

/// 登记里的唤醒，一次读完：`waiting` 的事项很少，不为每条各读一遍。
struct Registries {
    wakes: Vec<wake::WakeRecord>,
    monitors: Vec<monitor::MonitorRecord>,
    jobs: Vec<komo_kernel::cron::CronJob>,
}

impl Registries {
    async fn load(state: &GatewayState, core: &DurableCore) -> OperationResult<Self> {
        Ok(Registries {
            wakes: store(wake::list(&*core.storage).await)?,
            monitors: store(monitor::list(&*core.storage).await)?,
            jobs: state.cron.list().await?,
        })
    }

    fn wake(&self, handle: &str) -> Option<&wake::WakeRecord> {
        let ids = parse_handle(handle);
        self.wakes.iter().find(|record| ids.contains(&record.id))
    }

    fn monitor(&self, handle: &str) -> Option<&monitor::MonitorRecord> {
        let ids = parse_handle(handle);
        self.monitors.iter().find(|record| ids.contains(&record.id))
    }
}

/// 一个 worker 还没交回：派出了、没有交回过，或者交回之后又在跑（追问、续跑）。停下的不算。
async fn worker_alive(core: &DurableCore, handle: &str) -> OperationResult<bool> {
    for id in parse_handle(handle) {
        let child = ConversationId::new(id);
        let Some(doc) = store(task_doc(&*core.storage, child).await)? else {
            continue;
        };
        if doc.stopped {
            return Ok(false);
        }
        let live =
            store(komo_runtime::durable::harness::Harness::live(&*core.storage, child).await)?;
        return Ok(live.run.is_some() || doc.last_run.is_none());
    }
    Ok(false)
}

async fn trigger_alive(
    core: &DurableCore,
    registries: &Registries,
    trigger: &MatterTrigger,
) -> OperationResult<bool> {
    Ok(match trigger {
        MatterTrigger::Wake { wake, .. } => registries
            .wake(wake)
            .is_some_and(wake::WakeRecord::is_pending),
        MatterTrigger::Monitor { monitor, .. } => registries
            .monitor(monitor)
            .is_some_and(monitor::MonitorRecord::is_live),
        MatterTrigger::Cron { job } => registries
            .jobs
            .iter()
            .any(|have| have.id == *job && have.status == JobStatus::Active),
        MatterTrigger::Task { handle } => worker_alive(core, handle).await?,
    })
}

fn display_of(matter: &Matter, asking: bool, working: bool) -> MatterDisplay {
    match matter.state {
        MatterState::Done => MatterDisplay::Done,
        MatterState::Dropped => MatterDisplay::Canceled,
        MatterState::Retired => MatterDisplay::Retired,
        _ if asking => MatterDisplay::NeedsYou,
        MatterState::Waiting => MatterDisplay::Waiting,
        MatterState::Parked => MatterDisplay::Parked,
        MatterState::Active if working => MatterDisplay::InProgress,
        MatterState::Active => MatterDisplay::Planned,
    }
}

/// 一批事项读出来的状态，和这批事项里在等你的问题（最早的在前）。
pub(crate) async fn statuses(
    state: &GatewayState,
    matters: &[Matter],
) -> OperationResult<(BTreeMap<String, MatterStatus>, Vec<MatterAsk>)> {
    let core = state.core()?;
    let mut open: HashMap<String, MatterNote> = HashMap::new();
    let mut ordered = Vec::new();
    for (item, note) in store(item::open_asks(&*core.storage).await)? {
        ordered.push((item.clone(), note.clone()));
        open.insert(item, note);
    }
    let working = core.running_goals().await?;
    let registries = if matters
        .iter()
        .any(|matter| matter.state == MatterState::Waiting)
    {
        Some(Registries::load(state, core).await?)
    } else {
        None
    };

    let mut out = BTreeMap::new();
    for matter in matters {
        let question = open
            .get(matter.id.as_str())
            .cloned()
            .filter(|_| !matter.state.is_closed());
        let mut status = MatterStatus {
            display: display_of(
                matter,
                question.is_some(),
                working.contains(matter.id.as_str()),
            ),
            no_wake: false,
            question,
        };
        if let (MatterState::Waiting, Some(registries)) = (matter.state, &registries) {
            let mut alive = false;
            for trigger in &matter.triggers {
                if trigger_alive(core, registries, trigger).await? {
                    alive = true;
                    break;
                }
            }
            status.no_wake = !alive;
        }
        out.insert(matter.id.as_str().to_owned(), status);
    }

    let tracked: HashMap<&str, &Matter> = matters
        .iter()
        .filter(|matter| !matter.state.is_closed())
        .map(|matter| (matter.id.as_str(), matter))
        .collect();
    let asks = ordered
        .into_iter()
        .filter_map(|(item, question)| {
            let matter = tracked.get(item.as_str())?;
            Some(MatterAsk {
                matter: matter.id.clone(),
                title: matter.title.clone(),
                question,
            })
        })
        .collect();
    Ok((out, asks))
}

/// `item wait --wake` 的值：本会话待触发的 automation（一次性的短号，或重复的 id）、
/// `monitor:#句柄`、`worker:#句柄`。`scope` 是调用方所在的 conversation（Run 里），
/// 终端里的操作者不限会话。
pub(crate) async fn resolve_wake(
    state: &GatewayState,
    scope: Option<ConversationId>,
    raw: &str,
    id: &MatterId,
) -> OperationResult<MatterTrigger> {
    let core = state.core()?;
    let raw = raw.trim();
    let session_of = |conversation: ConversationId| async move {
        Ok::<_, OperationError>(
            store(
                core.storage
                    .conversation(conversation)
                    .await
                    .map_err(Into::into),
            )?
            .and_then(|row| row.session)
            .map(SessionId::from_raw),
        )
    };
    let not_here = |what: &str, handle: &str| {
        OperationError::new(
            ErrorCode::Conflict,
            format!(
                "{what} #{handle} 现在叫不醒 {id}：它已经触发、结束、交回，或者不是这个会话登记的。\
                 重新登记一个：komo automation create --after 30m --item {id}"
            ),
        )
    };

    if let Some(handle) = raw.strip_prefix("monitor:") {
        let handle = handle.trim().trim_start_matches('#');
        let registries = Registries::load(state, core).await?;
        let record = registries
            .monitor(handle)
            .filter(|record| record.is_live() && scope.is_none_or(|c| record.conversation == c))
            .ok_or_else(|| not_here("monitor", handle))?;
        let session = session_of(record.conversation)
            .await?
            .ok_or_else(|| not_here("monitor", handle))?;
        return Ok(MatterTrigger::Monitor {
            session,
            monitor: record.handle(),
        });
    }
    if let Some(handle) = raw.strip_prefix("worker:") {
        let handle = handle.trim().trim_start_matches('#');
        for candidate in parse_handle(handle) {
            let child = ConversationId::new(candidate);
            let Some(doc) = store(task_doc(&*core.storage, child).await)? else {
                continue;
            };
            if scope.is_some_and(|c| doc.parent != c) || !worker_alive(core, handle).await? {
                break;
            }
            return Ok(MatterTrigger::Task {
                handle: short_handle(child.get()),
            });
        }
        return Err(not_here("worker", handle));
    }
    if raw.is_empty() || raw.contains(':') {
        return Err(OperationError::invalid(format!(
            "--wake `{raw}` 看不懂：写本会话待触发的 automation 句柄（komo automation list 看）、\
             monitor:#句柄 或 worker:#句柄"
        )));
    }
    let handle = raw.trim_start_matches('#');
    let registries = Registries::load(state, core).await?;
    if let Some(record) = registries
        .wake(handle)
        .filter(|record| record.is_pending() && scope.is_none_or(|c| record.conversation == c))
    {
        let session = session_of(record.conversation)
            .await?
            .ok_or_else(|| not_here("automation", handle))?;
        return Ok(MatterTrigger::Wake {
            session,
            wake: record.handle(),
        });
    }
    if let Some(job) = registries
        .jobs
        .iter()
        .find(|job| job.id.as_str() == handle && job.status == JobStatus::Active)
    {
        return Ok(MatterTrigger::Cron {
            job: CronJobId::from_raw(job.id.as_str()),
        });
    }
    Err(not_here("automation", handle))
}

/// 还有 worker 在跑且带着这个 Item：`item done` 要 `--force`。返回它们的短号。
pub(crate) async fn running_workers(
    core: &DurableCore,
    id: &MatterId,
) -> OperationResult<Vec<String>> {
    let page = core
        .task_page_for_goal(false, Some(id), None, None)
        .await
        .map_err(OperationError::from)?;
    Ok(page
        .tasks
        .into_iter()
        .filter(|task| task.source == TaskSource::Dispatched && task.state == TaskState::Running)
        .map(|task| task.handle)
        .collect())
}

/// 一次性唤醒抬头里的 Item 摘要（`docs/lean.md` §6.3）：标题、状态、等什么、完成标准、最近一条评论。
/// 被唤醒时可能已隔多轮甚至压缩过，模型要靠它想起当初为什么登记。
pub(crate) fn item_brief(matter: &Matter, last: Option<&MatterNote>) -> String {
    let flat = |text: &str| text.replace(['\r', '\n'], " ");
    let mut parts = vec![
        format!("Item {}「{}」", matter.id, flat(&matter.title)),
        matter.state.to_string(),
    ];
    if let Some(waiting) = &matter.waiting_for {
        parts.push(format!("等：{}", flat(waiting)));
    }
    if let Some(done) = &matter.done_means {
        parts.push(format!("完成标准：{}", flat(done)));
    }
    let mut text = parts.join(" · ");
    if let Some(note) = last {
        let body: String = flat(&note.body).chars().take(120).collect();
        text.push_str(&format!("\n最近评论 #{}：{body}", note.id));
    }
    text
}

/// 一行文字：去首尾空白、不空、不超长、不像凭证。评论、问题、答复共用。
pub(crate) fn clean_text(what: &str, raw: &str, max: usize) -> OperationResult<String> {
    let text = raw.trim();
    if text.is_empty() {
        return Err(OperationError::invalid(format!("{what}是空的")));
    }
    let chars = text.chars().count();
    if chars > max {
        return Err(OperationError::invalid(format!(
            "{what} {chars} 字，超过 {max}：写短一点"
        )));
    }
    if komo_matters::looks_like_secret(text) {
        return Err(OperationError::invalid(format!(
            "{what}里像是有密钥、令牌或密码，不记：去掉后再写"
        )));
    }
    Ok(text.to_owned())
}

pub(crate) const MAX_ANSWER_CHARS: usize = 500;

/// 主人答复一个问题（网页、终端、推送通知与 Telegram 按钮都走这里）：写答复评论并唤醒提问的会话。
pub(crate) async fn answer_question(
    state: &GatewayState,
    id: &MatterId,
    question: &str,
    answer: &str,
    key: Option<String>,
) -> OperationResult<Answered> {
    let matter = state
        .matters
        .get(id)
        .await
        .map_err(super::matters::failure)?;
    let answer = clean_text("答复", answer, MAX_ANSWER_CHARS)?;
    let core = state.core()?;
    let answered = store(
        core.harness
            .item_answer(
                &core.engine,
                id.as_str(),
                format!("{id}「{}」", matter.title),
                question,
                answer,
                key,
            )
            .await,
    )?;
    answered.map_err(|reason| OperationError::new(ErrorCode::Conflict, reason))
}

/// 问了主人一个问题：推到浏览器（带选项按钮）和 Telegram（带内联按钮）。点一个按钮等同于 `item answer`。
pub(crate) fn notify_question(state: &GatewayState, matter: &Matter, question: &MatterNote) {
    state.notify_operator(PushMessage {
        title: "Komo 在等你".to_owned(),
        body: format!("{}：{}", matter.title, question.body),
        url: format!("/goals/{}", matter.id),
        tag: Some(format!("item-ask:{}:{}", matter.id, question.id)),
        question: Some(PushQuestion {
            matter: matter.id.to_string(),
            id: question.id.clone(),
            options: question.options.clone(),
        }),
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::Timestamp;
    use komo_kernel::protocol::http::NoteKind;
    use komo_kernel::types::matter::{MatterKind, NewMatter};

    fn goal() -> Matter {
        let mut matter = NewMatter {
            kind: MatterKind::Goal,
            title: "owl 发布观察".into(),
            next: None,
            due: None,
            standard: None,
            done_means: Some("线上 5xx 低于 0.1% 持续 1h".into()),
        }
        .build(MatterId::from_raw("i-3"), Timestamp::UNIX_EPOCH)
        .unwrap();
        matter.state = MatterState::Waiting;
        matter.waiting_for = Some("CI 跑完".into());
        matter
    }

    /// 唤醒抬头里的 Item 摘要：标题、状态、等什么、完成标准、最近一条评论；没有评论就只有第一行。
    #[test]
    fn the_wake_brief_has_title_state_waiting_done_means_and_the_last_note() {
        let note = MatterNote {
            id: "n2".into(),
            kind: NoteKind::Note,
            author: "operator".into(),
            body: "已经提了工单\n等审批".into(),
            options: Vec::new(),
            recommend: None,
            answer_of: None,
            session: None,
            created_at: Timestamp::UNIX_EPOCH,
        };
        assert_eq!(
            item_brief(&goal(), Some(&note)),
            "Item i-3「owl 发布观察」· waiting · 等：CI 跑完 · 完成标准：线上 5xx 低于 0.1% 持续 1h\n\
             最近评论 #n2：已经提了工单 等审批"
        );
        assert!(!item_brief(&goal(), None).contains('\n'));
    }
}
