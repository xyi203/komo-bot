//! 一次性定时唤醒（`komo automation create --after|--at`，`docs/lean.md` §6.1–§6.4）。
//!
//! ```text
//! 登记（一次提交）：komo.wakes 里加一条 pending + 建一个 komo.wake 任务
//! komo.wake 任务：rt.sleep_until(due) ─▶ 一次提交：核对仍是 pending → 标 fired → 往会话放一条 wake.fire 输入
//! ```
//!
//! - **登记**是 Session 级 document `komo.wakes`（和后台作业的 `komo.monitors` 同一种，一份）：每条带会话、
//!   到点时刻、备注、谁在哪个 Run 里用哪条命令登记的、状态 `pending → fired | cancelled`。lean.md 写的是
//!   conversation 级；改成一份是因为 `komo automation list` 要跨会话列，一次读完。
//! - **到点**由 durable 任务睡过去：重启后任务从 checkpoint 恢复，重新 `sleep_until`，已过期的立刻触发；
//!   `wake.fire` 的请求键 `wake:{id}` 加上"提交里核对 pending 并标 fired"保证只交回一次。
//! - **取消**（`automation remove`、删会话、任务停下）在一次提交里把 pending 标成 `cancelled`，然后 abort 任务；
//!   任务就算先醒了，提交里看到 `cancelled` 也什么都不放。
//! - **无人值守**：`wake.fire` 起的 Run 不是人打的字，`confirm::UNATTENDED_INPUTS` 里有它。
//! - **限额**（§6.4）：每会话 pending ≤ 20、最短延迟 60 秒、`--at` 最远 30 天；`wake.fire` 起的 Run 里再登记，
//!   每会话 24 小时内 ≤ 48 次。超限的报错写明数量与最早一个 pending 的句柄。

use std::sync::Arc;

use async_trait::async_trait;
use komo_kernel::durable::task::RunningTask;
use komo_kernel::durable::{
    ConversationId, DocumentAddress, DocumentScope, InputState, Storage, SubmissionId,
    SubmissionKind, TaskId,
};
use komo_kernel::types::handle::short_handle;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::Reply;
use crate::durable::error::{DurableError, TaskError};
use crate::durable::harness::generation::GenerationTask;
use crate::durable::harness::hooks::HarnessDeps;
use crate::durable::harness::inbox::{self, QueueModes, SubmissionDraft};
use crate::durable::harness::outcome;
use crate::durable::kind::TaskKind;
use crate::durable::runtime::TaskRuntime;
use crate::durable::tx::{Ownership, TaskOptions, Tx};

pub const WAKES_KIND: &str = "komo.wakes";
const WAKES_VERSION: u32 = 1;
/// 睡到点的任务种类。
pub const AUTOMATION_KIND: &str = "komo.wake";
/// 到点放进会话的输入的 entry kind。
pub const AUTOMATION_FIRE_ENTRY: &str = "wake.fire";

pub const MAX_PENDING: usize = 20;
pub const MIN_DELAY_MS: i64 = 60_000;
pub const MAX_AHEAD_MS: i64 = 30 * 24 * 3_600_000;
/// 唤醒起的 Run 里再登记，一个会话 24 小时内最多几次。
pub const MAX_FROM_AUTOMATION_PER_DAY: usize = 48;
const DAY_MS: i64 = 24 * 3_600_000;
/// 登记里最多留多少条已结束的。
const KEEP_ENDED: usize = 64;

pub fn automations_address() -> DocumentAddress {
    DocumentAddress {
        kind: WAKES_KIND.to_owned(),
        scope: DocumentScope::Session,
        key: None,
    }
}

/// 谁在哪个 Run 里用哪条命令登记的（唤醒抬头要写它：被唤醒时可能已隔多轮甚至压缩过）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutomationOrigin {
    pub run: String,
    pub command: String,
    /// 登记它的那条 Run 本身就是 `wake.fire` 起的：每日限额数这一类。
    #[serde(default)]
    pub by_wake: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "camelCase")]
pub enum AutomationState {
    Pending,
    Fired { at: i64 },
    Cancelled { at: i64 },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutomationRecord {
    /// 睡到点的任务的 ID；句柄是 `short_handle(id)`。
    pub id: u64,
    pub conversation: ConversationId,
    /// 到点时刻（毫秒）。
    pub due: i64,
    pub created_at: i64,
    pub note: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// 挂着哪个 Item（只记 id；Item 摘要等阶段 5 的工作模型接上再进抬头）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<String>,
    pub origin: AutomationOrigin,
    pub state: AutomationState,
}

impl AutomationRecord {
    pub fn handle(&self) -> String {
        short_handle(self.id)
    }

