//! 动态页聚合（`GET /v1/activity`）与 Worker 直查详情（`GET /v1/workers/{id}`）。
//!
//! 均为只读查询视图，不新增持久化表：
//! - `GET /v1/activity` 一次性聚合 `attention`（未答 `Ask`、未答 `Intervention`、待处理 `Suggestion`）、
//!   `tracked`（排除 `NeedsYou` 的追踪中事项行 + 没挂事项的在跑 worker / 活监听 / 待触发一次性唤醒）、
//!   `done`（已结案/搁置事项 + 已完成且不在待答复的 worker + 已结束监听 + 未挂事项非内置重复定时最近一次非排队执行）。
//! - `GET /v1/workers/{id}` 支持按 `session` ID 或短号 `handle` 直查任意 dispatched worker
//!   （包括超出 12/60 条截断的早期 worker 及已归档 `TaskState::Archived` 的 worker）。

use std::collections::{HashMap, HashSet};

use jiff::Timestamp;
use komo_kernel::cron::{FiringStatus, JobStatus};
use komo_kernel::durable::{ConversationId, SessionKind, SessionLifecycle, SessionRecord};
use komo_kernel::protocol::config::ConfigSnapshot;
use komo_kernel::protocol::http::{
    ActivityAttention, ActivityCronRun, ActivityDone, ActivityItemRow, ActivityMonitor,
    ActivityQuery, ActivityResponse, ActivityTracked, ActivityWorker, ErrorCode,
    InterventionListQuery, ItemDisplay, MonitorSummary, TaskSource, TaskState, TaskSummary,
    WorkerBotInfo, WorkerDetailResponse,
};
use komo_kernel::types::handle::parse_handle;
use komo_kernel::types::item::{Item, ItemState, ItemTrigger};
use komo_kernel::types::suggestion::SuggestionStatus;

use super::bots::{automation_owner, bot_of_session};
use super::durable::DurableCore;
use super::error::{OperationError, OperationResult};
use super::look_around::is_builtin_job;
use super::state::GatewayState;
use super::{items, sessions};

fn bot_info(snapshot: &ConfigSnapshot, bot_id: &str) -> WorkerBotInfo {
    match snapshot.agent.get(bot_id) {
        Some(profile) => WorkerBotInfo {
            id: profile.id.clone(),
            name: profile.name.clone(),
            avatar: profile.avatar.clone(),
        },
        None => WorkerBotInfo {
            id: bot_id.to_owned(),
            name: bot_id.to_owned(),
            avatar: None,
        },
    }
}

fn worker_matter(task: &TaskSummary) -> Option<&str> {
    let mut only: Option<&str> = None;
    for goal in &task.goals {
        match only {
            None => only = Some(goal.id.as_str()),
            Some(prev) if prev == goal.id.as_str() => {}
            Some(_) => return None,
        }
    }
    only
}

fn worker_live(task: &TaskSummary) -> bool {
    matches!(task.state, TaskState::Running | TaskState::Waiting)
}

fn worker_time(task: &TaskSummary) -> Timestamp {
    if task.state == TaskState::Running {
        task.started_at
    } else {
        task.ended_at.unwrap_or(task.started_at)
    }
}

fn monitor_matches_item(item: &Item, monitor: &MonitorSummary) -> bool {
    let handle = monitor.handle.trim_start_matches('#');
    item.triggers.iter().any(|trigger| {
        matches!(
            trigger,
            ItemTrigger::Monitor { session, monitor: m }
                if monitor.session.as_ref() == Some(session) && m == handle
        )
    })
}

async fn session_place(
    core: &DurableCore,
    snapshot: &ConfigSnapshot,
    default: &str,
    session: Option<&str>,
    cache: &mut HashMap<String, Option<String>>,
) -> Option<String> {
    let session = session?;
    if let Some(found) = cache.get(session) {
        return found.clone();
    }
    let place = match core.storage.session(session).await.ok().flatten() {
        Some(record) if record.kind == SessionKind::Main => {
            let bot = core
                .bot_of(&record, default)
                .await
                .unwrap_or_else(|_| default.to_owned());
            snapshot.agent.get(&bot).map(|p| p.name.clone())
        }
        Some(record) => record.title.filter(|t| !t.trim().is_empty()),
        None => None,
    };
    cache.insert(session.to_owned(), place.clone());
    place
}

