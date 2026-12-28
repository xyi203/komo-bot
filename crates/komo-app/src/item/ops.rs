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
    Item, ItemChange, ItemEvent, ItemEventKind, ItemLink, ItemStatus, ItemVerb,
};
use komo_kernel::types::memory::EvidenceRef;
use komo_runtime::durable::harness::CliCaller;

use super::items;
use super::notes::{self, Ask};
use crate::automation::Automations;
use crate::base::Base;
use crate::chat::Chats;
use crate::chat::agent_env;
use crate::chat::chats::WEB_SOURCE;
use crate::chat::sessions::{NewSession, SessionError};
use crate::durable::DurableCore;
use crate::error::{OperationError, OperationResult};
use crate::idempotency::{Idempotency, body_hash};
use crate::item_manager::{Caller, failure};

const MAX_NOTE_CHARS: usize = 2000;
const MAX_QUESTION_CHARS: usize = 200;
const MAX_OPTION_CHARS: usize = 120;

/// 事项子系统的门面（`docs/crate.md` §4.2）：HTTP 与其他入口经这里读写事项。
pub struct Items {
    pub(crate) base: Arc<Base>,
    pub(crate) chats: Arc<Chats>,
    /// 事项清单带上定时（`automation::summaries`）。
    pub(crate) automations: Arc<Automations>,
}

impl Items {
    pub fn new(base: Arc<Base>, chats: Arc<Chats>, automations: Arc<Automations>) -> Self {
        Self {
            base,
            chats,
            automations,
        }
    }

    pub async fn list(&self, query: ItemListQuery) -> OperationResult<ItemListResponse> {
        list(self, query).await
    }

    pub async fn show(&self, id: ItemId, query: ItemShowQuery) -> OperationResult<ItemDetail> {
        show(self, id, query).await
    }

    pub async fn add(
        &self,
        idempotency: &Idempotency,
        request: ItemAddRequest,
    ) -> OperationResult<ItemDetail> {
        add(self, idempotency, request).await
    }

    pub async fn act(
        &self,
        idempotency: &Idempotency,
        id: ItemId,
        verb: ItemVerb,
        request: ItemActionRequest,
    ) -> OperationResult<ItemDetail> {
        act(self, idempotency, id, verb, request).await
    }

    pub async fn bind_chat(&self, id: ItemId) -> OperationResult<ItemChatResponse> {
        bind_chat(self, id).await
    }

    pub async fn unbind_chat(&self, id: ItemId) -> OperationResult<ItemChatResponse> {
        unbind_chat(self, id).await
    }

    pub async fn note(
        &self,
        id: ItemId,
        request: ItemNoteRequest,
    ) -> OperationResult<ItemNoteReply> {
        note(self, id, request).await
    }

    pub async fn ask(&self, id: ItemId, request: ItemAskRequest) -> OperationResult<ItemNoteReply> {
        ask(self, id, request).await
    }

    pub async fn answer(
        &self,
        id: ItemId,
        request: ItemAnswerRequest,
    ) -> OperationResult<ItemNoteReply> {
        answer(self, id, request).await
    }
}

pub(crate) async fn list(items: &Items, query: ItemListQuery) -> OperationResult<ItemListResponse> {
    if let Some(session) = &query.session {
        gate(items, session).await?;
    }
    let mut rows = items.base.items.list(query.all).await.map_err(failure)?;
    let (attention, asks) =
        items::attention(items, &rows, &items::ActivityData::load(items).await?).await?;
    items::show_open_asks(&mut rows, &asks);
    let waiting = attention
        .iter()
        .filter_map(|(id, a)| a.intervention.as_ref().map(|w| (id.clone(), w.clone())))
        .collect();
    Ok(ItemListResponse {
        items: rows,
        waiting,
        attention,
        asks,
    })
}

/// 读取一条事项的完整详情（含绑定的支线、活动、评论、历史、等待注意项与关联定时）。
pub(crate) async fn show(
    items: &Items,
    id: ItemId,
    query: ItemShowQuery,
) -> OperationResult<ItemDetail> {
    if let Some(session) = &query.session {
        gate(items, session).await?;
    }
    let mut item = items.base.items.get(&id).await.map_err(failure)?;
    let data = items::ActivityData::load(items).await?;
    let (mut attention, asks) = items::attention(items, std::slice::from_ref(&item), &data).await?;
    items::show_open_asks(std::slice::from_mut(&mut item), &asks);
    let overview = overview_of(items, &item, data).await?;
    let automations = automations_of(items, &item).await?;
    Ok(ItemDetail {
        overview: Some(overview),
        attention: attention.remove(item.id.as_str()),
        automations,
        ..detail_of(item)
    })
}

/// 关联到这个事项的 automation（`automations.item_id`）：只展示，定时归 Automation 管。
async fn automations_of(items: &Items, item: &Item) -> OperationResult<Vec<AutomationSummary>> {
    let all = crate::automation::summary::summaries(&items.automations, true).await?;
    Ok(all
        .into_iter()
        .filter(|automation| automation.item.as_deref() == Some(item.id.as_str()))
        .collect())
}

