//! Item 操作，由 HTTP、Telegram 与内置工具共用（`docs/slim.md` §6）。

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use komo_kernel::durable::legacy_ids::submission_of;
use komo_kernel::durable::{SessionKind, SessionRecord};
use komo_kernel::protocol::http::{
    AutomationSummary, CallerIdentity, ErrorCode, ITEM_ACTIVITY_LIMIT, ITEM_NOTES_LIMIT,
    ItemActionRequest, ItemActivity, ItemAddRequest, ItemAnswerRequest, ItemAskRequest, ItemChat,
    ItemChatResponse, ItemDetail, ItemListQuery, ItemListResponse, ItemNoteReply, ItemNoteRequest,
    ItemOverview, ItemShowQuery, TaskSource,
};
use komo_kernel::types::agent::MemoryMode;
use komo_kernel::types::handle::short_handle;
use komo_kernel::types::ids::{ItemId, RunId, SessionId};
use komo_kernel::types::item::{
    Item, ItemChange, ItemError, ItemEvent, ItemEventKind, ItemLink, ItemStatus, ItemVerb,
};
use komo_kernel::types::memory::EvidenceRef;
use komo_runtime::durable::harness::{Ask, CliCaller};

use super::items;
use super::{Caller, ItemFailure};
use crate::app::App;
use crate::service::durable::chats::WEB_SOURCE;
use crate::service::durable::sessions::{NewSession, SessionError};
use crate::service::durable::{DurableCore, hooks};
use crate::service::error::{OperationError, OperationResult};
use crate::service::idempotency::{Idempotency, body_hash};

const MAX_NOTE_CHARS: usize = 2000;
const MAX_QUESTION_CHARS: usize = 200;
const MAX_OPTION_CHARS: usize = 120;

/// 事项子系统的门面（`docs/crate.md` §4.2）：HTTP 与其他入口经这里读写事项。
pub(crate) struct Items<'a> {
    app: &'a App,
}

impl<'a> Items<'a> {
    pub(crate) fn new(app: &'a App) -> Self {
        Self { app }
    }

    pub(crate) async fn list(&self, query: ItemListQuery) -> OperationResult<ItemListResponse> {
        list(self.app, query).await
    }

    pub(crate) async fn show(
        &self,
        id: ItemId,
        query: ItemShowQuery,
    ) -> OperationResult<ItemDetail> {
        show(self.app, id, query).await
    }

    pub(crate) async fn add(
        &self,
        idempotency: &Idempotency,
        request: ItemAddRequest,
    ) -> OperationResult<ItemDetail> {
        add(self.app, idempotency, request).await
    }

    pub(crate) async fn act(
        &self,
        idempotency: &Idempotency,
        id: ItemId,
        verb: ItemVerb,
        request: ItemActionRequest,
    ) -> OperationResult<ItemDetail> {
        act(self.app, idempotency, id, verb, request).await
    }

    pub(crate) async fn bind_chat(&self, id: ItemId) -> OperationResult<ItemChatResponse> {
        bind_chat(self.app, id).await
    }

    pub(crate) async fn unbind_chat(&self, id: ItemId) -> OperationResult<ItemChatResponse> {
        unbind_chat(self.app, id).await
    }

    pub(crate) async fn note(
        &self,
        id: ItemId,
        request: ItemNoteRequest,
    ) -> OperationResult<ItemNoteReply> {
        note(self.app, id, request).await
    }

    pub(crate) async fn ask(
        &self,
        id: ItemId,
        request: ItemAskRequest,
    ) -> OperationResult<ItemNoteReply> {
        ask(self.app, id, request).await
    }

    pub(crate) async fn answer(
        &self,
        id: ItemId,
        request: ItemAnswerRequest,
    ) -> OperationResult<ItemNoteReply> {
        answer(self.app, id, request).await
    }
}

pub(crate) async fn list(app: &App, query: ItemListQuery) -> OperationResult<ItemListResponse> {
    if let Some(session) = &query.session {
        gate(app, session).await?;
    }
    let mut items = app.items.list(query.all).await.map_err(failure)?;
    let (attention, asks) =
        items::attention(app, &items, &items::ActivityData::load(app).await?).await?;
    items::show_open_asks(&mut items, &asks);
    let waiting = attention
        .iter()
        .filter_map(|(id, a)| a.intervention.as_ref().map(|w| (id.clone(), w.clone())))
        .collect();
    Ok(ItemListResponse {
        items,
        waiting,
        attention,
        asks,
    })
}

/// 读取一条事项的完整详情（含绑定的支线、活动、评论、历史、等待注意项与关联定时）。
pub(crate) async fn show(
    app: &App,
    id: ItemId,
    query: ItemShowQuery,
) -> OperationResult<ItemDetail> {
    if let Some(session) = &query.session {
        gate(app, session).await?;
    }
    let mut item = app.items.get(&id).await.map_err(failure)?;
    let data = items::ActivityData::load(app).await?;
    let (mut attention, asks) = items::attention(app, std::slice::from_ref(&item), &data).await?;
    items::show_open_asks(std::slice::from_mut(&mut item), &asks);
    let overview = overview_of(app, &item, data).await?;
    let automations = automations_of(app, &item).await?;
    Ok(ItemDetail {
        overview: Some(overview),
        attention: attention.remove(item.id.as_str()),
        automations,
        ..detail_of(item)
    })
}

/// 关联到这个事项的 automation（`automations.item_id`）：只展示，定时归 Automation 管。
async fn automations_of(app: &App, item: &Item) -> OperationResult<Vec<AutomationSummary>> {
    let all = crate::app::automation::summary::summaries(app, true).await?;
    Ok(all
        .into_iter()
        .filter(|automation| automation.item.as_deref() == Some(item.id.as_str()))
        .collect())
}

