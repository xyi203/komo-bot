//! Item 的工作模型（`docs/lean.md` §7）：展示状态、"等你"清单、waiting 的唤醒核对、评论日志。
//!
//! 存储状态不加新值：展示状态（planned / in-progress / waiting / needs-you / …）都是从登记里读出来的——
//! 有没有未答的问题（`komo.item_asks`）、有没有活着的 worker 或 Run 带着它、waiting 挂着的唤醒还
//! 有没有效。这里只读，不写。

use std::collections::{BTreeMap, HashMap};

use komo_kernel::cron::JobStatus;
use komo_kernel::durable::storage::SubmissionQuery;
use komo_kernel::durable::{
    ConversationId, InputState, SessionLifecycle, SubmissionKind, SubmissionRecord,
    SubmissionStatus,
};
use komo_kernel::protocol::http::{
    ActivityWaiting, ErrorCode, InterventionSummary, ItemAsk, ItemDisplay, ItemNote, ItemStatus,
    TaskOutcome, TaskSource, TaskState, TaskSummary,
};
use komo_kernel::types::handle::{parse_handle, short_handle};
use komo_kernel::types::ids::{CronJobId, ItemId, SessionId};
use komo_kernel::types::item::{Item, ItemState, ItemTrigger};
use komo_runtime::durable::harness::orchestration::automation;
use komo_runtime::durable::harness::orchestration::item;
use komo_runtime::durable::harness::orchestration::monitor;
use komo_runtime::durable::harness::{Answered, Harness, task_doc};

use super::durable::DurableCore;
use super::durable::sessions::SessionError;
use super::error::{OperationError, OperationResult};
use super::state::GatewayState;
use crate::push::{PushMessage, PushQuestion};

fn store<T>(result: Result<T, komo_runtime::durable::error::DurableError>) -> OperationResult<T> {
    result.map_err(|error| OperationError::from(SessionError::from(error)))
}

/// 评论日志，最早的在前。
pub(crate) async fn notes_of(core: &DurableCore, id: &ItemId) -> OperationResult<Vec<ItemNote>> {
    store(item::notes_of(&*core.storage, id.as_str()).await)
}

pub(crate) fn wakes_on_exit(delivery: komo_kernel::types::monitor::MonitorDelivery) -> bool {
    use komo_kernel::types::monitor::MonitorDelivery;
    matches!(delivery, MonitorDelivery::Events | MonitorDelivery::Exit)
}

pub(crate) async fn check_monitor_link(core: &DurableCore, handle: &str) -> OperationResult<()> {
    let ids = parse_handle(handle);
    if store(monitor::list(&*core.storage).await)?
        .iter()
        .any(|record| ids.contains(&record.id) && !wakes_on_exit(record.delivery))
    {
        return Err(OperationError::invalid(format!(
            "监听 #{handle} 正常结束时不会唤醒，不能关联事项"
        )));
    }
    Ok(())
}

/// 登记里的唤醒，一次读完：`waiting` 的事项很少，不为每条各读一遍。
pub(crate) struct Registries {
    pub(crate) wakes: Vec<automation::AutomationRecord>,
    pub(crate) monitors: Vec<monitor::MonitorRecord>,
    pub(crate) jobs: Vec<komo_kernel::cron::CronJob>,
}

impl Registries {
    async fn load(state: &GatewayState, core: &DurableCore) -> OperationResult<Self> {
        Ok(Registries {
            wakes: store(automation::list(&*core.storage).await)?,
            monitors: store(monitor::list(&*core.storage).await)?,
            jobs: state.cron.list().await?,
        })
    }

