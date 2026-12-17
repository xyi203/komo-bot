//! 记忆在新存储（Durable）上的两个接缝（`docs/storage-durable-d5.md` §4 / §8；lean 5：只服务 retain 泵与目标）。
//!
//! - [`DurableSessionEvents`]：[`SessionEvents`] 的新存储实现。一个 Session 的 entry 与 submission 经
//!   kernel 的 `legacy_events` 投影成旧事件词汇，retain 泵与目标的承诺类操作读它。投影之后做一处适配：
//!   `RunAccepted` 在投影里没有正文（正文在放置输入的 entry 上，成了 run 的第一条 `MessageUser`），把那条
//!   `MessageUser` 的正文并回 `RunAccepted`（并且去掉那条 `MessageUser`，否则同一句话进两次）。
//! - [`DurableMemoryWork`]：[`MemoryWorkLog`] 的新存储实现。工作来源是**已结算的输入 submission**
//!   （经投影得到终态的 run）；处理游标记在 conversation 级 document `komo.memory_cursor`
//!   （[`CursorDoc`]）。首次领取时补扫活跃会话，之后由提交唤起增量读取。领取与退避只在进程内，重启按游标恢复。

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, OnceLock};

use async_trait::async_trait;
use komo_kernel::durable::legacy_events::legacy_events;
use komo_kernel::durable::storage::{ConversationQuery, EntryQuery, SessionQuery, SubmissionQuery};
use komo_kernel::durable::{
    ConversationId, ConversationRecord, Cursor, DocumentAddress, DocumentScope, EntryRecord,
    InputState, ScanOrder, SessionKind as DurableSessionKind, SessionLifecycle, Storage,
    StorageError, SubmissionKind, SubmissionRecord, legacy_ids,
};
use komo_kernel::durable::{StorageWrite, records::InputMemory};
use komo_kernel::events::{Event, EventPayload};
use komo_kernel::traits::{Clock, StoreError};

use komo_kernel::types::ids::{CronJobId, RunId, Seq, SessionId};
use komo_kernel::types::memory::MemoryWork;
use komo_kernel::types::plan::PlanSource;
use komo_kernel::types::status::RunState;
use komo_store::models::SessionKind;
use serde::{Deserialize, Serialize};

use crate::durable::{Engine, Subscription};
use komo_kernel::traits::SessionEvents;

const SCAN_PAGE: usize = 512;

/// 领到的一个待处理 Run。
#[derive(Debug, Clone, PartialEq)]
pub struct MemoryWorkItem {
    pub run: RunId,
    pub session: SessionId,
    /// 终态。取消的不交给记忆。
    pub status: RunState,
    /// 来源。Cron 的 Run 不交。
    pub source: PlanSource,
    /// 已经处理到哪条 seq。
    pub cursor: Seq,
    pub frozen: Option<InputMemory>,
}

/// 一个会话这一批全部待处理的 Run（按受理顺序）：交一段窗口的单位。
#[derive(Debug, Clone, PartialEq)]
pub struct MemoryBatch {
    pub session: SessionId,
    pub kind: SessionKind,
    pub items: Vec<MemoryWorkItem>,
    pub events: Option<Vec<Event>>,
}

/// `runs.memory_work` 这条队列：领一批、处理完记状态与游标、启动时把卡在 `processing` 的放回去。
///
/// 领取按会话：会话空闲够久之后，一次领走它全部 pending 的 Run。它是一个 trait 而不是直接调 store，
/// 只为了一件事：泵的测试要能在没有数据库的情况下断言「失败不推进游标」。
#[async_trait]
pub trait MemoryWorkLog: Send + Sync {
    /// 领最多 `limit` 个空闲满 `idle` 的会话。领到就算占着——两个消费者不会领到同一个。
    async fn claim(
        &self,
        idle: jiff::SignedDuration,
        limit: usize,
    ) -> Result<Vec<MemoryBatch>, StoreError>;

    /// 处理完：记状态与游标。**游标只进不退**，`Pending` + 原游标 = 下次重试。
    async fn finish(&self, run: &RunId, work: MemoryWork, cursor: Seq) -> Result<(), StoreError>;

