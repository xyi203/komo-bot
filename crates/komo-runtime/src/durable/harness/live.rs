//! `komo.live`（`docs/storage-durable.md` §3.3；pi-durable spec §8.2）：conversation 级的
//! 可变状态，整值替换。
//!
//! ```json
//! {
//!   "run":        { "task": 7, "inputs": [3], "rounds": 2, "tokens": 1840 },
//!   "generation": { "attempt": 1, "message": { …节流提交的部分回复… },
//!                   "retry": { "at": 1761206400000, "error": "…" } },
//!   "tools": [ { "callId": "c1", "name": "read", "taskId": 9, "status": "running",
//!                "replay": "safe", "attempt": 1, "pid": 4242, "pgid": 4242,
//!                "startedAt": 1761206400000,
//!                "output": "…输出尾巴…", "droppedBytes": 0 },
//!              { "callId": "c2", "name": "bash", "status": "done", "entry": 31 } ]
//! }
//! ```
//!
//! - **`run` 在不在就是 conversation 忙不忙**（spec §6）。`task` 是现在对这条 run 负责的
//!   生成任务，`inputs` 是它放置过、收尾时要 settle 的输入 submission（boundary 往里加 steer）。
//!   `rounds` / `tokens` 是这条 run 已经花的轮数与 token——**重启不重置预算**（§8.5），所以
//!   计数落在这里，生成任务交接时带着走。
//! - `generation` 是当前这次请求的展示状态：节流提交的部分回复、重试到点。
//! - `tools` 是当前这一轮的槽位，按调用顺序。槽位**就是意图**（§12.5）：`running` 时带着
//!   重放策略、尝试序号、子进程身份（pid / pgid / 起来的时刻，恢复时的 `probe` 阶段用）与输出尾巴；`done` 时
//!   只剩结果 entry，输出尾巴随结果清掉。
//!
//! - `nestedTools` 是脚本的子调用槽位，带 `parentTaskId`，与顶层共用意图、进度、probe 与收尾；
//!   参数与精确结果留在 `komo.nested`，外层终结时清掉它名下的槽位。
//!
//! 进度写入（部分回复、输出尾巴）只替换这一个 document，经 `Line` 走 `commit_progress`。

use komo_kernel::durable::{
    AssistantMessage, ConversationId, DocumentAddress, DocumentScope, EntryId, StopReason,
    SubmissionId, SubmissionSettlement, TaskId,
};
use komo_kernel::types::model::TokenUsage;
use komo_kernel::types::plan::Replay;
use komo_kernel::types::status::RetryCause;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{entries, inbox};
use crate::durable::error::DurableError;
use crate::durable::tx::Tx;

pub const LIVE_KIND: &str = "komo.live";
pub const LIVE_VERSION: u32 = 1;

pub fn live_address(conversation: ConversationId) -> DocumentAddress {
    DocumentAddress {
        kind: LIVE_KIND.to_owned(),
        scope: DocumentScope::Conversation { conversation },
        key: None,
    }
}

/// 对这条 run 负责的任务与它的输入。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunControl {
    pub task: TaskId,
    pub inputs: Vec<SubmissionId>,
    /// 这条 run 已经跑完的模型轮数（成功的回复）。
    #[serde(default)]
    pub rounds: u32,
    /// 已花的 token（输入 + 输出）。
    #[serde(default)]
    pub tokens: u64,
    #[serde(default)]
    pub usage: TokenUsage,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
    #[serde(default)]
    pub metered_round: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
    /// run 开始的时刻（毫秒）。任务交回时报用时；旧文档没有它，读成 0 就不报。
    #[serde(default)]
    pub started_at: i64,
    /// 连续被截断（带工具调用）的回复数；一轮正常的工具调用就清零。放在这里是为了重启不重置。
    #[serde(default)]
    pub truncations: u32,
    /// 这一串续写里被输出上限截断、已经落账的纯文字回复，按先后。最终回答收尾时把它们的正文
    /// 接在前面（渠道投递、任务交回只读回答那一条 entry）；中间有一轮工具调用就清空。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub continued: Vec<EntryId>,
    /// 主模型用不了，这条 run 已经换到备用模型（`fallback`）。旧文档没有它。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fallback: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RetryLive {
    /// 到点时刻（毫秒）；等额度时是服务端说的恢复时刻，中间的探测不在这里。
    pub at: i64,
    pub error: String,
    /// 哪一类失败；旧数据没有。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cause: Option<RetryCause>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GenerationLive {
    pub attempt: u32,
    /// 节流提交的部分回复（assistant 消息 JSON）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry: Option<RetryLive>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SlotStatus {
    Pending,
    Running,
    Done,
    Failed,
}

