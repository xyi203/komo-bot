//! `komo monitor start|stop` 在新存储上的**契约**（`docs/monitor.md`）。
//!
//! # 边界：谁做什么
//!
//! | 事 | 归谁 |
//! |---|---|
//! | 起脚本（bash、只读挂载、环境）、进程组、stdout 逐行泵、合批与背压、时限计时、刷屏 / 事件数上限、崩溃遗留进程的核对与终止 | **gateway**（D5）：`OrchestrationHooks::start_monitor` / `stop_monitor` 背后 |
//! | 事件与结束消息变成输入交回会话 | gateway 经 `Harness::submit`（事件，[`event_draft`]）与 [`Harness::finish_monitor`](crate::durable::harness::Harness::finish_monitor)（结束消息，与登记状态同一次提交） |
//! | **登记**：谁挂的、命令、时限、截止时刻、`resume_after_restart`、是否已结束 | **runtime**：Session 级 document `komo.monitors`，和一切别的状态在同一个库、同一条提交线 |
//! | "登记 → 起进程 → 落结果"，命令行重发同一个键只交回第一次的回话 | **runtime**：`Harness::monitor_start`（`api.rs`）与本文件 |
//! | 重启后对账：声明了 `resume_after_restart` 的重挂，其余交回"已中断" | **runtime** 决定、gateway 动手：[`Harness::reconcile_monitors`](crate::durable::harness::Harness::reconcile_monitors) |
//!
//! 这样 gateway 在 D5 要做的只剩"进程这一半"：实现两个钩子、把泵的行变成 `event_draft`、进程结束
//! 时调 `finish_monitor`、启动时调一次 `reconcile_monitors`。**监听的状态不再有第二份真相**
//! （旧的 `runtime/monitors/<id>.json` 与 `runtime/monitors/children/` 里的"登记"里属于
//! 状态的那部分都进了 `komo.monitors`；进程身份——pid / 起来的时刻——仍是 gateway 自己的事，
//! runtime 不碰子进程，因为它不起它们）。
//!
//! # 登记
//!
//! `komo.monitors`（Session 级，一份）：`{ items: [MonitorRecord] }`。`id` 是挂它的工具任务的
//! ID，句柄 `#id`；`state` 是 `starting`（登记了、进程还没确认）→ `running` → `ended{reason}`。
//! 结束的登记留着最近 64 条（"停一个已经结束的"要答得出怎么结束的，旧实现只在内存里记 64 个且
//! 重启就忘，现在跨重启）。
//!
//! # `komo monitor start`
//!
//! ```text
//! 命令 → [登记 starting + 请求键账] → hook.start_monitor(Fresh) → [登记 running] → 回话
//!        （"已开始监听 #id：标题"）
//! ```
//!
//! 起进程是真副作用：登记提交之后、进程起来之前崩溃，重启对账（`reconcile_monitors`）把还是
//! `starting` / `running` 的登记按声明处理：声明了 `resume_after_restart`、剩余时限至少 1 分钟的
//! **重挂**（[`LaunchMode::Resume`]，同一个 id，时限只给剩下的）；其余登记为 `ended{interrupted}`
//! 并交回"已中断"——任意命令不自动重跑（§8.6）。
//!
//! # 停
//!
//! `komo monitor stop`（`DurableCore::stop_monitor`）：先登记 `ended{stopped}`（意图），再
//! `stop_monitor`（幂等）；停掉的监听**不交回**结束消息（是操作者停的）。已经结束的不算失败。

use std::time::Duration;

use komo_kernel::durable::{ConversationId, DocumentAddress, DocumentScope, Storage};
use komo_kernel::types::handle::short_handle;
pub use komo_kernel::types::monitor::MonitorDelivery;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{Env, Reply};
use crate::durable::engine::Engine;
use crate::durable::error::{DurableError, TaskError};
use crate::durable::harness::generation::GenerationTask;
use crate::durable::harness::inbox::{self, QueueModes, SubmissionDraft};
use crate::durable::tx::Tx;

pub const MONITORS_KIND: &str = "komo.monitors";
pub const MONITORS_VERSION: u32 = 1;
/// 交回结束消息的输入的 entry kind。
pub const MONITOR_END_ENTRY: &str = "monitor.end";

/// 请求键是不是监听交回的（事件 `monitor:`、结束消息 `monitor-end:`）：这两类输入不是用户说的话。
pub fn is_monitor_key(key: &str) -> bool {
    key.starts_with("monitor:") || key.starts_with("monitor-end:")
}
/// 交回事件的输入的 entry kind。
pub const MONITOR_EVENT_ENTRY: &str = "monitor.event";
/// 登记里最多留多少条已结束的。
const KEEP_ENDED: usize = 64;
/// 截止前至少还剩这么久才值得重挂（`docs/monitor.md` §5）。
pub const MIN_RESUME: Duration = Duration::from_secs(60);