    fn wake(&self, handle: &str) -> Option<&automation::AutomationRecord> {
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
    trigger: &ItemTrigger,
) -> OperationResult<bool> {
    Ok(match trigger {
        ItemTrigger::Wake { wake, .. } => registries
            .wake(wake)
            .is_some_and(automation::AutomationRecord::is_pending),
        ItemTrigger::Monitor { monitor, .. } => registries
            .monitor(monitor)
            .is_some_and(|record| record.is_live() && wakes_on_exit(record.delivery)),
        ItemTrigger::Cron { job } => registries
            .jobs
            .iter()
            .any(|have| have.id == *job && have.status == JobStatus::Active),
        ItemTrigger::Task { handle } => worker_alive(core, handle).await?,
    })
}

fn submission_is_unsettled(sub: &SubmissionRecord) -> bool {
    matches!(
        sub.kind,
        SubmissionKind::Input {
            state: InputState::Queued | InputState::Placed { .. }
        }
    )
}

async fn has_unsettled_task_result(
    core: &DurableCore,
    parent: ConversationId,
    child: ConversationId,
) -> OperationResult<bool> {
    let prefix = format!("task-result:{child}:");
    for status in [SubmissionStatus::Queued, SubmissionStatus::Placed] {
        let mut cursor = None;
        loop {
            let query = SubmissionQuery {
                conversation: Some(parent),
                status: Some(status),
                order: None,
            };
            let page = store(
                core.storage
                    .scan_submissions(&query, 64, cursor.as_ref())
                    .await
                    .map_err(Into::into),
            )?;
            if page.items.iter().any(|sub| {
                submission_is_unsettled(sub)
                    && sub
                        .request_id
                        .as_deref()
                        .is_some_and(|key| key.starts_with(&prefix))
            }) {
                return Ok(true);
            }
            match page.next {
                Some(next) => cursor = Some(next),
                None => break,
            }
        }
    }
    Ok(false)
}

/// 等待触发器对应的唤醒 submission 是否仍在目标会话中排队（`Queued`）或正在运行（`Placed`）。
async fn wake_submission_unsettled(
    core: &DurableCore,
    registries: &Registries,
    trigger: &ItemTrigger,
) -> OperationResult<bool> {
    match trigger {
        ItemTrigger::Monitor { session, monitor } => {
            if let Some(record) = registries.monitor(monitor) {
                let key = format!("monitor-end:{}", record.id);
                if let Some(sub) = store(
                    core.storage
                        .submission_by_request(record.conversation, &key)
                        .await
                        .map_err(Into::into),
                )? {
                    return Ok(submission_is_unsettled(&sub));
                }
                return Ok(false);
            }
            for id in parse_handle(monitor) {
                let key = format!("monitor-end:{id}");
                if let Some(sub) = store(
                    core.storage
                        .submission_by_session_request(session.as_str(), &key)
                        .await
                        .map_err(Into::into),
                )? && submission_is_unsettled(&sub)
                {
                    return Ok(true);
                }
            }
            Ok(false)
        }
        ItemTrigger::Wake { session, wake } => {
            if let Some(record) = registries.wake(wake) {
                let key = format!("wake:{}", record.id);
                if let Some(sub) = store(
                    core.storage
                        .submission_by_request(record.conversation, &key)
                        .await
                        .map_err(Into::into),
                )? {
                    return Ok(submission_is_unsettled(&sub));
                }
                return Ok(false);
            }
            for id in parse_handle(wake) {
                let key = format!("wake:{id}");
                if let Some(sub) = store(
                    core.storage
                        .submission_by_session_request(session.as_str(), &key)
                        .await
                        .map_err(Into::into),
                )? && submission_is_unsettled(&sub)
                {
                    return Ok(true);
                }
            }
            Ok(false)
        }
        ItemTrigger::Task { handle } => {
            for id in parse_handle(handle) {
                let child = ConversationId::new(id);
                let Some(doc) = store(task_doc(&*core.storage, child).await)? else {
                    continue;
                };
                if has_unsettled_task_result(core, doc.parent, child).await? {
                    return Ok(true);
                }
            }
            Ok(false)
        }
        ItemTrigger::Cron { .. } => Ok(false),
    }
}

fn display_of(
    item: &Item,
    asking: bool,
    has_intervention: bool,
    working: bool,
    wake_alive: bool,
) -> ItemDisplay {
    match item.state {
        ItemState::Done => ItemDisplay::Done,
        ItemState::Dropped => ItemDisplay::Canceled,
        ItemState::Retired => ItemDisplay::Retired,
        ItemState::Parked => ItemDisplay::Parked,
        _ if asking || has_intervention => ItemDisplay::NeedsYou,
        _ if working => ItemDisplay::InProgress,
        ItemState::Waiting if wake_alive => ItemDisplay::Waiting,
        ItemState::Waiting => ItemDisplay::Stale,
        ItemState::Active => ItemDisplay::Planned,
    }
}

pub(crate) async fn asks(core: &DurableCore, items: &[Item]) -> OperationResult<Vec<ItemAsk>> {
    let ordered = store(item::open_asks(&*core.storage).await)?;
    let tracked: HashMap<&str, &Item> = items
        .iter()
        .filter(|item| !item.state.is_closed())
        .map(|item| (item.id.as_str(), item))
        .collect();
    let asks = ordered
        .into_iter()
        .filter_map(|(item, question)| {
            let item = tracked.get(item.as_str())?;
            Some(ItemAsk {
                item: item.id.clone(),
                title: item.title.clone(),
                question,
            })
        })
        .collect();
    Ok(asks)
}

pub(crate) struct ActivityData {
    pub registries: Registries,
    pub tasks: Vec<TaskSummary>,
    pub interventions: Vec<InterventionSummary>,
    pub pending: HashMap<String, ActivityWaiting>,
    pub intervention_goals: HashMap<String, Vec<String>>,
}

impl ActivityData {
    pub(crate) async fn load(state: &GatewayState) -> OperationResult<Self> {
        let core = state.core()?;
        let registries = Registries::load(state, core).await?;
        let interventions = core.interventions(&Default::default()).await?;
        let tasks = core
            .activity_tasks(&interventions, &registries.monitors)
            .await?;
        let pending = core.pending_from(&interventions).await;
        let mut intervention_goals = HashMap::new();
        for summary in &interventions {
            let session = summary.session.as_str();
            if !intervention_goals.contains_key(session) {
                intervention_goals
                    .insert(session.to_owned(), core.intervention_goals(session).await);
            }
        }
        Ok(Self {
            registries,
            tasks,
            interventions,
            pending,
            intervention_goals,
        })
    }
}

/// 一批事项读出来的状态，和这批事项里在等你的问题（最早的在前）。
pub(crate) async fn statuses(
    state: &GatewayState,
    items: &[Item],
    data: &ActivityData,
) -> OperationResult<(BTreeMap<String, ItemStatus>, Vec<ItemAsk>)> {
    let core = state.core()?;
    let asks = asks(core, items).await?;
    let open: HashMap<_, _> = asks
        .iter()
        .map(|ask| (ask.item.as_str(), &ask.question))
        .collect();
    let mut working: std::collections::HashSet<_> = data
        .tasks
        .iter()
        .filter(|task| task.state == TaskState::Running)
        .flat_map(|task| task.goals.iter().map(|goal| goal.id.to_string()))
        .collect();
    let mut waiting_interventions = HashMap::new();
    for summary in &data.interventions {
        let session = summary.session.as_str();
        if let Some(waiting) = data.pending.get(session) {
            for goal in &data.intervention_goals[session] {
                waiting_interventions
                    .entry(goal.as_str())
                    .or_insert_with(|| waiting.clone());
            }
        }
    }

    // 绑定支线会话有活着的 Run 或排队输入时，对应事项也视为 working。
    for (item_id, session_id) in state
        .items
        .chats()
        .await
        .map_err(super::item_ops::failure)?
    {
        let Ok(Some(record)) = core.storage.session(&session_id).await else {
            continue;
        };
        if record.lifecycle != SessionLifecycle::Active {
            continue;
        }
        let live = store(
            Harness::live(&*core.storage, record.current_branch)
                .await
                .map_err(Into::into),
        )?;
        let has_input = live.run.is_some()
            || !store(
                Harness::inbox(&*core.storage, record.current_branch)
                    .await
                    .map_err(Into::into),
            )?
            .items
            .is_empty();
        if has_input {
            working.insert(item_id.as_str().to_owned());
        }
    }

    let registries = &data.registries;
    for job in &registries.jobs {
        if let Some(item_id) = &job.item
            && working.contains(job.id.as_str())
        {
            working.insert(item_id.as_str().to_owned());
        }
    }

    let mut out = BTreeMap::new();
    for item in items {
        let closed = item.state.is_closed();
        let question = open
            .get(item.id.as_str())
            .copied()
            .cloned()
            .filter(|_| !closed);
        let intervention = waiting_interventions
            .remove(item.id.as_str())
            .filter(|_| !closed);
        let mut is_working = !closed && working.contains(item.id.as_str());
        let mut wake_alive = false;

        if !is_working
            && question.is_none()
            && intervention.is_none()
            && item.state == ItemState::Waiting
            && let Some(trigger) = &item.waiting_wake
        {
            is_working = wake_submission_unsettled(core, registries, trigger).await?;
            if !is_working {
                wake_alive = trigger_alive(core, registries, trigger).await?;
            }
        }

        let display = display_of(
            item,
            question.is_some(),
            intervention.is_some(),
            is_working,
            wake_alive,
        );
        let no_wake = display == ItemDisplay::Stale;
        out.insert(
            item.id.as_str().to_owned(),
            ItemStatus {
                display,
                no_wake,
                question,
                intervention,
            },
        );
    }

    Ok((out, asks))
}

/// `item wait --wake` 的值：本会话待触发的 automation（一次性的短号，或重复的 id）、
/// `monitor:#句柄`、`worker:#句柄`。`scope` 是调用方所在的 conversation（Run 里），
/// 终端里的操作者不限会话。
pub(crate) async fn resolve_wake(
    state: &GatewayState,
    scope: Option<ConversationId>,
    raw: &str,
    id: &ItemId,
) -> OperationResult<ItemTrigger> {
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
        if !wakes_on_exit(record.delivery) {
            return Err(OperationError::invalid(format!(
                "监听 #{handle} 正常结束时不会唤醒，不能用作等待条件"
            )));
        }
        let session = session_of(record.conversation)
            .await?
            .ok_or_else(|| not_here("monitor", handle))?;
        return Ok(ItemTrigger::Monitor {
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
            return Ok(ItemTrigger::Task {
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
        return Ok(ItemTrigger::Wake {
            session,
            wake: record.handle(),
        });
    }
    if let Some(job) = registries
        .jobs
        .iter()
        .find(|job| job.id.as_str() == handle && job.status == JobStatus::Active)
    {
        return Ok(ItemTrigger::Cron {
            job: CronJobId::from_raw(job.id.as_str()),
        });
    }
    Err(not_here("automation", handle))
}

/// 还有 worker 在跑且带着这个 Item：`item done` 要 `--force`。返回它们的短号。
pub(crate) async fn running_workers(
    core: &DurableCore,
    id: &ItemId,
) -> OperationResult<Vec<String>> {
    let (workers, _) = core.worker_tasks(false, Some(id)).await?;
    Ok(workers
        .into_iter()
        .filter(|task| task.state == TaskState::Running)
        .map(|task| task.handle)
        .collect())
}

/// 带着这个 Item、受阻交回后停在「等你」（等派它的会话回话）的派出 worker：结案时由
/// [`super::item_ops`] 当作已交回收尾。还有待处理介入（faulted、崩溃保护停住）的不算——那要人看，
/// 不替人放弃；在跑的、已交回的也不在这里。
pub(crate) async fn blocked_workers(
    core: &DurableCore,
    id: &ItemId,
) -> OperationResult<Vec<TaskSummary>> {
    let page = core
        .task_page_for_goal(false, Some(id), None, None)
        .await
        .map_err(OperationError::from)?;
    let mut out = Vec::new();
    for task in page.tasks {
        if task.source != TaskSource::Dispatched
            || task.state != TaskState::Waiting
            || task.outcome != Some(TaskOutcome::Blocked)
        {
            continue;
        }
        let pending = core
            .pending_of(task.session.as_str())
            .await
            .map_err(OperationError::from)?;
        if pending.is_empty() {
            out.push(task);
        }
    }
    Ok(out)
}

/// 一次性唤醒抬头里的 Item 摘要（`docs/lean.md` §6.3）：标题、状态、等什么、完成标准、最近一条评论。
/// 被唤醒时可能已隔多轮甚至压缩过，模型要靠它想起当初为什么登记。
pub(crate) fn item_brief(item: &Item, last: Option<&ItemNote>) -> String {
    let flat = |text: &str| text.replace(['\r', '\n'], " ");
    // §6.3 的样式：「标题」后面直接跟 `·`，不留空格。
    let head = format!("Item {}「{}」", item.id, flat(&item.title));
    let mut parts = vec![item.state.to_string()];
    if let Some(waiting) = &item.waiting_for {
        parts.push(format!("等：{}", flat(waiting)));
    }
    if let Some(done) = &item.done_means {
        parts.push(format!("完成标准：{}", flat(done)));
    }
    let mut text = format!("{head}· {}", parts.join(" · "));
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
    if komo_items::looks_like_secret(text) {
        return Err(OperationError::invalid(format!(
            "{what}里像是有密钥、令牌或密码，不记：去掉后再写"
        )));
    }
    Ok(text.to_owned())
}

pub(crate) const MAX_ANSWER_CHARS: usize = 500;

/// 用户答复一个问题（网页、终端、推送通知与 Telegram 按钮都走这里）：写答复评论并唤醒提问的会话。
pub(crate) async fn answer_question(
    state: &GatewayState,
    id: &ItemId,
    question: &str,
    answer: &str,
    key: Option<String>,
) -> OperationResult<Answered> {
    let item = state
        .items
        .get(id)
        .await
        .map_err(super::item_ops::failure)?;
    let answer = clean_text("答复", answer, MAX_ANSWER_CHARS)?;
    let core = state.core()?;
    let answered = store(
        core.harness
            .item_answer(
                &core.engine,
                id.as_str(),
                format!("{id}「{}」", item.title),
                question,
                answer,
                key,
            )
            .await,
    )?;
    answered.map_err(|reason| OperationError::new(ErrorCode::Conflict, reason))
}

/// 问了用户一个问题：推到浏览器（带选项按钮）和 Telegram（带内联按钮）。点一个按钮等同于 `item answer`。
pub(crate) fn notify_question(state: &GatewayState, item: &Item, question: &ItemNote) {
    state.notify_operator(PushMessage {
        title: "Komo 在等你".to_owned(),
        body: format!("{}：{}", item.title, question.body),
        url: format!("/goals/{}", item.id),
        tag: Some(format!("item-ask:{}:{}", item.id, question.id)),
        question: Some(PushQuestion {
            item: item.id.to_string(),
            id: question.id.clone(),
            options: question.options.clone(),
        }),
        origin: None,
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::Timestamp;
    use komo_kernel::protocol::http::NoteKind;
    use komo_kernel::types::item::{ItemKind, NewItem};

    fn goal() -> Item {
        let mut item = NewItem {
            kind: ItemKind::Goal,
            title: "owl 发布观察".into(),
            next: None,
            due: None,
            standard: None,
            done_means: Some("线上 5xx 低于 0.1% 持续 1h".into()),
        }
        .build(ItemId::from_raw("i-3"), Timestamp::UNIX_EPOCH)
        .unwrap();
        item.state = ItemState::Waiting;
        item.waiting_for = Some("CI 跑完".into());
        item
    }

    /// 唤醒抬头里的 Item 摘要：标题、状态、等什么、完成标准、最近一条评论；没有评论就只有第一行。
    #[test]
    fn the_wake_brief_has_title_state_waiting_done_means_and_the_last_note() {
        let note = ItemNote {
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