/// 一轮里一个调用的槽位。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolSlot {
    pub call_id: String,
    pub name: String,
    /// 还没轮到的调用（顺序组）没有。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<TaskId>,
    pub status: SlotStatus,
    /// 意图里记下的重放策略（计划的 `recovery.replay()`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replay: Option<Replay>,
    /// 当前这次尝试（从 1 数）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt: Option<u32>,
    /// 工具起的子进程（§5 的 `probe` 阶段读）：pid、进程组、起来的时刻（Unix 毫秒）。三者
    /// 一起才够判断"还是不是那个进程"（pid 会被复用）。起了进程之后经节流进度那条路径写入，
    /// 重跑或收尾时清掉。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pgid: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<i64>,
    /// 运行中的输出尾巴（stdout / stderr 按到达次序）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    /// 尾巴之前丢掉的字节数。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dropped_bytes: Option<u64>,
    /// 结果 entry；工具任务 faulted / orphaned 时没有。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry: Option<EntryId>,
}

impl ToolSlot {
    pub fn pending(call_id: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            call_id: call_id.into(),
            name: name.into(),
            task_id: None,
            status: SlotStatus::Pending,
            replay: None,
            attempt: None,
            pid: None,
            pgid: None,
            started_at: None,
            output: None,
            dropped_bytes: None,
            entry: None,
        }
    }

    /// 运行中发布的东西（输出尾巴、子进程身份）：结果 entry 或重跑会替掉它。
    pub fn clear_progress(&mut self) {
        self.pid = None;
        self.pgid = None;
        self.started_at = None;
        self.output = None;
        self.dropped_bytes = None;
    }

    /// 标记完成并清掉运行中的输出；调用方设 `entry`。
    pub fn finish(&mut self) {
        self.status = SlotStatus::Done;
        self.clear_progress();
    }
}

/// 脚本子调用复用普通槽位，只多记归属。参数与精确结果留在 `komo.nested`，不随进度重写。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NestedToolSlot {
    pub parent_task_id: TaskId,
    #[serde(flatten)]
    pub slot: ToolSlot,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<RunControl>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generation: Option<GenerationLive>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools: Option<Vec<ToolSlot>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nested_tools: Option<Vec<NestedToolSlot>>,
    /// 活着的压缩任务，按任务 ID 升序；没有就不写（spec §8.7）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compactions: Option<Vec<CompactionStatus>>,
    /// 最近一次压缩失败（直到有压缩真的产出摘要才清），让客户端在任务结束之后也看得到；
    /// 也是旧实现 `compaction_refused` 的持久形式（`compaction::refused_after`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compaction_failure: Option<CompactionFailure>,
}

/// 一个压缩任务的展示状态：建任务的那笔提交里加，结局提交里（或调度器清理时）移除。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactionStatus {
    pub task: TaskId,
    /// `manual` / `idle` / `threshold` / `overflow`。
    pub reason: String,
    /// 有没有生成在等它：生成自己拥有的那个。
    pub blocking: bool,
    pub attempt: u32,
    /// 摘要请求失败后的持久退避。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry: Option<RetryLive>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactionFailure {
    pub task: TaskId,
    pub reason: String,
    pub error: String,
}

impl LiveState {
    pub fn compaction_status_mut(&mut self, task: TaskId) -> Option<&mut CompactionStatus> {
        self.compactions
            .as_mut()?
            .iter_mut()
            .find(|status| status.task == task)
    }

    pub fn remove_compaction(&mut self, task: TaskId) {
        if let Some(statuses) = self.compactions.as_mut() {
            statuses.retain(|status| status.task != task);
            if statuses.is_empty() {
                self.compactions = None;
            }
        }
    }

    pub fn is_busy(&self) -> bool {
        self.run.is_some()
    }

    pub fn slot_mut(&mut self, task: TaskId) -> Option<&mut ToolSlot> {
        self.tools
            .iter_mut()
            .flatten()
            .chain(
                self.nested_tools
                    .iter_mut()
                    .flatten()
                    .map(|nested| &mut nested.slot),
            )
            .find(|slot| slot.task_id == Some(task))
    }

    pub fn slot(&self, task: TaskId) -> Option<&ToolSlot> {
        self.tools
            .iter()
            .flatten()
            .chain(
                self.nested_tools
                    .iter()
                    .flatten()
                    .map(|nested| &nested.slot),
            )
            .find(|slot| slot.task_id == Some(task))
    }

    /// 外层收尾（包括 fault / orphan）时移除它名下的所有子调用展示。
    pub fn remove_nested(&mut self, parent: TaskId) -> bool {
        let Some(slots) = self.nested_tools.as_mut() else {
            return false;
        };
        let before = slots.len();
        slots.retain(|nested| nested.parent_task_id != parent);
        let changed = before != slots.len();
        if slots.is_empty() {
            self.nested_tools = None;
        }
        changed
    }
}

