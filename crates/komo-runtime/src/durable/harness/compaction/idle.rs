use komo_kernel::durable::compaction::online_state;
use komo_kernel::durable::storage::{EntryQuery, TaskQuery};
use komo_kernel::durable::{
    ConversationId, EntryId, ScanOrder, SessionKind, SessionLifecycle, Storage, TaskId, TaskStatus,
};

use super::super::{COMPACTION_KIND, Harness, inbox, live};
use super::{Input, Plan, PlanInput, Reason, plan, task};
use crate::durable::TaskRuntime;
use crate::durable::engine::Engine;
use crate::durable::error::DurableError;
use crate::durable::line::Subscription;
use crate::durable::tx::Tx;
use komo_kernel::durable::StorageWrite;
use tokio_util::sync::CancellationToken;

pub(super) struct TailWatch(Option<Subscription>);

impl TailWatch {
    pub(super) fn new(rt: &TaskRuntime, changed: CancellationToken) -> Self {
        let conversation = rt.conversation();
        Self(Some(rt.line().subscribe_commits(move |commit| {
            if commit.writes.iter().any(|write| {
                matches!(write,
                    StorageWrite::Entry(e) if e.conversation == conversation
                )
            }) {
                changed.cancel();
            }
        })))
    }
}

impl Drop for TailWatch {
    fn drop(&mut self) {
        if let Some(subscription) = self.0.take() {
            subscription.dispose();
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum IdleCompaction {
    Started(TaskId),
    Skip,
    Retry,
}

impl Harness {
    /// 只为仍停在同一条末尾的空闲会话启动后台摘要。估价和选切点都在线外。
    pub async fn compact_idle(
        &self,
        engine: &Engine,
        conversation: ConversationId,
        expected_tail: EntryId,
        threshold: u64,
    ) -> Result<IdleCompaction, DurableError> {
        let setup = self
            .deps()
            .hooks
            .compaction(conversation)
            .await
            .map_err(|error| DurableError::rejected(error.to_string()))?;
        if !setup.enabled || threshold == 0 {
            return Ok(IdleCompaction::Skip);
        }
        let threshold = threshold.min(setup.settings.threshold(&setup.model));
        let (entries, view) = engine.context_range(conversation, expected_tail).await?;
        let online = online_state(&entries, None);
        let Plan::Compact { decision } = plan::plan_at(
            PlanInput {
                entries: &entries,
                view: &view,
                planned: &[],
                online: &online,
                setup: &setup,
                model: &setup.model,
                decay: None,
            },
            threshold,
        ) else {
            return Ok(IdleCompaction::Skip);
        };
        let mut input = Input::new(Reason::Idle, Some(decision));
        input.expected_tail = Some(expected_tail);
        let compaction = self.generation_task().compaction().clone();
        let storage = engine.line().storage().clone();
        engine.resume();
        engine
            .commit(move |tx| {
                Box::pin(async move {
                    if !current(tx, storage.as_ref(), conversation, expected_tail, None).await? {
                        return Ok(IdleCompaction::Retry);
                    }
                    // 后台压缩全局串行，重启后恢复的任务也占这个名额。同一尾部失败后不反复发请求。
                    let mut query = TaskQuery {
                        kind: Some(COMPACTION_KIND.to_owned()),
                        background: Some(true),
                        order: Some(ScanOrder::Descending),
                        ..Default::default()
                    };
                    if tx
                        .scan_tasks(&query, 1, None)
                        .await?
                        .items
                        .first()
                        .is_some_and(|task| task.state.status() != TaskStatus::Terminal)
                    {
                        return Ok(IdleCompaction::Retry);
                    }
                    query.conversation = Some(conversation);
                    if tx
                        .scan_tasks(&query, 1, None)
                        .await?
                        .items
                        .first()
                        .is_some_and(|task| task.input["expectedTail"] == expected_tail.get())
                    {
                        return Ok(IdleCompaction::Skip);
                    }
                    let mut state = live::load(tx, conversation).await?;
                    let id = task::create(tx, &compaction, conversation, &mut state, &input, None)
                        .await?;
                    live::store(tx, conversation, &state).await?;
                    Ok(IdleCompaction::Started(id))
                })
            })
            .await
    }
}

pub(super) async fn current(
    tx: &mut Tx,
    storage: &dyn Storage,
    conversation: ConversationId,
    expected_tail: EntryId,
    task: Option<TaskId>,
) -> Result<bool, DurableError> {
    let Some(record) = tx.conversation(conversation).await? else {
        return Ok(false);
    };
    let Some(id) = record.session else {
        return Ok(false);
    };
    let Some(session) = tx.session(&id).await? else {
        return Ok(false);
    };
    if session.hidden
        || session.removed
        || session.lifecycle != SessionLifecycle::Active
        || session.kind != SessionKind::Main
        || session.current_branch != conversation
        || session.leaf.is_some()
    {
        return Ok(false);
    }
    let state = live::load(tx, conversation).await?;
    let statuses = state.compactions.as_deref().unwrap_or_default();
    if state.run.is_some()
        || !statuses.iter().map(|status| status.task).eq(task)
        || !inbox::load(tx, conversation).await?.items.is_empty()
    {
        return Ok(false);
    }
    let latest = storage
        .scan_entries(&EntryQuery::new(conversation), 1, None)
        .await?;
    Ok(latest
        .items
        .first()
        .is_some_and(|entry| entry.id == expected_tail))
}
