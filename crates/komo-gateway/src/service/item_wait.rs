//! 事项等待（`komo item wait --wake`）与 `--item` 的前置校验。
//! 独立监听删除后（`docs/slim.md` §5）这里不再启动任何进程；`item wait` 随 P3 一起改成 `item set --status waiting`。

use komo_items::{Caller, ItemManager};
use komo_kernel::protocol::http::{ErrorCode, ItemActionRequest};
use komo_kernel::types::ids::ItemId;
use komo_kernel::types::item::{Item, ItemKind, ItemVerb};

use super::durable::DurableCore;
use super::error::{OperationError, OperationResult};
use super::state::GatewayState;
use super::{item_ops, items};

/// `--item` 要是一个未结案的 Goal（`docs/lean.md` §7.6）。
pub(crate) async fn open_item(state: &GatewayState, raw: &str) -> OperationResult<Item> {
    let id = ItemId::from_raw(raw.trim());
    let item = state.items.get(&id).await.map_err(item_ops::failure)?;
    if item.kind != ItemKind::Goal || item.state.is_closed() {
        return Err(OperationError::new(
            ErrorCode::Conflict,
            format!(
                "--item {id} 现在是 {}，不再追踪：先 komo item reopen {id}，或者去掉 --item",
                item.state
            ),
        ));
    }
    Ok(item)
}

/// 校验 `--for`（与 `ItemManager::validate_waiting_for` 同口径）。
pub(crate) fn validate_waiting_for(raw: &str) -> OperationResult<String> {
    ItemManager::validate_waiting_for(raw).map_err(item_ops::failure)
}

/// `item_ops::act` 走 `ItemVerb::Wait` 时共用的入口：先校验 `waiting_for` 与解析唤醒，再落库。
pub(crate) async fn act_wait(
    state: &GatewayState,
    core: &DurableCore,
    id: &ItemId,
    request: &ItemActionRequest,
    caller: &Caller,
) -> OperationResult<Item> {
    if let Some(raw) = request.waiting_for.as_deref() {
        validate_waiting_for(raw)?;
    }
    let wake = match request.wake.as_deref() {
        Some(raw) => {
            let scope = match caller {
                Caller::Run { session, .. } => {
                    Some(core.session(session.as_str()).await?.current_branch)
                }
                Caller::Operator => None,
            };
            Some(items::resolve_wake(state, scope, raw, id).await?)
        }
        None => None,
    };
    state
        .items
        .apply_with_wake(id, ItemVerb::Wait, request, caller, wake)
        .await
        .map_err(item_ops::failure)
}
