//! Item 的工作模型（`docs/slim.md` §6）：「等你」清单、评论日志、worker 与结案的核对。
//!
//! 状态就是存着的 `status`，不再从登记里推导；唯一的读时兼容是存量里「有未答 ask 的 in_progress 项」
//! 显示成 `needs_you`（[`show_open_asks`]，答复后照新规则回 in_progress）。

use std::collections::{BTreeMap, HashMap, HashSet};

use komo_kernel::protocol::http::{
    ActivityWaiting, ErrorCode, InterventionSummary, ItemAsk, ItemAttention, ItemNote, TaskOutcome,
    TaskSource, TaskState, TaskSummary,
};
use komo_kernel::types::ids::ItemId;
use komo_kernel::types::item::{Item, ItemLink, ItemStatus};
use komo_runtime::durable::harness::Answered;
use komo_runtime::durable::harness::orchestration::item;
use komo_runtime::durable::harness::orchestration::jobs;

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

/// 属于这个 Item 的派出 worker：自己带着这个 Item 的键（派出时 `--item`、或由它的定时会话派出），
/// 或者被 `item link --worker` 挂上的。Activity 按 links 把 worker 归到 Item 下，结案检查与结案收尾也必须
/// 认同一套，否则界面上挂着、`item done` 却查不到还在跑的它。按短号去重。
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
            if linked.contains(task.handle.as_str()) && seen.insert(task.handle.clone()) {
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
    let answered = answered.map_err(|reason| OperationError::new(ErrorCode::Conflict, reason))?;
    // 答复了：needs_you 回 in_progress（不在 needs_you 的是空操作）。重复答复不再推。
    if !answered.repeated
        && let Err(error) = state
            .items
            .apply_internal(id, komo_kernel::types::item::ItemChange::Answered)
            .await
    {
        tracing::warn!(?error, item = %id, "答复之后推 in_progress 没成功");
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
}
