//! `/v1/matters`：目标与领域（`docs/goals.md` §4）。
//!
//! 事项属于操作者本人，不按渠道或会话归属（§2）；带会话来的调用先过一道闸：这个会话的
//! Agent 若是 `memory = private` 或 `off`（给别人用的 Agent），读写一律拒——别人的话不进
//! 操作者的清单，操作者的清单也不成为别人的注入通道。后台任务会话能推进、不能改承诺，
//! 那一条在 [`komo_items`]。
//!
//! 每个响应都带 Gateway 本地时区的今天：超期是读出来的（`Item::is_overdue`），读的人不拿
//! 自己的时区再算一遍。

use axum::Json;
use axum::extract::{Path, Query, State};
use komo_kernel::protocol::http::{
    ActivityWaiting, ErrorCode, ITEM_ACTIVITY_LIMIT, ITEM_NOTES_LIMIT, ItemActionRequest,
    ItemActivity, ItemAddRequest, ItemChat, ItemChatResponse, ItemDetail, ItemListQuery,
    ItemListResponse, ItemOverview, ItemRun, ItemRunsQuery, ItemRunsResponse, ItemShowQuery,
};
use komo_kernel::types::ids::{CronJobId, ItemId, SessionId};
use komo_kernel::types::item::{Item, ItemEvent, ItemEventKind, ItemState, ItemTrigger, ItemVerb};
use komo_kernel::types::memory::EvidenceRef;

use super::Api;
use super::error::{ApiFailure, ApiResult};
use crate::service::durable::chats::WEB_SOURCE;
use crate::service::durable::sessions::{NewSession, time_of};
use crate::service::item_ops::{self, detail_of, failure, gate};
use crate::service::items;

/// `GET /v1/matters`：默认只列未结案的，`all=true` 带上结案的。
pub async fn list(
    State(api): State<Api>,
    Query(query): Query<ItemListQuery>,
) -> ApiResult<Json<ItemListResponse>> {
    Ok(Json(item_ops::list(&api.state, query).await?))
}

/// `GET /v1/matters/{id}`
pub async fn show(
    State(api): State<Api>,
    Path(id): Path<String>,
    Query(query): Query<ItemShowQuery>,
) -> ApiResult<Json<ItemDetail>> {
    if let Some(session) = &query.session {
        gate(&api.state, session).await?;
    }
    let item = api
        .state
        .items
        .get(&ItemId::from_raw(id))
        .await
        .map_err(failure)?;
    let data = items::ActivityData::load(&api.state).await?;
    let (mut status, _) = items::statuses(&api.state, std::slice::from_ref(&item), &data).await?;
    let overview = overview_of(&api, &item, data).await?;
    let detail = ItemDetail {
        overview: Some(overview),
        status: status.remove(item.id.as_str()),
        ..detail_of(&api.state, item, None).await?
    };
    Ok(Json(detail))
}

/// 目标页要的其余东西，一次取齐（`docs/redesign.md` §1.4）：绑定的支线、监听、活动、为它记的记忆。
/// 定时本身在 [`ItemDetail::schedule`]（含下一次时间、最近错误与最近一次触发）。
async fn overview_of(api: &Api, item: &Item, data: items::ActivityData) -> ApiResult<ItemOverview> {
    let core = api.state.core()?;

    // 绑定的支线：归档 / 删除了的读成没绑定（`DurableCore::bound_chat`）。
    let chat = core
        .bound_chat(item.id.as_str())
        .await?
        .map(|record| chat_of(item, &record));

    // 监听：触发器里的 monitor 对上登记（含已结束的）；登记里找不到的不列。
    let wanted: Vec<(&SessionId, &str)> = item
        .triggers
        .iter()
        .filter_map(|trigger| match trigger {
            ItemTrigger::Monitor { session, monitor } => Some((session, monitor.as_str())),
            ItemTrigger::Cron { .. } | ItemTrigger::Wake { .. } | ItemTrigger::Task { .. } => None,
        })
        .collect();
    let monitors = if wanted.is_empty() {
        Vec::new()
    } else {
        super::v2::monitors::summaries_from(core, data.registries.monitors, true)
            .await?
            .into_iter()
            .filter(|summary| {
                summary.session.as_ref().is_some_and(|session| {
                    wanted.iter().any(|(wanted_session, wanted_monitor)| {
                        *wanted_session == session
                            && summary.handle.trim_start_matches('#') == *wanted_monitor
                    })
                })
            })
            .collect()
    };

    // 活动：带着这个目标的键的会话（定时触发的运行、挂了键的任务），最新的在前；在等你的标出来（P16）。
    let mut activity = Vec::new();
    for mut task in data.tasks {
        if !task.goals.iter().any(|goal| goal.id == item.id)
            && core
                .parent_goal(task.dispatched_by.as_ref().map(SessionId::as_str))
                .await?
                .as_deref()
                != Some(item.id.as_str())
        {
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

    let recorded = api.state.items.events(&item.id).await.map_err(failure)?;
    let mut events = history_of(item, recorded);

    // 归属：事项、评论作者、report 的 worker、历史里的会话各归哪个 bot（时间线上的头像与名字）。
    let default = api.state.snapshot().agent.default_bot.clone();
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
    let mut bots = std::collections::BTreeMap::new();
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
        monitors,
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
pub(crate) fn history_of(item: &Item, mut events: Vec<ItemEvent>) -> Vec<ItemEvent> {
    if !events.iter().any(|e| e.kind == ItemEventKind::Created) {
        events.insert(
            0,
            ItemEvent {
                kind: ItemEventKind::Created,
                at: item.created_at,
                from: None,
                to: ItemState::Active,
                session: first_session(item).cloned(),
                bot: None,
                derived: true,
            },
        );
    }
    if let Some(closed) = item.closed_at
        && !events
            .iter()
            .any(|e| e.kind == ItemEventKind::State && e.to == item.state)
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
            to: item.state,
            session,
            bot: None,
            derived: true,
        });
    }
    events.sort_by_key(|e| e.at);
    events
}