/// 详情页要的其余东西，一次取齐：绑定的支线、活动、评论、历史。
async fn overview_of(
    app: &App,
    item: &Item,
    data: items::ActivityData,
) -> OperationResult<ItemOverview> {
    let core = app.core()?;

    // 绑定的支线：归档 / 删除了的读成没绑定（`DurableCore::bound_chat`）。
    let chat = core
        .bound_chat(item.id.as_str())
        .await?
        .map(|record| chat_of(item, &record));

    // 活动：带着这个目标的键的会话（定时触发的运行、挂了键的任务），或本身无主归属、被手动
    // `item link --worker` 挂到这个事项的 worker；最新的在前，在等你的标出来（P16）。
    let linked_handles: HashSet<&str> = item
        .links
        .iter()
        .filter_map(|link| match link {
            ItemLink::Worker { handle } => Some(handle.as_str()),
            _ => None,
        })
        .collect();
    let mut activity = Vec::new();
    for mut task in data.tasks {
        let parent_owner = core
            .parent_goal(task.dispatched_by.as_ref().map(SessionId::as_str))
            .await?;
        let primary_match = task.goals.iter().any(|goal| goal.id == item.id)
            || parent_owner.as_deref() == Some(item.id.as_str());
        let manual_match = task.source == TaskSource::Dispatched
            && task.goals.is_empty()
            && parent_owner.is_none()
            && linked_handles.contains(task.handle.as_str());
        if !primary_match && !manual_match {
            continue;
        }
        for goal in &mut task.goals {
            if goal.id == item.id {
                goal.title = Some(item.title.clone());
            }
        }
        let waiting = data.pending.get(task.session.as_str()).cloned();
        activity.push(ItemActivity { task, waiting });
        if activity.len() >= ITEM_ACTIVITY_LIMIT {
            break;
        }
    }

    let mut notes = items::notes_of(core, &item.id).await?;
    let skip = notes.len().saturating_sub(ITEM_NOTES_LIMIT);
    notes.drain(..skip);

    let recorded = app.items.events(&item.id).await.map_err(failure)?;
    let mut events = history_of(item, recorded);

    // 归属：事项、评论作者、report 的 worker、历史里的会话各归哪个 bot（时间线上的头像与名字）。
    let default = app.snapshot().agent.default_bot.clone();
    let mut sessions: Vec<String> = Vec::new();
    for note in &notes {
        if let Some(session) = note.author.strip_prefix("agent:") {
            sessions.push(session.to_owned());
        }
        if let Some(session) = &note.session {
            sessions.push(session.as_str().to_owned());
        }
    }
    sessions.extend(
        events
            .iter()
            .filter_map(|e| e.session.as_ref().map(|s| s.as_str().to_owned())),
    );
    sessions.sort();
    sessions.dedup();
    let mut bots = BTreeMap::new();
    for session in sessions {
        let bot = crate::service::bots::bot_of_session(core, Some(&session), &default).await;
        bots.insert(session, bot);
    }
    for event in &mut events {
        event.bot = event
            .session
            .as_ref()
            .and_then(|s| bots.get(s.as_str()).cloned());
    }
    let owner_session = chat
        .as_ref()
        .map(|chat| chat.session.as_str().to_owned())
        .or_else(|| first_session(item).map(|s| s.as_str().to_owned()));
    let bot = match &item.assignee {
        Some(bot) => bot.clone(),
        None => {
            crate::service::bots::bot_of_session(core, owner_session.as_deref(), &default).await
        }
    };

    Ok(ItemOverview {
        chat,
        activity,
        notes,
        events,
        bot: Some(bot),
        bots,
    })
}

/// 证据里最早一条指向会话的：这件事是在哪段会话里建的。
fn first_session(item: &Item) -> Option<&SessionId> {
    item.evidence
        .iter()
        .find_map(|evidence| match &evidence.reference {
            EvidenceRef::Event { session, .. } | EvidenceRef::Check { session, .. } => {
                Some(session)
            }
            EvidenceRef::Memos { .. } => None,
        })
}

/// 记下的历史，加上加历史表之前就有的存量缺的两头：没有「建出」就按 `created_at` 补一条，结了案却没有
/// 换到这个状态的记录就按 `closed_at` 补一条（都标 `derived`）。按时刻排。
fn history_of(item: &Item, mut events: Vec<ItemEvent>) -> Vec<ItemEvent> {
    if !events.iter().any(|e| e.kind == ItemEventKind::Created) {
        events.insert(
            0,
            ItemEvent {
                kind: ItemEventKind::Created,
                at: item.created_at,
                from: None,
                to: ItemStatus::InProgress,
                session: first_session(item).cloned(),
                bot: None,
                derived: true,
            },
        );
    }
    if let Some(closed) = item.closed_at
        && !events
            .iter()
            .any(|e| e.kind == ItemEventKind::State && e.to == item.status)
    {
        let session = item
            .evidence
            .iter()
            .rev()
            .find_map(|evidence| match &evidence.reference {
                EvidenceRef::Check { session, .. } | EvidenceRef::Event { session, .. } => {
                    Some(session.clone())
                }
                EvidenceRef::Memos { .. } => None,
            });
        events.push(ItemEvent {
            kind: ItemEventKind::State,
            at: closed,
            from: None,
            to: item.status,
            session,
            bot: None,
            derived: true,
        });
    }
    events.sort_by_key(|e| e.at);
    events
}

fn chat_of(item: &Item, record: &SessionRecord) -> ItemChat {
    ItemChat {
        session: SessionId::from_raw(record.id.clone()),
        title: record
            .title
            .clone()
            .filter(|title| !title.trim().is_empty())
            .unwrap_or_else(|| item.title.clone()),
    }
}

/// 给目标新开一段支线对话并绑定（P22）。标题取目标的标题。已经绑着一段**活着的**支线就原样返回它
/// （`created = false`），不再开第二段；不再追踪（结案）的目标不给绑。
///
/// 先建会话、再记绑定：两步不在同一个库里，第二步失败时留下一段没绑定的普通支线（用户在对话列表里看得到、
/// 能自己归档），不会出现「绑了一段不存在的会话」。
pub(crate) async fn bind_chat(app: &App, id: ItemId) -> OperationResult<ItemChatResponse> {
    let item = app.items.get(&id).await.map_err(failure)?;
    let core = app.core()?;
    if let Some(record) = core.bound_chat(id.as_str()).await? {
        return Ok(ItemChatResponse {
            chat: Some(chat_of(&item, &record)),
            created: false,
        });
    }
    if item.status.is_closed() {
        return Err(OperationError::new(
            ErrorCode::Conflict,
            format!("Item {id} 已经是 {}：先重开再绑定对话", item.status),
        ));
    }
    let spec = NewSession::new(app.snapshot().agent.default_bot.clone())
        .source(WEB_SOURCE)
        .title(item.title.clone());
    let record = core.create_session(spec).await?;
    app.items
        .set_chat(&id, Some(record.id.clone()))
        .await
        .map_err(failure)?;
    Ok(ItemChatResponse {
        chat: Some(chat_of(&item, &record)),
        created: true,
    })
}

/// 解除绑定。那段支线留着，变回普通支线；之后这个目标的结果与提问回到主对话。本来就没绑定也成功（幂等）。
pub(crate) async fn unbind_chat(app: &App, id: ItemId) -> OperationResult<ItemChatResponse> {
    app.items.get(&id).await.map_err(failure)?;
    app.items.set_chat(&id, None).await.map_err(failure)?;
    Ok(ItemChatResponse {
        chat: None,
        created: false,
    })
}

/// `session` 与 `run` 要么都给（Run 里），要么都不给（操作者）。
fn run_identity(
    session: &Option<SessionId>,
    run: &Option<RunId>,
) -> OperationResult<Option<CallerIdentity>> {
    match (session, run) {
        (None, None) => Ok(None),
        (Some(session), Some(run)) => Ok(Some(CallerIdentity {
            session: session.clone(),
            run: run.clone(),
            call: None,
        })),
        _ => Err(OperationError::invalid(
            "session 与 run 要么都给（Agent 在 Run 里写），要么都不给（操作者自己写）",
        )),
    }
}