    /// 即使整批取消也要释放，没结算的 Run 退避后再领。
    fn release(&self, _batch: &MemoryBatch) {}

    /// 启动时把卡在 `processing` 的放回 `pending`。返回放回几行。
    async fn requeue_stuck(&self) -> Result<u64, StoreError>;
}

/// 投影之后的适配（见模块文档）：run 第一条 `MessageUser` 的正文并回 `RunAccepted`。
pub fn adapt_for_extraction(events: &mut Vec<Event>) {
    let mut starters: HashMap<RunId, String> = HashMap::new();
    let mut started: HashSet<RunId> = HashSet::new();
    let mut remove: HashSet<usize> = HashSet::new();
    for (index, event) in events.iter().enumerate() {
        match (&event.payload, &event.run) {
            (EventPayload::RunStarted(_), Some(run)) => {
                started.insert(run.clone());
            }
            (EventPayload::MessageUser(body), Some(run))
                if started.remove(run) && body.text.is_some() =>
            {
                starters.insert(run.clone(), body.text.clone().unwrap_or_default());
                remove.insert(index);
            }
            _ => {}
        }
    }
    if starters.is_empty() {
        return;
    }
    for event in events.iter_mut() {
        if let (EventPayload::RunAccepted(body), Some(run)) = (&mut event.payload, &event.run)
            && let Some(text) = starters.get(run)
        {
            body.text = Some(text.clone());
        }
    }
    let mut index = 0;
    events.retain(|_| {
        let keep = !remove.contains(&index);
        index += 1;
        keep
    });
}

// ------------------------------------------------------------------ 读 Session

fn io(error: StorageError) -> StoreError {
    StoreError::Io(error.to_string())
}

struct ConversationLog {
    conversation: ConversationRecord,
    entries: Vec<EntryRecord>,
    submissions: Vec<SubmissionRecord>,
}

async fn session_conversations(
    storage: &dyn Storage,
    session: &str,
) -> Result<Vec<ConversationRecord>, StoreError> {
    let query = ConversationQuery {
        session: Some(session.to_owned()),
        order: Some(ScanOrder::Ascending),
        ..ConversationQuery::default()
    };
    let mut all = Vec::new();
    let mut cursor: Option<Cursor> = None;
    loop {
        let page = storage
            .scan_conversations(&query, SCAN_PAGE, cursor.as_ref())
            .await
            .map_err(io)?;
        all.extend(page.items);
        match page.next {
            Some(next) => cursor = Some(next),
            None => return Ok(all),
        }
    }
}

async fn conversation_submissions(
    storage: &dyn Storage,
    conversation: ConversationId,
    after: u64,
) -> Result<Vec<SubmissionRecord>, StoreError> {
    let query = SubmissionQuery {
        conversation: Some(conversation),
        status: None,
        order: Some(ScanOrder::Ascending),
    };
    let mut submissions = Vec::new();
    let mut cursor = (after > 0).then(|| Cursor::new(after, ScanOrder::Ascending));
    loop {
        let page = storage
            .scan_submissions(&query, SCAN_PAGE, cursor.as_ref())
            .await
            .map_err(io)?;
        submissions.extend(page.items);
        match page.next {
            Some(next) => cursor = Some(next),
            None => return Ok(submissions),
        }
    }
}

async fn load_conversation(
    storage: &dyn Storage,
    conversation: ConversationRecord,
    submissions: Vec<SubmissionRecord>,
    after: u64,
) -> Result<ConversationLog, StoreError> {
    let mut query = EntryQuery::new(conversation.id);
    query.order = Some(ScanOrder::Ascending);
    // fork 出来的子 conversation 的可见历史带着祖先那一段；run 都在自己名下的 entry 里。
    query.min = conversation
        .parent
        .map(|parent| komo_kernel::durable::EntryId::new(parent.at.get() + 1));
    if after > 0 {
        query.min = Some(komo_kernel::durable::EntryId::new(after + 1));
    }
    let mut entries = Vec::new();
    let mut cursor: Option<Cursor> = None;
    loop {
        let page = storage
            .scan_entries(&query, SCAN_PAGE, cursor.as_ref())
            .await
            .map_err(io)?;
        entries.extend(page.items);
        match page.next {
            Some(next) => cursor = Some(next),
            None => break,
        }
    }

    Ok(ConversationLog {
        conversation,
        entries,
        submissions,
    })
}