/// 读 conversation 的 `komo.live`；没有就是空状态。
pub async fn load(tx: &mut Tx, conversation: ConversationId) -> Result<LiveState, DurableError> {
    match tx.document(&live_address(conversation)).await? {
        None => Ok(LiveState::default()),
        Some((_, value)) => serde_json::from_value(value)
            .map_err(|e| DurableError::rejected(format!("komo.live is malformed: {e}"))),
    }
}

/// 整值写回。文档还不存在、状态又是空的就不建。
pub async fn store(
    tx: &mut Tx,
    conversation: ConversationId,
    state: &LiveState,
) -> Result<(), DurableError> {
    let address = live_address(conversation);
    if *state == LiveState::default() && tx.document(&address).await?.is_none() {
        return Ok(());
    }
    let value = serde_json::to_value(state).expect("LiveState 可序列化");
    tx.put_document(address, LIVE_VERSION, value).await
}

/// 结束 `task` 负责的 run：把它的每个输入 settle，移除 `run`。**总是**一并清掉
/// `generation` 与 `tools`——它们的展示属于正在结束的 run。
/// 返回结束掉的 run（不是 `task` 负责的就是 `None`），收尾要往外交回结果的人要用它的输入。
pub async fn end_run(
    tx: &mut Tx,
    live: &mut LiveState,
    task: TaskId,
    settlement: &SubmissionSettlement,
) -> Result<Option<RunControl>, DurableError> {
    let mut ended = None;
    if live.run.as_ref().is_some_and(|run| run.task == task) {
        let run = live.run.take().expect("刚判过它在");
        for id in &run.inputs {
            inbox::settle(tx, *id, settlement).await?;
        }
        ended = Some(run);
    }
    live.generation = None;
    live.tools = None;
    live.nested_tools = None;
    Ok(ended)
}

/// 把 `live.generation.message` 里已提交的部分回复转成一条 `aborted` 的 assistant entry
/// （spec §8.3：中断、取消、fault、orphan 都这样处理）。调用方随后替换或移除 `generation`。
pub async fn convert_partial(
    tx: &mut Tx,
    conversation: ConversationId,
    live: &mut LiveState,
) -> Result<(), DurableError> {
    let Some(partial) = live
        .generation
        .as_mut()
        .and_then(|generation| generation.message.take())
    else {
        return Ok(());
    };
    // 读不懂的部分回复丢掉：它只是展示。
    let Ok(mut message) = serde_json::from_value::<AssistantMessage>(partial) else {
        return Ok(());
    };
    message.stop_reason = StopReason::Aborted;
    entries::append_assistant(tx, conversation, message).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn documents_written_before_nested_slots_still_decode() {
        let live: LiveState = serde_json::from_value(json!({"tools": [
            {"callId": "c1", "name": "read", "status": "done"}
        ]}))
        .unwrap();
        assert!(live.nested_tools.is_none());
        assert!(
            serde_json::to_value(live)
                .unwrap()
                .get("nestedTools")
                .is_none()
        );
    }

    /// 升级前写下的 run 没有 `fallback`：读成没换过；没换过的也不写这个键。
    #[test]
    fn a_run_written_before_fallback_existed_reads_as_not_switched() {
        let old = serde_json::json!({"run": {"task": 7, "inputs": [3]}});
        let live: LiveState = serde_json::from_value(old).unwrap();
        assert!(!live.run.as_ref().unwrap().fallback);
        let written = serde_json::to_value(live).unwrap();
        assert!(written["run"].get("fallback").is_none());
    }

    #[test]
    fn nested_slots_are_addressable_without_top_level_tools_and_removed_by_owner() {
        let parent = TaskId::new(9);
        let child = TaskId::new(12);
        let mut slot = ToolSlot::pending("m1/c1", "bash");
        slot.task_id = Some(child);
        let mut live = LiveState {
            nested_tools: Some(vec![NestedToolSlot {
                parent_task_id: parent,
                slot,
            }]),
            ..Default::default()
        };
        let json = serde_json::to_value(&live).unwrap();
        assert_eq!(json["nestedTools"][0]["parentTaskId"], 9);
        assert_eq!(json["nestedTools"][0]["callId"], "m1/c1");
        assert!(json["nestedTools"][0].get("arguments").is_none());
        let slot = live.slot_mut(child).unwrap();
        slot.status = SlotStatus::Running;
        slot.pid = Some(4242);
        slot.output = Some("tail".into());
        assert_eq!(live.slot(child).unwrap().pid, Some(4242));
        assert!(!live.remove_nested(TaskId::new(8)));
        assert!(live.remove_nested(parent));
        assert!(live.nested_tools.is_none());
        assert!(live.slot(child).is_none());
    }
}
