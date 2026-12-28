//! 编排 `task`（worker）与后台作业在新 harness 上的执行路径（D4c；
//! `docs/storage-durable.md` §4.6、§12.4；pi-durable spec §5.4–§5.5、§7.3 的 subagent 两节）。
//!
//! 这几个工具和别的工具一样是 `komo.tool` 任务，只是 `call` 阶段
//! 在 `Tool::prepare` 之后**不进入通用的 intent → execute**，而是转到这里（`tool.rs` 里就一个
//! 分支）：`Tool::execute` 对这几个工具恒为错误，执行本来就不在工具里。
//!
//! # `task`：owned、background 的子 conversation
//!
//! ```text
//! 工具任务（父 conversation 里的 komo.tool）
//!   └─ 一次提交：
//!        ├─ 锚任务 A（komo.background）   conversation 所有、background，立刻 completed
//!        │     └─ 子 conversation C        所有者是 A；context:"fork" 时 fork(at = 父此刻的最新 entry)
//!        │           ├─ komo.task document  父、标题、model / effort、结果契约
//!        │           ├─ fork 切口处没有结果的调用补一条结果 entry（只在 C 里，不进父）
//!        │           └─ 第一条输入 placed + 起 run（komo.generation）
//!        └─ checkpoint → `orchestrate { reply: "已派出 #C：标题" }`
//!   之后另起一次提交落结果 entry，工具任务 completed
//! ```
//!
//! - **子会话不挡父的 idle，父被取消也不连带它**：锚任务是 background，普通遍历（`wait_for_idle`、
//!   `abort_conversation(.., background: false)`、所有者级联）都停在它前面——与旧规则一致
//!   （`docs/background-tasks.md` 里任务是独立的会话，取消 home 的 Run 不动任务）。A 在子会话
//!   还有活的时候停在 `completing`，子会话安静了才 terminal（spec §5.5）；之后在 C 里继续
//!   （`task_id` 接着做）是 C 自己的普通工作。
//! - **显式取消子任务**走引擎：`Harness::abort_conversation(engine, C)`——直接作用在 C 里，不看
//!   所有者；C 的 run 以 `aborted` 收尾，照常交回一条"没有完成"。
//! - **句柄**是子 conversation 的 ID（十进制，`#12`）：`task_id` 直接解析成 conversation，再核对
//!   它的 `komo.task.parent` 就是调用方，不需要登记表。旧实现的四位 UUID 短号属于 gateway 的
//!   "任务会话"，D5 若要沿用，经 [`OrchestrationHooks`] 之外的映射层处理。
//! - **`task_id` 接着做** = 往 C 里 submit 新输入（不带契约的追问是 steer，在 C 正忙时并进当前
//!   run；带契约的 followUp 排在后面）。`model` / `effort` 写进 `komo.task`，下一次生成的 `prepare`
//!   由 gateway 的 `AgentHooks::setup` 按名字解析。
//! - **任务会话里不能再派任务**：调用方 conversation 自己有 `komo.task` 就拒绝。
//! - **查进度**只读 C 的 `komo.live`、entry 与 `komo.task`，不提交任何东西。
//!
//! 交回结果在 [`report`]：子 run 收尾的**同一次提交**里往父 conversation submit
//! `task-result:{C}:{首个输入}`。
//!
//! # 后台作业
//!
//! 进程与输出落盘属于 gateway；这里只有它需要的**持久契约**：[`jobs`] 里的登记 document、
//! 结束 / 中断消息的原子幂等交回，以及重启后的对账。边界写在 `jobs.rs` 的模块文档里。

pub mod api;
pub mod automation;
pub mod item;
pub mod jobs;
pub mod report;
pub mod task;

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use komo_kernel::durable::task::RunningTask;
use komo_kernel::durable::{
    ConversationId, DocumentAddress, DocumentScope, EntryId, SessionLifecycle, Storage,
    SubmissionId,
};
use komo_kernel::types::delegate::DelegateContract;
use komo_kernel::types::ids::SessionId;
use komo_kernel::types::model::Effort;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub use jobs::{BackgroundJob, JobState};
pub use komo_kernel::traits::JobError;

