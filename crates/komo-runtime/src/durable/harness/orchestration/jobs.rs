//! 后台作业（转后台的 `bash` 命令与让出的 codemode 脚本）的登记与结束交回（`docs/slim.md` §5）。
//!
//! 这里**不是**业务概念：模型只管 Item / Automation / Worker，后台作业是运行时内部的进程托管——
//! `komo bg list|wait|stop` 看它、停它，结束时把结果作为一条消息交回原会话。独立的"持续监听脚本
//! stdout、每行交回会话"的 `komo monitor` 已经删除，业务上的盯法是 Automation + precheck。
//!
//! # 边界：谁做什么
//!
//! | 事 | 归谁 |
//! |---|---|
//! | 进程组、输出落盘、停、停机与重启时遗留进程的核对与终止 | **gateway**（`background::jobs`） |
//! | 结束消息变成输入交回会话 | gateway 经 [`Harness::finish_job`](crate::durable::harness::Harness::finish_job)（结束消息，与登记状态同一次提交） |
//! | **登记**：谁的、命令、是否已结束 | **runtime**：Session 级 document `komo.monitors`（存储名沿用旧名，不迁移数据），和一切别的状态在同一个库、同一条提交线 |
//! | 重启后对账：登记里还在跑的，交回"已中断" | **runtime** 决定、gateway 动手：[`Harness::reconcile_jobs`](crate::durable::harness::Harness::reconcile_jobs) |
//!
//! # 登记
//!
//! `komo.monitors`（Session 级，一份）：`{ items: [BackgroundJob] }`。`id` 是那次 `bash` / `codemode`
//! 调用的工具任务 ID，句柄是它的短号；`state` 是 `running` → `ended{reason}`（旧登记还有 `starting`）。
//! 结束的登记留着最近 64 条（"停一个已经结束的"要答得出怎么结束的）。
//!
//! 存量：旧登记里不是转后台的（`detached: false`，原来的 `komo monitor start`）仍在跑的，
//! [`Harness::reconcile_jobs`](crate::durable::harness::Harness::reconcile_jobs) 直接写成 `ended{removed}`，
//! 不重挂、不交回消息。
//!
//! # 停
//!
//! `komo bg stop`（`DurableCore::stop_job`）：先停进程并等进程组确认退出，再登记 `ended{stopped}`；
//! 停掉的作业**不交回**结束消息（是操作者停的）。已经结束的不算失败。

use komo_kernel::durable::{ConversationId, DocumentAddress, DocumentScope, Storage};
use komo_kernel::types::handle::short_handle;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::Env;
use crate::durable::error::DurableError;
use crate::durable::harness::generation::GenerationTask;
use crate::durable::harness::inbox::{self, QueueModes};
use crate::durable::tx::Tx;

/// 登记 document 的存储名：沿用旧名，免得迁移数据。
pub const JOBS_KIND: &str = "komo.monitors";
pub const JOBS_VERSION: u32 = 1;
/// 交回结束消息的输入的 entry kind（存储名沿用旧名：历史会话里的 entry 就叫这个）。
pub const JOB_END_ENTRY: &str = "monitor.end";
/// 旧监听逐行交回事件的输入 entry kind：已经不再产生，只为历史会话里的这类输入照旧算"不是用户说的话"。
pub const LEGACY_EVENT_ENTRY: &str = "monitor.event";

/// 请求键是不是后台作业交回的（结束消息 `monitor-end:`；旧监听的事件 `monitor:`）：这类输入不是用户说的话。
pub fn is_job_key(key: &str) -> bool {
    key.starts_with("monitor:") || key.starts_with("monitor-end:")
}

/// 登记里最多留多少条已结束的。
const KEEP_ENDED: usize = 64;

pub fn jobs_address() -> DocumentAddress {
    DocumentAddress {
        kind: JOBS_KIND.to_owned(),
        scope: DocumentScope::Session,
        key: None,
    }
}

