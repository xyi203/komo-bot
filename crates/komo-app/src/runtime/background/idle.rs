use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use komo_kernel::durable::storage::{EntryQuery, SessionQuery};
use komo_kernel::durable::{ConversationId, EntryId, SessionKind, SessionLifecycle};
use komo_kernel::protocol::config::CompactionConfig;
use komo_kernel::traits::Shutdown;
use komo_runtime::durable::harness::compaction::IdleCompaction;
use komo_runtime::durable::harness::orchestration::jobs;
use komo_runtime::durable::harness::{Harness, entries};

use crate::App;
use crate::chat::SessionError;
use crate::chat::interventions::FaultIndex;
use crate::durable::DurableCore;
use crate::item::notes;

pub(super) fn spawn(state: &Arc<App>, shutdown: &Shutdown) {
    let state = Arc::clone(state);
    let shutdown = shutdown.clone();
    tokio::spawn(async move {
        let mut checked = HashMap::new();
        loop {
            tokio::time::sleep(Duration::from_secs(30)).await;
            if shutdown.is_cancelled() {
                return;
            }
            let Ok(core) = state.core() else { return };
            let now = state.clock.now().as_millisecond();
            if let Err(error) = sweep(
                core,
                &state.chats().state.faults,
                &state.snapshot().compaction,
                now,
                &mut checked,
            )
            .await
            {
                tracing::warn!(%error, "空闲压缩检查失败");
            }
        }
    });
}

pub async fn sweep(
    core: &DurableCore,
    faults: &FaultIndex,
    config: &CompactionConfig,
    now: i64,
    checked: &mut HashMap<String, (EntryId, CompactionConfig)>,
) -> Result<(), SessionError> {
    if !config.enabled || config.idle_secs == 0 || config.idle_context_tokens == 0 {
        return Ok(());
    }
    let threshold = config.idle_context_tokens;
    let idle_ms = config.idle_secs.saturating_mul(1000);
    let query = SessionQuery {
        kind: Some(SessionKind::Main),
        lifecycle: Some(SessionLifecycle::Active),
        ..Default::default()
    };
    let mut waiting = None;
    let mut cursor = None;
    loop {
        let page = core
            .storage
            .scan_sessions(&query, 64, cursor.as_ref())
            .await?;
        'candidate: for session in page.items {
            let last = session.last_message_ms();
            if session.hidden
                || session.removed
                || session.leaf.is_some()
                || last <= 0
                || (now.saturating_sub(last).max(0) as u64) < idle_ms
            {
                continue;
            }
            let branch = session.current_branch;
            let Some(tail) = core
                .storage
                .scan_entries(&EntryQuery::new(branch), 1, None)
                .await?
                .items
                .pop()
            else {
                continue;
            };
            if tail.kind != entries::SETTLED
                || !tail
                    .data
                    .is_some_and(|d| d["status"] == "done" && d["answer"].is_u64())
                || checked
                    .get(&session.id)
                    .is_some_and(|(id, cfg)| *id == tail.id && cfg == config)
            {
                continue;
            }
            let blockers = match &waiting {
                Some(value) => value,
                None => waiting.insert(Waiting::load(core, faults).await?),
            };
            if blockers.sessions.contains(&session.id) || blockers.branches.contains(&branch) {
                continue;
            }
            if let Some(children) = blockers.workers.get(&session.id) {
                for &child in children {
                    if Harness::live(&*core.storage, child).await?.is_busy() {
                        continue 'candidate;
                    }
                }
            }
            let task = core
                .harness
                .compact_idle(&core.engine, branch, tail.id, threshold)
                .await?;
            if task == IdleCompaction::Retry {
                continue;
            }
            checked.insert(session.id.clone(), (tail.id, config.clone()));
            if let IdleCompaction::Started(task) = task {
                tracing::info!(session = %session.id, task = task.get(), threshold, "已开始空闲压缩");
                core.engine.wait_for_task(task).await?;
                return Ok(());
            }
        }
        let Some(next) = page.next else { return Ok(()) };
        cursor = Some(next);
    }
}

struct Waiting {
    sessions: HashSet<String>,
    branches: HashSet<ConversationId>,
    workers: HashMap<String, Vec<ConversationId>>,
}

impl Waiting {
    async fn load(core: &DurableCore, faults: &FaultIndex) -> Result<Self, SessionError> {
        let storage = &*core.storage;
        let mut sessions: HashSet<_> = core
            .interventions(faults, &Default::default())
            .await?
            .into_iter()
            .map(|i| i.session.as_str().to_owned())
            .collect();
        sessions.extend(
            notes::open_asks(storage)
                .await?
                .into_iter()
                .filter_map(|(_, q)| q.session.map(|s| s.as_str().to_owned())),
        );
        let branches = jobs::list(storage)
            .await?
            .into_iter()
            .filter(|r| r.is_live())
            .map(|r| r.conversation)
            .collect();
        let query = SessionQuery {
            kind: Some(SessionKind::Task),
            lifecycle: Some(SessionLifecycle::Active),
            ..Default::default()
        };
        let mut workers: HashMap<String, Vec<ConversationId>> = HashMap::new();
        let mut cursor = None;
        loop {
            let page = storage.scan_sessions(&query, 64, cursor.as_ref()).await?;
            for task in page.items {
                if let Some(parent) = task.parent_session {
                    workers.entry(parent).or_default().push(task.current_branch);
                }
            }
            let Some(next) = page.next else {
                return Ok(Self {
                    sessions,
                    branches,
                    workers,
                });
            };
            cursor = Some(next);
        }
    }
}
