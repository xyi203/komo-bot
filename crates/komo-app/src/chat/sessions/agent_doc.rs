//! `komo.agent` document（conversation 级，gateway 写，`docs/storage-durable-d5.md` §2）。
//!
//! 一个对话 conversation 用哪个 Agent、哪个模型、什么工作目录——钩子 `setup` 每次现读它。
//! 会话内分支 fork 时**同一次提交**把它复制给子 conversation（决定 10）；任务子 conversation
//! 没有它，钩子沿 `komo.task.parent` 回退到父的。

use komo_kernel::durable::{ConversationId, DocumentAddress, DocumentScope, Storage, SubmissionId};
use komo_runtime::durable::harness::{Harness, RunControl, task_doc};
use komo_runtime::durable::{DurableError, Tx};
use serde::{Deserialize, Serialize};

/// document 的种类名。
pub const AGENT_DOC_KIND: &str = "komo.agent";
pub const AGENT_DOC_VERSION: u32 = 1;

/// `{ agent, model?, effort?, workdir?, maxRounds?, source? }`。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentDoc {
    /// Agent 的 ID（`[agents.<id>]`）。
    pub agent: String,
    /// 模型 alias；按**当前**配置解析。没有 = Agent 的默认。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workdir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_rounds: Option<u32>,
    /// 来源（origin；渠道删除前的会话是 `chat:{peer}`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// 换模型时有 Run 在跑：那条 Run 接着用换之前的 model / effort（正在跑的一轮不受影响，
    /// 下一轮起才换）。之后的 Run 用上面的 `model` / `effort`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<PreviousPick>,
}

/// 换之前的 model / effort，给换的那一刻正在跑的 Run 用。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviousPick {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// 那条 Run 的首个输入（`komo.live.run.inputs[0]`）。
    pub run: u64,
}

impl AgentDoc {
    pub fn new(agent: impl Into<String>) -> Self {
        AgentDoc {
            agent: agent.into(),
            ..Default::default()
        }
    }

    /// 首个输入是 `run` 的那条 Run 用的 model / effort（`None` = 不在 Run 里，或问下一轮）：
    /// 换模型时还在跑的那条用换之前的，其余用现在的。
    pub fn pick_for(&self, run: Option<SubmissionId>) -> (Option<&str>, Option<&str>) {
        if let (Some(before), Some(run)) = (&self.before, run)
            && run.get() == before.run
        {
            return (before.model.as_deref(), before.effort.as_deref());
        }
        (self.model.as_deref(), self.effort.as_deref())
    }

    /// 改 sticky 的 model / effort：`None` = 这一项不动，空串 = 回到默认（跟着 bot）。
    /// `running` = 此刻在跑的 Run 的首个输入：有就把换之前的记进 `before`，那条 Run 跑完前不变；
    /// 同一条 Run 里再换，`before` 留着最早的那个（它实际在用的）。返回值有没有变。
    pub fn set_pick(
        &mut self,
        model: Option<&str>,
        effort: Option<&str>,
        running: Option<SubmissionId>,
    ) -> bool {
        let old = (self.model.clone(), self.effort.clone());
        let value = |text: &str| Some(text.trim().to_owned()).filter(|text| !text.is_empty());
        if let Some(model) = model {
            self.model = value(model);
        }
        if let Some(effort) = effort {
            self.effort = value(effort);
        }
        if (self.model.clone(), self.effort.clone()) == old {
            return false;
        }
        match running {
            Some(run) if self.before.as_ref().is_some_and(|b| b.run == run.get()) => {}
            Some(run) => {
                self.before = Some(PreviousPick {
                    model: old.0,
                    effort: old.1,
                    run: run.get(),
                })
            }
            None => self.before = None,
        }
        true
    }
}

/// 要给 `conversation` 写 `komo.agent` 时的底稿（读已提交状态）：自己的；任务会话没有自己的就抄
/// 父的（Agent、工作目录、来源照旧），但不带父的 model / effort——任务的模型由 `komo.task` 定，
/// 这里只写用户对这个会话的显式选择；都没有就是 `fallback_agent` 的空白。
pub async fn base(
    storage: &dyn Storage,
    conversation: ConversationId,
    fallback_agent: &str,
) -> Result<AgentDoc, DurableError> {
    if let Some(doc) = read(storage, conversation).await? {
        return Ok(doc);
    }
    if let Some(task) = task_doc(storage, conversation).await?
        && let Some(parent) = read(storage, task.parent).await?
    {
        return Ok(AgentDoc {
            model: None,
            effort: None,
            before: None,
            ..parent
        });
    }
    Ok(AgentDoc::new(fallback_agent))
}