async fn session_author(core: &DurableCore, session: &SessionId) -> OperationResult<String> {
    let record = core.session(session.as_str()).await?;
    Ok(if record.kind == SessionKind::Task {
        format!("task:{}", short_handle(record.root_conversation.get()))
    } else {
        format!("agent:{session}")
    })
}

async fn resolve_cli_caller(
    core: &DurableCore,
    identity: &CallerIdentity,
) -> OperationResult<CliCaller> {
    let session = core.session(identity.session.as_str()).await?;
    let run = submission_of(&identity.run).ok_or_else(|| {
        OperationError::invalid(format!(
            "KOMO_RUN `{}` 不是一个 Run 身份：这个命令只能在 komo 起的那一轮的 shell 里跑",
            identity.run
        ))
    })?;
    Ok(CliCaller {
        // 会话此刻跑在哪个分支上，Run 的 `komo.live` 就在那个 conversation 里。
        conversation: session.current_branch,
        run,
    })
}

/// 写一条备注评论。操作者（网页、终端）与 Run 里的模型都能写。
pub(crate) async fn note(
    app: &App,
    id: ItemId,
    request: ItemNoteRequest,
) -> OperationResult<ItemNoteReply> {
    app.items.get(&id).await.map_err(failure)?;
    let body = items::clean_text("备注", &request.body, MAX_NOTE_CHARS)?;
    let core = app.core()?;
    let author = match run_identity(&request.session, &request.run)? {
        Some(who) => {
            gate(app, &who.session).await?;
            session_author(core, &who.session).await?
        }
        None => "operator".to_owned(),
    };
    let note = core
        .harness
        .item_note(
            &core.engine,
            id.as_str(),
            author,
            body,
            request.request_key.map(|key| key.as_str().to_owned()),
        )
        .await
        .map_err(SessionError::from)?;
    Ok(ItemNoteReply {
        text: format!("已记 #{}", note.id),
        note,
    })
}

/// 在 Run 里向用户提问；选项 2–5 个、推荐项是其一、同一个 Item 同时只有一个未答的问题。
pub(crate) async fn ask(
    app: &App,
    id: ItemId,
    request: ItemAskRequest,
) -> OperationResult<ItemNoteReply> {
    let Some(identity) = run_identity(&request.session, &request.run)? else {
        return Err(OperationError::new(
            ErrorCode::Denied,
            "item comment --ask 是模型向用户提问，只能在 komo 起的那一轮的 shell 里跑（要有 KOMO_SESSION / KOMO_RUN）；\
             你是用户本人的话，直接 komo item comment 记一条",
        ));
    };
    gate(app, &identity.session).await?;
    let item = app.items.get(&id).await.map_err(failure)?;
    if item.status.is_closed() {
        return Err(OperationError::new(
            ErrorCode::Conflict,
            format!(
                "{id} 现在是 {}，已经结案：问不了。需要的话先 komo item set {id} --status in_progress",
                item.status
            ),
        ));
    }
    let question = items::clean_text("问题", &request.question, MAX_QUESTION_CHARS)?;
    if question.contains('\n') {
        return Err(OperationError::invalid("问题写成一行"));
    }
    let options = request
        .options
        .iter()
        .map(|option| items::clean_text("选项", option, MAX_OPTION_CHARS))
        .collect::<OperationResult<Vec<_>>>()?;
    if !(2..=5).contains(&options.len()) {
        return Err(OperationError::invalid(format!(
            "选项要 2–5 个，收到 {} 个：--option \"A. …\" --option \"B. …\"",
            options.len()
        )));
    }
    let recommend = match request.recommend.as_deref().map(str::trim) {
        None | Some("") => None,
        Some(pick) => {
            let Some(found) = options.iter().find(|option| option.as_str() == pick) else {
                return Err(OperationError::invalid(format!(
                    "--recommend 要写某个选项的原文（和 --option 一字不差）：{}",
                    options.join(" / ")
                )));
            };
            Some(found.clone())
        }
    };
    let core = app.core()?;
    let who = resolve_cli_caller(core, &identity).await?;
    let author = session_author(core, &identity.session).await?;
    let key = request
        .request_key
        .as_ref()
        .map(|key| key.as_str().to_owned())
        .ok_or_else(|| OperationError::invalid("缺请求键"))?;
    let replace = request
        .replace
        .as_deref()
        .map(|handle| handle.trim().trim_start_matches('#').to_owned());
    let asked = core
        .harness
        .item_ask(
            &core.engine,
            &who,
            id.as_str(),
            Ask {
                author,
                session: identity.session.clone(),
                question,
                options,
                recommend,
                replace,
            },
            key,
        )
        .await
        .map_err(SessionError::from)?;
    match asked {
        Ok(note) => {
            // 提问自动进 needs_you；答复后回 in_progress（`items::answer_question`）。
            mark_asked(app, &id).await.map_err(|error| {
                OperationError::new(
                    error.0.code,
                    format!(
                        "问题 #{} 已记下，但更新事项状态为 needs_you 失败（可原样重试修复）：{}",
                        note.id, error.0.message
                    ),
                )
            })?;
            items::notify_question(app, &item, &note);
            Ok(ItemNoteReply {
                text: format!(
                    "已问用户 #{}（{id}）。答复会唤醒你，这一轮可以结束。",
                    note.id
                ),
                note,
            })
        }
        Err(reason) => Err(OperationError::new(ErrorCode::Conflict, reason)),
    }
}

/// 回答 Item 上的未答问题：只有人这一侧能调；带着 `session` / `run` 一律拒绝。
pub(crate) async fn answer(
    app: &App,
    id: ItemId,
    request: ItemAnswerRequest,
) -> OperationResult<ItemNoteReply> {
    if request.session.is_some() || request.run.is_some() {
        return Err(OperationError::new(
            ErrorCode::Denied,
            "答复只能由用户给出：在网页上点选，或在终端里 komo item answer（不是在 komo 起的那一轮里）",
        ));
    }
    let done = items::answer_question(
        app,
        &id,
        &request.question,
        &request.answer,
        request.request_key.map(|key| key.as_str().to_owned()),
    )
    .await?;
    let tail = if done.repeated {
        "（之前已经答过，没有再唤醒）"
    } else if done.woke {
        "已唤醒提问的会话。"
    } else {
        "提问的会话已经不在了，答复只记在 Item 上。"
    };
    Ok(ItemNoteReply {
        text: format!("已答复 #{}。{tail}", done.question.id),
        note: done.note,
    })
}

/// 一条事项的详情（写接口的回应；读详情页要的其余东西由 [`show`] 补）。
fn detail_of(item: Item) -> ItemDetail {
    ItemDetail {
        item,
        overview: None,
        attention: None,
        automations: Vec::new(),
    }
}