/// 详情页要的其余东西，一次取齐：绑定的支线、活动、评论、历史。
async fn overview_of(
    items: &Items,
    item: &Item,
    data: items::ActivityData,
) -> OperationResult<ItemOverview> {
    let core = items.base.core()?;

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

    let recorded = items.base.items.events(&item.id).await.map_err(failure)?;
    let mut events = history_of(item, recorded);

    // 归属：事项、评论作者、report 的 worker、历史里的会话各归哪个 bot（时间线上的头像与名字）。
    let default = items.base.snapshot().agent.default_bot.clone();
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
        let bot = crate::chat::sessions::bot_of_session(core, Some(&session), &default).await;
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
            crate::chat::sessions::bot_of_session(core, owner_session.as_deref(), &default).await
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
pub fn history_of(item: &Item, mut events: Vec<ItemEvent>) -> Vec<ItemEvent> {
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
pub(crate) async fn bind_chat(items: &Items, id: ItemId) -> OperationResult<ItemChatResponse> {
    let item = items.base.items.get(&id).await.map_err(failure)?;
    let core = items.base.core()?;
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
    let spec = NewSession::new(items.base.snapshot().agent.default_bot.clone())
        .source(WEB_SOURCE)
        .title(item.title.clone());
    let record = core.create_session(spec).await?;
    items
        .base
        .items
        .set_chat(&id, Some(record.id.clone()))
        .await
        .map_err(failure)?;
    Ok(ItemChatResponse {
        chat: Some(chat_of(&item, &record)),
        created: true,
    })
}

/// 解除绑定。那段支线留着，变回普通支线；之后这个目标的结果与提问回到主对话。本来就没绑定也成功（幂等）。
pub(crate) async fn unbind_chat(items: &Items, id: ItemId) -> OperationResult<ItemChatResponse> {
    items.base.items.get(&id).await.map_err(failure)?;
    items
        .base
        .items
        .set_chat(&id, None)
        .await
        .map_err(failure)?;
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
    items: &Items,
    id: ItemId,
    request: ItemNoteRequest,
) -> OperationResult<ItemNoteReply> {
    items.base.items.get(&id).await.map_err(failure)?;
    let body = items::clean_text("备注", &request.body, MAX_NOTE_CHARS)?;
    let core = items.base.core()?;
    let author = match run_identity(&request.session, &request.run)? {
        Some(who) => {
            gate(items, &who.session).await?;
            session_author(core, &who.session).await?
        }
        None => "operator".to_owned(),
    };
    let note = notes::item_note(
        core,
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
    items: &Items,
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
    gate(items, &identity.session).await?;
    let item = items.base.items.get(&id).await.map_err(failure)?;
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
    let secret = request.secret.as_deref().map(str::trim).map(str::to_owned);
    if secret.is_some() && !(options.is_empty() && request.recommend.is_none()) {
        return Err(OperationError::invalid(
            "要密钥时不给选项：用户在卡片里填，或者点「先不给」",
        ));
    }
    if secret.is_none() && !(2..=5).contains(&options.len()) {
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
    let core = items.base.core()?;
    let who = resolve_cli_caller(core, &identity).await?;
    if let Some(name) = &secret {
        crate::vault::check_name(name)?;
        let usable = agent_env::secrets::usable(&items.base, who.conversation).await?;
        let known = items.base.vault.entries()?;
        if usable.get(name).is_none() && known.iter().any(|entry| &entry.name == name) {
            return Err(OperationError::new(
                ErrorCode::Conflict,
                format!("保险库里已经有 {name}，只是没准你用：请用户在设置的「保险库」里改"),
            ));
        }
    }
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
    let asked = notes::item_ask(
        core,
        &who,
        id.as_str(),
        Ask {
            author,
            session: identity.session.clone(),
            question,
            options,
            recommend,
            secret,
            replace,
        },
        key,
    )
    .await
    .map_err(SessionError::from)?;
    match asked {
        Ok(note) => {
            // 提问自动进 needs_you；答复后回 in_progress（`items::answer_question`）。
            mark_asked(items, &id).await.map_err(|error| {
                OperationError::new(
                    error.0.code,
                    format!(
                        "问题 #{} 已记下，但更新事项状态为 needs_you 失败（可原样重试修复）：{}",
                        note.id, error.0.message
                    ),
                )
            })?;
            items::notify_question(items, &item, &note);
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
    items: &Items,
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
        items,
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
    items: &Items,
    idempotency: &Idempotency,
    request: ItemAddRequest,
) -> OperationResult<ItemDetail> {
    let hash = body_hash(&request);
    if let Some(previous) =
        idempotency.lookup_operation::<ItemDetail>(request.request_key.as_ref(), &hash)?
    {
        return Ok(previous);
    }
    let caller = caller(items, &request.session, &request.run).await?;
    let item = items
        .base
        .items
        .add(&request, &caller)
        .await
        .map_err(failure)?;
    let detail = detail_of(item);
    idempotency.remember(request.request_key.as_ref(), &hash, &detail);
    Ok(detail)
}

pub async fn act(
    items: &Items,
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
    let caller = caller(items, &request.session, &request.run).await?;
    let core = items.base.core()?;
    // 还有 worker 在为它跑：完成要确认（`item done --force`）。
    if verb == ItemVerb::Done && !request.force {
        let current = items.base.items.get(&id).await.map_err(failure)?;
        let running = items::running_workers(core, &items.chats.state.faults, &current).await?;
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
        let canonical = items::resolve_worker_for_link(items, &id, &handle).await?;
        effective_request.link = Some(ItemLink::Worker { handle: canonical });
    }
    let item = items
        .base
        .items
        .apply(&id, verb, &effective_request, &caller)
        .await
        .map_err(failure)?;
    // 进 waiting 带的说明记成一条评论（`docs/slim.md` §6.1：进入时要带一句说明）。
    if verb == ItemVerb::Set
        && request.status == Some(ItemStatus::Waiting)
        && let Some(note) = request.note.as_deref()
    {
        write_wait_note(items, &caller, &item, note).await?;
    }
    if matches!(verb, ItemVerb::Done | ItemVerb::Cancel) {
        journal_close(items, &caller, &item, verb).await;
        settle_blocked_workers(items, &caller, &item, verb).await;
    }
    let detail = detail_of(item);
    idempotency.remember(request.request_key.as_ref(), &hash, &detail);
    Ok(detail)
}

/// 评论的作者：终端里是操作者；Run 里是那个会话（worker 会话记成 `task:<短号>`）。
async fn author_of(items: &Items, caller: &Caller) -> OperationResult<String> {
    Ok(match caller {
        Caller::Operator => "operator".to_owned(),
        Caller::Run { session, .. } => session_author(items.base.core()?, session).await?,
    })
}

async fn write_wait_note(
    items: &Items,
    caller: &Caller,
    item: &Item,
    note: &str,
) -> OperationResult<()> {
    let core = items.base.core()?;
    let body = items::clean_text("等待说明", note, MAX_NOTE_CHARS)?;
    let author = author_of(items, caller).await?;
    notes::item_note(
        core,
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
pub async fn mark_asked(items: &Items, id: &ItemId) -> OperationResult<()> {
    items
        .base
        .items
        .apply_internal(id, ItemChange::Asked)
        .await
        .map(|_| ())
        .map_err(failure)
}

/// Item 结案（done / canceled）时在当月 journal 记一行。记在动手的那个会话的
/// Agent 名下，终端里动手的记在默认 Agent 名下。写不进去只记日志：不挡结案。
async fn journal_close(items: &Items, caller: &Caller, item: &Item, verb: ItemVerb) {
    let config = items.base.snapshot();
    let mut agent = config.agent.default_bot.clone();
    if let Caller::Run { session, .. } = caller
        && let Ok(core) = items.base.core()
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
        Arc::clone(&items.base.bot_docs),
        &agent,
        crate::bot_files::bot_dir_of(&config, &agent),
    );
    let date = crate::owner_time::owner_today(&config, items.base.clock.now());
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
async fn settle_blocked_workers(items: &Items, caller: &Caller, item: &Item, verb: ItemVerb) {
    if let Err(error) = try_settle_blocked_workers(items, caller, item, verb).await {
        tracing::warn!(?error, item = %item.id, "结案时收尾「等你」的 worker 没做完");
    }
}

async fn try_settle_blocked_workers(
    items: &Items,
    caller: &Caller,
    item: &Item,
    verb: ItemVerb,
) -> OperationResult<()> {
    let core = items.base.core()?;
    let workers = items::blocked_workers(core, &items.chats.state.faults, item).await?;
    if workers.is_empty() {
        return Ok(());
    }
    let author = author_of(items, caller).await?;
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
            match items.base.items.get(&ItemId::from_raw(other_id)).await {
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
        notes::item_note(
            core,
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
    items: &Items,
    session: &Option<SessionId>,
    run: &Option<RunId>,
) -> OperationResult<Caller> {
    let background_task = match session {
        Some(session) => gate(items, session).await?,
        None => false,
    };
    Caller::new(session.clone(), run.clone(), background_task).map_err(failure)
}

/// 给别人用的 Agent（`memory = private / off`）的会话拒掉（§2）；放行时答这个会话是不是
/// 后台任务。Profile 的判断与召回同一处（`agent_env::resolve`）。
async fn gate(items: &Items, session: &SessionId) -> OperationResult<bool> {
    let core = items.base.core()?;
    let record = core.session(session.as_str()).await?;
    let snapshot = items.base.snapshot();
    let resolved = agent_env::resolve(
        &items.base,
        &*core.storage,
        record.current_branch,
        &snapshot,
    )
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
