//! 模型自管上下文：登记与采用（`docs/lean.md` §4.7；纯逻辑在 `komo_kernel::durable::context_edit`）。
//!
//! `komo context drop / replace` 只做一件事：往会话级 document `komo.context_edits` 里**登记**一条
//! 编辑（[`register_in`]，gateway 的 HTTP 入口在一次提交里调）。真正生效在下一圈 `prepare`：
//! [`adopt`] 把登记的编辑按次序对着当前上下文过一遍，合法的转成一条
//! [`CONTEXT_EDIT_ENTRY_KIND`](komo_kernel::durable::context_edit::CONTEXT_EDIT_ENTRY_KIND) write
//! entry，与这一圈的 checkpoint 在同一次提交里追加，登记同时被 [`retire_in`] 清掉——所以重启后
//! 既不会丢，也不会采用两次。不合法的不采用，原因写进这一圈的 `[komo]` 附注。
//!
//! 登记带单调的号，`retire_in` 只清这一圈处理过的号：`prepare` 读登记与提交之间新来的登记留着。

use komo_kernel::durable::context_edit::{
    CONTEXT_EDIT_ENTRY_KIND, EditOp, EditRequest, PlannedEdit, plan_batch,
};
use komo_kernel::durable::{ContextView, ConversationId, DocumentAddress, DocumentScope};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::durable::error::{DurableError, TaskError};
use crate::durable::runtime::TaskRuntime;
use crate::durable::tx::{EntryDraft, Tx};

pub const CONTEXT_EDITS_KIND: &str = "komo.context_edits";
pub const CONTEXT_EDITS_VERSION: u32 = 1;

pub fn address(conversation: ConversationId) -> DocumentAddress {
    DocumentAddress {
        kind: CONTEXT_EDITS_KIND.to_owned(),
        scope: DocumentScope::Conversation { conversation },
        key: None,
    }
}

/// 一条登记。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pending {
    /// 登记号（会话内单调）。
    pub id: u64,
    #[serde(flatten)]
    pub request: EditRequest,
    /// 登记的时刻（毫秒）。
    pub at: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct EditsDoc {
    #[serde(default)]
    next: u64,
    #[serde(default)]
    pending: Vec<Pending>,
}

fn decode(value: Value) -> Result<EditsDoc, DurableError> {
    serde_json::from_value(value).map_err(|error| {
        DurableError::rejected(format!("komo.context_edits is malformed: {error}"))
    })
}

async fn load(tx: &mut Tx, conversation: ConversationId) -> Result<EditsDoc, DurableError> {
    match tx.document(&address(conversation)).await? {
        Some((_, value)) => decode(value),
        None => Ok(EditsDoc::default()),
    }
}

async fn store(
    tx: &mut Tx,
    conversation: ConversationId,
    doc: &EditsDoc,
) -> Result<(), DurableError> {
    let value = serde_json::to_value(doc).map_err(|error| {
        DurableError::rejected(format!("komo.context_edits cannot be encoded: {error}"))
    })?;
    tx.put_document(address(conversation), CONTEXT_EDITS_VERSION, value)
        .await
}

/// 登记一条编辑，返回登记号。合法性由调用方先对着当前上下文查过（好当场报错）；这里不再查，
/// 采用时会再查一遍。
pub async fn register_in(
    tx: &mut Tx,
    conversation: ConversationId,
    request: EditRequest,
) -> Result<u64, DurableError> {
    let mut doc = load(tx, conversation).await?;
    doc.next += 1;
    let id = doc.next;
    doc.pending.push(Pending {
        id,
        request,
        at: tx.now(),
    });
    store(tx, conversation, &doc).await?;
    Ok(id)
}

/// 已提交的登记（`prepare` 里读，不经过提交）。
pub async fn read_pending(
    rt: &TaskRuntime,
    conversation: ConversationId,
) -> Result<Vec<Pending>, TaskError> {
    let Some(record) = rt.find_document(&address(conversation)).await? else {
        return Ok(Vec::new());
    };
    let doc = decode(record.value).map_err(|error| TaskError::new(error.to_string()))?;
    Ok(doc.pending)
}

/// 清掉处理过的登记（采用的与被拒的都清）。
pub async fn retire_in(
    tx: &mut Tx,
    conversation: ConversationId,
    processed: &[u64],
) -> Result<(), DurableError> {
    let mut doc = load(tx, conversation).await?;
    doc.pending
        .retain(|pending| !processed.contains(&pending.id));
    store(tx, conversation, &doc).await
}

/// 这一圈对登记的处理结果。
#[derive(Debug, Default)]
pub struct Adoption {
    /// 采用了至少一条时的 write entry（只带 `edits`）。
    pub draft: Option<EntryDraft>,
    /// 并进这一圈 `komo.note` 的 `[komo]` 行：采用了什么、省多少、没采用的原因。
    pub lines: Vec<String>,
    /// 处理过的登记号：提交时清掉。
    pub processed: Vec<u64>,
}

fn label(request: &EditRequest) -> String {
    let what = match request.op {
        EditOp::Drop => "删除",
        EditOp::Replace { .. } => "替换",
    };
    format!("{what} #{}-#{}", request.from, request.to)
}

fn applied_json(id: u64, request: &EditRequest, planned: &PlannedEdit) -> Value {
    json!({
        "id": id,
        "op": match request.op { EditOp::Drop => "drop", EditOp::Replace { .. } => "replace" },
        "from": request.from,
        "to": request.to,
        "entries": planned.entries.iter().map(|id| id.get()).collect::<Vec<_>>(),
        "savedTokens": planned.saved_tokens,
    })
}

/// 把登记的编辑按次序对着 `view` 过一遍。
pub fn adopt(view: &ContextView, pending: &[Pending], now: i64) -> Adoption {
    let requests: Vec<(u64, EditRequest)> = pending
        .iter()
        .map(|pending| (pending.id, pending.request.clone()))
        .collect();
    let batch = plan_batch(view, &requests, now);
    let request_of = |id: u64| {
        &pending
            .iter()
            .find(|pending| pending.id == id)
            .expect("登记号来自 pending")
            .request
    };
    let mut lines = Vec::new();
    for (id, planned) in &batch.applied {
        lines.push(format!(
            "[komo] 上下文已{}，约省 {} token。",
            label(request_of(*id)),
            planned.saved_tokens
        ));
    }
    for (id, error) in &batch.rejected {
        lines.push(format!(
            "[komo] 上下文编辑「{}」未采用：{error}",
            label(request_of(*id))
        ));
    }
    let draft = (!batch.applied.is_empty()).then(|| {
        let mut draft = EntryDraft::new(CONTEXT_EDIT_ENTRY_KIND).with_data(json!({
            "applied": batch
                .applied
                .iter()
                .map(|(id, planned)| applied_json(*id, request_of(*id), planned))
                .collect::<Vec<_>>(),
            "rejected": batch
                .rejected
                .iter()
                .map(|(id, error)| json!({
                    "id": id,
                    "from": request_of(*id).from,
                    "to": request_of(*id).to,
                    "error": error.to_string(),
                }))
                .collect::<Vec<_>>(),
            "savedTokens": batch.saved_tokens(),
        }));
        draft.edits = batch.edits();
        draft
    });
    Adoption {
        draft,
        lines,
        processed: pending.iter().map(|pending| pending.id).collect(),
    }
}