pub(crate) async fn add(
    app: &App,
    idempotency: &Idempotency,
    request: ItemAddRequest,
) -> OperationResult<ItemDetail> {
    let hash = body_hash(&request);
    if let Some(previous) =
        idempotency.lookup_operation::<ItemDetail>(request.request_key.as_ref(), &hash)?
    {
        return Ok(previous);
    }
    let caller = caller(app, &request.session, &request.run).await?;
    let item = app.items.add(&request, &caller).await.map_err(failure)?;
    let detail = detail_of(item);
    idempotency.remember(request.request_key.as_ref(), &hash, &detail);
    Ok(detail)
}

pub(crate) async fn act(
    app: &App,
    idempotency: &Idempotency,
    id: ItemId,
    verb: ItemVerb,
    request: ItemActionRequest,
) -> OperationResult<ItemDetail> {
    // 键管的是"同一次操作重试"：同一个键换了事项或动词，就不是同一次。
    let hash = body_hash(&(&id, verb, &request));
    if let Some(previous) =
        idempotency.lookup_operation::<ItemDetail>(request.request_key.as_ref(), &hash)?
    {
        return Ok(previous);
    }
    let caller = caller(app, &request.session, &request.run).await?;
    let core = app.core()?;
    // 还有 worker 在为它跑：完成要确认（`item done --force`）。
    if verb == ItemVerb::Done && !request.force {
        let current = app.items.get(&id).await.map_err(failure)?;
        let running = items::running_workers(core, &current).await?;
        if !running.is_empty() {
            let handles: Vec<String> = running.iter().map(|handle| format!("#{handle}")).collect();
            return Err(OperationError::new(
                ErrorCode::Conflict,
                format!(
                    "{id} 还有 worker {} 在跑，确定完成？加 --force",
                    handles.join("、")
                ),
            ));
        }
    }
    let mut effective_request = request.clone();
    // 手动关联 worker：校验目标存在、确实是 worker、且没有归属其他 Item；删除允许清理失效旧链接。
    if verb == ItemVerb::Link
        && !effective_request.remove
        && let Some(ItemLink::Worker { handle }) = effective_request.link.clone()
    {
        let canonical = items::resolve_worker_for_link(app, &id, &handle).await?;
        effective_request.link = Some(ItemLink::Worker { handle: canonical });
    }
    let item = app
        .items
        .apply(&id, verb, &effective_request, &caller)
        .await
        .map_err(failure)?;
    // 进 waiting 带的说明记成一条评论（`docs/slim.md` §6.1：进入时要带一句说明）。
    if verb == ItemVerb::Set
        && request.status == Some(ItemStatus::Waiting)
        && let Some(note) = request.note.as_deref()
    {
        write_wait_note(app, &caller, &item, note).await?;
    }
    if matches!(verb, ItemVerb::Done | ItemVerb::Cancel) {
        journal_close(app, &caller, &item, verb).await;
        settle_blocked_workers(app, &caller, &item, verb).await;
    }
    let detail = detail_of(item);
    idempotency.remember(request.request_key.as_ref(), &hash, &detail);
    Ok(detail)
}

/// 评论的作者：终端里是操作者；Run 里是那个会话（worker 会话记成 `task:<短号>`）。
async fn author_of(app: &App, caller: &Caller) -> OperationResult<String> {
    Ok(match caller {
        Caller::Operator => "operator".to_owned(),
        Caller::Run { session, .. } => session_author(app.core()?, session).await?,
    })
}

async fn write_wait_note(
    app: &App,
    caller: &Caller,
    item: &Item,
    note: &str,
) -> OperationResult<()> {
    let core = app.core()?;
    let body = items::clean_text("等待说明", note, MAX_NOTE_CHARS)?;
    let author = author_of(app, caller).await?;
    core.harness
        .item_note(
            &core.engine,
            item.id.as_str(),
            author,
            format!("等待：{body}"),
            Some(format!("wait-note:{}:{}", item.id, item.revision)),
        )
        .await
        .map_err(SessionError::from)?;
    Ok(())
}

/// 提问后推 `needs_you`（`ask` 成功之后调；已经在 needs_you 是空操作）。失败直接向上传播，不静默吞错。
async fn mark_asked(app: &App, id: &ItemId) -> OperationResult<()> {
    app.items
        .apply_internal(id, ItemChange::Asked)
        .await
        .map(|_| ())
        .map_err(failure)
}

/// Item 结案（done / canceled）时在当月 journal 记一行。记在动手的那个会话的
/// Agent 名下，终端里动手的记在默认 Agent 名下。写不进去只记日志：不挡结案。
async fn journal_close(app: &App, caller: &Caller, item: &Item, verb: ItemVerb) {
    let config = app.snapshot();
    let mut agent = config.agent.default_bot.clone();
    if let Caller::Run { session, .. } = caller
        && let Ok(core) = app.core()
        && let Ok(record) = core.session(session.as_str()).await
        && let Some(named) = record.agent
    {
        agent = named;
    }
    let outcome = if verb == ItemVerb::Done {
        "done"
    } else {
        "canceled"
    };
    let files = crate::bot_files::BotFiles::new(
        Arc::clone(&app.bot_docs),
        &agent,
        crate::bot_files::bot_dir_of(&config, &agent),
    );
    let date = crate::service::owner_time::owner_today(&config, app.clock.now());
    if let Err(error) = files.journal(date, &format!("{} {outcome} {}", item.id, item.title)) {
        tracing::warn!(%error, agent, item = %item.id, "Item 结案的 journal 没记下来");
    }
}

/// 结案（done / cancel）时收尾名下「等你」的 worker：受阻交回后在等派它的会话回话的，事项都结了就不会
/// 再有人回，留着只会让事项一直挂在「追踪中」。对每个走一遍 `komo worker stop` 的同一条路
/// （[`DurableCore::stop_task`]：标成已停、撤回排着的输入、停名下监听与定时，之后晚到的事件不再起
/// 轮次），worker 清单里就是「已交回」（结局「没有完成」），不另造状态；再在事项时间线记一条备注，
/// 写明收尾了哪个 worker，不悄悄改。
///
/// 不动的：在跑的（`done` 要 `--force` 那一类）、有待处理介入的（见 [`items::blocked_workers`]）、
/// 还带着别的未结案事项的（它的受阻对那个事项还有用）。失败只记日志：事项已经结了，不挡结案。
async fn settle_blocked_workers(app: &App, caller: &Caller, item: &Item, verb: ItemVerb) {
    if let Err(error) = try_settle_blocked_workers(app, caller, item, verb).await {
        tracing::warn!(?error, item = %item.id, "结案时收尾「等你」的 worker 没做完");
    }
}

