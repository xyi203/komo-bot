//! Item 的工作模型（`docs/slim.md` §6）：「等你」清单、评论日志、worker 与结案的核对。
//!
//! 状态就是存着的 `status`，不再从登记里推导；唯一的读时兼容是存量里「有未答 ask 的 in_progress 项」
//! 显示成 `needs_you`（[`show_open_asks`]，答复后照新规则回 in_progress）。

use std::collections::{BTreeMap, HashMap, HashSet};

use komo_kernel::durable::{ConversationId, SessionKind, SessionLifecycle, SessionRecord};
use komo_kernel::protocol::http::{
    ActivityWaiting, ErrorCode, InterventionSummary, ItemAsk, ItemAttention, ItemNote, TaskOutcome,
    TaskSource, TaskState, TaskSummary,
};
use komo_kernel::types::handle::{parse_handle, short_handle};
use komo_kernel::types::ids::{ItemId, SessionId};
use komo_kernel::types::item::{Item, ItemLink, ItemStatus};
use komo_runtime::durable::harness::Answered;
use komo_runtime::durable::harness::orchestration::item;
use komo_runtime::durable::harness::orchestration::jobs;
use komo_runtime::durable::harness::task_doc;

use super::durable::DurableCore;
use super::durable::sessions::SessionError;
use super::error::{OperationError, OperationResult};
use super::state::GatewayState;
use crate::item::ItemManager;
use crate::push::{PushMessage, PushQuestion};

fn store<T>(result: Result<T, komo_runtime::durable::error::DurableError>) -> OperationResult<T> {
    result.map_err(|error| OperationError::from(SessionError::from(error)))
}

/// 评论日志，最早的在前。
pub(crate) async fn notes_of(core: &DurableCore, id: &ItemId) -> OperationResult<Vec<ItemNote>> {
    store(item::notes_of(&*core.storage, id.as_str()).await)
}

/// `--item` 要是一个未结案的 Item（`komo worker start --item`）。
pub(crate) async fn open_item(state: &GatewayState, raw: &str) -> OperationResult<Item> {
    let id = ItemId::from_raw(raw.trim());
    let item = state
        .items
        .get(&id)
        .await
        .map_err(super::item_ops::failure)?;
    if item.status.is_closed() {
        return Err(OperationError::new(
            ErrorCode::Conflict,
            format!(
                "--item {id} 现在是 {}，已经结案：先 komo item set {id} --status in_progress 重开，或者去掉 --item",
                item.status
            ),
        ));
    }
    Ok(item)
}

pub(crate) async fn asks(core: &DurableCore, items: &[Item]) -> OperationResult<Vec<ItemAsk>> {
    let ordered = store(item::open_asks(&*core.storage).await)?;
    let tracked: HashMap<&str, &Item> = items
        .iter()
        .filter(|item| !item.status.is_closed())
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

/// 读时兼容：存量里有未答 ask 的 `in_progress` 项显示成 `needs_you`（不落库；新规则下 ask 自己会进
/// `needs_you`，答复后回 `in_progress`）。
pub(crate) fn show_open_asks(items: &mut [Item], asks: &[ItemAsk]) {
    for item in items {
        if item.status == ItemStatus::InProgress && asks.iter().any(|ask| ask.item == item.id) {
            item.status = ItemStatus::NeedsYou;
        }
    }
}

/// 活动页与事项读出来要用的运行面数据：worker 摘要、未答介入与转后台的作业。
pub(crate) struct ActivityData {
    pub tasks: Vec<TaskSummary>,
    pub interventions: Vec<InterventionSummary>,
    pub pending: HashMap<String, ActivityWaiting>,
    pub intervention_goals: HashMap<String, Vec<String>>,
}

impl ActivityData {
    pub(crate) async fn load(state: &GatewayState) -> OperationResult<Self> {
        let core = state.core()?;
        let background = store(jobs::list(&*core.storage).await)?;
        let interventions = core.interventions(&Default::default()).await?;
        let tasks = core.activity_tasks(&interventions, &background).await?;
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
            tasks,
            interventions,
            pending,
            intervention_goals,
        })
    }
}