fn chat_of(item: &Item, record: &komo_kernel::durable::SessionRecord) -> ItemChat {
    ItemChat {
        session: SessionId::from_raw(record.id.clone()),
        title: record
            .title
            .clone()
            .filter(|title| !title.trim().is_empty())
            .unwrap_or_else(|| item.title.clone()),
    }
}

/// `GET /v1/matters/{id}/runs`：定时触发的运行历史（`cron_firings`，键是目标 id），新的在前，翻页用
/// `before`。每条带计划时间、实际时间、结果状态、错误，以及点进去看过程的会话与 Run；此刻在等你的标出来。
pub async fn runs(
    State(api): State<Api>,
    Path(id): Path<String>,
    Query(query): Query<ItemRunsQuery>,
) -> ApiResult<Json<ItemRunsResponse>> {
    let id = ItemId::from_raw(id);
    api.state.items.get(&id).await.map_err(failure)?;
    let limit = query.limit.unwrap_or(RUNS_PAGE).clamp(1, RUNS_PAGE_MAX);
    let mut firings = api
        .state
        .cron
        .firings_page(&CronJobId::from_raw(id.as_str()), query.before, limit + 1)
        .await?;
    let next_before = if firings.len() > limit as usize {
        firings.truncate(limit as usize);
        firings.last().map(|firing| firing.scheduled_at)
    } else {
        None
    };
    let core = api.state.core()?;
    let asks = core.pending_asks().await?;
    let mut runs = Vec::with_capacity(firings.len());
    for firing in firings {
        // 实际触发的时刻 = 建出来的会话的创建时刻；读不出来不让整页失败。
        let fired_at = match &firing.session {
            Some(session) => core
                .storage
                .session(session.as_str())
                .await
                .ok()
                .flatten()
                .map(|record| time_of(record.created_at)),
            None => None,
        };
        let waiting: Option<ActivityWaiting> = firing
            .session
            .as_ref()
            .and_then(|session| asks.get(session.as_str()).cloned());
        runs.push(ItemRun {
            scheduled_at: firing.scheduled_at,
            fired_at,
            status: firing.status,
            error: firing.error,
            job_version: firing.job_version,
            session: firing.session,
            run: firing.run,
            waiting,
        });
    }
    Ok(Json(ItemRunsResponse { runs, next_before }))
}

/// 运行历史一页默认 / 最多几条。
const RUNS_PAGE: u32 = 20;
const RUNS_PAGE_MAX: u32 = 100;