async fn try_settle_blocked_workers(
    app: &App,
    caller: &Caller,
    item: &Item,
    verb: ItemVerb,
) -> OperationResult<()> {
    let core = app.core()?;
    let workers = items::blocked_workers(core, item).await?;
    if workers.is_empty() {
        return Ok(());
    }
    let author = author_of(app, caller).await?;
    let closed = if verb == ItemVerb::Done {
        "完成"
    } else {
        "取消"
    };
    'workers: for worker in workers {
        let mut related: Vec<String> = worker
            .goals
            .iter()
            .map(|goal| goal.id.as_str().to_owned())
            .collect();
        if let Some(parent) = core
            .parent_goal(worker.dispatched_by.as_ref().map(SessionId::as_str))
            .await?
            && !related.iter().any(|existing| existing == &parent)
        {
            related.push(parent);
        }
        for other_id in related {
            if other_id == item.id.as_str() {
                continue;
            }
            match app.items.get(&ItemId::from_raw(other_id)).await {
                Ok(other) if !other.status.is_closed() => {
                    tracing::info!(item = %item.id, worker = %worker.handle, other = %other.id,
                        "worker 还带着未结案的事项，结案时不收尾它");
                    continue 'workers;
                }
                _ => {}
            }
        }
        let session = core.session(worker.session.as_str()).await?;
        core.stop_task(session.root_conversation).await?;
        let body = format!(
            "结案时自动收尾 worker #{}「{}」：它受阻交回后一直在「等你」（等派它的会话回话），事项已{closed}，\
             按 komo worker stop 停下，转为已交回",
            worker.handle, worker.title
        );
        core.harness
            .item_note(
                &core.engine,
                item.id.as_str(),
                author.clone(),
                body,
                Some(format!(
                    "settle:{}:{}:{}",
                    item.id, item.revision, worker.handle
                )),
            )
            .await
            .map_err(SessionError::from)?;
    }
    Ok(())
}

/// 带会话的写：先过闸，再看它是不是后台任务会话。
pub(crate) async fn caller(
    app: &App,
    session: &Option<SessionId>,
    run: &Option<RunId>,
) -> OperationResult<Caller> {
    let background_task = match session {
        Some(session) => gate(app, session).await?,
        None => false,
    };
    Caller::new(session.clone(), run.clone(), background_task).map_err(failure)
}

/// 给别人用的 Agent（`memory = private / off`）的会话拒掉（§2）；放行时答这个会话是不是
/// 后台任务。Profile 的判断与召回同一处（`hooks::resolve`）。
async fn gate(app: &App, session: &SessionId) -> OperationResult<bool> {
    let core = app.core()?;
    let record = core.session(session.as_str()).await?;
    let snapshot = app.snapshot();
    let resolved = hooks::resolve(app, &*core.storage, record.current_branch, &snapshot)
        .await
        .map_err(|error| OperationError::invalid(error.to_string()))?;
    let mode = match resolved.profile.memory {
        MemoryMode::Shared => return Ok(record.kind == SessionKind::Task),
        MemoryMode::Private => "private",
        MemoryMode::Off => "off",
    };
    Err(OperationError::new(
        ErrorCode::Denied,
        format!(
            "这个会话的 Agent（{}）是 memory = {mode}：目标与领域属于操作者本人，给别人用的 Agent \
             看不到也改不了",
            resolved.agent_id
        ),
    ))
}