/// 一个 Session 的旧事件（按 `seq` 升序）与各 conversation 的原始记录。
async fn load_session(
    storage: &dyn Storage,
    session: &str,
) -> Result<(Vec<Event>, Vec<ConversationLog>), StoreError> {
    let mut events = Vec::new();
    let mut logs = Vec::new();
    for conversation in session_conversations(storage, session).await? {
        let submissions = conversation_submissions(storage, conversation.id, 0).await?;
        let log = load_conversation(storage, conversation, submissions, 0).await?;
        let mut mine = legacy_events(session, &log.entries, &log.submissions);
        adapt_for_extraction(&mut mine);
        events.extend(mine);
        logs.push(log);
    }
    // 稳定排序：同 seq 的合成事件留在它挂靠的 `RunAccepted` 后面。
    events.sort_by_key(|event| event.seq);
    Ok((events, logs))
}

// ------------------------------------------------------------------ SessionEvents

/// 新存储上的 [`SessionEvents`]。
pub struct DurableSessionEvents {
    storage: Arc<dyn Storage>,
}

impl DurableSessionEvents {
    pub fn new(storage: Arc<dyn Storage>) -> Self {
        DurableSessionEvents { storage }
    }
}

impl std::fmt::Debug for DurableSessionEvents {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DurableSessionEvents")
            .finish_non_exhaustive()
    }
}

#[async_trait]
impl SessionEvents for DurableSessionEvents {
    async fn events_of(&self, session: &SessionId) -> Result<Vec<Event>, StoreError> {
        let (events, _) = load_session(&*self.storage, session.as_str()).await?;
        Ok(events)
    }
}

// ------------------------------------------------------------------ komo.memory_cursor

pub const CURSOR_DOC_KIND: &str = "komo.memory_cursor";
pub const CURSOR_DOC_VERSION: u32 = 1;

/// 一条 run 的处理进度。只记**不是"全新"**的：没有这一项 = pending + 游标 0。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunCursor {
    pub work: MemoryWork,
    /// 处理到哪条 `Seq`（只进不退）。
    pub cursor: u64,
}

/// conversation 级 document：这个 conversation 里各 run 的记忆处理进度，键是 `RunId`。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CursorDoc {
    #[serde(default)]
    pub runs: BTreeMap<String, RunCursor>,
    /// 全批成功时最后一条已结算记录。旧库从头补扫，用 runs 去重。
    #[serde(default)]
    pub through: u64,
}

pub fn cursor_address(conversation: ConversationId) -> DocumentAddress {
    DocumentAddress {
        kind: CURSOR_DOC_KIND.to_owned(),
        scope: DocumentScope::Conversation { conversation },
        key: None,
    }
}

/// 已提交的游标 document（没有或读不出 = 空）。
pub async fn read_cursor_doc(storage: &dyn Storage, conversation: ConversationId) -> CursorDoc {
    match storage.find_document(&cursor_address(conversation)).await {
        Ok(Some(record)) => serde_json::from_value(record.value).unwrap_or_default(),
        _ => CursorDoc::default(),
    }
}

// ------------------------------------------------------------------ MemoryWorkLog

pub type MemoryModes = Arc<dyn Fn(Option<&str>) -> InputMemory + Send + Sync>;

#[derive(Default)]
struct Queue {
    initialized: bool,
    ready: VecDeque<String>,
    queued: HashSet<String>,
    waiting: HashMap<String, jiff::Timestamp>,
    after: HashMap<ConversationId, u64>,
    active: HashMap<String, Claim>,
    retries: HashMap<String, (u32, jiff::Timestamp)>,
}

struct Claim {
    runs: HashSet<RunId>,
    through: HashMap<ConversationId, u64>,
    failed: bool,
}

impl Queue {
    fn enqueue(&mut self, id: String) {
        self.waiting.remove(&id);
        if self.queued.insert(id.clone()) {
            self.ready.push_back(id);
        }
    }