/// 一批事项上等你的东西（未答的问题、关联的未答介入），和这批事项里在等你的问题（最早的在前）。
pub(crate) async fn attention(
    state: &GatewayState,
    items: &[Item],
    data: &ActivityData,
) -> OperationResult<(BTreeMap<String, ItemAttention>, Vec<ItemAsk>)> {
    let core = state.core()?;
    let asks = asks(core, items).await?;
    let open: HashMap<_, _> = asks
        .iter()
        .map(|ask| (ask.item.as_str(), &ask.question))
        .collect();
    let mut waiting_interventions: HashMap<&str, ActivityWaiting> = HashMap::new();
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
    let mut out = BTreeMap::new();
    for item in items {
        if item.status.is_closed() {
            continue;
        }
        let question = open.get(item.id.as_str()).copied().cloned();
        let intervention = waiting_interventions.remove(item.id.as_str());
        if question.is_some() || intervention.is_some() {
            out.insert(
                item.id.as_str().to_owned(),
                ItemAttention {
                    question,
                    intervention,
                },
            );
        }
    }
    Ok((out, asks))
}

/// 按 session ID 或短号查找未删除的会话候选（去重）。
async fn find_sessions(core: &DurableCore, id: &str) -> OperationResult<Vec<SessionRecord>> {
    let trimmed = id.trim().trim_start_matches('#');
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    let alive =
        |record: &SessionRecord| record.lifecycle != SessionLifecycle::Purged && !record.removed;
    let mut found: Vec<SessionRecord> = Vec::new();
    let mut push = |record: SessionRecord| {
        if alive(&record) && !found.iter().any(|seen| seen.id == record.id) {
            found.push(record);
        }
    };
    if let Some(record) = core
        .storage
        .session(trimmed)
        .await
        .map_err(SessionError::from)?
    {
        push(record);
    }
    for conv in parse_handle(trimmed) {
        let Some(conv_row) = core
            .storage
            .conversation(ConversationId::new(conv))
            .await
            .map_err(SessionError::from)?
        else {
            continue;
        };
        let Some(sess_id) = conv_row.session else {
            continue;
        };
        if let Some(record) = core
            .storage
            .session(&sess_id)
            .await
            .map_err(SessionError::from)?
        {
            push(record);
        }
    }
    Ok(found)
}

/// 按 session ID 或短号直查单个未删除的 dispatched worker（`activity` 与 `item link` 共用）。
pub(crate) async fn find_worker_session(
    core: &DurableCore,
    id: &str,
) -> OperationResult<Option<SessionRecord>> {
    let workers: Vec<SessionRecord> = find_sessions(core, id)
        .await?
        .into_iter()
        .filter(|record| record.kind == SessionKind::Task)
        .collect();
    if workers.len() == 1 {
        Ok(workers.into_iter().next())
    } else {
        Ok(None)
    }
}

fn kind_label(kind: SessionKind) -> &'static str {
    match kind {
        SessionKind::Main => "主对话",
        SessionKind::Normal => "对话",
        SessionKind::Cron => "定时会话",
        SessionKind::Task => "worker",
    }
}

/// 校验 `item link --worker` 的目标存在、确实是 worker，并且没有归属于另一个不同的 Item
/// （派出时 `komo.task.goals`、父定时继承或已有 `Item.links`）。同 Item 归属放行（幂等）。
/// 返回规范化的短号句柄。
pub(crate) async fn resolve_worker_for_link(
    state: &GatewayState,
    item_id: &ItemId,
    raw_handle: &str,
) -> OperationResult<String> {
    let core = state.core()?;
    let trimmed = raw_handle.trim().trim_start_matches('#');
    let matches = find_sessions(core, trimmed).await?;
    let record = match matches.as_slice() {
        [] => {
            return Err(OperationError::not_found(format!(
                "worker #{trimmed} 不存在（`komo worker list` 看现有的）"
            )));
        }
        [only] if only.kind != SessionKind::Task => {
            return Err(OperationError::invalid(format!(
                "#{trimmed} 是{}，不是 worker",
                kind_label(only.kind)
            )));
        }
        [only] => only.clone(),
        _ => {
            return Err(OperationError::invalid(format!(
                "句柄 #{trimmed} 对应不止一个会话，请用完整的会话 ID"
            )));
        }
    };
    let canonical = short_handle(record.root_conversation.get());

    if let Some(doc) = task_doc(&*core.storage, record.root_conversation)
        .await
        .map_err(SessionError::from)?
        && let Some(other) = doc
            .goals
            .iter()
            .find(|goal| goal.as_str() != item_id.as_str())
    {
        return Err(OperationError::new(
            ErrorCode::Conflict,
            format!("worker #{canonical} 已经在为 {other} 工作，一个 worker 最多只归属一个 Item"),
        ));
    }
    if let Some(other) = core.parent_goal(record.parent_session.as_deref()).await?
        && other != item_id.as_str()
    {
        return Err(OperationError::new(
            ErrorCode::Conflict,
            format!(
                "worker #{canonical} 继承自定时会话的事项 {other}，一个 worker 最多只归属一个 Item"
            ),
        ));
    }
    let all_items = state
        .items
        .list(true)
        .await
        .map_err(super::item_ops::failure)?;
    for other in all_items {
        if other.id == *item_id {
            continue;
        }
        let linked = other.links.iter().any(|link| match link {
            ItemLink::Worker { handle } => handle == &canonical || handle == trimmed,
            _ => false,
        });
        if linked {
            return Err(OperationError::new(
                ErrorCode::Conflict,
                format!(
                    "worker #{canonical} 已经关联到 {}，一个 worker 最多只归属一个 Item",
                    other.id
                ),
            ));
        }
    }
    Ok(canonical)
}