struct ItemBucket {
    attached_count: u32,
    attached_live: bool,
    time: Timestamp,
}

/// `GET /v1/activity`。
pub(crate) async fn overview(
    state: &GatewayState,
    query: ActivityQuery,
) -> OperationResult<ActivityResponse> {
    let core = state.core()?;
    let snapshot = state.snapshot();
    let default = snapshot.agent.default_bot.clone();

    let filter_bot = match query
        .bot
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => Some(
            snapshot
                .agent
                .resolve_ref(raw)
                .map_err(|err| match err {
                    komo_kernel::types::agent::ResolveBotError::NotFound { .. } => {
                        OperationError::not_found(err.to_string())
                    }
                    _ => OperationError::invalid(err.to_string()),
                })?
                .id
                .clone(),
        ),
        None => None,
    };

    let all_items = state
        .items
        .list(None, true)
        .await
        .map_err(super::item_ops::failure)?;
    let (mut status_map, asks) = items::statuses(state, &all_items).await?;
    let item_titles: HashMap<&str, &str> = all_items
        .iter()
        .map(|item| (item.id.as_str(), item.title.as_str()))
        .collect();

    let interventions = core
        .interventions(&InterventionListQuery::default())
        .await?;
    let mut needs_reply: HashSet<String> = HashSet::new();
    for summary in &interventions {
        needs_reply.insert(summary.session.as_str().to_owned());
    }
    for ask in &asks {
        if let Some(session) = &ask.question.session {
            needs_reply.insert(session.as_str().to_owned());
        }
    }

    // 1. attention（Ask、Intervention、pending Suggestion）按时间倒序
    let mut attention_entries: Vec<(Timestamp, ActivityAttention)> = Vec::new();
    for ask in asks {
        let bot_id = bot_of_session(
            core,
            ask.question.session.as_ref().map(|s| s.as_str()),
            &default,
        )
        .await;
        if filter_bot.as_deref().is_some_and(|want| want != bot_id) {
            continue;
        }
        let info = bot_info(&snapshot, &bot_id);
        let at = ask.question.created_at;
        attention_entries.push((
            at,
            ActivityAttention::Ask {
                bot_id: info.id,
                bot_name: info.name,
                ask,
            },
        ));
    }

    let open_items: Vec<&Item> = all_items
        .iter()
        .filter(|item| !item.state.is_closed())
        .collect();
    for summary in interventions {
        let bot_id = bot_of_session(core, Some(summary.session.as_str()), &default).await;
        if filter_bot.as_deref().is_some_and(|want| want != bot_id) {
            continue;
        }
        let mut linked_matter = None;
        if let Ok(record) = core.session(summary.session.as_str()).await {
            for item in &open_items {
                if core.carries_goal(&record, &item.id).await.unwrap_or(false) {
                    linked_matter = Some((item.id.clone(), item.title.clone()));
                    break;
                }
            }
        }
        let at = summary.created_at;
        let (matter, matter_title) = match linked_matter {
            Some((id, title)) => (Some(id), Some(title)),
            None => (None, None),
        };
        attention_entries.push((
            at,
            ActivityAttention::Intervention {
                intervention: summary,
                matter,
                matter_title,
            },
        ));
    }

    let suggestions = state
        .suggestions
        .list(filter_bot.as_deref(), false)
        .await
        .map_err(|err| OperationError::new(ErrorCode::Internal, err.to_string()))?;
    for suggestion in suggestions {
        if suggestion.status != SuggestionStatus::Pending {
            continue;
        }
        if snapshot.agent.get(&suggestion.agent).is_none() {
            continue;
        }
        let at = suggestion.created_at;
        attention_entries.push((at, ActivityAttention::Suggestion { suggestion }));
    }
    attention_entries.sort_by(|a, b| b.0.cmp(&a.0));
    let attention: Vec<ActivityAttention> = attention_entries
        .into_iter()
        .map(|(_, entry)| entry)
        .collect();

    // 2. 分组容器（所有事项先入桶，再挂载关联的 worker / monitor / wake）
    let mut buckets: HashMap<String, ItemBucket> = all_items
        .iter()
        .map(|item| {
            (
                item.id.as_str().to_owned(),
                ItemBucket {
                    attached_count: 0,
                    attached_live: false,
                    time: item.updated_at,
                },
            )
        })
        .collect();

    // 2a. Workers（全量扫描活着的 dispatched worker，不受 12/60 截断）
    let mut tracked_workers = Vec::new();
    let mut done_workers = Vec::new();
    for mut task in core
        .task_page_for_goal(false, None, None, None)
        .await?
        .tasks
    {
        if task.source != TaskSource::Dispatched {
            continue;
        }
        for goal in &mut task.goals {
            if let Some(title) = item_titles.get(goal.id.as_str()) {
                goal.title = Some((*title).to_owned());
            }
        }
        let bot_id = bot_of_session(core, Some(task.session.as_str()), &default).await;
        if filter_bot.as_deref().is_some_and(|want| want != bot_id) {
            continue;
        }
        let live = worker_live(&task);
        if let Some(matter_id) = worker_matter(&task)
            && let Some(bucket) = buckets.get_mut(matter_id)
        {
            bucket.attached_count += 1;
            bucket.attached_live |= live;
            let wt = worker_time(&task);
            if wt > bucket.time {
                bucket.time = wt;
            }
            continue;
        }
        let info = bot_info(&snapshot, &bot_id);
        let row = ActivityWorker {
            bot_id: info.id,
            bot_name: info.name,
            task,
        };
        if live {
            tracked_workers.push(row);
        } else if !needs_reply.contains(row.task.session.as_str()) {
            done_workers.push(row);
        }
    }

    // 2b. Monitors（活着的与已结束的）
    let monitors = crate::http::v2::monitors::summaries(core, true).await?;
    let mut place_cache: HashMap<String, Option<String>> = HashMap::new();
    let mut tracked_monitors = Vec::new();
    let mut done_monitors = Vec::new();
    for monitor in monitors {
        let sess_str = monitor.session.as_ref().map(|s| s.as_str());
        let bot_id = bot_of_session(core, sess_str, &default).await;
        if filter_bot.as_deref().is_some_and(|want| want != bot_id) {
            continue;
        }
        let is_live = monitor.state != "ended";
        if let Some(item) = all_items
            .iter()
            .find(|item| monitor_matches_item(item, &monitor))
            && let Some(bucket) = buckets.get_mut(item.id.as_str())
        {
            bucket.attached_count += 1;
            if is_live {
                bucket.attached_live = true;
                if monitor.started_at > bucket.time {
                    bucket.time = monitor.started_at;
                }
            }
            continue;
        }
        let place = session_place(core, &snapshot, &default, sess_str, &mut place_cache).await;
        let row = ActivityMonitor { monitor, place };
        if is_live {
            tracked_monitors.push(row);
        } else {
            done_monitors.push(row);
        }
    }

    // 2c. 一次性待触发唤醒（kind == "once" && state == "pending"）
    let mut tracked_wakes = Vec::new();
    let automations = crate::http::v2::automations::summaries(state, false)
        .await
        .map_err(|failure| OperationError(failure.error))?;
    for wake in automations {
        if wake.kind != "once" || wake.state != "pending" {
            continue;
        }
        let bot_id = automation_owner(core, &wake, &default).await;
        if filter_bot.as_deref().is_some_and(|want| want != bot_id) {
            continue;
        }
        if let Some(item_id) = wake.item.as_deref()
            && let Some(bucket) = buckets.get_mut(item_id)
        {
            bucket.attached_count += 1;
            bucket.attached_live = true;
            continue;
        }
        tracked_wakes.push(wake);
    }

    // 3. 事项分栏：NeedsYou 已进 attention，不重复列进 tracked.items；其余按 live || active/waiting 分到 tracked / done
    let mut tracked_items = Vec::new();
    let mut done_items = Vec::new();
    for matter in all_items {
        let Some(status) = status_map.remove(matter.id.as_str()) else {
            continue;
        };
        if status.display == ItemDisplay::NeedsYou {
            continue;
        }
        if filter_bot
            .as_deref()
            .is_some_and(|want| matter.assignee.as_deref() != Some(want))
        {
            continue;
        }
        let bucket = buckets.remove(matter.id.as_str()).unwrap_or(ItemBucket {
            attached_count: 0,
            attached_live: false,
            time: matter.updated_at,
        });
        let is_tracked =
            bucket.attached_live || matches!(matter.state, ItemState::Active | ItemState::Waiting);
        if is_tracked {
            tracked_items.push(ActivityItemRow {
                matter,
                status,
                attached_count: bucket.attached_count,
                attached_live: bucket.attached_live,
                time: bucket.time,
            });
        } else {
            let time = matter.closed_at.unwrap_or(matter.updated_at);
            done_items.push(ActivityItemRow {
                matter,
                status,
                attached_count: bucket.attached_count,
                attached_live: false,
                time,
            });
        }
    }

    // 4. done.cron_runs：未挂事项的非内置重复定时最近一次非 queued 执行记录
    let mut cron_runs = Vec::new();
    for job in state.cron.list().await? {
        if is_builtin_job(job.id.as_str()) || job.status != JobStatus::Active || job.item.is_some()
        {
            continue;
        }
        if filter_bot.as_deref().is_some_and(|want| want != default) {
            continue;
        }
        let firings = state.cron.firings(&job.id, 1).await?;
        let Some(last) = firings.into_iter().next() else {
            continue;
        };
        if last.status == FiringStatus::Queued {
            continue;
        }
        cron_runs.push(ActivityCronRun {
            id: job.id.to_string(),
            title: job.name,
            status: last.status,
            error: last.error,
            at: last.scheduled_at,
        });
    }

    tracked_items.sort_by(|a, b| b.time.cmp(&a.time));
    done_items.sort_by(|a, b| b.time.cmp(&a.time));
    tracked_workers.sort_by(|a, b| worker_time(&b.task).cmp(&worker_time(&a.task)));
    done_workers.sort_by(|a, b| worker_time(&b.task).cmp(&worker_time(&a.task)));
    done_monitors.sort_by(|a, b| {
        let ta = a.monitor.ended_at.unwrap_or(a.monitor.started_at);
        let tb = b.monitor.ended_at.unwrap_or(b.monitor.started_at);
        tb.cmp(&ta)
    });
    cron_runs.sort_by(|a, b| b.at.cmp(&a.at));

    Ok(ActivityResponse {
        attention,
        tracked: ActivityTracked {
            items: tracked_items,
            workers: tracked_workers,
            monitors: tracked_monitors,
            wakes: tracked_wakes,
        },
        done: ActivityDone {
            items: done_items,
            workers: done_workers,
            monitors: done_monitors,
            cron_runs,
        },
    })
}