pub fn monitors_address() -> DocumentAddress {
    DocumentAddress {
        kind: MONITORS_KIND.to_owned(),
        scope: DocumentScope::Session,
        key: None,
    }
}

/// 一个监听走到哪了。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "camelCase")]
pub enum MonitorState {
    /// 登记了，进程还没确认起来。重启后由挂它的那个工具任务接着判，对账不碰。
    Starting,
    Running,
    Ended {
        /// `exit` / `timeout` / `flood` / `limit` / `stopped` / `interrupted` / `start_failed` /
        /// `cancelled`……由结束它的一方定。
        reason: String,
        /// 给模型看的一句话："已结束：脚本退出（exit=0）……"。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
        at: i64,
        /// 脚本自己退出时的退出码（被信号终止、别的原因结束为空）；界面按它出各语言的状态。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        code: Option<i32>,
        /// 结束时组的那条消息（最后的输出、stderr 末尾），截到末尾 [`OUTPUT_CHARS`] 字；
        /// 按 `delivery` 不交回的也记，界面的监听详情看它。旧登记没有。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        output: Option<String>,
        /// 结束消息交回挂它的会话了没有（`delivery` 过滤、会话不在了都是 `false`）。旧登记没有。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        delivered: Option<bool>,
    },
}

/// 登记里结束消息最多留多少字（留末尾）：64 条已结束的都在一份 document 里，不能太大。
pub const OUTPUT_CHARS: usize = 2000;

/// 留 `text` 的末尾 `max` 个字，截过的开头加 `…`。
fn tail_chars(text: &str, max: usize) -> String {
    let count = text.chars().count();
    if count <= max {
        return text.to_owned();
    }
    let mut kept: String = "…".into();
    kept.extend(text.chars().skip(count - max));
    kept
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorRecord {
    /// 挂它的工具任务的 ID；句柄是 `#id`。
    pub id: u64,
    /// 事件与结束消息交回哪个 conversation。
    pub conversation: ConversationId,
    pub title: String,
    pub command: String,
    pub cwd: std::path::PathBuf,
    pub timeout_minutes: u64,
    /// 模型声明脚本只读、重跑无副作用：重启后按原句柄重挂。
    #[serde(default)]
    pub resume_after_restart: bool,
    pub detached: bool,
    /// 到点让出、转到后台的 codemode 脚本（`docs/codemode.md` §5）；`detached` 也为真。重启时 JS
    /// 没法续跑，对账交回已执行的子调用清单。
    #[serde(default)]
    pub script: bool,
    pub delivery: MonitorDelivery,
    /// 登记时刻与截止时刻（`Line` 时钟，毫秒）。
    pub started_at: i64,
    pub deadline: i64,
    pub state: MonitorState,
}

impl MonitorRecord {
    /// 短号（6 位字母数字，`komo_kernel::types::handle`）：回执、事件头、`monitor_stop` 都用它。
    pub fn handle(&self) -> String {
        short_handle(self.id)
    }

    pub fn is_detached(&self) -> bool {
        self.detached
    }

    pub fn is_live(&self) -> bool {
        !matches!(self.state, MonitorState::Ended { .. })
    }
}

/// `start_monitor` 怎么起。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaunchMode {
    /// 第一次：起进程。
    Fresh,
    /// 重挂：同一个 id、同一份命令，时限只给 `remaining`；第一条事件末尾注明中间断过。
    Resume,
}

/// 交给 gateway 的启动说明。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonitorLaunch {
    pub record: MonitorRecord,
    pub mode: LaunchMode,
    /// 离截止还剩多久（毫秒，不为负）。
    pub remaining_ms: i64,
}

// ---------------------------------------------------------------- 登记 document

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct Registry {
    items: Vec<MonitorRecord>,
}

impl Registry {
    fn find_mut(&mut self, id: u64) -> Option<&mut MonitorRecord> {
        self.items.iter_mut().find(|record| record.id == id)
    }

    fn insert(&mut self, record: MonitorRecord) {
        self.items.retain(|existing| existing.id != record.id);
        self.items.push(record);
        let ended = self.items.iter().filter(|r| !r.is_live()).count();
        let mut drop = ended.saturating_sub(KEEP_ENDED);
        self.items.retain(|record| {
            if drop > 0 && !record.is_live() {
                drop -= 1;
                false
            } else {
                true
            }
        });
    }
}