/// `POST /v1/matters/{id}/chat`：给目标新开一段支线对话并绑定（P22）。标题取目标的标题。已经绑着一段
/// **活着的**支线就原样返回它（`created = false`），不再开第二段；不再追踪（结案）的目标不给绑。
/// 只有网页调：模型侧的 `komo` 工具没有这个动作。
///
/// 先建会话、再记绑定：两步不在同一个库里，第二步失败时留下一段没绑定的普通支线（用户在对话列表里看得到、
/// 能自己归档），不会出现「绑了一段不存在的会话」。
pub async fn bind_chat(
    State(api): State<Api>,
    Path(id): Path<String>,
) -> ApiResult<Json<ItemChatResponse>> {
    let id = ItemId::from_raw(id);
    let item = api.state.items.get(&id).await.map_err(failure)?;
    let core = api.state.core()?;
    if let Some(record) = core.bound_chat(id.as_str()).await? {
        return Ok(Json(ItemChatResponse {
            chat: Some(chat_of(&item, &record)),
            created: false,
        }));
    }
    if item.state.is_closed() {
        return Err(ApiFailure::new(
            ErrorCode::Conflict,
            format!(
                "{} {id} 已经是 {}，不再追踪：先 reopen 再绑定对话",
                item.kind.label(),
                item.state
            ),
        ));
    }
    let spec = NewSession::new(api.state.snapshot().agent.default_bot.clone())
        .source(WEB_SOURCE)
        .title(item.title.clone());
    let record = core.create_session(spec).await?;
    api.state
        .items
        .set_chat(&id, Some(record.id.clone()))
        .await
        .map_err(failure)?;
    Ok(Json(ItemChatResponse {
        chat: Some(chat_of(&item, &record)),
        created: true,
    }))
}

/// `DELETE /v1/matters/{id}/chat`：解除绑定。那段支线留着，变回普通支线；之后这个目标的结果与提问回到主对话。
/// 本来就没绑定也成功（幂等）。
pub async fn unbind_chat(
    State(api): State<Api>,
    Path(id): Path<String>,
) -> ApiResult<Json<ItemChatResponse>> {
    let id = ItemId::from_raw(id);
    api.state.items.get(&id).await.map_err(failure)?;
    api.state.items.set_chat(&id, None).await.map_err(failure)?;
    Ok(Json(ItemChatResponse {
        chat: None,
        created: false,
    }))
}

/// `POST /v1/matters`：新建，`active`；带 `schedule` 就同时给它一个定时。
pub async fn add(
    State(api): State<Api>,
    Json(request): Json<ItemAddRequest>,
) -> ApiResult<Json<ItemDetail>> {
    Ok(Json(
        item_ops::add(&api.state, &api.idempotency, request).await?,
    ))
}

/// `POST /v1/matters/{id}/{action}`
pub async fn act(
    State(api): State<Api>,
    Path((id, action)): Path<(String, String)>,
    Json(request): Json<ItemActionRequest>,
) -> ApiResult<Json<ItemDetail>> {
    let verb = action.parse::<ItemVerb>().map_err(ApiFailure::invalid)?;
    let id = ItemId::from_raw(id);
    Ok(Json(
        item_ops::act(&api.state, &api.idempotency, id, verb, request).await?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use komo_kernel::types::ids::RunId;
    use komo_kernel::types::item::{ItemKind, NewItem};
    use komo_kernel::types::memory::{Evidence, Provenance};

    const T0: jiff::Timestamp = jiff::Timestamp::constant(1_793_260_800, 0);

    fn goal() -> Item {
        NewItem {
            kind: ItemKind::Goal,
            title: "把图标换掉".into(),
            next: None,
            due: None,
            standard: None,
            done_means: None,
        }
        .build(ItemId::from_raw("g-1"), T0)
        .unwrap()
    }

    /// 加历史之前的存量：建出、结案都由事项本身补，标 derived；结案归最后一条核对的会话。
    #[test]
    fn old_items_get_derived_created_and_closed() {
        let mut item = goal();
        let closed = T0 + jiff::SignedDuration::from_hours(2);
        item.state = ItemState::Done;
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
        assert_eq!(history[1].to, ItemState::Done);
        assert_eq!(history[1].at, closed);
        assert_eq!(history[1].session, Some(SessionId::from_raw("sess-9")));
    }

    /// 记下了的不重复补。
    #[test]
    fn recorded_history_is_kept_as_is() {
        let mut item = goal();
        item.state = ItemState::Done;
        item.closed_at = Some(T0 + jiff::SignedDuration::from_hours(1));
        let recorded = vec![
            ItemEvent {
                kind: ItemEventKind::Created,
                at: T0,
                from: None,
                to: ItemState::Active,
                session: None,
                bot: None,
                derived: false,
            },
            ItemEvent {
                kind: ItemEventKind::State,
                at: item.closed_at.unwrap(),
                from: Some(ItemState::Active),
                to: ItemState::Done,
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