    fn retry(&mut self, id: &str, now: jiff::Timestamp) {
        let count = self.retries.get(id).map_or(1, |(n, _)| (*n + 1).min(6));
        self.retries.insert(
            id.to_owned(),
            (count, now + jiff::SignedDuration::from_secs(30 << count)),
        );
    }

    fn release(&mut self, id: &str, now: jiff::Timestamp) {
        let Some(claim) = self.active.remove(id) else {
            return;
        };
        if claim.failed || !claim.runs.is_empty() {
            self.retry(id, now);
        } else {
            self.after.extend(claim.through);
            self.retries.remove(id);
        }
    }
}

#[derive(Default)]
struct Dirty {
    conversations: HashSet<ConversationId>,
    sessions: HashSet<String>,
}

pub struct DurableMemoryWork {
    storage: Arc<dyn Storage>,
    engine: Arc<Engine>,
    clock: Arc<dyn Clock>,
    dirty: Arc<Mutex<Dirty>>,
    subscription: OnceLock<Subscription>,
    queue: Mutex<Queue>,
    claiming: tokio::sync::Mutex<()>,
}

impl Drop for DurableMemoryWork {
    fn drop(&mut self) {
        if let Some(subscription) = self.subscription.take() {
            subscription.dispose();
        }
    }
}

impl std::fmt::Debug for DurableMemoryWork {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DurableMemoryWork").finish_non_exhaustive()
    }
}

impl DurableMemoryWork {
    pub fn new(
        storage: Arc<dyn Storage>,
        engine: Arc<Engine>,
        clock: Arc<dyn Clock>,
        modes: MemoryModes,
    ) -> Self {
        engine.line().set_memory_modes(modes);
        Self {
            storage,
            engine,
            clock,
            dirty: Default::default(),
            subscription: OnceLock::new(),
            queue: Default::default(),
            claiming: Default::default(),
        }
    }

    fn queue(&self) -> std::sync::MutexGuard<'_, Queue> {
        self.queue.lock().expect("记忆队列")
    }

    async fn refresh(&self) -> Result<(), StoreError> {
        if !self.queue().initialized {
            // 没配置记忆后端时不会领取，也无需积累变更。先订阅再补扫，避免漏掉并发提交。
            self.subscription.get_or_init(|| {
                let changes = self.dirty.clone();
                self.engine.line().subscribe_commits(move |p| {
                    let mut changed = changes.lock().expect("记忆变更");
                    for write in &p.writes {
                        match write {
                            StorageWrite::Submission(s)
                                if matches!(s.kind, SubmissionKind::Input { .. }) =>
                            {
                                changed.conversations.insert(s.conversation);
                            }
                            StorageWrite::Session(s) if s.lifecycle == SessionLifecycle::Active => {
                                changed.sessions.insert(s.id.clone());
                            }
                            _ => {}
                        }
                    }
                })
            });
            let mut cursor = None;
            loop {
                let page = self
                    .storage
                    .scan_sessions(
                        &SessionQuery {
                            lifecycle: Some(SessionLifecycle::Active),
                            order: Some(ScanOrder::Ascending),
                            ..Default::default()
                        },
                        SCAN_PAGE,
                        cursor.as_ref(),
                    )
                    .await
                    .map_err(io)?;
                for session in page.items {
                    self.queue().enqueue(session.id);
                }
                cursor = page.next;
                if cursor.is_none() {
                    break;
                }
            }
        }
        let dirty = std::mem::take(&mut *self.dirty.lock().expect("记忆变更"));
        // 中途取消或读失败时下次重扫，避免丢掉已取走的通知。
        self.queue().initialized = false;
        for id in dirty.sessions {
            self.queue().enqueue(id);
        }
        for conversation in dirty.conversations {
            if let Some(id) = self
                .storage
                .conversation(conversation)
                .await
                .map_err(io)?
                .and_then(|c| c.session)
            {
                self.queue().enqueue(id);
            }
        }
        self.queue().initialized = true;
        Ok(())
    }

    /// 一条 run 此刻的处理进度（给测试与诊断读；没有记录 = pending、游标 0）。
    pub async fn progress(&self, run: &RunId) -> Result<RunCursor, StoreError> {
        let submission = self.submission_of(run).await?;
        let doc = read_cursor_doc(&*self.storage, submission.conversation).await;
        Ok(doc.runs.get(run.as_str()).copied().unwrap_or(RunCursor {
            work: MemoryWork::Pending,
            cursor: 0,
        }))
    }

    async fn submission_of(&self, run: &RunId) -> Result<SubmissionRecord, StoreError> {
        let not_found = || StoreError::NotFound {
            what: format!("run {run}"),
        };
        let id = legacy_ids::submission_of(run).ok_or_else(not_found)?;
        self.storage
            .submission(id)
            .await
            .map_err(io)?
            .ok_or_else(not_found)
    }
}