fn parse(mut value: Value) -> Result<Registry, DurableError> {
    // v1 旧登记用零时限区分转后台的 bash，且只有 onExit。
    if let Some(items) = value.get_mut("items").and_then(Value::as_array_mut) {
        for item in items {
            if let Some(fields) = item.as_object_mut() {
                let detached = fields.get("timeoutMinutes").and_then(Value::as_u64) == Some(0);
                fields.entry("detached").or_insert(Value::Bool(detached));
                if !fields.contains_key("delivery") {
                    let exit = detached || fields.get("onExit") == Some(&Value::Bool(true));
                    fields.insert(
                        "delivery".into(),
                        json!(if exit { "exit" } else { "events" }),
                    );
                }
            }
        }
    }
    serde_json::from_value(value)
        .map_err(|e| DurableError::rejected(format!("komo.monitors is malformed: {e}")))
}

async fn load(tx: &mut Tx) -> Result<Registry, DurableError> {
    match tx.document(&monitors_address()).await? {
        None => Ok(Registry::default()),
        Some((_, value)) => parse(value),
    }
}

async fn store(tx: &mut Tx, registry: &Registry) -> Result<(), DurableError> {
    let value = serde_json::to_value(registry).expect("Registry 可序列化");
    tx.put_document(monitors_address(), MONITORS_VERSION, value)
        .await
}

/// 已提交的全部登记（含已结束的最近 64 条）。gateway 启动与测试用。
pub async fn list(storage: &dyn Storage) -> Result<Vec<MonitorRecord>, DurableError> {
    match storage.find_document(&monitors_address()).await? {
        None => Ok(Vec::new()),
        Some(record) => Ok(parse(record.value)?.items),
    }
}

/// 挂在 `conversation` 上、还在跑的监听（任务查进度列出它们）。
pub(super) async fn live_in(
    env: &Env,
    conversation: ConversationId,
) -> Result<Vec<MonitorRecord>, DurableError> {
    let registry = match env.find_document(&monitors_address()).await? {
        None => Registry::default(),
        Some(record) => parse(record.value)?,
    };
    Ok(registry
        .items
        .into_iter()
        .filter(|record| record.is_live() && record.conversation == conversation)
        .collect())
}

/// 只改登记：不绑任务的引擎提交。
async fn mutate<F>(engine: &Engine, change: F) -> Result<(), TaskError>
where
    F: FnOnce(&mut Registry, i64) + Send + 'static,
{
    engine
        .commit(move |tx| {
            Box::pin(async move {
                let mut registry = load(tx).await?;
                change(&mut registry, tx.now());
                store(tx, &registry).await
            })
        })
        .await?;
    Ok(())
}

// ---------------------------------------------------------------- 给 gateway 的交回

/// 一条监听事件的输入：steer，请求键 `monitor:{id}:{suffix}`（`suffix` 是 gateway 自己的"代 + 序号"，
/// 重挂后用新的一代，免得撞上重启前交过的键被吞掉）。
pub fn event_draft(id: u64, title: &str, suffix: &str, text: impl Into<String>) -> SubmissionDraft {
    super::wake_input(
        MONITOR_EVENT_ENTRY,
        json!({ "monitor": { "id": id, "handle": short_handle(id), "title": title } }),
        text,
        format!("monitor:{id}:{suffix}"),
    )
}

pub enum MonitorEnd {
    Exit(Option<i32>),
    Other(String),
}

impl From<&str> for MonitorEnd {
    fn from(reason: &str) -> Self {
        Self::Other(reason.to_owned())
    }
}

/// `komo monitor wait` 当场拿走了结果的结束原因：只登记，不再交回消息。
pub const WAITED: &str = "waited";

impl MonitorEnd {
    fn wakes(&self, delivery: MonitorDelivery) -> bool {
        if matches!(self, Self::Other(reason) if reason == WAITED) {
            return false;
        }
        match delivery {
            MonitorDelivery::Events | MonitorDelivery::Exit => true,
            MonitorDelivery::Failure => !matches!(self, Self::Exit(Some(0))),
            MonitorDelivery::Silent => false,
        }
    }
}