use komo_kernel::durable::{DocumentRecord, EntryRecord};

use super::generation::GenerationTask;
use super::hooks::HarnessDeps;
use super::inbox::{InputEntry, QueueModes, SubmissionDraft, WhenBusy};
use crate::durable::error::{DurableError, TaskError};
use crate::durable::kind::TaskKind;
use crate::durable::line::Line;
use crate::durable::runtime::TaskRuntime;
use crate::durable::tx::Tx;

/// 锚任务的种类名：background、conversation 所有，持有子 conversation（spec §7.3 的 subagent）。
pub const ANCHOR_KIND: &str = "komo.background";
/// 标记"这是一个后台任务的 conversation"的 document（子 conversation 的）。
pub const TASK_DOC_KIND: &str = "komo.task";
pub const TASK_DOC_VERSION: u32 = 1;
/// 交回到父 conversation 的输入的 entry kind。
pub const TASK_RESULT_ENTRY: &str = "task.result";

/// fork 任务第一条输入的开头（`docs/background-tasks.md` §2b）：紧跟在父的对话与补的结果之后。
/// 放在输入里而不是系统提示里——系统提示是父那份，改一个字缓存就不中。
pub const FORK_NOTICE: &str = "（以上是派你的那个会话到此刻为止的对话。你是从那里分出来的后台任务：\
只做下面这件事。派你的会话同时还在跑，同一个工作目录里的文件可能正在变——不要接着做它没做完的事，\
不要改它正在改的东西，也不要再派任务。中途没有人能回答你：几种做法代价不同时自己选更保守的那种接着做，\
在最后的回复里写明；只在做完、或者真的做不下去（缺权限、缺信息又查不到、任务的前提不成立）时才停，\
你最后的回复会作为那次 task 调用的结果交回给它。最后的回复末行写「状态：完成」；做不下去写\
「状态：受阻：原因」（带结果契约时只给 JSON，不写这一行）。）";

/// 任务的回答没写状态行时，在任务会话里自动续跑的那条输入的 entry kind（`docs/background-tasks.md`
/// §2c）。不带 `komo.` 前缀、`model` 是 user 消息，gateway 认它是输入。
pub const TASK_CONTINUE_ENTRY: &str = "task.continue";

/// 自动续跑那条输入的正文。派它的会话只收到续跑之后的那条回复，所以要的是一份完整的最后回复。
pub(crate) const TASK_CONTINUE_PROMPT: &str = "（这条是 komo 自动发的，不是派你的会话。）你上一条回复的末行\
没有写「状态：完成」或「状态：受阻：原因」，所以还没交回。没做完就接着做；做完了、或者真的做不下去时，\
重新写一份完整的最后回复——派你的会话只收到这一条，看不到上一条——末行写状态。";

/// 派出这个 fork 的那次调用在 fork 里的结果。
pub(crate) const FORK_CALL_RESULT: &str = "这次调用派出的就是你（fork）。派你的会话在继续它自己的事，你最后的回复会作为这次调用的结果交回给它。";

/// 同一轮里排在派出那次之后、还没执行的调用在 fork 里的结果。
pub(crate) const FORK_LATER_CALL_RESULT: &str =
    "派你的会话在派出你之后才执行这次调用，你看不到它的结果。";

// ---------------------------------------------------------------- 钩子