/// 一个后台作业走到哪了。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "camelCase")]
pub enum JobState {
    /// 旧登记里的"登记了、进程还没确认"。新作业接手成功才登记，直接是 `Running`。
    Starting,
    Running,
    Ended {
        /// `exit` / `stopped` / `interrupted` / `waited` / `removed`……由结束它的一方定。
        reason: String,
        /// 给模型看的一句话："已结束：脚本退出（exit=0）……"。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
        at: i64,
        /// 命令自己退出时的退出码（被信号终止、别的原因结束为空）；界面按它出各语言的状态。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        code: Option<i32>,
        /// 结束时组的那条消息（最后的输出、stderr 末尾），截到末尾 [`OUTPUT_CHARS`] 字；界面的详情看它。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        output: Option<String>,
        /// 结束消息交回原会话了没有（会话不在了是 `false`）。旧登记没有。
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

fn yes() -> bool {
    true
}

/// 转到后台、由 Gateway 托管的一个命令或脚本。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackgroundJob {
    /// 那次调用的工具任务 ID；句柄是它的短号。
    pub id: u64,
    /// 结束消息交回哪个 conversation。
    pub conversation: ConversationId,
    pub title: String,
    pub command: String,
    pub cwd: std::path::PathBuf,
    /// 到点让出、转到后台的 codemode 脚本（`docs/codemode.md` §5）。重启时 JS 没法续跑，对账交回已执行的
    /// 子调用清单。
    #[serde(default)]
    pub script: bool,
    /// 存储里一直写着；只有旧登记里不是转后台的（原来的独立监听）是 `false`，对账时直接移除。
    #[serde(default = "yes")]
    pub detached: bool,
    /// 登记时刻（`Line` 时钟，毫秒）。
    pub started_at: i64,
    pub state: JobState,
}

impl BackgroundJob {
    /// 短号（6 位字母数字，`komo_kernel::types::handle`）：回执、结束消息、`komo bg stop` 都用它。
    pub fn handle(&self) -> String {
        short_handle(self.id)
    }