    pub fn is_pending(&self) -> bool {
        self.state == AutomationState::Pending
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct Registry {
    items: Vec<AutomationRecord>,
}

impl Registry {
    fn find_mut(&mut self, id: u64) -> Option<&mut AutomationRecord> {
        self.items.iter_mut().find(|record| record.id == id)
    }

    fn insert(&mut self, record: AutomationRecord) {
        self.items.push(record);
        let mut drop = self
            .items
            .iter()
            .filter(|record| !record.is_pending())
            .count()
            .saturating_sub(KEEP_ENDED);
        self.items.retain(|record| {
            if drop > 0 && !record.is_pending() {
                drop -= 1;
                false
            } else {
                true
            }
        });
    }
}

fn parse(value: Value) -> Result<Registry, DurableError> {
    serde_json::from_value(value)
        .map_err(|e| DurableError::rejected(format!("komo.wakes is malformed: {e}")))
}

async fn load(tx: &mut Tx) -> Result<Registry, DurableError> {
    match tx.document(&automations_address()).await? {
        None => Ok(Registry::default()),
        Some((_, value)) => parse(value),
    }
}

async fn store(tx: &mut Tx, registry: &Registry) -> Result<(), DurableError> {
    let value = serde_json::to_value(registry).expect("Registry 可序列化");
    tx.put_document(automations_address(), WAKES_VERSION, value)
        .await
}

/// 已提交的全部登记（含已结束的最近 64 条），按到点时刻。
pub async fn list(storage: &dyn Storage) -> Result<Vec<AutomationRecord>, DurableError> {
    let mut items = match storage.find_document(&automations_address()).await? {
        None => Vec::new(),
        Some(record) => parse(record.value)?.items,
    };
    items.sort_by_key(|record| (record.due, record.id));
    Ok(items)
}

/// 什么时候到。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutomationWhen {
    /// 现在起多久之后（毫秒）。
    After(i64),
    /// 绝对时刻（毫秒）。
    At(i64),
}

pub struct AutomationRequest {
    pub when: AutomationWhen,
    pub note: String,
    pub title: Option<String>,
    pub item: Option<String>,
    /// 登记它的那条命令（原样记下，抬头里写）。
    pub command: String,
}

fn clock_text(ms: i64) -> String {
    jiff::Timestamp::from_millisecond(ms)
        .map(|at| at.strftime("%m-%d %H:%M UTC").to_string())
        .unwrap_or_else(|_| ms.to_string())
}

/// 到点放进会话的那段正文（`docs/lean.md` §6.3）。`brief` 是挂着的 Item 的摘要（标题、状态、等什么、完成标准、
/// 最近一条评论），由 Gateway 在提交之外读好；没有就只写 Item id。
pub fn fire_text(record: &AutomationRecord, brief: Option<&str>) -> String {
    let mut text = format!(
        "[唤醒 · automation #{} 到点] 登记于 {}（Run {}：{}）",
        record.handle(),
        clock_text(record.created_at),
        record.origin.run,
        record.origin.command
    );
    if let Some(title) = &record.title {
        text.push_str(&format!("\n标题：{title}"));
    }
    if !record.note.trim().is_empty() {
        text.push_str(&format!("\n备注：{}", record.note.trim()));
    }
    if let Some(item) = &record.item {
        match brief {
            Some(brief) => text.push_str(&format!("\n{brief}")),
            None => text.push_str(&format!("\nItem {item}")),
        }
    }
    text.push_str("\n（不值得转告就整段只回 NO_REPLY）");
    text
}

/// 条件等待（Cron 的 `--once`）触发时放进登记会话的输入：同 [`fire_in_tx`] 的 `wake.fire`，`data.wake`
/// 记 Cron job 而不是睡眠任务的 id。
pub fn condition_fire_draft(
    job: &str,
    item: Option<&str>,
    text: String,
    request_id: String,
) -> SubmissionDraft {
    super::wake_input(
        AUTOMATION_FIRE_ENTRY,
        json!({ "wake": { "cron": job, "item": item } }),
        text,
        request_id,
    )
}

/// 登记：校验限额、写登记、建睡到点的任务，同一次提交。调用方已经核对过 Run 与请求键。
pub(super) async fn create(
    tx: &mut Tx,
    task: &AutomationTask,
    conversation: ConversationId,
    run: SubmissionId,
    request: AutomationRequest,
) -> Result<Reply, DurableError> {
    let now = tx.now();
    let due = match request.when {
        AutomationWhen::After(ms) => now + ms,
        AutomationWhen::At(ms) => ms,
    };
    if due < now + MIN_DELAY_MS {
        return Ok(Reply::error(match request.when {
            AutomationWhen::At(_) if due <= now => format!(
                "--at 不能在过去：现在是 {}，要写一个之后的时刻",
                clock_text(now)
            ),
            _ => "最短延迟是 60 秒：更短的事直接在这一轮里等（sleep）".to_owned(),
        }));
    }
    if due > now + MAX_AHEAD_MS {
        return Ok(Reply::error(
            "最远只能登记 30 天以内：更远的事用 --cron 或 --every 建一个重复的 automation",
        ));
    }
    let mut registry = load(tx).await?;
    let pending: Vec<&AutomationRecord> = registry
        .items
        .iter()
        .filter(|record| record.is_pending() && record.conversation == conversation)
        .collect();
    if pending.len() >= MAX_PENDING {
        let earliest = pending
            .iter()
            .min_by_key(|record| (record.due, record.id))
            .map(|record| record.handle())
            .unwrap_or_default();
        return Ok(Reply::error(format!(
            "这个会话已经有 {} 个待触发的 automation（上限 {MAX_PENDING}）：先 komo automation remove {earliest}（最早的一个）或等它触发",
            pending.len()
        )));
    }
    // 这条 Run 是不是 `wake.fire` 起的：读已提交的输入 entry（表读，先于下面第一次表写）。
    let by_wake = match tx.submission(run).await?.map(|record| record.kind) {
        Some(SubmissionKind::Input {
            state: InputState::Placed { entry } | InputState::Done { entry, .. },
        }) => tx
            .entry(entry)
            .await?
            .is_some_and(|entry| entry.kind == AUTOMATION_FIRE_ENTRY),
        _ => false,
    };
    if by_wake {
        let recent: Vec<&AutomationRecord> = registry
            .items
            .iter()
            .filter(|record| {
                record.origin.by_wake
                    && record.conversation == conversation
                    && record.created_at > now - DAY_MS
            })
            .collect();
        if recent.len() >= MAX_FROM_AUTOMATION_PER_DAY {
            let earliest = recent
                .iter()
                .filter(|record| record.is_pending())
                .min_by_key(|record| (record.due, record.id))
                .map(|record| format!("（最早一个待触发的是 {}）", record.handle()))
                .unwrap_or_default();
            return Ok(Reply::error(format!(
                "唤醒起的 Run 里 24 小时内最多再登记 {MAX_FROM_AUTOMATION_PER_DAY} 次，已经 {} 次{earliest}：\
                 这一轮先结束，等用户说话或已有的 automation 触发",
                recent.len()
            )));
        }
    }

    let id = tx
        .create_task(
            task,
            json!({ "due": due }),
            Ownership::Conversation,
            TaskOptions {
                conversation: Some(conversation),
                background: true,
                abandon_on_restart: false,
            },
        )
        .await?
        .get();
    let record = AutomationRecord {
        id,
        conversation,
        due,
        created_at: now,
        note: request.note,
        title: request.title,
        item: request.item,
        origin: AutomationOrigin {
            run: run.to_string(),
            command: request.command,
            by_wake,
        },
        state: AutomationState::Pending,
    };
    let handle = record.handle();
    registry.insert(record);
    store(tx, &registry).await?;
    Ok(Reply::ok(
        format!("已登记 #{handle}（{}）", clock_text(due)),
        json!({ "id": id, "handle": handle, "due": due }),
    ))
}

/// 把 `conversations`（空 = 不限）里 pending 的（给了 `only` 就只这一条）标成 `cancelled`，返回要 abort 的任务。
pub(super) async fn cancel_in_tx(
    tx: &mut Tx,
    only: Option<u64>,
    conversations: Option<&[ConversationId]>,
) -> Result<Vec<TaskId>, DurableError> {
    let mut registry = load(tx).await?;
    let now = tx.now();
    let mut tasks = Vec::new();
    for record in &mut registry.items {
        let wanted = record.is_pending()
            && only.is_none_or(|id| record.id == id)
            && conversations.is_none_or(|list| list.contains(&record.conversation));
        if wanted {
            record.state = AutomationState::Cancelled { at: now };
            tasks.push(TaskId::new(record.id));
        }
    }
    if !tasks.is_empty() {
        store(tx, &registry).await?;
    }
    Ok(tasks)
}

/// 取消之后的登记：给 `remove` 找句柄用。
pub(super) async fn find_in_tx(
    tx: &mut Tx,
    candidates: &[u64],
    conversation: Option<ConversationId>,
) -> Result<Option<AutomationRecord>, DurableError> {
    let registry = load(tx).await?;
    let mut found: Vec<&AutomationRecord> = registry
        .items
        .iter()
        .filter(|record| {
            candidates.contains(&record.id) && conversation.is_none_or(|c| record.conversation == c)
        })
        .collect();
    Ok((found.len() == 1).then(|| found.remove(0).clone()))
}

/// 到点：核对仍是 pending → 标 fired → 往会话放 `wake.fire`。挂它的会话已经在删、或任务已被停下，
/// 只标 fired、不放输入。挂着的 Item 已经结案（`item_closed`）：标 cancelled、不放输入。
async fn fire_in_tx(
    tx: &mut Tx,
    generation: &GenerationTask,
    modes: QueueModes,
    id: u64,
    brief: Option<&str>,
    item_closed: bool,
) -> Result<(), DurableError> {
    let mut registry = load(tx).await?;
    let Some(record) = registry.find_mut(id) else {
        return Ok(());
    };
    if !record.is_pending() {
        return Ok(());
    }
    if item_closed {
        record.state = AutomationState::Cancelled { at: tx.now() };
        store(tx, &registry).await?;
        return Ok(());
    }
    let conversation = record.conversation;
    let present = super::can_wake(tx, conversation).await?;
    record.state = AutomationState::Fired { at: tx.now() };
    let text = fire_text(record, brief);
    let handle = record.handle();
    let item = record.item.clone();
    store(tx, &registry).await?;
    if present {
        let draft = super::wake_input(
            AUTOMATION_FIRE_ENTRY,
            json!({ "wake": { "id": id, "handle": handle, "item": item } }),
            text,
            format!("wake:{id}"),
        );
        inbox::admit(tx, generation, conversation, &draft, modes).await?;
    }
    Ok(())
}

/// 睡到点的任务：`phase = sleep`，只做 `sleep_until` 与那一次提交。
pub struct AutomationTask {
    deps: Arc<HarnessDeps>,
    generation: GenerationTask,
}

impl AutomationTask {
    pub(crate) fn new(deps: Arc<HarnessDeps>, generation: GenerationTask) -> Self {
        Self { deps, generation }
    }
}

#[async_trait]
impl TaskKind for AutomationTask {
    fn name(&self) -> &str {
        AUTOMATION_KIND
    }