/// 编排需要 agent / gateway 侧才有的东西。runtime 不依赖 komo-agent，D5 在 gateway 里实现；
/// 没装配的默认值（[`NoOrchestration`]）让 `task` 照常工作（校验放过、契约用一份朴素的说明），
/// 后台作业干净地不可用。
#[async_trait]
pub trait OrchestrationHooks: Send + Sync {
    /// 只给 `effort`（或给了 `effort` 又沿用上一次的模型）时，选定的模型只有 gateway 知道
    /// （Agent 的默认，或那个任务上一条 Run 的）：按它的档位校验。`conversation` 是要跑的那个
    /// conversation（新派是调用方，接着做是子 conversation），`model` 是已知的 alias。
    /// `Err` 的文字给模型看（前面会加"effort 立不住："）。
    async fn check_effort(
        &self,
        _conversation: ConversationId,
        _model: Option<&str>,
        _effort: &Effort,
    ) -> Result<(), String> {
        Ok(())
    }

    /// `task` 带契约时补在任务后面的那一段。默认与 komo-agent 的 `task_contract_block` 同一套
    /// 说法；gateway 应该覆盖成直接调它，免得两处文字漂移。
    fn contract_block(&self, contract: &DelegateContract) -> String {
        format!(
            "（结果契约）最后一条回复只放结果，不调工具、不寒暄：\n一个满足下面 schema 的 JSON 对象\
             （交回之前用同一份校验复验，复验结论随结果一起交回）：\n{}",
            serde_json::to_string_pretty(&contract.schema).unwrap_or_else(|_| "{}".into())
        )
    }

    /// 一次性唤醒到点时，挂着的 Item 的摘要（一段文字：标题、状态、等什么、完成标准、最近一条评论），写进
    /// 唤醒的抬头（`docs/lean.md` §6.3）。读不到（Item 没有了、没装配）返回 `None`，抬头只写 Item id。
    async fn item_brief(&self, _item: &str) -> Option<String> {
        None
    }

    /// 挂着的 Item 已经结案（done / canceled）：一次性唤醒到点时问它，结案了就不叫醒，与重复的
    /// automation 跟着 Item 状态走一致（`docs/slim.md` §4）。读不到（Item 没有了、没装配）算没结案，
    /// 照旧叫醒——安静地不响比多响一次更糟。
    async fn item_closed(&self, _item: &str) -> bool {
        false
    }

    /// 为某个 Item 工作的 worker 交回时（`task.result` 往父会话放之前），由应用写这一次交回在 Item 上的
    /// 记录（komo-app 写 report 评论）。**在 worker 收尾的那次提交闭包内执行**，与 `task.result`、
    /// `komo.task` 的更新同一次提交：返回 `Err` 整次提交回滚，两边都不落。
    ///
    /// 因此实现只许读写 document（`tx.document` / `tx.put_document`），不许等待 I/O，也不许做表读
    /// （这笔提交已经写过 conversation 等表，之后再读会 `ReadAfterWrite`）。需要的会话 ID 等已由
    /// [`WorkerReport`] 带来。幂等靠 `report.key`：同一个键重放不再写第二条。默认什么都不做。
    async fn worker_reported(
        &self,
        _tx: &mut Tx,
        _report: WorkerReport<'_>,
    ) -> Result<(), DurableError> {
        Ok(())
    }

    /// 终止后台作业的进程组并**等进程组确认退出**（有上限，超时升级 SIGKILL）。幂等：已经没有的也算成功。
    async fn stop_job(&self, _id: u64) -> Result<(), JobError> {
        Ok(())
    }

    /// 接手 `bash` 转后台的活子进程与让出的 codemode 脚本的一方（`docs/slim.md` §5；`BashTool` 的
    /// `DetachSlot` 里装它）。gateway 用 [`Harness::register_job`](super::Harness::register_job)
    /// 登记、结束时 `finish_job`。默认没有——`bash` 不转后台。
    fn detacher(&self) -> Option<Arc<dyn komo_tools::tools::detach::Detacher>> {
        None
    }