pub(crate) fn failure(error: ItemFailure) -> OperationError {
    match error {
        // 起点不对：请求读得懂，是它与此刻的状态对不上。
        ItemFailure::Rule(error @ ItemError::NotAllowed { .. }) => {
            OperationError::new(ErrorCode::Conflict, error.to_string())
        }
        ItemFailure::Rule(error) => OperationError::invalid(error.to_string()),
        ItemFailure::Invalid(message) => OperationError::invalid(message),
        ItemFailure::Repo(error) => error.into(),
        ItemFailure::Ledger(message) => OperationError::new(ErrorCode::Internal, message),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use komo_kernel::protocol::item::ItemAddRequest;

    fn add_request(title: &str) -> ItemAddRequest {
        ItemAddRequest {
            title: title.into(),
            done_means: Some("做完".into()),
            description: None,
            status: None,
            assignee: None,
            session: None,
            run: None,
            request_key: None,
        }
    }

    /// Item 关闭（done / canceled）自动在当月 journal 记一行；记在默认 Agent 名下（终端里动手）。
    #[tokio::test]
    async fn closing_an_item_appends_a_line_to_the_journal() {
        use crate::service::test_support::harness::FakeLlm;
        use crate::service::test_support::{TestGateway, config_toml};

        let gateway = TestGateway::with(&config_toml(""), FakeLlm::new(vec![])).await;
        let state = gateway.state();
        let idempotency = Idempotency::new();
        let shipped = state
            .items
            .add(&add_request("盯 owl 发布"), &Caller::Operator)
            .await
            .unwrap();
        let canceled = state
            .items
            .add(&add_request("换域名"), &Caller::Operator)
            .await
            .unwrap();

        act(
            state,
            &idempotency,
            shipped.id.clone(),
            ItemVerb::Done,
            ItemActionRequest::default(),
        )
        .await
        .unwrap();
        act(
            state,
            &idempotency,
            canceled.id.clone(),
            ItemVerb::Cancel,
            ItemActionRequest::default(),
        )
        .await
        .unwrap();

        let assistant = state
            .snapshot()
            .agent
            .resolve_ref("assistant")
            .unwrap()
            .id
            .clone();
        let files = state.bot_files(&assistant);
        let journal = std::fs::read_to_string(
            files.journal_path(crate::service::durable::background::tidy_up::today(state)),
        )
        .unwrap();
        assert!(
            journal.contains(&format!("{} done 盯 owl 发布", shipped.id)),
            "{journal}"
        );
        assert!(
            journal.contains(&format!("{} canceled 换域名", canceled.id)),
            "{journal}"
        );
        assert_eq!(journal.lines().count(), 2);
    }

    /// 进 waiting 带的说明记成一条评论；不带说明被拒。
    #[tokio::test]
    async fn waiting_records_its_note_as_a_comment() {
        use crate::service::test_support::harness::FakeLlm;
        use crate::service::test_support::{TestGateway, config_toml};

        let gateway = TestGateway::with(&config_toml(""), FakeLlm::new(vec![])).await;
        let state = gateway.state();
        let core = state.core().unwrap();
        let idempotency = Idempotency::new();
        let item = state
            .items
            .add(&add_request("等 CI"), &Caller::Operator)
            .await
            .unwrap();
        assert!(
            act(
                state,
                &idempotency,
                item.id.clone(),
                ItemVerb::Set,
                ItemActionRequest {
                    status: Some(ItemStatus::Waiting),
                    ..ItemActionRequest::default()
                },
            )
            .await
            .is_err()
        );
        let detail = act(
            state,
            &idempotency,
            item.id.clone(),
            ItemVerb::Set,
            ItemActionRequest {
                status: Some(ItemStatus::Waiting),
                note: Some("CI run 49083338527 跑完".into()),
                ..ItemActionRequest::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(detail.item.status, ItemStatus::Waiting);
        let notes = items::notes_of(core, &item.id).await.unwrap();
        assert!(
            notes
                .iter()
                .any(|note| note.body.contains("等待：CI run 49083338527 跑完")),
            "{notes:?}"
        );
    }

    /// 派出的 worker 会话，`komo.task` 带着这些事项和这条 lastRun。
    async fn worker_for(
        core: &DurableCore,
        title: &str,
        goals: &[&ItemId],
        last: Option<komo_runtime::durable::harness::orchestration::LastRun>,
    ) -> komo_kernel::durable::SessionRecord {
        use komo_runtime::durable::harness::orchestration::{TaskDoc, store_task_doc};
        let (home, _) = core.main_session("assistant").await.unwrap();
        let mut spec = NewSession::new("assistant")
            .kind(SessionKind::Task)
            .title(title);
        spec.parent_session = Some(home.id.clone());
        let record = core.create_session(spec).await.unwrap();
        let doc = TaskDoc {
            parent: home.root_conversation,
            anchor: komo_kernel::durable::TaskId::new(1),
            title: title.into(),
            fork: false,
            model: None,
            effort: None,
            contracts: Default::default(),
            last_run: last,
            continued: None,
            stopped: false,
            goals: goals.iter().map(|id| id.as_str().to_owned()).collect(),
            workdir: None,
            keep_secs: None,
            session: None,
        };
        let root = record.root_conversation;
        core.engine
            .commit(move |tx| Box::pin(async move { store_task_doc(tx, root, &doc).await }))
            .await
            .unwrap();
        record
    }

    fn blocked_run() -> komo_runtime::durable::harness::orchestration::LastRun {
        komo_runtime::durable::harness::orchestration::LastRun {
            state: "completed".into(),
            ended_at: 1_700_000_000_000,
            final_message: Some("缺权限，等你定".into()),
            reason: None,
            status: Some("blocked".into()),
            rounds: Some(3),
        }
    }

    /// 结案时，名下受阻交回、停在「等你」的 worker 按 worker stop 收尾成「已交回」，时间线记一条
    /// 备注；在跑的不动；还带着别的未结案事项的不动。cancel 同样收尾。
    #[tokio::test]
    async fn closing_an_item_settles_its_blocked_workers_and_notes_it() {
        use crate::service::durable::submit::InputRequest;
        use crate::service::test_support::Gate;
        use crate::service::test_support::harness::{
            FakeLlm, GatewayBuilder, call_round, config_toml, text_round,
        };
        use komo_kernel::protocol::http::{TaskOutcome, TaskState};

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
        let idempotency = Idempotency::new();
        let goal = state
            .items
            .add(&add_request("修 owl"), &Caller::Operator)
            .await
            .unwrap();
        let other = state
            .items
            .add(&add_request("还开着的"), &Caller::Operator)
            .await
            .unwrap();
        let canceled = state
            .items
            .add(&add_request("换域名"), &Caller::Operator)
            .await
            .unwrap();

        let blocked = worker_for(core, "受阻的", &[&goal.id], Some(blocked_run())).await;
        let shared = worker_for(
            core,
            "两头挂着",
            &[&goal.id, &other.id],
            Some(blocked_run()),
        )
        .await;
        let running = worker_for(core, "在跑的", &[&goal.id], None).await;
        let on_cancel = worker_for(core, "取消前受阻", &[&canceled.id], Some(blocked_run())).await;
        core.submit_input(&running.id, InputRequest::new("开工"))
            .await
            .unwrap();
        gate.wait_entered(1).await;

        let row = |id: &str| {
            let id = id.to_owned();
            async move {
                core.task_page_for_goal(true, None, None, None)
                    .await
                    .unwrap()
                    .tasks
                    .into_iter()
                    .find(|task| task.session.as_str() == id)
                    .unwrap()
            }
        };
        assert_eq!(row(&blocked.id).await.state, TaskState::Waiting);
        assert_eq!(row(&running.id).await.state, TaskState::Running);

        act(
            state,
            &idempotency,
            goal.id.clone(),
            ItemVerb::Done,
            ItemActionRequest {
                force: true,
                ..ItemActionRequest::default()
            },
        )
        .await
        .unwrap();

        let line = row(&blocked.id).await;
        assert_eq!(
            (line.state, line.outcome),
            (TaskState::Returned, Some(TaskOutcome::NotCompleted)),
            "受阻的转成已交回，同 worker stop"
        );
        assert_eq!(
            row(&running.id).await.state,
            TaskState::Running,
            "在跑的不动"
        );
        assert_eq!(
            row(&shared.id).await.state,
            TaskState::Waiting,
            "还带着未结案事项的不动"
        );
        let doc =
            komo_runtime::durable::harness::task_doc(&*core.storage, blocked.root_conversation)
                .await
                .unwrap()
                .unwrap();
        assert!(doc.stopped, "走的是 stop 的收尾：晚到事件不再起轮次");

        let handle = line.handle;
        let notes = items::notes_of(core, &goal.id).await.unwrap();
        let settled: Vec<_> = notes
            .iter()
            .filter(|note| note.body.contains("结案时自动收尾 worker"))
            .collect();
        assert_eq!(settled.len(), 1, "{notes:?}");
        assert!(
            settled[0].body.contains(&format!("#{handle}")),
            "{}",
            settled[0].body
        );
        assert!(
            settled[0].body.contains("「受阻的」"),
            "{}",
            settled[0].body
        );
        assert_eq!(settled[0].author, "operator");

        act(
            state,
            &idempotency,
            canceled.id.clone(),
            ItemVerb::Cancel,
            ItemActionRequest::default(),
        )
        .await
        .unwrap();
        assert_eq!(row(&on_cancel.id).await.state, TaskState::Returned);
        let notes = items::notes_of(core, &canceled.id).await.unwrap();
        assert!(
            notes
                .iter()
                .any(|note| note.body.contains("结案时自动收尾 worker")
                    && note.body.contains("已取消")),
            "{notes:?}"
        );

        gate.release();
    }

    /// 先独立派出、后来才 `item link --worker` 挂上的 worker（自己不带这个 Item 的键）：还在跑时
    /// `item done` 同样要 `--force`，与 Activity 按 links 归属一致。
    #[tokio::test]
    async fn a_running_worker_linked_later_still_needs_force_to_close() {
        use crate::service::durable::submit::InputRequest;
        use crate::service::test_support::Gate;
        use crate::service::test_support::harness::{
            FakeLlm, GatewayBuilder, call_round, config_toml, text_round,
        };
        use komo_kernel::protocol::http::TaskState;
        use komo_kernel::types::item::ItemLink;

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
        let idempotency = Idempotency::new();
        let item = state
            .items
            .add(&add_request("先派后挂"), &Caller::Operator)
            .await
            .unwrap();
        let worker = worker_for(core, "独立派出的", &[], None).await;
        core.submit_input(&worker.id, InputRequest::new("开工"))
            .await
            .unwrap();
        gate.wait_entered(1).await;
        let task = core
            .task_page_for_goal(true, None, None, None)
            .await
            .unwrap()
            .tasks
            .into_iter()
            .find(|task| task.session.as_str() == worker.id)
            .unwrap();
        assert_eq!(task.state, TaskState::Running);

        act(
            state,
            &idempotency,
            item.id.clone(),
            ItemVerb::Link,
            ItemActionRequest {
                link: Some(ItemLink::Worker {
                    handle: task.handle.clone(),
                }),
                ..ItemActionRequest::default()
            },
        )
        .await
        .unwrap();

        let refused = act(
            state,
            &idempotency,
            item.id.clone(),
            ItemVerb::Done,
            ItemActionRequest::default(),
        )
        .await
        .expect_err("还有 link 上的 worker 在跑，不能直接完成");
        assert!(
            format!("{refused:?}").contains(&format!("#{}", task.handle)),
            "{refused:?}"
        );

        gate.release();
    }

    /// 手动关联 worker：
    /// - 不存在、非 worker（主对话/普通对话/定时会话）明确拒绝；
    /// - 已被其他 Item 归属（派出时 goals、父定时继承、已有手动 links）明确拒绝；
    /// - 同 Item 重复关联幂等（不报错、不升版）；
    /// - 归属展示与结案查询在存量冲突数据下保持一致（goals / 父定时 优先于手动 links）；
    /// - `worker send --item` 不能抢走已手动关联到其他 Item 的 worker；
    /// - `--remove` 允许清理已失效的旧链接。
    #[tokio::test]
    async fn linking_a_worker_validates_target_ownership_and_keeps_views_consistent() {
        use crate::service::test_support::harness::{FakeLlm, GatewayBuilder, config_toml};
        use komo_kernel::cron::{CronJob, JobStatus, TimeZone, Trigger};
        use komo_kernel::protocol::http::ActivityQuery;
        use komo_kernel::types::ids::CronJobId;
        use komo_kernel::types::item::ItemLink;

        let gateway = GatewayBuilder::new(&config_toml(""))
            .fake_llm(FakeLlm::new(vec![]))
            .start()
            .await;
        let state = gateway.state();
        let core = state.core().unwrap();
        let idempotency = Idempotency::new();

        let item_a = state
            .items
            .add(&add_request("事项 A"), &Caller::Operator)
            .await
            .unwrap();
        let item_b = state
            .items
            .add(&add_request("事项 B"), &Caller::Operator)
            .await
            .unwrap();

        let (home, _) = core.main_session("assistant").await.unwrap();
        let normal = core
            .create_session(NewSession::new("assistant").title("普通对话"))
            .await
            .unwrap();
        let job_id = CronJobId::from_raw("cron-job-a");
        state
            .cron
            .put(CronJob {
                id: job_id.clone(),
                name: "A 的定时".into(),
                version: 1,
                trigger: Trigger::Cron {
                    expr: "0 * * * *".into(),
                    tz: TimeZone::utc(),
                },
                prompt: "检查".into(),
                command: None,
                precheck: None,
                workdir: None,
                status: JobStatus::Active,
                overlap: Default::default(),
                model: None,
                effort: None,
                skills: Vec::new(),
                notify: Default::default(),
                max_rounds: None,
                next_run_at: None,
                last_error: None,
                item: Some(item_a.id.clone()),
                once: false,
                until: None,
                wake: None,
            })
            .await
            .unwrap();
        let cron_session = core
            .create_session(
                NewSession::new("assistant")
                    .kind(SessionKind::Cron)
                    .source(format!("cron:{job_id}"))
                    .title("定时运行"),
            )
            .await
            .unwrap();

        let handle_of = |record: &komo_kernel::durable::SessionRecord| {
            komo_kernel::types::handle::short_handle(record.root_conversation.get())
        };
        let link_req = |handle: &str, remove: bool| ItemActionRequest {
            link: Some(ItemLink::Worker {
                handle: handle.to_owned(),
            }),
            remove,
            ..ItemActionRequest::default()
        };

        // 1. 不存在的目标被拒。
        let err = act(
            state,
            &idempotency,
            item_a.id.clone(),
            ItemVerb::Link,
            link_req("no-such-worker", false),
        )
        .await
        .unwrap_err();
        assert_eq!(err.0.code, ErrorCode::NotFound, "{err:?}");

        // 2. 非 worker（主对话 / 普通对话 / 定时会话）被拒。
        for (sess, expect_word) in [
            (&home, "主对话"),
            (&normal, "对话"),
            (&cron_session, "定时会话"),
        ] {
            let err = act(
                state,
                &idempotency,
                item_a.id.clone(),
                ItemVerb::Link,
                link_req(&handle_of(sess), false),
            )
            .await
            .unwrap_err();
            assert_eq!(err.0.code, ErrorCode::InvalidRequest, "{err:?}");
            assert!(err.0.message.contains(expect_word), "{err:?}");
        }

        // 3. 合法关联无归属 worker -> 成功；同 Item 重复关联幂等（不升版）。
        let free_worker = worker_for(core, "自由的", &[], None).await;
        let free_handle = handle_of(&free_worker);
        let linked = act(
            state,
            &idempotency,
            item_a.id.clone(),
            ItemVerb::Link,
            link_req(&free_handle, false),
        )
        .await
        .unwrap();
        assert_eq!(linked.item.revision, 2);
        let again = act(
            state,
            &idempotency,
            item_a.id.clone(),
            ItemVerb::Link,
            link_req(&free_handle, false),
        )
        .await
        .unwrap();
        assert_eq!(again.item.revision, 2);

        // 4. 已被手动关联到 A 的 worker，再关联到 B 被拒；`worker send --item B` 同样被拒。
        let conflict = act(
            state,
            &idempotency,
            item_b.id.clone(),
            ItemVerb::Link,
            link_req(&free_handle, false),
        )
        .await
        .unwrap_err();
        assert_eq!(conflict.0.code, ErrorCode::Conflict, "{conflict:?}");
        assert!(
            conflict.0.message.contains(item_a.id.as_str()),
            "{conflict:?}"
        );

        let send_conflict = items::check_worker_send_item(
            state,
            home.root_conversation,
            &free_handle,
            item_b.id.as_str(),
        )
        .await
        .unwrap_err();
        assert_eq!(
            send_conflict.0.code,
            ErrorCode::Conflict,
            "{send_conflict:?}"
        );

        // 5. 派出时已归属 A 的 worker，关联到 B 被拒，关联到 A 幂等成功。
        let owned_worker = worker_for(core, "A 派出的", &[&item_a.id], None).await;
        let owned_handle = handle_of(&owned_worker);
        let err = act(
            state,
            &idempotency,
            item_b.id.clone(),
            ItemVerb::Link,
            link_req(&owned_handle, false),
        )
        .await
        .unwrap_err();
        assert_eq!(err.0.code, ErrorCode::Conflict, "{err:?}");
        assert!(
            act(
                state,
                &idempotency,
                item_a.id.clone(),
                ItemVerb::Link,
                link_req(&owned_handle, false),
            )
            .await
            .is_ok()
        );

        // 6. 父定时继承 A 的 worker，关联到 B 被拒，关联到 A 幂等成功。
        let mut cron_worker_spec = NewSession::new("assistant")
            .kind(SessionKind::Task)
            .title("定时派出的");
        cron_worker_spec.parent_session = Some(cron_session.id.clone());
        let cron_worker = core.create_session(cron_worker_spec).await.unwrap();
        let cron_worker_handle = handle_of(&cron_worker);
        let err = act(
            state,
            &idempotency,
            item_b.id.clone(),
            ItemVerb::Link,
            link_req(&cron_worker_handle, false),
        )
        .await
        .unwrap_err();
        assert_eq!(err.0.code, ErrorCode::Conflict, "{err:?}");
        assert!(
            act(
                state,
                &idempotency,
                item_a.id.clone(),
                ItemVerb::Link,
                link_req(&cron_worker_handle, false),
            )
            .await
            .is_ok()
        );

        // 7. 存量冲突数据一致性：绕过校验强行在 B 上写一条指向 owned_worker 的旧 link，
        // `item_workers` 与 `activity::overview` 都应仍把 owned_worker 归给 A。
        state
            .items
            .apply(
                &item_b.id,
                ItemVerb::Link,
                &link_req(&owned_handle, false),
                &Caller::Operator,
            )
            .await
            .unwrap();
        let item_a_now = state.items.get(&item_a.id).await.unwrap();
        let item_b_now = state.items.get(&item_b.id).await.unwrap();
        let a_workers = items::item_workers(core, &item_a_now).await.unwrap();
        let b_workers = items::item_workers(core, &item_b_now).await.unwrap();
        assert!(
            a_workers.iter().any(|w| w.handle == owned_handle),
            "owned_worker 归 A：{a_workers:?}"
        );
        assert!(
            !b_workers.iter().any(|w| w.handle == owned_handle),
            "存量冲突 link 不能让 B 接管 A 的 worker：{b_workers:?}"
        );

        let activity = state
            .app
            .activity()
            .overview(ActivityQuery::default())
            .await
            .unwrap();
        let row_a = activity
            .tracked
            .items
            .iter()
            .find(|r| r.matter.id == item_a.id)
            .unwrap();
        let row_b = activity
            .tracked
            .items
            .iter()
            .find(|r| r.matter.id == item_b.id)
            .unwrap();
        assert_eq!(row_a.attached_count, 3, "free + owned + cron_worker 都归 A");
        assert_eq!(
            row_b.attached_count, 0,
            "存量冲突 link 不能让 B 显示 A 的 worker"
        );

        // 8. 详情页与 Activity 一致：A 详情能看到手动挂上的 free_worker，B 详情看不到 owned_worker。
        let (status_a, detail_a) = gateway
            .get_json(&format!("/v1/matters/{}", item_a.id))
            .await;
        assert_eq!(status_a, 200, "{detail_a}");
        let acts_a = detail_a["overview"]["activity"].as_array().unwrap();
        assert!(
            acts_a
                .iter()
                .any(|entry| entry["task"]["handle"].as_str() == Some(free_handle.as_str())),
            "手动关联的无主 worker 应出现在 A 详情里：{acts_a:?}"
        );
        let (status_b, detail_b) = gateway
            .get_json(&format!("/v1/matters/{}", item_b.id))
            .await;
        assert_eq!(status_b, 200, "{detail_b}");
        let acts_b = detail_b["overview"]["activity"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        assert!(
            !acts_b
                .iter()
                .any(|entry| entry["task"]["handle"].as_str() == Some(owned_handle.as_str())),
            "A 的 worker 不应出现在 B 详情里：{acts_b:?}"
        );

        // 9. `--remove` 可以摘掉存量失效/冲突链接。
        let removed = act(
            state,
            &idempotency,
            item_b.id.clone(),
            ItemVerb::Link,
            link_req(&owned_handle, true),
        )
        .await
        .unwrap();
        assert!(removed.item.links.is_empty());

        // 10. `mark_asked` 遇到已结案事项直接报错，不静默吞掉。
        act(
            state,
            &idempotency,
            item_b.id.clone(),
            ItemVerb::Done,
            ItemActionRequest::default(),
        )
        .await
        .unwrap();
        let err = mark_asked(state, &item_b.id)
            .await
            .expect_err("已结案事项 mark_asked 必须报错");
        assert_eq!(err.0.code, ErrorCode::Conflict, "{err:?}");
    }

    /// 加历史之前的存量：建出、结案都由事项本身补，标 derived；结案归最后一条核对的会话。
    #[test]
    fn old_items_get_derived_created_and_closed() {
        use komo_kernel::types::item::NewItem;
        use komo_kernel::types::memory::{Evidence, Provenance};

        let t0 = jiff::Timestamp::constant(1_793_260_800, 0);
        let mut item = NewItem {
            title: "把图标换掉".into(),
            done_means: None,
            description: None,
            status: ItemStatus::InProgress,
            assignee: None,
        }
        .build(ItemId::from_raw("g-1"), t0)
        .unwrap();
        let closed = t0 + jiff::SignedDuration::from_hours(2);
        item.status = ItemStatus::Done;
        item.closed_at = Some(closed);
        item.evidence.push(Evidence {
            reference: EvidenceRef::Check {
                session: SessionId::from_raw("sess-9"),
                run: RunId::from_raw("run-9"),
                note: "核对过".into(),
            },
            provenance: Provenance::UserStatement,
            observed_at: closed,
            extracted_from_run: None,
        });
        let history = history_of(&item, Vec::new());
        assert_eq!(history.len(), 2);
        assert_eq!(history[0].kind, ItemEventKind::Created);
        assert!(history.iter().all(|e| e.derived));
        assert_eq!(history[1].to, ItemStatus::Done);
        assert_eq!(history[1].at, closed);
        assert_eq!(history[1].session, Some(SessionId::from_raw("sess-9")));
    }

    /// 记下了的不重复补。
    #[test]
    fn recorded_history_is_kept_as_is() {
        use komo_kernel::types::item::NewItem;

        let t0 = jiff::Timestamp::constant(1_793_260_800, 0);
        let mut item = NewItem {
            title: "把图标换掉".into(),
            done_means: None,
            description: None,
            status: ItemStatus::InProgress,
            assignee: None,
        }
        .build(ItemId::from_raw("g-1"), t0)
        .unwrap();
        item.status = ItemStatus::Done;
        item.closed_at = Some(t0 + jiff::SignedDuration::from_hours(1));
        let recorded = vec![
            ItemEvent {
                kind: ItemEventKind::Created,
                at: t0,
                from: None,
                to: ItemStatus::InProgress,
                session: None,
                bot: None,
                derived: false,
            },
            ItemEvent {
                kind: ItemEventKind::State,
                at: item.closed_at.unwrap(),
                from: Some(ItemStatus::InProgress),
                to: ItemStatus::Done,
                session: None,
                bot: None,
                derived: false,
            },
        ];
        let history = history_of(&item, recorded);
        assert_eq!(history.len(), 2);
        assert!(history.iter().all(|e| !e.derived));
    }
}
