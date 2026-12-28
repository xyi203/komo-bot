//! 任务清单：把会话投影成面向人的任务列表（`GET /v1/tasks`）。
//!
//! 只读、不落库、不新建表：哪些会话算任务、状态是什么，都从现有的 `sessions` 行、`komo.live`、
//! `komo.task`、监听登记与待处理清单里读出来。
//!
//! # 哪些会话算任务
//!
//! `kind` 是 `task`（`task` 工具派出的）、`normal`（群与话题、直接开的会话）、`cron`（定时任务触发的）。
//! `main` 不算。
//!
//! # 状态的优先级
//!
//! 同时满足几条时，从上到下取第一条：
//!
//! 1. **已归档**——会话 `closing` / `deleted`。会话已经在删了，别的都不再有意义。用户删除了的
//!    （行上 `removed`）读成**已删除**，只在 `all` 的清单里出现。
//! 2. **等你（未答的介入）**——有待处理的介入或 `confirm`。哪怕 Run 还在跑（停在 `confirm` 上），
//!    用户该做的事也是去答复，不是"进行中"。
//! 3. **进行中**——`komo.live.run` 在，或收件箱里排着输入（马上要开跑）。新 Run 一开，上一次的
//!    "受阻"就过期了，所以它排在受阻之前。
//! 4. **等你（受阻）**——最近一次交回的状态是 `blocked`。
//! 5. **已交回**——`komo.task.lastRun` 有终态。`outcome` 区分完成 / 没说做完 / 没有完成；旧
//!    document 没有 `status` 时按"没说做完"。
//! 6. **空闲**——其余：没有派出方的会话、刚派出还没有 Run 的任务、跑完了的定时任务会话。
//!
//! # 分页
//!
//! 与会话列表同一个口径（`limit` / 不透明 `cursor`，不带 `limit` 就是全部）：按会话 id 降序扫
//! `sessions`，挑出任务会话，凑够 `limit + 1` 条就停（多出来的那条只用来判断还有没有下一页）。
//! 续扫位置是这一页最后一条的 id，所以扫过但被滤掉的 `main` 会话不会让页变短，也不会重复。
//!
//! # 按目标过滤
//!
//! 带 `goal` 时只留带着这个 id 的任务（`komo.task.goals`；定时触发的会话按来源 `cron:{目标 id}`，
//! 它派出的任务也算；见 `carries_goal`）；过滤发生在凑页的扫描里，所以一页仍然是
//! `limit` 条、续扫位置照旧，不会因为滤掉的而变短或重复。这是找回与显示用的键，不参与消息路由。
//! 每行的 `goals` 只带 id 与（目标还在时的）标题：标题由共享查询服务用目标清单补上。

use std::collections::{HashMap, HashSet};

use komo_kernel::durable::storage::{EntryQuery, SessionCursor, SessionQuery};
use komo_kernel::durable::{
    ContentBlock, Message, ScanOrder, SessionKind, SessionLifecycle, SessionRecord,
};
use komo_kernel::protocol::http::{
    InterventionListQuery, InterventionSummary, TaskGoal, TaskOutcome, TaskSource, TaskState,
    TaskSummary,
};
use komo_kernel::types::handle::short_handle;
use komo_kernel::types::ids::{ItemId, SessionId};
use komo_runtime::durable::harness::orchestration::jobs;
use komo_runtime::durable::harness::{Harness, task_doc};

use crate::chat::chats::list::preview;
use crate::chat::interventions::FaultIndex;
use crate::chat::sessions::{SCAN_PAGE, SessionError, SessionPageCursor, time_of};
use crate::durable::DurableCore;

/// 任务清单的一页。
pub struct TaskPage {
    pub tasks: Vec<TaskSummary>,
    pub next: Option<SessionPageCursor>,
}

/// 默认只要活着的；`all` 把归档的（`closing` / `deleted`）带上。`purged` 都不列。
fn task_query(all: bool) -> SessionQuery {
    let mut lifecycles = vec![SessionLifecycle::Active];
    if all {
        lifecycles.extend([SessionLifecycle::Closing, SessionLifecycle::Deleted]);
    }
    SessionQuery {
        lifecycles,
        order: Some(ScanOrder::Descending),
        ..SessionQuery::default()
    }
}