    /// Gateway 起来、引擎开始调度之后、调 [`Harness::reconcile_jobs`](super::Harness::reconcile_jobs)
    /// **之前**调一次：上一代留下的子进程（还活着的后台作业进程组）要在任何新进程起来之前核对并终止。
    /// 默认什么都不做。
    async fn boot(&self) {}

    /// Gateway 停机、引擎关闭之前调一次：终止自己起的全部进程组，**不**登记结束（登记留着，下一代启动时
    /// 由 `reconcile_jobs` 交回"已中断"）。默认什么都不做。
    async fn shutdown(&self) {}
}

/// 一次 worker 交回要写到 Item 上的东西（[`OrchestrationHooks::worker_reported`]）。
#[derive(Debug, Clone)]
pub struct WorkerReport<'a> {
    /// worker 为之工作的 Item（`komo.task.goals` 的第一个）。
    pub item: &'a str,
    /// worker 的短号（`task:{handle}` 作评论作者）。
    pub handle: &'a str,
    /// worker 自己的 komo Session（评论链到它；旧 `komo.task` 没有则为 `None`）。
    pub session: Option<SessionId>,
    /// 交回的正文（标题、结局、回答与用时）。
    pub body: &'a str,
    /// 去重键：`task-result:{worker conversation}:{首个输入}`，与 `task.result` 的请求键同源。
    pub key: &'a str,
}

/// 什么都没装配。
pub struct NoOrchestration;

#[async_trait]
impl OrchestrationHooks for NoOrchestration {}

// ---------------------------------------------------------------- komo.task document

pub fn task_doc_address(conversation: ConversationId) -> DocumentAddress {
    DocumentAddress {
        kind: TASK_DOC_KIND.to_owned(),
        scope: DocumentScope::Conversation { conversation },
        key: None,
    }
}

/// 一次 run 的收尾记录（查进度读它）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LastRun {
    /// `completed` / `failed` / `cancelled`。
    pub state: String,
    pub ended_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub final_message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// 回答末行的状态：`done` / `blocked` / `unstated`（与 `task.result` 的 `data.status` 同一套词；
    /// 带结果契约的回答不看状态行，记成 `done`，与交回的标题"已完成"一致）。失败 / 取消没有。
    /// 任务清单读它认"受阻"。附加字段：旧 document 没有，读成 `None`，清单按"没说做完"显示。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    /// 这条 run 的工具调用轮数（与交回标题里的数字同源）。旧 document 没有。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rounds: Option<u32>,
}