/// `worker send --item` 时补充核对：目标若是当前会话派出的 worker，不能覆盖它已有的父定时继承
/// 或手动 `Item.links` 归属。不是这个会话派出的放行给 runtime 的 `not_yours` 报错。
pub(crate) async fn check_worker_send_item(
    state: &GatewayState,
    caller_conv: ConversationId,
    raw_handle: &str,
    item_id: &str,
) -> OperationResult<()> {
    let core = state.core()?;
    let Some(record) = find_worker_session(core, raw_handle).await? else {
        return Ok(());
    };
    let Some(doc) = task_doc(&*core.storage, record.root_conversation)
        .await
        .map_err(SessionError::from)?
    else {
        return Ok(());
    };
    if doc.parent != caller_conv {
        return Ok(());
    }
    let canonical = short_handle(record.root_conversation.get());
    if let Some(other) = core.parent_goal(record.parent_session.as_deref()).await?
        && other != item_id
    {
        return Err(OperationError::new(
            ErrorCode::Conflict,
            format!("worker #{canonical} 继承自定时会话的事项 {other}，不能再派 {item_id} 的活"),
        ));
    }
    let all_items = state
        .items
        .list(true)
        .await
        .map_err(super::item_ops::failure)?;
    for other in all_items {
        if other.id.as_str() == item_id {
            continue;
        }
        let linked = other.links.iter().any(|link| match link {
            ItemLink::Worker { handle } => handle == &canonical || handle == raw_handle.trim(),
            _ => false,
        });
        if linked {
            return Err(OperationError::new(
                ErrorCode::Conflict,
                format!(
                    "worker #{canonical} 已经关联到 {}，不能再派 {item_id} 的活",
                    other.id
                ),
            ));
        }
    }
    Ok(())
}

/// 属于这个 Item 的派出 worker：自己带着这个 Item 的键（派出时 `--item`、或由它的定时会话派出），
/// 或者本身没有其他 Item 归属且被 `item link --worker` 挂上的。与 Activity 和 Item 详情共用同一优先级，
/// 避免存量冲突数据下两个 Item 同时管理同一个 worker。按短号去重。
pub(crate) async fn item_workers(
    core: &DurableCore,
    item: &Item,
) -> OperationResult<Vec<TaskSummary>> {
    let mut tasks = core
        .task_page_for_goal(false, Some(&item.id), None, None)
        .await
        .map_err(OperationError::from)?
        .tasks;
    let linked: HashSet<&str> = item
        .links
        .iter()
        .filter_map(|link| match link {
            ItemLink::Worker { handle } => Some(handle.as_str()),
            _ => None,
        })
        .collect();
    if !linked.is_empty() {
        let mut seen: HashSet<String> = tasks.iter().map(|task| task.handle.clone()).collect();
        let all = core
            .task_page_for_goal(false, None, None, None)
            .await
            .map_err(OperationError::from)?
            .tasks;
        for task in all {
            if !linked.contains(task.handle.as_str()) || task.source != TaskSource::Dispatched {
                continue;
            }
            let owned_elsewhere = task.goals.iter().any(|goal| goal.id != item.id)
                || core
                    .parent_goal(task.dispatched_by.as_ref().map(SessionId::as_str))
                    .await?
                    .as_deref()
                    .is_some_and(|goal| goal != item.id.as_str());
            if !owned_elsewhere && seen.insert(task.handle.clone()) {
                tasks.push(task);
            }
        }
    }
    Ok(tasks
        .into_iter()
        .filter(|task| task.source == TaskSource::Dispatched)
        .collect())
}