fn source_of(kind: SessionKind) -> Option<TaskSource> {
    match kind {
        SessionKind::Main => None,
        SessionKind::Normal => Some(TaskSource::Conversation),
        SessionKind::Task => Some(TaskSource::Dispatched),
        SessionKind::Cron => Some(TaskSource::Cron),
    }
}

impl DurableCore {
    /// 任务清单的一页（最新的在前）。`limit` 为空 = 全部。
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) async fn task_page(
        &self,
        faults: &FaultIndex,
        all: bool,
        limit: Option<usize>,
        after: Option<&SessionPageCursor>,
    ) -> Result<TaskPage, SessionError> {
        self.task_page_for_goal(faults, all, None, limit, after)
            .await
    }

    /// [`task_page`](Self::task_page)，可只要带着某个目标的键的任务。
    pub async fn task_page_for_goal(
        &self,
        faults: &FaultIndex,
        all: bool,
        goal: Option<&ItemId>,
        limit: Option<usize>,
        after: Option<&SessionPageCursor>,
    ) -> Result<TaskPage, SessionError> {
        let (records, next) = self
            .task_records(task_query(all), goal, limit, after)
            .await?;
        let interventions = self
            .interventions(faults, &InterventionListQuery::default())
            .await?;
        let background = jobs::list(&*self.storage).await?;
        let tasks = self
            .task_summaries(&records, &interventions, &background)
            .await?;
        Ok(TaskPage { tasks, next })
    }

    pub(crate) async fn worker_tasks(
        &self,
        faults: &FaultIndex,
        all: bool,
        goal: Option<&ItemId>,
    ) -> Result<(Vec<TaskSummary>, Vec<InterventionSummary>), SessionError> {
        let mut query = task_query(all);
        query.kind = Some(SessionKind::Task);
        let (records, _) = self.task_records(query, goal, None, None).await?;
        let interventions = self.interventions(faults, &Default::default()).await?;
        let background = jobs::list(&*self.storage).await?;
        let tasks = self
            .task_summaries(&records, &interventions, &background)
            .await?;
        Ok((tasks, interventions))
    }

    /// `parent` 派出的 worker 里短号在 `handles` 中的那几条（连归档的）。
    ///
    /// 派出方与短号都在会话行上，先按它们挑，再去读挑中的那几条的 document：每条摘要要读三份，
    /// 不能给全部历史 worker 都算一遍。
    pub(crate) async fn dispatched_tasks(
        &self,
        faults: &FaultIndex,
        parent: &str,
        handles: &HashSet<&str>,
    ) -> Result<Vec<TaskSummary>, SessionError> {
        let mut query = task_query(true);
        query.kind = Some(SessionKind::Task);
        let (mut records, _) = self.task_records(query, None, None, None).await?;
        records.retain(|record| {
            record.parent_session.as_deref() == Some(parent)
                && handles.contains(short_handle(record.root_conversation.get()).as_str())
        });
        if records.is_empty() {
            return Ok(Vec::new());
        }
        let interventions = self.interventions(faults, &Default::default()).await?;
        let background = jobs::list(&*self.storage).await?;
        self.task_summaries(&records, &interventions, &background)
            .await
    }

    pub(crate) async fn activity_tasks(
        &self,
        interventions: &[InterventionSummary],
        background: &[jobs::BackgroundJob],
    ) -> Result<Vec<TaskSummary>, SessionError> {
        let mut records = Vec::new();
        for kind in [SessionKind::Task, SessionKind::Cron] {
            let mut query = task_query(false);
            query.kind = Some(kind);
            records.extend(self.task_records(query, None, None, None).await?.0);
        }
        records.sort_unstable_by(|a, b| b.id.cmp(&a.id));
        self.task_summaries(&records, interventions, background)
            .await
    }

    async fn task_records(
        &self,
        query: SessionQuery,
        goal: Option<&ItemId>,
        limit: Option<usize>,
        after: Option<&SessionPageCursor>,
    ) -> Result<(Vec<SessionRecord>, Option<SessionPageCursor>), SessionError> {
        let mut cursor: Option<SessionCursor> = after.map(|cursor| cursor.0.clone());
        let mut records: Vec<SessionRecord> = Vec::new();
        'scan: loop {
            let page = self
                .storage
                .scan_sessions(&query, SCAN_PAGE, cursor.as_ref())
                .await?;
            for record in page.items {
                if source_of(record.kind).is_none() {
                    continue;
                }
                if let Some(goal) = goal
                    && !self.carries_goal(&record, goal).await?
                {
                    continue;
                }
                records.push(record);
                if limit.is_some_and(|limit| records.len() > limit) {
                    break 'scan;
                }
            }
            match page.next {
                Some(next) => cursor = Some(next),
                None => break,
            }
        }
        let mut next = None;
        if let Some(limit) = limit
            && records.len() > limit
        {
            records.truncate(limit);
            next = records.last().map(|last| {
                SessionPageCursor(SessionCursor::new(last.id.clone(), ScanOrder::Descending))
            });
        }

        Ok((records, next))
    }

    async fn task_summaries(
        &self,
        records: &[SessionRecord],
        interventions: &[InterventionSummary],
        job_records: &[jobs::BackgroundJob],
    ) -> Result<Vec<TaskSummary>, SessionError> {
        let waiting: std::collections::HashSet<&str> = interventions
            .iter()
            .map(|summary| summary.session.as_str())
            .collect();
        let mut running: HashMap<u64, u32> = HashMap::new();
        for record in job_records {
            if record.is_live() {
                *running.entry(record.conversation.get()).or_default() += 1;
            }
        }

        let mut tasks = Vec::with_capacity(records.len());
        for record in records {
            let asking = waiting.contains(record.id.as_str());
            let live_jobs = running
                .get(&record.current_branch.get())
                .copied()
                .unwrap_or(0);
            tasks.push(self.task_summary(record, asking, live_jobs).await?);
        }
        Ok(tasks)
    }

    /// 在跑的 worker 最近一步在做什么：最近那次 `codemode` 调用的 `description`。往回只读一小段。
    pub(crate) async fn doing(&self, task: &TaskSummary) -> Result<Option<String>, SessionError> {
        const SCAN: usize = 16;
        let Some(record) = self.storage.session(task.session.as_str()).await? else {
            return Ok(None);
        };
        let mut query = EntryQuery::new(record.current_branch);
        query.order = Some(ScanOrder::Descending);
        let page = self.storage.scan_entries(&query, SCAN, None).await?;
        Ok(page
            .items
            .iter()
            .flat_map(|entry| entry.model.iter().flatten())
            .find_map(|message| match message {
                Message::Assistant(message) => {
                    message.content.iter().rev().find_map(|block| match block {
                        ContentBlock::ToolCall { arguments, .. } => {
                            arguments.get("description")?.as_str()
                        }
                        _ => None,
                    })
                }
                _ => None,
            })
            .map(preview)
            .filter(|text| !text.is_empty()))
    }

    /// 单条任务会话的摘要（含是否停在待答复介入与后台作业计数），给 `GET /v1/workers/{id}` 直查详情用。
    pub(crate) async fn task_summary_for(
        &self,
        faults: &FaultIndex,
        record: &SessionRecord,
        background: &[jobs::BackgroundJob],
    ) -> Result<TaskSummary, SessionError> {
        let asking = !self
            .interventions(
                faults,
                &InterventionListQuery {
                    session: Some(SessionId::from_raw(record.id.clone())),
                    ..InterventionListQuery::default()
                },
            )
            .await?
            .is_empty();
        let live_jobs = background
            .iter()
            .filter(|m| m.is_live() && m.conversation == record.current_branch)
            .count() as u32;
        self.task_summary(record, asking, live_jobs).await
    }

    /// 这条会话是不是带着这个目标的键：
    ///
    /// - 定时触发的会话（`kind = cron`）：定时关联的 Item 就是键（[`DurableCore::cron_item`]），手动触发的同样；
    /// - 任务会话：`komo.task.goals` 里有，或它的派出方是这个目标的定时会话（定时运行里派出的任务算
    ///   这个目标的活动；只看一层，任务再派任务不追）；
    /// - 其余会话没有键。
    pub(crate) async fn carries_goal(
        &self,
        record: &SessionRecord,
        goal: &ItemId,
    ) -> Result<bool, SessionError> {
        match record.kind {
            SessionKind::Cron => Ok(self.cron_item(record).await.as_deref() == Some(goal.as_str())),
            SessionKind::Task => {
                if task_doc(&*self.storage, record.root_conversation)
                    .await?
                    .is_some_and(|doc| doc.goals.iter().any(|id| id == goal.as_str()))
                {
                    return Ok(true);
                }
                Ok(self
                    .parent_goal(record.parent_session.as_deref())
                    .await?
                    .as_deref()
                    == Some(goal.as_str()))
            }
            _ => Ok(false),
        }
    }

    pub(crate) async fn parent_goal(
        &self,
        parent: Option<&str>,
    ) -> Result<Option<String>, SessionError> {
        let Some(parent) = parent else {
            return Ok(None);
        };
        Ok(match self.storage.session(parent).await? {
            Some(record) => self.cron_item(&record).await,
            None => None,
        })
    }

    pub(crate) async fn intervention_goals(&self, session: &str) -> Vec<String> {
        let Ok(record) = self.session(session).await else {
            return Vec::new();
        };
        if record.kind != SessionKind::Task {
            return self.cron_item(&record).await.into_iter().collect();
        }
        let mut goals = task_doc(&*self.storage, record.root_conversation)
            .await
            .ok()
            .flatten()
            .map(|doc| doc.goals)
            .unwrap_or_default();
        if let Ok(Some(id)) = self.parent_goal(record.parent_session.as_deref()).await {
            goals.push(id);
        }
        goals
    }

    /// 到期自动归档已交回的 worker（`docs/web.md` §21）：派出的任务会话、此刻是「已交回」（不在跑、
    /// 不在等你、没受阻）、没挂着活着的监听，最近一次交回或说话过了保留期的，走
    /// [`archive_session`](Self::archive_session)（不带 `stop`，扫完到归档之间又跑起来的被拒、跳过）。
    /// 保留期是派出时的 `--keep`（`komo.task.keepSecs`），没给就是 `default_days` 天；为 0 不归档。
    /// 返回归档了的会话 id。
    pub(crate) async fn archive_expired_workers(
        &self,
        faults: &FaultIndex,
        now_ms: i64,
        default_days: u32,
    ) -> Result<Vec<String>, SessionError> {
        let mut archived = Vec::new();
        let (workers, _) = self.worker_tasks(faults, false, None).await?;
        for task in workers {
            if task.state != TaskState::Returned || task.jobs > 0 {
                continue;
            }
            let record = self.session(task.session.as_str()).await?;
            let keep_ms = match task_doc(&*self.storage, record.root_conversation)
                .await?
                .and_then(|doc| doc.keep_secs)
            {
                Some(secs) => i64::try_from(secs).unwrap_or(i64::MAX / 2_000) * 1_000,
                None => i64::from(default_days) * DAY_MS,
            };
            if keep_ms == 0 {
                continue;
            }
            let returned = task.ended_at.map_or(0, |at| at.as_millisecond());
            if worker_archive_after(&record, returned, keep_ms) > now_ms {
                continue;
            }
            match self.archive_session(&record.id, false).await {
                Ok(_) => archived.push(record.id),
                Err(SessionError::Busy(_)) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(archived)
    }

    async fn task_summary(
        &self,
        record: &SessionRecord,
        asking: bool,
        jobs: u32,
    ) -> Result<TaskSummary, SessionError> {
        let source = source_of(record.kind).expect("调用方已滤掉 main");
        let live = Harness::live(&*self.storage, record.current_branch).await?;
        let queued = live.run.is_none()
            && !Harness::inbox(&*self.storage, record.current_branch)
                .await?
                .items
                .is_empty();
        // `komo.task` 只有派出的任务有；它在子 conversation（= 根）上。
        let doc = match record.kind {
            SessionKind::Task => task_doc(&*self.storage, record.root_conversation).await?,
            _ => None,
        };
        // 被用户停下的任务（`komo.task.stopped`）：不论之前交回过什么，都算"没有完成"，不是进行中，
        // 也不会因为上一次交回是完成而显示成已交回的好结果。再被 `continue` 做起来时标记清掉。
        let stopped = doc.as_ref().is_some_and(|doc| doc.stopped);
        let mut goals: Vec<TaskGoal> = doc
            .as_ref()
            .map(|doc| {
                doc.goals
                    .iter()
                    .map(|id| TaskGoal {
                        id: ItemId::from_raw(id.clone()),
                        title: None,
                    })
                    .collect()
            })
            .unwrap_or_default();
        // 定时触发的运行带着它的目标的键（来源 `cron:{job id}` → 定时关联的 Item，没有 `komo.task`）。
        if let Some(goal) = self.cron_item(record).await {
            goals.push(TaskGoal {
                id: ItemId::from_raw(goal),
                title: None,
            });
        }
        let last = doc.and_then(|doc| doc.last_run);
        let outcome = if stopped {
            Some(TaskOutcome::NotCompleted)
        } else {
            last.as_ref().map(|last| match last.state.as_str() {
                "completed" => match last.status.as_deref() {
                    Some("done") => TaskOutcome::Done,
                    Some("blocked") => TaskOutcome::Blocked,
                    // 没写状态行；旧 document 没有这一格也是这个。
                    _ => TaskOutcome::Unstated,
                },
                _ => TaskOutcome::NotCompleted,
            })
        };

        let archived = record.lifecycle != SessionLifecycle::Active;
        let running = live.run.is_some() || queued;
        let state = if archived && record.removed {
            TaskState::Deleted
        } else if archived {
            TaskState::Archived
        } else if asking {
            TaskState::Waiting
        } else if running {
            TaskState::Running
        } else if outcome == Some(TaskOutcome::Blocked) {
            TaskState::Waiting
        } else if outcome.is_some() {
            TaskState::Returned
        } else {
            TaskState::Idle
        };

        Ok(TaskSummary {
            session: SessionId::from_raw(record.id.clone()),
            handle: short_handle(record.root_conversation.get()),
            title: record.title.clone().unwrap_or_default(),
            state,
            // 在跑时上一次的结局已经过期，不带。
            outcome: if live.run.is_some() { None } else { outcome },
            source,
            dispatched_by: (record.kind == SessionKind::Task)
                .then(|| record.parent_session.clone().map(SessionId::from_raw))
                .flatten(),
            started_at: time_of(record.created_at),
            ended_at: if live.run.is_some() {
                None
            } else {
                last.as_ref().map(|last| time_of(last.ended_at))
            },
            rounds: match &live.run {
                Some(run) => Some(run.rounds),
                None => last.as_ref().and_then(|last| last.rounds),
            },
            jobs,
            goals,
            // 逐个扫正文太贵：只有 bot 的 activity 给侧栏要预览时才补（`bot/bots.rs`）。
            last_message: None,
            doing: None,
        })
    }
}

const DAY_MS: i64 = 86_400_000;

/// 已交回的 worker 几时到期：最近一次交回（`returned_ms`）与最近一句话里晚的那个，再留 `keep_ms`。
/// 交回之后用户又和它聊过，就从聊的那时重新算。
pub(crate) fn worker_archive_after(record: &SessionRecord, returned_ms: i64, keep_ms: i64) -> i64 {
    returned_ms
        .max(record.last_message_ms())
        .saturating_add(keep_ms)
}

#[cfg(test)]
mod tests {
    use komo_kernel::durable::ConversationId;

    use super::*;

    #[test]
    fn a_worker_expires_days_after_its_last_return_or_message_whichever_is_later() {
        let mut record = SessionRecord::new("s", ConversationId::new(1));
        record.created_at = 1_000;
        assert_eq!(
            worker_archive_after(&record, 5_000, 3 * DAY_MS),
            5_000 + 3 * DAY_MS
        );
        record.last_message_at = 9_000;
        assert_eq!(
            worker_archive_after(&record, 5_000, 3 * DAY_MS),
            9_000 + 3 * DAY_MS,
            "交回之后又聊过，从聊的那时算"
        );
        assert_eq!(
            worker_archive_after(&record, 0, 3 * DAY_MS),
            9_000 + 3 * DAY_MS,
            "停下的没有交回时刻，按最近一句话"
        );
    }
}