/// `conversation` 此刻在跑的 Run 的首个输入（没有 Run 是 `None`）。
pub async fn running(
    storage: &dyn Storage,
    conversation: ConversationId,
) -> Result<Option<SubmissionId>, DurableError> {
    Ok(live_run(storage, conversation)
        .await?
        .and_then(|run| run.inputs.first().copied()))
}

/// `conversation` 此刻在跑的 Run。
pub async fn live_run(
    storage: &dyn Storage,
    conversation: ConversationId,
) -> Result<Option<RunControl>, DurableError> {
    Ok(Harness::live(storage, conversation).await?.run)
}

pub fn address(conversation: ConversationId) -> DocumentAddress {
    DocumentAddress {
        kind: AGENT_DOC_KIND.to_owned(),
        scope: DocumentScope::Conversation { conversation },
        key: None,
    }
}

fn decode(value: serde_json::Value) -> Result<AgentDoc, DurableError> {
    serde_json::from_value(value)
        .map_err(|e| DurableError::rejected(format!("komo.agent is malformed: {e}")))
}

/// 已提交的 `komo.agent`（读不经过线）。
pub async fn read(
    storage: &dyn Storage,
    conversation: ConversationId,
) -> Result<Option<AgentDoc>, DurableError> {
    match storage.find_document(&address(conversation)).await? {
        None => Ok(None),
        Some(record) => decode(record.value).map(Some),
    }
}

/// 提交里读（看得到本事务自己的写）。
pub async fn read_in(
    tx: &mut Tx,
    conversation: ConversationId,
) -> Result<Option<AgentDoc>, DurableError> {
    match tx.document(&address(conversation)).await? {
        None => Ok(None),
        Some((_, value)) => decode(value).map(Some),
    }
}

/// 提交里整值写（没有就建，有就替换）。
pub async fn write_in(
    tx: &mut Tx,
    conversation: ConversationId,
    doc: &AgentDoc,
) -> Result<(), DurableError> {
    let value = serde_json::to_value(doc)
        .map_err(|e| DurableError::rejected(format!("komo.agent cannot be encoded: {e}")))?;
    tx.put_document(address(conversation), AGENT_DOC_VERSION, value)
        .await
}

/// 会话内分支 fork：把 `from` 的 `komo.agent` 复制给 `to`（同一次提交里调）。`from` 没有就什么都不做。
pub async fn copy_in(
    tx: &mut Tx,
    from: ConversationId,
    to: ConversationId,
) -> Result<(), DurableError> {
    if let Some(doc) = read_in(tx, from).await? {
        write_in(tx, to, &doc).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 有 Run 在跑时换模型：那条 Run 接着用换之前的，下一条用新的；同一条 Run 里再换，
    /// `before` 留着它实际在用的；空闲时换就不留 `before`；空串回到默认。
    #[test]
    fn the_running_run_keeps_its_model_and_the_next_one_switches() {
        let running = SubmissionId::new(7);
        let next = SubmissionId::new(9);
        let mut doc = AgentDoc::new("assistant");
        assert!(doc.set_pick(Some("fast"), None, Some(running)));
        assert_eq!(doc.pick_for(Some(running)), (None, None), "在跑的那条照旧");
        assert_eq!(doc.pick_for(Some(next)), (Some("fast"), None));
        assert_eq!(doc.pick_for(None), (Some("fast"), None), "问下一轮");

        assert!(doc.set_pick(Some("main"), Some("high"), Some(running)));
        assert_eq!(
            doc.pick_for(Some(running)),
            (None, None),
            "同一条 Run 里再换，留最早的"
        );
        assert_eq!(doc.pick_for(Some(next)), (Some("main"), Some("high")));

        assert!(!doc.set_pick(Some("main"), None, None), "没变就不写");
        assert!(doc.set_pick(Some(""), Some(""), None));
        assert_eq!(
            (doc.model.clone(), doc.effort.clone(), doc.before.clone()),
            (None, None, None)
        );
    }
}