/// 子 conversation 的 `komo.task`：它是谁派的、叫什么、用哪个模型、哪些输入带结果契约。
///
/// gateway 的 `AgentHooks::setup` 读它：`model` / `effort` 是 alias 名字，按当前配置解析；
/// `fork` 的任务沿用 `parent` 的模型与 effort 并用 `parent` 当提示缓存的路由键；有这份
/// document 的 fresh 任务不该有 `task`。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskDoc {
    pub parent: ConversationId,
    /// 持有这个 conversation 的锚任务。
    pub anchor: komo_kernel::durable::TaskId,
    pub title: String,
    #[serde(default)]
    pub fork: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<Effort>,
    /// 带结果契约的输入：key 是 submission ID。run 收尾时按它的首个输入取出复验。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub contracts: BTreeMap<String, DelegateContract>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run: Option<LastRun>,
    /// 最近一次自动续跑放进去的输入（`docs/background-tasks.md` §2c）。以它开头的 run 没写
    /// 状态行也照样交回：每条派出 / 追问的输入最多续跑一次。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub continued: Option<SubmissionId>,
    /// 任务被停下之后记在这里（`DurableCore::stop_task`）：[`inbox::admit`](super::inbox::admit) 与监听的
    /// 结束交回看它，收件箱里排着的、以及在途晚到的监听事件 / 结束消息一律丢弃、不起轮次，也不再自动续跑。
    /// 附加字段：旧 document 没有，读成 `false`。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stopped: bool,
    /// 这个任务带着的目标 id：表示"这件事是为这些目标做的"，
    /// 只用来找回与显示（任务清单、`task.list` 的过滤、`goal.list` 的计数）。由任务自己用 `komo` 的 `goal.attach` / `goal.detach` 增减，按挂上的先后、
    /// 不重复。目标完成或放弃时这里的键**原样留着**：历史关联仍有意义，所以不做级联清理，目标被删了也不回头改。
    /// 附加字段：旧 document 没有，读成空。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub goals: Vec<String>,
    /// `--worktree`：这个任务的工作目录（它自己的 git worktree）；解析 workspace 时优先于 Agent 的
    /// （`docs/lean.md` §7.5）。附加字段：旧 document 没有，读成 `None`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workdir: Option<String>,
    /// 这个任务自己的 komo Session（派出时就定了）。收尾的那笔提交已经写过它的 conversation，
    /// 表读不许排在表写之后（`ReadAfterWrite`），所以交回时 Item 的 report 评论要链到它，只能从这里取。
    /// 附加字段：旧 document 没有，读成 `None`（评论就不带会话链接）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    /// `komo worker start --keep`：交回后留几秒再自动归档（0 = 不自动归档）；没有就按
    /// `[execution] worker_retention_days`（`docs/web.md` §21）。附加字段：旧 document 没有，读成 `None`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keep_secs: Option<u64>,
    /// `komo worker start --secret`：准这个任务用的保险库密钥的名字（`docs/vault.md` §3）。只有名字，值不落库。
    /// 附加字段：旧 document 没有，读成空。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub secrets: Vec<String>,
}

/// 提交里读 `komo.task`（document 读，不是表读：排在表写之后也行）。
pub async fn load_task_doc(
    tx: &mut Tx,
    conversation: ConversationId,
) -> Result<Option<TaskDoc>, DurableError> {
    match tx.document(&task_doc_address(conversation)).await? {
        None => Ok(None),
        Some((_, value)) => serde_json::from_value(value)
            .map(Some)
            .map_err(|e| DurableError::rejected(format!("komo.task is malformed: {e}"))),
    }
}

/// 没有登记 Session 的会话也能接收事件，但删除中的会话和已停止的任务不能被重新唤醒。
async fn can_wake(tx: &mut Tx, conversation: ConversationId) -> Result<bool, DurableError> {
    let Some(record) = tx.conversation(conversation).await? else {
        return Ok(false);
    };
    if let Some(session) = record.session.as_deref()
        && tx
            .session(session)
            .await?
            .is_some_and(|row| row.lifecycle != SessionLifecycle::Active)
    {
        return Ok(false);
    }
    Ok(!is_stopped(tx, conversation).await?)
}

fn wake_input(
    kind: &str,
    data: Value,
    text: impl Into<String>,
    request_id: String,
) -> SubmissionDraft {
    // 用户答复单独起一轮，避免沿用当前 Run 的无人值守身份。
    let when_busy = if kind == item::ITEM_ANSWER_ENTRY {
        WhenBusy::FollowUp
    } else {
        WhenBusy::Steer
    };
    SubmissionDraft::Input {
        content: komo_kernel::durable::Content::Text(text.into()),
        entry: Some(InputEntry::new(kind, Some(data))),
        request_id: Some(request_id),
        internal: true,
        when_busy,
    }
}

/// 这个 conversation 是不是已被停下的任务（`komo.task.stopped`）。
pub async fn is_stopped(tx: &mut Tx, conversation: ConversationId) -> Result<bool, DurableError> {
    Ok(load_task_doc(tx, conversation)
        .await?
        .is_some_and(|doc| doc.stopped))
}

pub async fn store_task_doc(
    tx: &mut Tx,
    conversation: ConversationId,
    doc: &TaskDoc,
) -> Result<(), DurableError> {
    let value = serde_json::to_value(doc).expect("TaskDoc 可序列化");
    tx.put_document(task_doc_address(conversation), TASK_DOC_VERSION, value)
        .await
}