/// 结束一个监听并把消息交回挂它的会话，**同一次提交**：登记 `ended`（只有第一个结束它的人
/// 赢，已经结束的返回 `false`、什么都不写）与输入 `monitor-end:{id}`（steer）。挂它的会话不在了
/// 就只登记。
pub(crate) async fn finish_in_tx(
    tx: &mut Tx,
    generation: &GenerationTask,
    modes: QueueModes,
    id: u64,
    end: MonitorEnd,
    detail: Option<&str>,
    message: String,
) -> Result<bool, DurableError> {
    let mut registry = load(tx).await?;
    let Some(record) = registry.find_mut(id) else {
        return Ok(false);
    };
    if !record.is_live() {
        return Ok(false);
    }
    let (conversation, title) = (record.conversation, record.title.clone());
    // 表读（会话在不在、请求键、head）先于这次提交的第一次表写；登记是 document，不算表写。
    let present = end.wakes(record.delivery) && super::can_wake(tx, conversation).await?;
    let (reason, code) = match &end {
        MonitorEnd::Exit(code) => ("exit", *code),
        MonitorEnd::Other(reason) => (reason.as_str(), None),
    };
    record.state = MonitorState::Ended {
        reason: reason.to_owned(),
        detail: detail.map(str::to_owned),
        at: tx.now(),
        code,
        output: Some(tail_chars(&message, OUTPUT_CHARS)),
        delivered: Some(present),
    };
    store(tx, &registry).await?;
    if present {
        let draft = super::wake_input(
            MONITOR_END_ENTRY,
            json!({ "monitor": { "id": id, "handle": short_handle(id), "title": title, "reason": reason } }),
            message,
            format!("monitor-end:{id}"),
        );
        inbox::admit(tx, generation, conversation, &draft, modes).await?;
    }
    Ok(true)
}

/// 登记一个**不是 `monitor` 工具挂的**监听：`bash` 转后台的命令（`docs/monitor.md` §8）进程由 gateway
/// 接手，之后和监听同一套——`monitor_stop #id` 停得掉、重启时 [`Harness::reconcile_monitors`] 收尾、
/// 结束时 [`finish_in_tx`] 交回一条消息。`id` 取那次 `bash` 调用的工具任务 ID（不会与别的监听撞号），
/// 登记里 `state` 由调用方定（接手成功就是 `Running`）。同一个 `id` 重复登记整条替换。
pub(crate) async fn register_in_tx(tx: &mut Tx, record: MonitorRecord) -> Result<(), DurableError> {
    let mut registry = load(tx).await?;
    registry.insert(record);
    store(tx, &registry).await
}

/// 对账一条监听的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reconciled {
    /// 声明了 `resume_after_restart` 且还有足够的时限：已让 gateway 重挂，登记仍是 `running`。
    Resumed(u64),
    /// 已登记为结束并交回了消息（`reason`：`interrupted` / `timeout`）。
    Ended(u64, String),
}

pub(crate) fn interrupted_message(record: &MonitorRecord, why: &str) -> String {
    format!(
        "[监听 #{}「{}」已结束]\n\n{why}",
        record.handle(),
        record.title
    )
}

// ---------------------------------------------------------------- 工具任务

pub struct Request {
    pub command: String,
    pub title: String,
    pub cwd: std::path::PathBuf,
    pub timeout_minutes: u64,
    pub resume_after_restart: bool,
    pub delivery: MonitorDelivery,
}

/// 登记（`starting`）。`id` 是这次登记的身份：工具路径是工具任务的 ID，命令行路径是新取的编号。
pub(super) async fn register(
    tx: &mut Tx,
    id: u64,
    conversation: ConversationId,
    request: Request,
) -> Result<MonitorRecord, DurableError> {
    let now = tx.now();
    let mut registry = load(tx).await?;
    let record = MonitorRecord {
        id,
        conversation,
        title: request.title,
        command: request.command,
        cwd: request.cwd,
        timeout_minutes: request.timeout_minutes,
        resume_after_restart: request.resume_after_restart,
        detached: false,
        script: false,
        delivery: request.delivery,
        started_at: now,
        deadline: now + request.timeout_minutes as i64 * 60_000,
        state: MonitorState::Starting,
    };
    registry.insert(record.clone());
    store(tx, &registry).await?;
    Ok(record)
}

fn started_reply(record: &MonitorRecord, note: &str) -> Reply {
    let delivery = match record.delivery {
        MonitorDelivery::Exit => {
            format!(
                "进程退出时会以 [监听 #{}「…」已结束] 开头的消息唤醒你一次（中途的输出不交回）。",
                record.handle()
            )
        }
        MonitorDelivery::Failure => "仅在失败或中断时唤醒你。".to_owned(),
        MonitorDelivery::Silent => "只记录结束状态，不唤醒你。".to_owned(),
        MonitorDelivery::Events => {
            format!("事件会以 [监听 #{}…] 开头的消息交回。", record.handle())
        }
    };
    Reply::ok(
        format!(
            "已开始监听 #{}：{}（最长 {} 分钟）。{delivery}{note}",
            record.handle(),
            record.title,
            record.timeout_minutes,
        ),
        json!({
            "id": record.id,
            "handle": record.handle(),
            "title": record.title,
            "conversation": record.conversation,
            "timeout_minutes": record.timeout_minutes,
        }),
    )
}