    pub fn is_live(&self) -> bool {
        !matches!(self.state, JobState::Ended { .. })
    }
}

// ---------------------------------------------------------------- 登记 document

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct Registry {
    items: Vec<BackgroundJob>,
}

impl Registry {
    fn insert(&mut self, record: BackgroundJob) {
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
    // v1 旧登记用零时限区分转后台的 bash。
    if let Some(items) = value.get_mut("items").and_then(Value::as_array_mut) {
        for item in items {
            if let Some(fields) = item.as_object_mut() {
                let detached = fields.get("timeoutMinutes").and_then(Value::as_u64) == Some(0);
                fields.entry("detached").or_insert(Value::Bool(detached));
            }
        }
    }
    serde_json::from_value(value)
        .map_err(|e| DurableError::rejected(format!("komo.monitors is malformed: {e}")))
}

async fn load(tx: &mut Tx) -> Result<Registry, DurableError> {
    match tx.document(&jobs_address()).await? {
        None => Ok(Registry::default()),
        Some((_, value)) => parse(value),
    }
}

async fn store(tx: &mut Tx, registry: &Registry) -> Result<(), DurableError> {
    let value = serde_json::to_value(registry).expect("Registry 可序列化");
    tx.put_document(jobs_address(), JOBS_VERSION, value).await
}

/// 已提交的全部转后台作业登记（含已结束的最近 64 条）。旧登记里已被移除的独立监听不在这里。
pub async fn list(storage: &dyn Storage) -> Result<Vec<BackgroundJob>, DurableError> {
    match storage.find_document(&jobs_address()).await? {
        None => Ok(Vec::new()),
        Some(record) => Ok(parse(record.value)?
            .items
            .into_iter()
            .filter(|job| job.detached)
            .collect()),
    }
}

/// 挂在 `conversation` 上、还在跑的后台作业（任务查进度列出它们）。
pub(super) async fn live_in(
    env: &Env,
    conversation: ConversationId,
) -> Result<Vec<BackgroundJob>, DurableError> {
    let registry = match env.find_document(&jobs_address()).await? {
        None => Registry::default(),
        Some(record) => parse(record.value)?,
    };
    Ok(registry
        .items
        .into_iter()
        .filter(|job| job.detached && job.is_live() && job.conversation == conversation)
        .collect())
}

// ---------------------------------------------------------------- 给 gateway 的交回

pub enum JobEnd {
    Exit(Option<i32>),
    Other(String),
}

impl From<&str> for JobEnd {
    fn from(reason: &str) -> Self {
        Self::Other(reason.to_owned())
    }
}

/// `komo bg wait` 当场拿走了结果的结束原因：只登记，不再交回消息。
pub const WAITED: &str = "waited";

impl JobEnd {
    fn wakes(&self) -> bool {
        !matches!(self, Self::Other(reason) if reason == WAITED)
    }
}

/// 结束一个后台作业并把消息交回挂它的会话，**同一次提交**：登记 `ended`（只有第一个结束它的人
/// 赢，已经结束的返回 `false`、什么都不写）与输入 `monitor-end:{id}`（steer）。挂它的会话不在了
/// 就只登记。
pub(crate) async fn finish_in_tx(
    tx: &mut Tx,
    generation: &GenerationTask,
    modes: QueueModes,
    id: u64,
    end: JobEnd,
    detail: Option<&str>,
    message: String,
) -> Result<bool, DurableError> {
    let mut registry = load(tx).await?;
    let Some(record) = registry.items.iter_mut().find(|job| job.id == id) else {
        return Ok(false);
    };
    if !record.is_live() {
        return Ok(false);
    }
    let (conversation, title) = (record.conversation, record.title.clone());
    // 表读（会话在不在、请求键、head）先于这次提交的第一次表写；登记是 document，不算表写。
    let present = end.wakes() && super::can_wake(tx, conversation).await?;
    let (reason, code) = match &end {
        JobEnd::Exit(code) => ("exit", *code),
        JobEnd::Other(reason) => (reason.as_str(), None),
    };
    record.state = JobState::Ended {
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
            JOB_END_ENTRY,
            json!({ "monitor": { "id": id, "handle": short_handle(id), "title": title, "reason": reason } }),
            message,
            format!("monitor-end:{id}"),
        );
        inbox::admit(tx, generation, conversation, &draft, modes).await?;
    }
    Ok(true)
}

/// 登记一个转后台的作业（`bash` 转后台的命令、让出的 codemode 脚本）：gateway 接手进程之后调。
/// `id` 取那次调用的工具任务 ID，`state` 由调用方定（接手成功就是 `Running`）。同一个 `id` 重复登记整条替换。
pub(crate) async fn register_in_tx(tx: &mut Tx, record: BackgroundJob) -> Result<(), DurableError> {
    let mut registry = load(tx).await?;
    registry.insert(record);
    store(tx, &registry).await
}

/// 启动对账里：旧登记中不是转后台的（原来的独立监听）还在跑的，一次提交全写成 `ended{removed}`，
/// 不交回消息。返回被移除的个数。
pub(crate) async fn retire_removed_monitors(tx: &mut Tx) -> Result<usize, DurableError> {
    let mut registry = load(tx).await?;
    let now = tx.now();
    let mut count = 0;
    for job in registry
        .items
        .iter_mut()
        .filter(|job| !job.detached && job.is_live())
    {
        job.state = JobState::Ended {
            reason: "removed".into(),
            detail: Some("独立监听已经删除，Gateway 启动时移除".into()),
            at: now,
            code: None,
            output: None,
            delivered: Some(false),
        };
        count += 1;
    }
    if count > 0 {
        store(tx, &registry).await?;
    }
    Ok(count)
}

/// 对账一条后台作业的结果：已登记为结束并交回了消息。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reconciled(pub u64, pub String);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_registry_rows_keep_their_source_when_rewritten() {
        let legacy = |minutes| {
            json!({
                "id": 1, "conversation": 2, "title": "test", "command": "true", "cwd": ".",
                "timeoutMinutes": minutes, "onExit": false, "startedAt": 0, "deadline": 0,
                "state": { "status": "running" }
            })
        };
        let registry = parse(json!({"items": [legacy(0), legacy(10)]})).unwrap();
        let [bash, monitor] = registry.items.as_slice() else {
            panic!()
        };
        assert!(bash.detached);
        assert!(!bash.script, "老登记没有 script 字段：默认不是转后台的脚本");
        assert!(!monitor.detached, "有时限的是原来的独立监听，对账时移除");
        assert_eq!(parse(json!(registry)).unwrap(), registry);
    }

    #[test]
    fn the_end_message_keeps_its_tail() {
        assert_eq!(tail_chars("abc", 3), "abc");
        assert_eq!(tail_chars("已结束abc", 3), "…abc");
    }
}