/// 终态事件 → 这条 run 的状态。
fn terminal_state(payload: &EventPayload) -> Option<RunState> {
    match payload {
        EventPayload::RunCompleted(_) => Some(RunState::Completed),
        EventPayload::RunFailed(_) => Some(RunState::Failed),
        EventPayload::RunCancelled(_) => Some(RunState::Cancelled),
        _ => None,
    }
}

fn store_kind(kind: DurableSessionKind) -> SessionKind {
    match kind {
        DurableSessionKind::Main => SessionKind::Main,
        DurableSessionKind::Task => SessionKind::Task,
        // cron 会话在记忆这一层与普通会话一样；它的 run 靠来源（`PlanSource::Cron`）跳过。
        DurableSessionKind::Normal | DurableSessionKind::Cron => SessionKind::Normal,
    }
}

#[async_trait]
impl MemoryWorkLog for DurableMemoryWork {
    async fn claim(
        &self,
        idle: jiff::SignedDuration,
        limit: usize,
    ) -> Result<Vec<MemoryBatch>, StoreError> {
        let now = self.clock.now();

        let _guard = self.claiming.lock().await;
        self.refresh().await?;
        let mut out = Vec::new();
        let count = self.queue().ready.len();
        for _ in 0..count {
            if out.len() >= limit {
                break;
            }
            let id = {
                let mut q = self.queue();
                let id = q.ready.pop_front().expect("已排队");
                q.ready.push_back(id.clone());
                if q.active.contains_key(&id)
                    || q.waiting.get(&id).is_some_and(|end| now - *end < idle)
                    || q.retries.get(&id).is_some_and(|(_, at)| *at > now)
                {
                    continue;
                }
                id
            };
            match self.evaluate(&id, idle, now).await {
                Ok(Some(batch)) => out.push(batch),
                Ok(None) => {
                    let mut q = self.queue();
                    if !q.waiting.contains_key(&id) {
                        q.ready.pop_back();
                        q.queued.remove(&id);
                        q.retries.remove(&id);
                    }
                }
                Err(error) => {
                    self.queue().retry(&id, now);
                    tracing::warn!(%error, session=%id,"记忆领取失败，稍后重试");
                }
            }
        }
        let mut q = self.queue();
        Ok(out
            .into_iter()
            .map(|(batch, through)| {
                q.active.insert(
                    batch.session.to_string(),
                    Claim {
                        runs: batch.items.iter().map(|item| item.run.clone()).collect(),
                        through,
                        failed: false,
                    },
                );
                batch
            })
            .collect())
    }

    fn release(&self, batch: &MemoryBatch) {
        self.queue()
            .release(batch.session.as_str(), self.clock.now());
    }

    async fn finish(&self, run: &RunId, work: MemoryWork, cursor: Seq) -> Result<(), StoreError> {
        let result = self.persist(run, work, cursor).await;
        let mut q = self.queue();
        if let Some(claim) = q.active.values_mut().find(|c| c.runs.contains(run)) {
            claim.failed |= result.is_err() || work == MemoryWork::Pending;
            claim.runs.remove(run);
        }
        result
    }

    async fn requeue_stuck(&self) -> Result<u64, StoreError> {
        let _guard = self.claiming.lock().await;
        let mut q = self.queue();
        let count = q.active.values().map(|c| c.runs.len() as u64).sum();
        *q = Queue::default();
        Ok(count)
    }
}