async fn find_worker_session(
    core: &DurableCore,
    id: &str,
) -> OperationResult<Option<SessionRecord>> {
    let trimmed = id.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let valid_worker = |record: &SessionRecord| {
        record.kind == SessionKind::Task
            && record.lifecycle != SessionLifecycle::Purged
            && !record.removed
    };
    if let Some(record) = core
        .storage
        .session(trimmed)
        .await
        .map_err(super::durable::sessions::SessionError::from)?
        && valid_worker(&record)
    {
        return Ok(Some(record));
    }
    for conv in parse_handle(trimmed) {
        let Some(conv_row) = core
            .storage
            .conversation(ConversationId::new(conv))
            .await
            .map_err(super::durable::sessions::SessionError::from)?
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
            .map_err(super::durable::sessions::SessionError::from)?
            && valid_worker(&record)
        {
            return Ok(Some(record));
        }
    }
    Ok(None)
}

/// `GET /v1/workers/{id}`：按 session ID 或短号直查单个 dispatched worker（含已自动归档的）。
pub(crate) async fn worker_detail(
    state: &GatewayState,
    id: &str,
) -> OperationResult<WorkerDetailResponse> {
    let core = state.core()?;
    let Some(record) = find_worker_session(core, id).await? else {
        return Err(OperationError::not_found(format!("worker `{id}`")));
    };
    let mut task = core.task_summary_for(&record).await?;
    sessions::fill_goal_titles(state, std::slice::from_mut(&mut task)).await?;
    task.last_message = core
        .last_words(&record)
        .await
        .ok()
        .filter(|words| !words.is_empty());

    let snapshot = state.snapshot();
    let default = snapshot.agent.default_bot.clone();
    let bot_id = bot_of_session(core, Some(&record.id), &default).await;
    let bot = bot_info(&snapshot, &bot_id);

    let monitors = crate::http::v2::monitors::summaries(core, true)
        .await?
        .into_iter()
        .filter(|summary| summary.session.as_ref() == Some(&task.session))
        .collect();

    Ok(WorkerDetailResponse {
        bot,
        task,
        monitors,
    })
}
