//! 事项等待与监听/唤醒编排（`komo item wait --wake` 与 `komo item wait --for ... -- <cmd>` 共用）。
//!
//! 尊重 `durable.db` 与 `aux.db` 双库架构：跨库不做单事务，保留
//! 「前置校验 → 启动监听（durable.db）→ 更新事项（aux.db：存活转 `Wait` 写 `waiting_wake` /
//!   秒退降级 `Link`）→ 更新失败则 `stop_monitor` 补偿」的两阶段语义。

use std::path::PathBuf;

use komo_items::{Caller, ItemManager};
use komo_kernel::protocol::http::{
    CommandReply, ErrorCode, ItemActionRequest, MonitorStartRequest,
};
use komo_kernel::types::ids::{ItemId, SessionId};
use komo_kernel::types::item::{Item, ItemKind, ItemState, ItemTrigger, ItemVerb};
use komo_kernel::types::monitor::{MonitorDelivery, clamp_minutes};
use komo_runtime::durable::harness::CliCaller;
use komo_runtime::durable::harness::orchestration::{Reply, monitor};

use super::durable::DurableCore;
use super::durable::sessions::SessionError;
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

/// 事项等待的前置版本与状态检查：版本不符或（需要转 `Waiting` 时）已不是 `Active` / `Waiting`。
pub(crate) fn is_wait_precondition_stale(
    item: &Item,
    expected_revision: Option<u32>,
    will_wait: bool,
) -> bool {
    expected_revision.is_some_and(|revision| revision != item.revision)
        || (will_wait && !matches!(item.state, ItemState::Active | ItemState::Waiting))
}