impl DurableMemoryWork {
    async fn persist(&self, run: &RunId, work: MemoryWork, cursor: Seq) -> Result<(), StoreError> {
        let submission = self.submission_of(run).await?;
        let conversation = submission.conversation;
        let key = run.as_str().to_owned();
        let through = self
            .queue()
            .active
            .values()
            .find(|c| {
                c.runs.len() == 1
                    && c.runs.contains(run)
                    && !c.failed
                    && work != MemoryWork::Pending
            })
            .and_then(|c| c.through.get(&conversation).copied())
            .unwrap_or_default();
        let result = self
            .engine
            .commit(move |tx| {
                Box::pin(async move {
                    let address = cursor_address(conversation);
                    let mut doc: CursorDoc = match tx.document(&address).await? {
                        Some((_, value)) => serde_json::from_value(value)
                            .map_err(|e| super::error::DurableError::rejected(e.to_string()))?,
                        None => CursorDoc::default(),
                    };
                    doc.through = doc.through.max(through);
                    // 游标只进不退。
                    let before = doc.runs.get(&key).map_or(0, |entry| entry.cursor);
                    doc.runs.insert(
                        key,
                        RunCursor {
                            work,
                            cursor: before.max(cursor.0),
                        },
                    );
                    let value = serde_json::to_value(&doc).expect("CursorDoc 可序列化");
                    tx.put_document(address, CURSOR_DOC_VERSION, value).await
                })
            })
            .await;

        result.map_err(|error| StoreError::Other(format!("记忆游标没写下去：{error}")))
    }

    async fn evaluate(
        &self,
        id: &str,
        idle: jiff::SignedDuration,
        now: jiff::Timestamp,
    ) -> Result<Option<(MemoryBatch, HashMap<ConversationId, u64>)>, StoreError> {
        self.queue().waiting.remove(id);
        let Some(session) = self
            .storage
            .session(id)
            .await
            .map_err(io)?
            .filter(|s| s.lifecycle == SessionLifecycle::Active)
        else {
            return Ok(None);
        };
        let mut logs = Vec::new();
        let mut through = HashMap::new();
        let mut docs = HashMap::new();
        let mut events = Vec::new();
        for conversation in session_conversations(&*self.storage, id).await? {
            let cid = conversation.id;
            let doc: CursorDoc = match self
                .storage
                .find_document(&cursor_address(cid))
                .await
                .map_err(io)?
            {
                Some(record) => serde_json::from_value(record.value)
                    .map_err(|e| StoreError::Corrupt(format!("记忆游标：{e}")))?,
                None => CursorDoc::default(),
            };
            let after = self
                .queue()
                .after
                .get(&cid)
                .copied()
                .unwrap_or_default()
                .max(doc.through);
            let submissions = conversation_submissions(&*self.storage, cid, after).await?;
            let mut max = after;
            for sub in &submissions {
                if let SubmissionKind::Input { state } = &sub.kind {
                    if matches!(state, InputState::Queued | InputState::Placed { .. }) {
                        return Ok(None);
                    }
                    max = max.max(sub.id.get());
                }
            }
            if max == after {
                continue;
            }
            let log = load_conversation(&*self.storage, conversation, submissions, after).await?;
            through.insert(cid, max);
            docs.insert(cid, doc);
            let mut mine = legacy_events(id, &log.entries, &log.submissions);
            adapt_for_extraction(&mut mine);
            events.extend(mine);
            logs.push(log);
        }
        events.sort_by_key(|e| e.seq);
        // run → 所在 conversation 与它的第一个输入 submission。
        let mut owner: HashMap<u64, (ConversationId, &SubmissionRecord, &ConversationLog)> =
            HashMap::new();
        for log in &logs {
            for submission in &log.submissions {
                owner.insert(submission.id.get(), (log.conversation.id, submission, log));
            }
        }

        // 被吸收的输入也进宿主窗口，权限不一致时整轮跳过。
        let mut frozen = HashMap::new();
        for log in &logs {
            for sub in &log.submissions {
                frozen.insert(legacy_ids::run_id(sub.id), sub.memory.clone());
            }
        }
        for event in &events {
            if let (Some(run), EventPayload::RunAbsorbed(body)) = (&event.run, &event.payload)
                && frozen.get(run) != frozen.get(&body.into)
            {
                frozen.insert(body.into.clone(), None);
            }
        }
        let mut items: Vec<MemoryWorkItem> = Vec::new();
        let mut last_end: Option<jiff::Timestamp> = None;

        for event in &events {
            let (Some(status), Some(run)) = (terminal_state(&event.payload), &event.run) else {
                continue;
            };

            let Some(id) = legacy_ids::submission_of(run) else {
                continue;
            };
            let Some((conversation, submission, log)) = owner.get(&id.get()) else {
                continue;
            };
            // 只越过本次读到的已结算输入，避免跳过并发受理的新输入。
            through
                .entry(*conversation)
                .and_modify(|after| *after = (*after).max(legacy_ids::record_of(event.seq)));
            last_end = Some(last_end.map_or(event.ts, |seen| seen.max(event.ts)));
            let progress = docs
                .get(conversation)
                .and_then(|doc| doc.runs.get(run.as_str()))
                .copied();
            if matches!(
                progress,
                Some(RunCursor {
                    work: MemoryWork::Done | MemoryWork::Error,
                    ..
                })
            ) {
                continue;
            }

            let from_cron = session.kind == DurableSessionKind::Cron
                || input_entry_kind(log, submission).is_some_and(|kind| kind == "cron.input");
            items.push(MemoryWorkItem {
                run: run.clone(),
                session: SessionId::from_raw(session.id.clone()),
                status,
                source: if from_cron {
                    PlanSource::Cron {
                        job: CronJobId::from_raw("cron"),
                        job_version: 0,
                    }
                } else {
                    PlanSource::Interactive {
                        session: SessionId::from_raw(session.id.clone()),
                    }
                },
                cursor: Seq(progress.map_or(0, |entry| entry.cursor)),
                frozen: frozen.remove(run).flatten(),
            });
        }

        if items.is_empty() {
            self.queue().after.extend(through);
            return Ok(None);
        }
        if let Some(end) = last_end
            && now - end < idle
        {
            self.queue().waiting.insert(id.to_owned(), end);
            return Ok(None);
        }
        Ok(Some((
            MemoryBatch {
                session: SessionId::from_raw(id),
                kind: store_kind(session.kind),
                items,
                events: Some(events),
            },
            through,
        )))
    }
}