/// 起进程（效果）并把结果落进登记。登记已经提交（`starting`）之后调。
pub(super) async fn launch(
    env: &Env,
    engine: &Engine,
    record: MonitorRecord,
    mode: LaunchMode,
) -> Result<Reply, TaskError> {
    let now = env.now();
    let launch = MonitorLaunch {
        remaining_ms: (record.deadline - now).max(0),
        record: record.clone(),
        mode,
    };
    let id = record.id;
    match env.hooks().start_monitor(&launch).await {
        Ok(()) => {
            mark_running(engine, id).await?;
            let note = if mode == LaunchMode::Resume {
                "（Gateway 重启过，已按原句柄重挂，时限接着算。）"
            } else {
                ""
            };
            Ok(started_reply(&record, note))
        }
        Err(error) => {
            end_record(engine, id, "start_failed", format!("没有挂上：{error}")).await?;
            Ok(Reply::error(format!("挂不上监听：{error}")))
        }
    }
}

async fn mark_running(engine: &Engine, id: u64) -> Result<(), TaskError> {
    mutate(engine, move |registry, _| {
        if let Some(record) = registry.find_mut(id)
            && record.state == MonitorState::Starting
        {
            record.state = MonitorState::Running;
        }
    })
    .await
}

async fn end_record(
    engine: &Engine,
    id: u64,
    reason: &'static str,
    detail: String,
) -> Result<(), TaskError> {
    mutate(engine, move |registry, now| {
        if let Some(record) = registry.find_mut(id)
            && record.is_live()
        {
            record.state = MonitorState::Ended {
                reason: reason.to_owned(),
                detail: Some(detail),
                at: now,
                code: None,
                output: None,
                delivered: None,
            };
        }
    })
    .await
}

/// 命令行路径：登记已经提交，起进程并落结果。
pub async fn start_via_engine(
    env: &Env,
    engine: &Engine,
    record: MonitorRecord,
) -> Result<Reply, TaskError> {
    launch(env, engine, record, LaunchMode::Fresh).await
}

/// 登记那一次提交里记进请求键账的回话。
pub(super) fn started_reply_for(record: &MonitorRecord) -> Reply {
    started_reply(record, "")
}

/// 命令行重发同一个键：返回第一次的回话，但那次要是没挂上（登记已经结束且没起来），照实说。
pub(super) async fn replayed(engine: &Engine, known: Reply) -> Result<Reply, DurableError> {
    let Some(id) = known.result.get("id").and_then(Value::as_u64) else {
        return Ok(known);
    };
    let records = list(&**engine.line().storage()).await?;
    Ok(match records.iter().find(|record| record.id == id) {
        Some(MonitorRecord {
            state: MonitorState::Ended { reason, detail, .. },
            ..
        }) if matches!(reason.as_str(), "start_failed" | "interrupted") => Reply::error(format!(
            "挂不上监听：{}",
            detail.clone().unwrap_or_else(|| reason.clone())
        )),
        _ => known,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_monitors_keep_their_source_and_delivery_when_rewritten() {
        let legacy = |minutes, exit| {
            json!({
                "id": 1, "conversation": 2, "title": "test", "command": "true", "cwd": ".",
                "timeoutMinutes": minutes, "onExit": exit, "startedAt": 0, "deadline": 0,
                "state": { "status": "running" }
            })
        };
        let registry =
            parse(json!({"items": [legacy(0, false), legacy(10, true), legacy(5, false)]}))
                .unwrap();
        let [bash, exit, events] = registry.items.as_slice() else {
            panic!()
        };
        assert!(bash.is_detached());
        assert!(!bash.script, "老登记没有 script 字段：默认不是转后台的脚本");
        assert_eq!(bash.delivery, MonitorDelivery::Exit);
        assert!(!exit.is_detached());
        assert_eq!(exit.delivery, MonitorDelivery::Exit);
        assert_eq!(events.delivery, MonitorDelivery::Events);
        assert_eq!(parse(json!(registry)).unwrap(), registry);
    }

    #[test]
    fn the_end_message_keeps_its_tail() {
        assert_eq!(tail_chars("abc", 3), "abc");
        assert_eq!(tail_chars("已结束abc", 3), "…abc");
    }
}