    fn initial(&self, _input: &Value) -> Value {
        json!({ "phase": "sleep" })
    }

    async fn run_phase(&self, task: &RunningTask, rt: &TaskRuntime) -> Result<(), TaskError> {
        let id = task.id().get();
        let due = task
            .input()
            .get("due")
            .and_then(Value::as_i64)
            .ok_or_else(|| TaskError::new("komo.wake input has no due"))?;
        rt.sleep_until(due).await?;
        // 挂着 Item 的，到点时读一次 Item 是否结案与摘要（读 aux.db 与评论，不能在提交闭包里 await）；
        // 重启后重放同一次也只是再读一遍，`wake:{id}` 的请求键保证只交回一次。
        let item = match rt.find_document(&automations_address()).await? {
            Some(record) => parse(record.value)?
                .items
                .into_iter()
                .find(|record| record.id == id)
                .and_then(|record| record.item),
            None => None,
        };
        let (brief, item_closed) = match &item {
            Some(item) if self.deps.orchestration.item_closed(item).await => (None, true),
            Some(item) => (self.deps.orchestration.item_brief(item).await, false),
            None => (None, false),
        };
        let generation = self.generation.clone();
        let settings = self.deps.settings();
        let modes = QueueModes {
            steering: settings.steering_mode,
            follow_up: settings.follow_up_mode,
        };
        rt.commit(move |tx, _| {
            Box::pin(async move {
                fire_in_tx(tx, &generation, modes, id, brief.as_deref(), item_closed).await?;
                Ok(Some(outcome::completed(json!({}))))
            })
        })
        .await?;
        Ok(())
    }

    async fn abort(&self, _task: &RunningTask, rt: &TaskRuntime) -> Result<(), TaskError> {
        rt.commit_next(outcome::aborted(None)).await?;
        Ok(())
    }
}