/// 一条输入 submission 放置出的 entry 的 kind（还没放置 = `None`）。
fn input_entry_kind<'a>(
    log: &'a ConversationLog,
    submission: &SubmissionRecord,
) -> Option<&'a str> {
    let SubmissionKind::Input { state } = &submission.kind else {
        return None;
    };
    let entry = match state {
        InputState::Placed { entry } | InputState::Done { entry, .. } => Some(*entry),
        InputState::Unanswered { entry, .. } => *entry,
        InputState::Queued => None,
    }?;
    log.entries
        .iter()
        .find(|candidate| candidate.id == entry)
        .map(|entry| entry.kind.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interrupted_claim_retries_without_advancing_the_frontier() {
        let mut q = Queue::default();
        let now = jiff::Timestamp::UNIX_EPOCH;
        let cid = ConversationId::new(1);
        let id = "s";
        q.active.insert(
            id.into(),
            Claim {
                runs: HashSet::from([RunId::from_raw("r")]),
                through: HashMap::from([(cid, 100)]),
                failed: false,
            },
        );
        q.release(id, now);
        assert!(q.active.is_empty());
        assert!(q.after.is_empty());
        assert_eq!(q.retries[id].1 - now, jiff::SignedDuration::from_secs(60));
        q.retry(id, now);
        assert_eq!(q.retries[id].1 - now, jiff::SignedDuration::from_secs(120));
        q.active.insert(
            id.into(),
            Claim {
                runs: HashSet::new(),
                through: HashMap::from([(cid, 100)]),
                failed: false,
            },
        );
        q.release(id, now);
        assert_eq!(q.after[&cid], 100);
        assert!(q.retries.is_empty());
    }
}