/// `item wait --wake` 与 `monitor_start` 转 `Waiting` 共用的写入路径（写 `waiting_wake` 与 `triggers`）。
pub(crate) async fn apply_wait_with_trigger(
    state: &GatewayState,
    item_id: &ItemId,
    expected_revision: Option<u32>,
    waiting_for: String,
    wake: ItemTrigger,
    caller: &Caller,
) -> OperationResult<Item> {
    let action = ItemActionRequest {
        expected_revision,
        waiting_for: Some(waiting_for),
        ..ItemActionRequest::default()
    };
    state
        .items
        .apply_with_wake(item_id, ItemVerb::Wait, &action, caller, Some(wake))
        .await
        .map_err(item_ops::failure)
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

fn command_reply(reply: Reply) -> OperationResult<CommandReply> {
    if reply.is_error {
        return Err(OperationError::new(ErrorCode::Denied, reply.text));
    }
    let handle = komo_runtime::durable::harness::handle_of(&reply);
    Ok(CommandReply {
        text: reply.text,
        handle,
    })
}

/// 启动监听并在同一编排下完成事项的等待 / 关联（含幂等复核、秒退降级 `Link`、失败停监听补偿）。
pub(crate) async fn start_monitor_with_item(
    state: &GatewayState,
    core: &DurableCore,
    who: &CliCaller,
    request: MonitorStartRequest,
    title: String,
    cwd: PathBuf,
    delivery: MonitorDelivery,
) -> OperationResult<CommandReply> {
    if request.item.is_some() && !items::wakes_on_exit(delivery) {
        return Err(OperationError::invalid(
            "正常结束时不会唤醒的监听不能关联事项",
        ));
    }
    let item = match request.item.as_deref() {
        Some(raw) => {
            let caller = item_ops::caller(
                state,
                &Some(request.caller.session.clone()),
                &Some(request.caller.run.clone()),
            )
            .await?;
            Some((open_item(state, raw).await?, caller))
        }
        None if request.wait_for.is_some() || request.expected_revision.is_some() => {
            return Err(OperationError::invalid("等待需要指定事项"));
        }
        None => None,
    };
    let wait_for = request
        .wait_for
        .as_deref()
        .map(validate_waiting_for)
        .transpose()?;
    let stale = item.as_ref().is_some_and(|(item, _)| {
        is_wait_precondition_stale(item, request.expected_revision, wait_for.is_some())
    });

    let (reply, fresh) = core
        .harness
        .monitor_start_checked(
            &core.engine,
            who,
            (!stale).then_some(monitor::Request {
                command: request.command,
                title,
                cwd,
                timeout_minutes: clamp_minutes(request.timeout_minutes),
                resume_after_restart: request.resume_after_restart,
                delivery,
            }),
            request.request_key.as_str().to_owned(),
        )
        .await
        .map_err(SessionError::from)?;
    if stale && reply.is_error {
        return Err(OperationError::new(ErrorCode::Conflict, reply.text));
    }
    let id = reply.result.get("id").and_then(serde_json::Value::as_u64);
    let mut reply = command_reply(reply)?;
    let (Some((item, caller)), Some(id), Some(handle)) = (item, id, reply.handle.clone()) else {
        return Ok(reply);
    };
    let trigger = ItemTrigger::Monitor {
        session: SessionId::from_raw(request.caller.session.as_str()),
        monitor: handle.clone(),
    };
    if !fresh {
        let current = state.items.get(&item.id).await.map_err(item_ops::failure)?;
        if !current.triggers.contains(&trigger) {
            return Err(OperationError::new(
                ErrorCode::Conflict,
                format!("监听 #{handle} 已登记但未关联 {}，未重复启动", item.id),
            ));
        }
        return Ok(reply);
    }

    let linked = finalize_started_monitor(
        state,
        core,
        &item,
        &caller,
        wait_for.as_deref(),
        id,
        &handle,
        &trigger,
        &mut reply,
    )
    .await;
    if let Err(error) = linked {
        core.stop_monitor(id, "关联事项失败").await?;
        return Err(error);
    }
    Ok(reply)
}

#[allow(clippy::too_many_arguments)]
async fn finalize_started_monitor(
    state: &GatewayState,
    core: &DurableCore,
    item: &Item,
    caller: &Caller,
    wait_for: Option<&str>,
    monitor_id: u64,
    handle: &str,
    trigger: &ItemTrigger,
    reply: &mut CommandReply,
) -> OperationResult<()> {
    let live = monitor::list(&*core.storage)
        .await
        .map_err(SessionError::from)?
        .iter()
        .any(|record| record.id == monitor_id && record.is_live());
    if let Some(waiting_for) = wait_for
        && live
    {
        apply_wait_with_trigger(
            state,
            &item.id,
            Some(item.revision),
            waiting_for.to_owned(),
            trigger.clone(),
            caller,
        )
        .await?;
        reply.text.push_str(&format!("（{} 已转等待）", item.id));
    } else {
        let action = ItemActionRequest {
            expected_revision: Some(item.revision),
            trigger: Some(trigger.clone()),
            ..ItemActionRequest::default()
        };
        state
            .items
            .apply(&item.id, ItemVerb::Link, &action, caller)
            .await
            .map_err(item_ops::failure)?;
        if wait_for.is_some() {
            reply.text = format!("监听 #{handle} 已结束，已关联 {}，无需转等待。", item.id);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::test_support::Gate;
    use crate::service::test_support::driver_stream::{core, open_session, submit};
    use crate::service::test_support::harness::{
        FakeLlm, GatewayBuilder, call_round, config_toml, text_round,
    };
    use komo_kernel::durable::SessionKind;
    use komo_kernel::protocol::http::ItemAddRequest;
    use komo_kernel::types::handle::short_handle;

    /// 秒退监听在落事项前已结束时降级为 `Link`（不转 `Waiting`、`waiting_wake` 为空）；
    /// 随后若事项版本并发推进引起冲突，`start_monitor_with_item` 外层的 `stop_monitor` 补偿会停掉监听。
    #[tokio::test]
    async fn finalize_downgrades_ended_monitor_to_link_and_rolls_back_on_conflict() {
        let gate = Gate::new();
        let llm = FakeLlm::new(vec![vec![
            call_round(1, "g1", "gate", serde_json::json!({})),
            text_round(2, "好"),
        ]]);
        let mut gw = GatewayBuilder::new(&config_toml(""))
            .fake_llm(llm)
            .tool(gate.tool())
            .start()
            .await;
        let state = gw.state();
        let core_ref = core(&gw);
        let session = open_session(&gw).await;
        let run = submit(&gw, &session, "iw-unit-1", "hi").await.run;
        gate.wait_entered(1).await;
        let conv = core_ref.session(&session).await.unwrap().current_branch;

        let submission_id = komo_kernel::durable::legacy_ids::submission_of(&run).unwrap();
        let caller = Caller::Operator;
        let created = state
            .items
            .add(
                &serde_json::from_value::<ItemAddRequest>(serde_json::json!({
                    "kind": "goal",
                    "title": "瞬退验证",
                    "done_means": "验完",
                }))
                .unwrap(),
                &caller,
            )
            .await
            .unwrap();
        let who = CliCaller {
            conversation: conv,
            run: submission_id,
        };

        // 1) 跑一个立刻退出的命令，等它确实变为已结束，再走 finalize_started_monitor -> 必降级 Link。
        let (fast_reply, _) = core_ref
            .harness
            .monitor_start_checked(
                &core_ref.engine,
                &who,
                Some(monitor::Request {
                    command: "true".into(),
                    title: "秒退".into(),
                    cwd: gw.home.clone(),
                    timeout_minutes: 5,
                    resume_after_restart: false,
                    delivery: MonitorDelivery::Exit,
                }),
                "unit-fast-1".into(),
            )
            .await
            .unwrap();
        let fast_id = fast_reply.result["id"].as_u64().unwrap();
        let fast_handle = short_handle(fast_id);
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        while monitor::list(&*core_ref.storage)
            .await
            .unwrap()
            .iter()
            .any(|m| m.id == fast_id && m.is_live())
        {
            assert!(
                tokio::time::Instant::now() < deadline,
                "true 监听应在 10s 内结束"
            );
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let mut cmd_reply = CommandReply {
            text: "已启动".into(),
            handle: Some(fast_handle.clone()),
        };
        let fast_trigger = ItemTrigger::Monitor {
            session: SessionId::from_raw(&session),
            monitor: fast_handle.clone(),
        };
        finalize_started_monitor(
            state,
            &core_ref,
            &created,
            &caller,
            Some("等瞬退"),
            fast_id,
            &fast_handle,
            &fast_trigger,
            &mut cmd_reply,
        )
        .await
        .unwrap();
        let after_fast = state.items.get(&created.id).await.unwrap();
        assert_eq!(after_fast.state, ItemState::Active);
        assert_eq!(after_fast.waiting_wake, None);
        assert_eq!(after_fast.triggers, vec![fast_trigger]);
        assert!(cmd_reply.text.contains("无需转等待"), "{}", cmd_reply.text);

        // 2) 长监听启动后如果事项在两阶段间已推进到 revision=2，传入旧快照 revision=1 会冲突并触发 stop_monitor 补偿。
        let (live_reply, _) = core_ref
            .harness
            .monitor_start_checked(
                &core_ref.engine,
                &who,
                Some(monitor::Request {
                    command: "sleep 30".into(),
                    title: "长等".into(),
                    cwd: gw.home.clone(),
                    timeout_minutes: 5,
                    resume_after_restart: false,
                    delivery: MonitorDelivery::Exit,
                }),
                "unit-live-conflict".into(),
            )
            .await
            .unwrap();
        let live_id = live_reply.result["id"].as_u64().unwrap();
        let live_handle = short_handle(live_id);
        let live_trigger = ItemTrigger::Monitor {
            session: SessionId::from_raw(&session),
            monitor: live_handle.clone(),
        };
        let mut dummy_reply = CommandReply {
            text: "已启动".into(),
            handle: Some(live_handle.clone()),
        };
        // `created` 还是 revision=1，库里已是 revision=2：模拟两阶段间并发更新引起的冲突。
        let res = finalize_started_monitor(
            state,
            &core_ref,
            &created,
            &caller,
            Some("等长监听"),
            live_id,
            &live_handle,
            &live_trigger,
            &mut dummy_reply,
        )
        .await;
        assert!(
            matches!(res, Err(ref err) if err.0.code == ErrorCode::VersionConflict),
            "{res:?}"
        );
        core_ref
            .stop_monitor(live_id, "关联事项失败")
            .await
            .unwrap();
        let still_live = monitor::list(&*core_ref.storage)
            .await
            .unwrap()
            .into_iter()
            .any(|m| m.id == live_id && m.is_live());
        assert!(!still_live, "冲突回滚后监听必须被停掉");
        gate.release();
        crate::service::test_support::harness::wait_run(state, &run).await;
        let _ = SessionKind::Normal;
        gw.stop().await;
    }
}
