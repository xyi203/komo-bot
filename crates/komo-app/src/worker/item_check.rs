//! worker 派出 / 续话时 `--item` 的核对：Item 要存在且没结案，目标 worker 不能被改派到另一个 Item。
//!
//! 这些规则只读 Item（`Base::items`）与会话，写 Item 的在 `item`；放在 worker 这一层，是因为发起方是
//! `Workers` 门面，而 `item`（更上层）反过来要用这里的 [`find_sessions`] 查 worker。

use komo_kernel::durable::{ConversationId, SessionKind, SessionLifecycle, SessionRecord};
use komo_kernel::protocol::http::ErrorCode;
use komo_kernel::types::handle::{parse_handle, short_handle};
use komo_kernel::types::ids::ItemId;
use komo_kernel::types::item::{Item, ItemLink};
use komo_runtime::durable::harness::task_doc;

use crate::chat::SessionError;
use crate::durable::DurableCore;
use crate::error::{OperationError, OperationResult};
use crate::item_manager::failure;
use crate::worker::Workers;

/// `--item` 要是一个未结案的 Item（`komo worker start --item`）。
pub(crate) async fn open_item(workers: &Workers, raw: &str) -> OperationResult<Item> {
    let id = ItemId::from_raw(raw.trim());
    let item = workers.base.items.get(&id).await.map_err(failure)?;
    if item.status.is_closed() {
        return Err(OperationError::new(
            ErrorCode::Conflict,
            format!(
                "--item {id} 现在是 {}，已经结案：先 komo item set {id} --status in_progress 重开，或者去掉 --item",
                item.status
            ),
        ));
    }
    Ok(item)
}

/// 按 session ID 或短号查找未删除的会话候选（去重）。
pub(crate) async fn find_sessions(
    core: &DurableCore,
    id: &str,
) -> OperationResult<Vec<SessionRecord>> {
    let trimmed = id.trim().trim_start_matches('#');
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    let alive =
        |record: &SessionRecord| record.lifecycle != SessionLifecycle::Purged && !record.removed;
    let mut found: Vec<SessionRecord> = Vec::new();
    let mut push = |record: SessionRecord| {
        if alive(&record) && !found.iter().any(|seen| seen.id == record.id) {
            found.push(record);
        }
    };
    if let Some(record) = core
        .storage
        .session(trimmed)
        .await
        .map_err(SessionError::from)?
    {
        push(record);
    }
    for conv in parse_handle(trimmed) {
        let Some(conv_row) = core
            .storage
            .conversation(ConversationId::new(conv))
            .await
            .map_err(SessionError::from)?
        else {
            continue;
        };
        let Some(sess_id) = conv_row.session else {
            continue;
        };
        if let Some(record) = core
            .storage
            .session(&sess_id)
            .await
            .map_err(SessionError::from)?
        {
            push(record);
        }
    }
    Ok(found)
}

/// 按 session ID 或短号直查单个未删除的 dispatched worker（`activity` 与 `item link` 共用）。
pub(crate) async fn find_worker_session(
    core: &DurableCore,
    id: &str,
) -> OperationResult<Option<SessionRecord>> {
    let workers: Vec<SessionRecord> = find_sessions(core, id)
        .await?
        .into_iter()
        .filter(|record| record.kind == SessionKind::Task)
        .collect();
    if workers.len() == 1 {
        Ok(workers.into_iter().next())
    } else {
        Ok(None)
    }
}

/// `worker send --item` 时补充核对：目标若是当前会话派出的 worker，不能覆盖它已有的父定时继承
/// 或手动 `Item.links` 归属。不是这个会话派出的放行给 runtime 的 `not_yours` 报错。
pub async fn check_worker_send_item(
    workers: &Workers,
    caller_conv: ConversationId,
    raw_handle: &str,
    item_id: &str,
) -> OperationResult<()> {
    let core = workers.base.core()?;
    let Some(record) = find_worker_session(core, raw_handle).await? else {
        return Ok(());
    };
    let Some(doc) = task_doc(&*core.storage, record.root_conversation)
        .await
        .map_err(SessionError::from)?
    else {
        return Ok(());
    };
    if doc.parent != caller_conv {
        return Ok(());
    }
    let canonical = short_handle(record.root_conversation.get());
    if let Some(other) = core.parent_goal(record.parent_session.as_deref()).await?
        && other != item_id
    {
        return Err(OperationError::new(
            ErrorCode::Conflict,
            format!("worker #{canonical} 继承自定时会话的事项 {other}，不能再派 {item_id} 的活"),
        ));
    }
    let all_items = workers.base.items.list(true).await.map_err(failure)?;
    for other in all_items {
        if other.id.as_str() == item_id {
            continue;
        }
        let linked = other.links.iter().any(|link| match link {
            ItemLink::Worker { handle } => handle == &canonical || handle == raw_handle.trim(),
            _ => false,
        });
        if linked {
            return Err(OperationError::new(
                ErrorCode::Conflict,
                format!(
                    "worker #{canonical} 已经关联到 {}，不能再派 {item_id} 的活",
                    other.id
                ),
            ));
        }
    }
    Ok(())
}