/// 已提交的 `komo.task`（读不经过线）。gateway 的钩子、测试的替身用。
pub async fn task_doc(
    storage: &dyn Storage,
    conversation: ConversationId,
) -> Result<Option<TaskDoc>, DurableError> {
    match storage
        .find_document(&task_doc_address(conversation))
        .await?
    {
        None => Ok(None),
        Some(record) => serde_json::from_value(record.value)
            .map(Some)
            .map_err(|e| DurableError::rejected(format!("komo.task is malformed: {e}"))),
    }
}

// ---------------------------------------------------------------- 锚任务

/// 锚任务：立刻 completed；子 conversation 有活的普通工作时引擎让它停在 `completing`。
pub struct BackgroundTask;

#[async_trait]
impl TaskKind for BackgroundTask {
    fn name(&self) -> &str {
        ANCHOR_KIND
    }

    fn initial(&self, _input: &Value) -> Value {
        json!({ "phase": "anchor" })
    }

    async fn run_phase(&self, _task: &RunningTask, rt: &TaskRuntime) -> Result<(), TaskError> {
        rt.commit_next(super::outcome::completed(json!({}))).await?;
        Ok(())
    }

    async fn abort(&self, _task: &RunningTask, rt: &TaskRuntime) -> Result<(), TaskError> {
        rt.commit_next(super::outcome::aborted(None)).await?;
        Ok(())
    }
}

// ---------------------------------------------------------------- 回话

/// 一次编排命令的结论：给模型的一句话。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Reply {
    pub text: String,
    #[serde(default)]
    pub is_error: bool,
    #[serde(default)]
    pub result: Value,
}

impl Reply {
    pub fn ok(text: impl Into<String>, result: Value) -> Self {
        Self {
            text: text.into(),
            is_error: false,
            result,
        }
    }

    pub fn error(text: impl Into<String>) -> Self {
        let text = text.into();
        Self {
            result: json!({ "error": text }),
            text,
            is_error: true,
        }
    }
}

/// 编排入口手里的东西：钩子、受理输入用的 generation、读已提交状态的线。HTTP 路径
/// （`Harness::worker_*`）装配一份。
#[derive(Clone)]
pub struct Env {
    deps: Arc<HarnessDeps>,
    generation: GenerationTask,
    line: Line,
}

/// 谁在调。`conversation` 是调用方的 conversation（派出去的任务、挂的监听都算它的）。
#[derive(Debug, Clone)]
pub struct Caller {
    pub conversation: ConversationId,
    /// 发起这次调用的 assistant entry；只有 `fork` 要它。工具路径知道，CLI 不知道（从最新的、
    /// 还有调用没出结果的 assistant 消息里找）。
    pub assistant: Option<EntryId>,
    /// 这次调用在 assistant 消息里的调用 id；不知道时按第一个还没出结果的调用算。
    pub call: Option<String>,
}

impl Env {
    pub(crate) fn new(deps: Arc<HarnessDeps>, generation: GenerationTask, line: Line) -> Self {
        Self {
            deps,
            generation,
            line,
        }
    }

    pub fn hooks(&self) -> &dyn OrchestrationHooks {
        &*self.deps.orchestration
    }

    pub fn modes(&self) -> QueueModes {
        let settings = self.deps.settings();
        QueueModes {
            steering: settings.steering_mode,
            follow_up: settings.follow_up_mode,
        }
    }

    pub fn now(&self) -> i64 {
        self.line.now_ms()
    }

    pub async fn find_document(
        &self,
        address: &DocumentAddress,
    ) -> Result<Option<DocumentRecord>, DurableError> {
        let storage = self.line.storage().clone();
        let address = address.clone();
        self.line
            .read_on_line(move || {
                Box::pin(async move { Ok(storage.find_document(&address).await?) })
            })
            .await
    }