/// 还有 worker 在跑且属于这个 Item（[`item_workers`]）：`item done` 要 `--force`。返回它们的短号。
pub(crate) async fn running_workers(
    core: &DurableCore,
    item: &Item,
) -> OperationResult<Vec<String>> {
    Ok(item_workers(core, item)
        .await?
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
    item: &Item,
) -> OperationResult<Vec<TaskSummary>> {
    let mut out = Vec::new();
    for task in item_workers(core, item).await? {
        if task.state != TaskState::Waiting || task.outcome != Some(TaskOutcome::Blocked) {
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

/// 一次性唤醒抬头里的 Item 摘要：标题、状态、完成标准、最近一条评论。
/// 被唤醒时可能已隔多轮甚至压缩过，模型要靠它想起当初为什么登记。
pub(crate) fn item_brief(item: &Item, last: Option<&ItemNote>) -> String {
    let flat = |text: &str| text.replace(['\r', '\n'], " ");
    // 「标题」后面直接跟 `·`，不留空格。
    let head = format!("Item {}「{}」", item.id, flat(&item.title));
    let mut parts = vec![item.status.to_string()];
    if let Some(done) = &item.done_means {
        parts.push(format!("完成标准：{}", flat(done)));
    }
    let mut text = format!("{head}· {}", parts.join(" · "));
    if let Some(note) = last {
        let body: String = flat(&note.body).chars().take(120).collect();
        text.push_str(&format!(
            "
最近评论 #{}：{body}",
            note.id
        ));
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
    if crate::secrets::looks_like_secret(text) {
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
    let core = state.core()?;
    answer_question_with(core, &state.items, id, question, answer, key).await
}

/// [`answer_question`] 的可测内核：写答复并唤醒后，只要该 Item 没有其余未答提问，就把 `needs_you`
/// 推回 `in_progress`（重复答复同样会补这一步，避免上一次状态更新失败后卡在 `needs_you`；若后来又有
/// 新提问则不动）。第二步失败直接向上传播，不静默吞错。
pub(crate) async fn answer_question_with(
    core: &DurableCore,
    items: &ItemManager,
    id: &ItemId,
    question: &str,
    answer: &str,
    key: Option<String>,
) -> OperationResult<Answered> {
    let item = items.get(id).await.map_err(super::item_ops::failure)?;
    let answer = clean_text("答复", answer, MAX_ANSWER_CHARS)?;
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
    let answered = answered.map_err(|reason| OperationError::new(ErrorCode::Conflict, reason))?;
    // 只有当前没有其余未答问题时才把 needs_you 推回 in_progress：
    // - 重复答复也会修复上一次第二步失败留下的 needs_you；
    // - 若后来又问了新问题，重放旧答复不会误清 needs_you。
    let open = store(item::open_asks(&*core.storage).await)?;
    let still_open = open.iter().any(|(item_id, _)| item_id == id.as_str());
    if !still_open {
        items
            .apply_internal(id, komo_kernel::types::item::ItemChange::Answered)
            .await
            .map_err(super::item_ops::failure)
            .map_err(|error| {
                OperationError::new(
                    error.0.code,
                    format!(
                        "答复 #{} 已记下，但更新事项状态为 in_progress 失败（可原样重试修复）：{}",
                        answered.question.id, error.0.message
                    ),
                )
            })?;
    }
    Ok(answered)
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
    use komo_kernel::types::item::NewItem;

    fn item(status: ItemStatus) -> Item {
        let mut item = NewItem {
            title: "owl 发布观察".into(),
            done_means: Some("线上 5xx 低于 0.1% 持续 1h".into()),
            description: None,
            status: ItemStatus::InProgress,
            assignee: None,
        }
        .build(ItemId::from_raw("i-3"), Timestamp::UNIX_EPOCH)
        .unwrap();
        item.status = status;
        item
    }

    fn note(id: &str, body: &str, kind: NoteKind) -> ItemNote {
        ItemNote {
            id: id.into(),
            kind,
            author: "operator".into(),
            body: body.into(),
            options: Vec::new(),
            recommend: None,
            answer_of: None,
            session: None,
            created_at: Timestamp::UNIX_EPOCH,
        }
    }

    /// 唤醒抬头里的 Item 摘要：标题、状态、完成标准、最近一条评论；没有评论就只有第一行。
    #[test]
    fn the_wake_brief_has_title_status_done_means_and_the_last_note() {
        let last = note("n2", "已经提了工单\n等审批", NoteKind::Note);
        assert_eq!(
            item_brief(&item(ItemStatus::Waiting), Some(&last)),
            "Item i-3「owl 发布观察」· waiting · 完成标准：线上 5xx 低于 0.1% 持续 1h\n\
             最近评论 #n2：已经提了工单 等审批"
        );
        assert!(!item_brief(&item(ItemStatus::Waiting), None).contains('\n'));
    }

    /// 存量里有未答 ask 的 in_progress 项读成 needs_you；别的状态、没有 ask 的不动。
    #[test]
    fn a_legacy_open_ask_shows_an_in_progress_item_as_needs_you() {
        let ask = |id: &str| ItemAsk {
            item: ItemId::from_raw(id),
            title: "t".into(),
            question: note("q1", "回滚吗", NoteKind::Question),
        };
        let mut items = vec![item(ItemStatus::InProgress), item(ItemStatus::Waiting)];
        items[1].id = ItemId::from_raw("i-4");
        show_open_asks(&mut items, &[ask("i-3"), ask("i-4")]);
        assert_eq!(items[0].status, ItemStatus::NeedsYou);
        assert_eq!(items[1].status, ItemStatus::Waiting);
        let mut quiet = vec![item(ItemStatus::InProgress)];
        show_open_asks(&mut quiet, &[]);
        assert_eq!(quiet[0].status, ItemStatus::InProgress);
    }

    struct ToggleFailRepo {
        inner: std::sync::Arc<dyn komo_kernel::traits::ItemRepo>,
        fail_put: std::sync::Mutex<Option<komo_kernel::traits::RepoError>>,
    }

    #[async_trait::async_trait]
    impl komo_kernel::traits::ItemRepo for ToggleFailRepo {
        async fn get(&self, id: &ItemId) -> Result<Option<Item>, komo_kernel::traits::RepoError> {
            self.inner.get(id).await
        }
        async fn list(
            &self,
            include_closed: bool,
        ) -> Result<Vec<Item>, komo_kernel::traits::RepoError> {
            self.inner.list(include_closed).await
        }
        async fn put(
            &self,
            item: Item,
            expected_revision: Option<u32>,
        ) -> Result<Item, komo_kernel::traits::RepoError> {
            if let Some(error) = self.fail_put.lock().unwrap().take() {
                return Err(error);
            }
            self.inner.put(item, expected_revision).await
        }
        async fn chat(
            &self,
            id: &ItemId,
        ) -> Result<Option<String>, komo_kernel::traits::RepoError> {
            self.inner.chat(id).await
        }
        async fn chats(&self) -> Result<Vec<(ItemId, String)>, komo_kernel::traits::RepoError> {
            self.inner.chats().await
        }
        async fn set_chat(
            &self,
            id: &ItemId,
            chat: Option<String>,
        ) -> Result<(), komo_kernel::traits::RepoError> {
            self.inner.set_chat(id, chat).await
        }
        async fn set_assignee(
            &self,
            id: &ItemId,
            assignee: Option<String>,
        ) -> Result<(), komo_kernel::traits::RepoError> {
            self.inner.set_assignee(id, assignee).await
        }
        async fn events(
            &self,
            id: &ItemId,
        ) -> Result<Vec<komo_kernel::types::item::ItemEvent>, komo_kernel::traits::RepoError>
        {
            self.inner.events(id).await
        }
    }

    /// 答复的第二步状态更新失败必须向上传播；重试（重复答复）在无其他未答问题时把卡住的
    /// `needs_you` 修回 `in_progress`；若已有新问题未答，重放旧答复不会误清 `needs_you`。
    #[tokio::test]
    async fn answer_propagates_status_error_and_repeated_answer_heals_only_when_no_ask_is_open() {
        use crate::service::test_support::Gate;
        use crate::service::test_support::harness::{
            FakeLlm, GatewayBuilder, call_round, config_toml, text_round,
        };
        use komo_kernel::protocol::http::ItemAddRequest;
        use komo_kernel::types::item::ItemChange;
        use komo_runtime::durable::harness::{Ask, CliCaller};

        let gate = Gate::new();
        let gateway = GatewayBuilder::new(&config_toml(""))
            .fake_llm(FakeLlm::new(vec![vec![
                call_round(1, "w-1", "gate", serde_json::json!({})),
                text_round(2, "好"),
            ]]))
            .tool(gate.tool())
            .start()
            .await;
        let state = gateway.state();
        let core = state.core().unwrap();
        let (home, _) = core.main_session("assistant").await.unwrap();
        let fake_repo = std::sync::Arc::new(ToggleFailRepo {
            inner: std::sync::Arc::new(komo_store::TursoItemRepo::new(state.db.clone())),
            fail_put: std::sync::Mutex::new(None),
        });
        let items = ItemManager::new(
            fake_repo.clone(),
            std::sync::Arc::new(komo_runtime::durable::memory::DurableSessionEvents::new(
                std::sync::Arc::clone(&core.storage),
            )),
            std::sync::Arc::clone(&state.clock),
        );

        let created = items
            .add(
                &ItemAddRequest {
                    title: "要不要回滚".into(),
                    done_means: Some("确认方案".into()),
                    description: None,
                    status: None,
                    assignee: None,
                    session: None,
                    run: None,
                    request_key: None,
                },
                &crate::item::Caller::Operator,
            )
            .await
            .unwrap();
        let run = core
            .submit_input(
                &home.id,
                super::super::durable::submit::InputRequest::new("先问一下"),
            )
            .await
            .unwrap();
        gate.wait_entered(1).await;
        let who = CliCaller {
            conversation: home.root_conversation,
            run: komo_kernel::durable::SubmissionId::new(run.run.as_str().parse().unwrap_or(1)),
        };

        let q1 = core
            .harness
            .item_ask(
                &core.engine,
                &who,
                created.id.as_str(),
                Ask {
                    author: format!("agent:{}", home.id),
                    session: SessionId::from_raw(home.id.clone()),
                    question: "回滚吗？".into(),
                    options: vec!["回滚".into(), "观察".into()],
                    recommend: Some("观察".into()),
                    replace: None,
                },
                "ask-q1".into(),
            )
            .await
            .unwrap()
            .unwrap();
        items
            .apply_internal(&created.id, ItemChange::Asked)
            .await
            .unwrap();
        assert_eq!(
            items.get(&created.id).await.unwrap().status,
            ItemStatus::NeedsYou
        );

        // 注入第二步写状态失败：answer_question_with 必须返回 Err，而不是静默吞掉。
        *fake_repo.fail_put.lock().unwrap() =
            Some(komo_kernel::traits::RepoError::Other("disk full".into()));
        let err = answer_question_with(
            core,
            &items,
            &created.id,
            &q1.id,
            "观察",
            Some("ans-1".into()),
        )
        .await
        .expect_err("第二步更新状态失败必须报错");
        assert!(err.0.message.contains("disk full"), "{err:?}");
        assert_eq!(
            items.get(&created.id).await.unwrap().status,
            ItemStatus::NeedsYou,
            "状态暂时卡在 needs_you"
        );

        // 原样重试（重复答复）：因已无未答问题，应把状态修回 in_progress。
        let retried = answer_question_with(
            core,
            &items,
            &created.id,
            &q1.id,
            "观察",
            Some("ans-1".into()),
        )
        .await
        .unwrap();
        assert!(retried.repeated);
        assert_eq!(
            items.get(&created.id).await.unwrap().status,
            ItemStatus::InProgress,
            "重复答复应修回 in_progress"
        );

        // 再问一个新问题 q2 并推进 needs_you；重放旧答复 q1 不得误清 needs_you。
        let q2 = core
            .harness
            .item_ask(
                &core.engine,
                &who,
                created.id.as_str(),
                Ask {
                    author: format!("agent:{}", home.id),
                    session: SessionId::from_raw(home.id.clone()),
                    question: "再确认一次？".into(),
                    options: vec!["好".into(), "不行".into()],
                    recommend: None,
                    replace: None,
                },
                "ask-q2".into(),
            )
            .await
            .unwrap()
            .unwrap();
        items
            .apply_internal(&created.id, ItemChange::Asked)
            .await
            .unwrap();
        let replayed = answer_question_with(
            core,
            &items,
            &created.id,
            &q1.id,
            "观察",
            Some("ans-1".into()),
        )
        .await
        .unwrap();
        assert!(replayed.repeated);
        assert_eq!(
            items.get(&created.id).await.unwrap().status,
            ItemStatus::NeedsYou,
            "仍有未答 q2，重放 q1 答复不得清掉 needs_you"
        );

        // 回答 q2 后回到 in_progress。
        answer_question_with(
            core,
            &items,
            &created.id,
            &q2.id,
            "好",
            Some("ans-2".into()),
        )
        .await
        .unwrap();
        assert_eq!(
            items.get(&created.id).await.unwrap().status,
            ItemStatus::InProgress
        );
        gate.release();
    }
}