    /// 这个 conversation 属于的 komo Session 行；不属于任何 Session（或行不在）就是 `None`。只读，
    /// 认不出短号时用来说清它到底是什么。
    pub async fn session_of(
        &self,
        conversation: ConversationId,
    ) -> Result<Option<komo_kernel::durable::SessionRecord>, DurableError> {
        let storage = self.line.storage().clone();
        self.line
            .read_on_line(move || {
                Box::pin(async move {
                    let Some(session) = storage
                        .conversation(conversation)
                        .await?
                        .and_then(|record| record.session)
                    else {
                        return Ok(None);
                    };
                    Ok(storage.session(&session).await?)
                })
            })
            .await
    }

    /// 最新可见 entry，只读一条。
    pub async fn latest_entry(
        &self,
        conversation: ConversationId,
    ) -> Result<Option<EntryRecord>, DurableError> {
        Ok(self.recent_entries(conversation, 1).await?.pop())
    }

    /// 最新的至多 `n` 条可见 entry，按 ID 升序。
    pub async fn recent_entries(
        &self,
        conversation: ConversationId,
        n: usize,
    ) -> Result<Vec<EntryRecord>, DurableError> {
        use komo_kernel::durable::storage::EntryQuery;
        let storage = self.line.storage().clone();
        let mut items = self
            .line
            .read_on_line(move || {
                Box::pin(async move {
                    Ok(storage
                        .scan_entries(&EntryQuery::new(conversation), n, None)
                        .await?
                        .items)
                })
            })
            .await?;
        items.sort_by_key(|entry| entry.id);
        Ok(items)
    }

    /// 固定上界的不可变范围，线外读。
    pub async fn entries_between(
        &self,
        conversation: ConversationId,
        min: Option<EntryId>,
        tail: EntryId,
    ) -> Result<Vec<EntryRecord>, DurableError> {
        use komo_kernel::durable::storage::EntryQuery;
        use komo_kernel::durable::{Cursor, ScanOrder};
        let query = EntryQuery {
            order: Some(ScanOrder::Ascending),
            min,
            max: Some(tail),
            ..EntryQuery::new(conversation)
        };
        let mut entries = Vec::new();
        let mut cursor: Option<Cursor> = None;
        loop {
            let page = self
                .line
                .storage()
                .scan_entries(&query, 256, cursor.as_ref())
                .await
                .map_err(|error| self.line.settle_error(error.into()))?;
            entries.extend(page.items);
            match page.next {
                Some(next) => cursor = Some(next),
                None => break,
            }
        }
        Ok(entries)
    }

    /// conversation 沿 fork 祖先拼出来的全部已提交 entry，按 ID 升序。
    pub async fn entries(
        &self,
        conversation: ConversationId,
    ) -> Result<Vec<EntryRecord>, DurableError> {
        match self.latest_entry(conversation).await? {
            None => Ok(Vec::new()),
            Some(tail) => self.entries_between(conversation, None, tail.id).await,
        }
    }
}

#[cfg(test)]
mod task_doc_tests {
    use super::*;

    /// 加 `goals` 之前写下的 `komo.task` 没有这一格：读出来是空，且没挂目标的任务写回去也不带它。
    #[test]
    fn an_old_task_document_without_goals_reads_as_empty() {
        let old = serde_json::json!({
            "parent": 1, "anchor": 2, "title": "老任务", "session": "s-1"
        });
        let mut doc: TaskDoc = serde_json::from_value(old).expect("旧 document 读得出来");
        assert!(doc.goals.is_empty());
        assert!(serde_json::to_value(&doc).unwrap().get("goals").is_none());
        doc.goals.push("g-1".into());
        let round: TaskDoc = serde_json::from_value(serde_json::to_value(&doc).unwrap()).unwrap();
        assert_eq!(round.goals, ["g-1"]);
    }
}
