//! P0（事项状态收敛）、P1（`GET /v1/activity` 与 `GET /v1/workers/{id}`）与
//! P2（`start_monitor_with_item` 等待编排下沉）端到端验收。

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use jiff::Timestamp;
use komo_gateway::service::durable::submit::InputRequest;
use komo_gateway::service::test_support::driver_stream::{core, open_session, submit};
use komo_gateway::service::test_support::harness::{
    FakeLlm, GatewayBuilder, TestGateway, call_round, text_round, wait_run,
};
use komo_gateway::service::test_support::{DEFAULT_BOT_ID, Gate, write_bot};
use komo_kernel::durable::records::TaskOutcomeError;
use komo_kernel::durable::storage::SubmissionQuery;
use komo_kernel::durable::{
    SessionLifecycle, StorageExt, StorageWrite, TaskId, TaskOutcome, TaskRecord, TaskState,
};
use komo_kernel::protocol::http::{
    ActivityAttention, ActivityResponse, CallerIdentity, MonitorStartRequest,
    TaskState as HttpTaskState, WorkerDetailResponse, WorkerStartRequest,
};
use komo_kernel::traits::Tool;
use komo_kernel::types::ids::{OperationId, RequestKey, RunId, SessionId};
use komo_kernel::types::plan::{ExecutionPlan, Operation, PlanVersions, RecoveryMode};
use komo_kernel::types::refs::ToolResultStatus;
use komo_kernel::types::tool::{ToolContext, ToolDefinition, ToolError, ToolOutput};
use komo_runtime::durable::harness::TOOL_KIND;
use komo_runtime::durable::harness::orchestration::{automation, monitor};
use serde_json::{Value, json};

use crate::memory_config;

/// 用指定名字包一层测试门，让测试可同时卡住"首轮占位"与"唤醒 Run"。
struct NamedGate {
    name: &'static str,
    open: tokio::sync::watch::Sender<bool>,
    entered: tokio::sync::watch::Sender<usize>,
}

impl NamedGate {
    fn new(name: &'static str) -> Arc<Self> {
        Arc::new(Self {
            name,
            open: tokio::sync::watch::Sender::new(false),
            entered: tokio::sync::watch::Sender::new(0),
        })
    }

    fn release(&self) {
        self.open.send_replace(true);
    }

    async fn wait_entered(&self, n: usize) {
        let mut sub = self.entered.subscribe();
        tokio::time::timeout(Duration::from_secs(20), sub.wait_for(|count| *count >= n))
            .await
            .unwrap_or_else(|_| panic!("等了 20 秒 {} 也没有第 {n} 次进门", self.name))
            .expect("gate watch");
    }
}

#[async_trait]
impl Tool for NamedGate {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: self.name.into(),
            description: "测试用：等测试放行再返回".into(),
            parameters: json!({ "type": "object" }),
        }
    }

    async fn prepare(&self, args: Value, ctx: &ToolContext) -> Result<ExecutionPlan, ToolError> {
        Ok(ExecutionPlan {
            operation_id: OperationId::from_raw(format!("op-{}-{}", self.name, ctx.call)),
            source: ctx.source.clone(),
            tool: self.name.into(),
            operation: Operation::McpCall {
                server: "test".into(),
                tool: self.name.into(),
                read_only: false,
            },
            run: Some(ctx.run.clone()),
            tool_call: Some(ctx.call.clone()),
            args,
            cwd: Some(ctx.cwd.clone()),
            targets: vec![],
            versions: PlanVersions::default(),
            recovery: RecoveryMode::NoSafeRecovery,
        })
    }

    async fn execute(
        &self,
        _plan: ExecutionPlan,
        ctx: &ToolContext,
        _sink: &mut dyn komo_kernel::traits::OutputWriter,
    ) -> Result<ToolOutput, ToolError> {
        self.entered.send_modify(|c| *c += 1);
        let mut open = self.open.subscribe();
        loop {
            if ctx.cancel.is_cancelled() {
                return Err(ToolError::Cancelled);
            }
            if tokio::time::timeout(Duration::from_millis(20), open.wait_for(|ready| *ready))
                .await
                .is_ok()
            {
                break;
            }
        }
        Ok(ToolOutput {
            status: ToolResultStatus::Completed,
            result: json!({ "gate": self.name }),
            exit_code: Some(0),
            artifacts: vec![],
            images: vec![],
            preview: Some("门开了".into()),
        })
    }
}

async fn until<F, Fut>(what: &str, mut cond: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        if cond().await {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "等了 20 秒也没等到：{what}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn post_ok(gateway: &TestGateway, path: &str, body: Value) -> Value {
    let (status, value) = gateway.post_json(path, body).await;
    assert_eq!(status, 200, "POST {path} -> {status}: {value}");
    value
}

async fn create_goal(gateway: &TestGateway, title: &str) -> String {
    let body = post_ok(
        gateway,
        "/v1/matters",
        json!({ "kind": "goal", "title": title, "done_means": "验完即止" }),
    )
    .await;
    body["matter"]["id"].as_str().unwrap().to_owned()
}

fn monitor_req(
    session: &SessionId,
    run: &RunId,
    key: &str,
    title: &str,
    command: &str,
    item: Option<&str>,
    wait_for: Option<&str>,
    expected_revision: Option<u32>,
) -> Value {
    serde_json::to_value(MonitorStartRequest {
        caller: CallerIdentity {
            session: session.clone(),
            run: run.clone(),
            call: Some(format!("call-{key}")),
        },
        request_key: RequestKey::new(key),
        title: title.into(),
        command: command.into(),
        cwd: None,
        timeout_minutes: Some(5),
        resume_after_restart: false,
        on_exit: true,
        delivery: None,
        wait_for: wait_for.map(str::to_owned),
        expected_revision,
        item: item.map(str::to_owned),
    })
    .unwrap()
}

/// 1) 事项曾关联活跃 Cron 与历史监听，之后 `wait --wake` 指向新监听；新监听停止且唤醒 Run
///    结算后，虽然旧 Cron 仍在跑、历史监听也还在 `triggers`，事项必须判定为 `Stale`（`no_wake = true`）。
#[tokio::test]
async fn stale_item_checks_only_waiting_wake_and_keeps_ended_monitors_in_triggers() {
    let gate = Gate::new();
    let llm = FakeLlm::always(vec![
        call_round(1, "pc-gate", "gate", json!({})),
        text_round(2, "好"),
    ]);
    let mut gateway = GatewayBuilder::new(&memory_config())
        .fake_llm(llm)
        .tool(gate.tool())
        .start()
        .await;

    let session_raw = open_session(&gateway).await;
    let session = SessionId::from_raw(&session_raw);
    let run = submit(&gateway, &session_raw, "run-stale-1", "跑起来")
        .await
        .run;
    gate.wait_entered(1).await;

    let id = create_goal(&gateway, "观测灰度").await;
    // 挂一个活跃的重复 Cron。
    post_ok(
        &gateway,
        &format!("/v1/matters/{id}/schedule"),
        json!({ "schedule": { "schedule": "0 9 * * *", "timezone": "UTC", "command": "true" } }),
    )
    .await;

    // 关联一个历史已结束监听（纯 link + stop）。
    let old_reply = post_ok(
        &gateway,
        "/v1/monitors",
        monitor_req(
            &session,
            &run,
            "mon-old-1",
            "旧监听",
            "sleep 30",
            Some(&id),
            None,
            None,
        ),
    )
    .await;
    let old_handle = old_reply["handle"].as_str().unwrap().to_owned();
    post_ok(
        &gateway,
        &format!("/v1/monitors/{old_handle}/stop"),
        json!({}),
    )
    .await;

    // 启动新监听，然后 wait --wake 指向它。
    let new_reply = post_ok(
        &gateway,
        "/v1/monitors",
        monitor_req(
            &session,
            &run,
            "mon-new-1",
            "新监听",
            "sleep 30",
            Some(&id),
            None,
            None,
        ),
    )
    .await;
    let new_handle = new_reply["handle"].as_str().unwrap().to_owned();

    post_ok(
        &gateway,
        &format!("/v1/matters/{id}/wait"),
        json!({
            "waiting_for": "等新监听结束",
            "wake": format!("monitor:#{new_handle}")
        }),
    )
    .await;

    gate.release();
    wait_run(gateway.state(), &run).await;

    // 新监听仍在跑：状态是 Waiting，waiting_wake 指向新监听，triggers 保留两个监听，旧 Cron 仍在 schedule 上。
    let (_, detail) = gateway.get_json(&format!("/v1/matters/{id}")).await;
    assert_eq!(detail["status"]["display"], "waiting", "{detail}");
    assert_eq!(detail["schedule"]["job"]["status"], "active", "{detail}");
    assert_eq!(
        detail["matter"]["waiting_wake"]["monitor"], new_handle,
        "{detail}"
    );
    assert_eq!(
        detail["matter"]["triggers"].as_array().unwrap().len(),
        2,
        "{detail}"
    );

    // 停掉新监听并等唤醒 Run 结算：即使旧 Cron 依然 active，也不能掩盖 waiting_wake 已失效。
    post_ok(
        &gateway,
        &format!("/v1/monitors/{new_handle}/stop"),
        json!({}),
    )
    .await;
    core(&gateway).engine.wait_for_idle(None).await.unwrap();

    let (_, listed) = gateway.get_json("/v1/matters").await;
    assert_eq!(listed["status"][&id]["display"], "stale", "{listed}");
    assert_eq!(listed["status"][&id]["no_wake"], true, "{listed}");

    let (_, detail) = gateway.get_json(&format!("/v1/matters/{id}")).await;
    assert_eq!(detail["status"]["display"], "stale", "{detail}");
    assert_eq!(detail["status"]["no_wake"], true, "{detail}");
    assert_eq!(
        detail["overview"]["monitors"].as_array().unwrap().len(),
        2,
        "{detail}"
    );
    assert_eq!(
        detail["matter"]["triggers"].as_array().unwrap().len(),
        2,
        "{detail}"
    );

    let (_, activity_json) = gateway.get_json("/v1/activity").await;
    let activity: ActivityResponse = serde_json::from_value(activity_json).unwrap();
    let row = activity
        .tracked
        .items
        .iter()
        .find(|row| row.matter.id.as_str() == id)
        .expect("stale 事项仍在 tracked.items");
    assert_eq!(serde_json::to_value(row.status.display).unwrap(), "stale");

    gateway.stop().await;
}

/// 2a) 监听结束后的空窗闭合：`monitor-end:` 在收件箱 `Queued` 以及唤醒 Run 在跑 `Placed` 期间
///     必须保持 `InProgress`，只有唤醒 Run 结算且没 `resume`/`done`/`wait` 后才转 `Stale`。
#[tokio::test]
async fn unsettled_monitor_wake_keeps_item_in_progress_until_run_settles() {
    let gate1 = NamedGate::new("gate_first");
    let gate2 = NamedGate::new("gate_wake");
    let llm = FakeLlm::new(vec![
        vec![
            call_round(1, "c1", "gate_first", json!({})),
            text_round(2, "第一轮完"),
        ],
        vec![
            call_round(1, "c2", "gate_wake", json!({})),
            text_round(2, "唤醒轮完，没改事项"),
        ],
    ]);
    let mut gateway = GatewayBuilder::new(&memory_config())
        .fake_llm(llm)
        .tool(Arc::clone(&gate1) as Arc<dyn Tool>)
        .tool(Arc::clone(&gate2) as Arc<dyn Tool>)
        .start()
        .await;

    let session_raw = open_session(&gateway).await;
    let session = SessionId::from_raw(&session_raw);
    let run1 = submit(&gateway, &session_raw, "mon-win-1", "先卡住")
        .await
        .run;
    gate1.wait_entered(1).await;

    let id = create_goal(&gateway, "等监听窗口").await;
    // 命令跑约 250ms：启动时仍在跑所以进 Waiting + waiting_wake，随后迅速结束向 Run1 投 `monitor-end:`。
    let mon = post_ok(
        &gateway,
        "/v1/monitors",
        monitor_req(
            &session,
            &run1,
            "mon-fast-end",
            "快退脚本",
            "sleep 0.25",
            Some(&id),
            Some("等脚本退出"),
            None,
        ),
    )
    .await;
    let handle = mon["handle"].as_str().unwrap().to_owned();

    // 等监听自己结束、并让 `monitor-end:` 投递进 `komo.inbox`（Queued）。
    let core_ref = core(&gateway);
    let conv = core_ref
        .session(session.as_str())
        .await
        .unwrap()
        .current_branch;
    until("监听结束且 monitor-end 已入队", || {
        let storage = core_ref.storage.clone();
        async move {
            let live = monitor::list(&*storage)
                .await
                .unwrap()
                .into_iter()
                .any(|m| m.is_live());
            if live {
                return false;
            }
            let subs = storage
                .scan_submissions(
                    &SubmissionQuery {
                        conversation: Some(conv),
                        ..SubmissionQuery::default()
                    },
                    64,
                    None,
                )
                .await
                .unwrap();
            subs.items.iter().any(|s| {
                s.request_id
                    .as_deref()
                    .is_some_and(|key| key.starts_with("monitor-end:"))
            })
        }
    })
    .await;

    // 已结束的监听在清单里带退出码、交回的结束消息与交回没有（网页的监听详情看它们）。
    let (_, listed) = gateway.get_json("/v1/monitors?all=true").await;
    let ended = listed["monitors"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["handle"] == handle)
        .unwrap_or_else(|| panic!("{listed}"));
    assert_eq!(ended["state"], "ended", "{ended}");
    assert_eq!(ended["reason"], "exit", "{ended}");
    assert_eq!(ended["exit_code"], 0, "{ended}");
    assert_eq!(ended["delivered"], true, "{ended}");
    assert!(ended["delivery"].is_string(), "{ended}");
    assert!(
        ended["output"]
            .as_str()
            .is_some_and(|text| text.contains("快退脚本")),
        "{ended}"
    );

    // 空窗 1：监听已结束、`monitor-end:` 处于 Queued（Run1 仍卡在 gate1）：必须是 `in_progress`！
    let (_, detail_queued) = gateway.get_json(&format!("/v1/matters/{id}")).await;
    assert_eq!(detail_queued["matter"]["state"], "waiting");
    assert_eq!(detail_queued["matter"]["waiting_wake"]["monitor"], handle);
    assert_eq!(
        detail_queued["status"]["display"], "in_progress",
        "{detail_queued}"
    );

    // 放行 Run1，紧接着 `monitor-end:` 起飞成为 Run2（Placed）并停在 gate2。
    gate1.release();
    gate2.wait_entered(1).await;

    // 空窗 2：唤醒 Run 正在执行（Placed）：必须依然是 `in_progress`！
    let (_, detail_placed) = gateway.get_json(&format!("/v1/matters/{id}")).await;
    assert_eq!(
        detail_placed["status"]["display"], "in_progress",
        "{detail_placed}"
    );

    // 放行 Run2 并等会话彻底空闲：Run2 没操作事项，此刻终于转为 `stale`。
    gate2.release();
    core_ref.engine.wait_for_idle(Some(conv)).await.unwrap();

    let (_, detail_settled) = gateway.get_json(&format!("/v1/matters/{id}")).await;
    assert_eq!(
        detail_settled["status"]["display"], "stale",
        "{detail_settled}"
    );
    assert_eq!(
        detail_settled["status"]["no_wake"], true,
        "{detail_settled}"
    );

    gateway.stop().await;
}

/// 2b) Worker 交回与一次性唤醒触发后的空窗闭合：在 `Queued` / `Placed` 阶段保持 `InProgress`，
///     Run 结算后若事项仍是 `Waiting` 且无存活唤醒则转 `Stale`。
#[tokio::test]
async fn unsettled_worker_and_once_wake_keep_item_in_progress_until_settled() {
    // --- A. Worker `task-result:` ---
    let gate_parent = NamedGate::new("gate_parent");
    let gate_child = NamedGate::new("gate_child");
    let gate_parent_wake = NamedGate::new("gate_parent_wake");
    let llm_a = FakeLlm::new(vec![
        vec![
            call_round(1, "p1", "gate_parent", json!({})),
            text_round(2, "父第一轮完"),
        ],
        vec![
            call_round(1, "ch1", "gate_child", json!({})),
            text_round(2, "子任务已交回\n状态：完成"),
        ],
        vec![
            call_round(1, "pw1", "gate_parent_wake", json!({})),
            text_round(2, "父唤醒轮结束"),
        ],
    ]);
    let mut gw_a = GatewayBuilder::new(&memory_config())
        .fake_llm(llm_a)
        .tool(Arc::clone(&gate_parent) as Arc<dyn Tool>)
        .tool(Arc::clone(&gate_child) as Arc<dyn Tool>)
        .tool(Arc::clone(&gate_parent_wake) as Arc<dyn Tool>)
        .start()
        .await;

    let parent_sess_raw = open_session(&gw_a).await;
    let parent_sess = SessionId::from_raw(&parent_sess_raw);
    let parent_run1 = submit(&gw_a, &parent_sess_raw, "w-p1", "卡住父").await.run;
    gate_parent.wait_entered(1).await;

    let g_worker = create_goal(&gw_a, "等 worker 交回").await;
    let worker_body = serde_json::to_value(WorkerStartRequest {
        caller: CallerIdentity {
            session: parent_sess.clone(),
            run: parent_run1.clone(),
            call: Some("c-w".into()),
        },
        request_key: RequestKey::new("spawn-w1"),
        title: "干活 worker".into(),
        prompt: "先卡住再交回".into(),
        model: None,
        effort: None,
        fork: false,
        contract: None,
        item: Some(g_worker.clone()),
        worktree: false,
        keep_secs: None,
    })
    .unwrap();
    let w_resp = post_ok(&gw_a, "/v1/tasks", worker_body).await;
    let w_handle = w_resp["handle"].as_str().unwrap().to_owned();
    gate_child.wait_entered(1).await;

    // 趁子 worker 还在跑，让事项等待它；放行后子 worker 交回 `task-result:` 到仍忙着的父信箱。
    post_ok(
        &gw_a,
        &format!("/v1/matters/{g_worker}/wait"),
        json!({ "waiting_for": "等 worker 交回", "wake": format!("worker:#{w_handle}") }),
    )
    .await;
    gate_child.release();

    // 等子 worker 结束并把 `task-result:` 投到父会话信箱。
    let core_a = core(&gw_a);
    let parent_conv = core_a
        .session(parent_sess.as_str())
        .await
        .unwrap()
        .current_branch;
    until("task-result 已入队父信箱", || {
        let storage = core_a.storage.clone();
        async move {
            let subs = storage
                .scan_submissions(
                    &SubmissionQuery {
                        conversation: Some(parent_conv),
                        ..SubmissionQuery::default()
                    },
                    64,
                    None,
                )
                .await
                .unwrap();
            subs.items.iter().any(|s| {
                s.request_id
                    .as_deref()
                    .is_some_and(|key| key.starts_with("task-result:"))
            })
        }
    })
    .await;

    let (_, d1) = gw_a.get_json(&format!("/v1/matters/{g_worker}")).await;
    assert_eq!(
        d1["status"]["display"], "in_progress",
        "task-result Queued: {d1}"
    );

    gate_parent.release();
    gate_parent_wake.wait_entered(1).await;

    let (_, d2) = gw_a.get_json(&format!("/v1/matters/{g_worker}")).await;
    assert_eq!(
        d2["status"]["display"], "in_progress",
        "task-result Placed: {d2}"
    );

    gate_parent_wake.release();
    core_a
        .engine
        .wait_for_idle(Some(parent_conv))
        .await
        .unwrap();

    let (_, d3) = gw_a.get_json(&format!("/v1/matters/{g_worker}")).await;
    assert_eq!(d3["status"]["display"], "stale", "settled: {d3}");
    gw_a.stop().await;

    // --- B. 一次性唤醒 `wake:` ---
    let gate_o1 = NamedGate::new("gate_once1");
    let gate_o2 = NamedGate::new("gate_once2");
    let llm_b = FakeLlm::new(vec![
        vec![
            call_round(1, "o1", "gate_once1", json!({})),
            text_round(2, "占用轮完"),
        ],
        vec![
            call_round(1, "o2", "gate_once2", json!({})),
            text_round(2, "唤醒轮完"),
        ],
    ]);
    let mut gw_b = GatewayBuilder::new(&memory_config())
        .fake_llm(llm_b)
        .tool(Arc::clone(&gate_o1) as Arc<dyn Tool>)
        .tool(Arc::clone(&gate_o2) as Arc<dyn Tool>)
        .start()
        .await;

    let s_b_raw = open_session(&gw_b).await;
    let s_b = SessionId::from_raw(&s_b_raw);
    let r_b = submit(&gw_b, &s_b_raw, "once-hold", "卡住").await.run;
    gate_o1.wait_entered(1).await;

    let g_once = create_goal(&gw_b, "等一次性唤醒").await;
    let once_resp = post_ok(
        &gw_b,
        "/v1/automations",
        json!({
            "after_secs": 60,
            "prompt": "时间到",
            "item": g_once,
            "caller": { "session": s_b, "run": r_b, "call": "c-o" },
            "request_key": "once-wake-1"
        }),
    )
    .await;
    let wake_handle = once_resp["handle"].as_str().unwrap().to_owned();
    post_ok(
        &gw_b,
        &format!("/v1/matters/{g_once}/wait"),
        json!({ "waiting_for": "等闹钟", "wake": wake_handle }),
    )
    .await;

    // 取消挂起的 60s 定时器并投递 `wake:{id}`（此时 r_b 仍占着 gate_o1，进 Queued）。
    let core_b = core(&gw_b);
    let conv_b = core_b.session(s_b.as_str()).await.unwrap().current_branch;
    let wake_id = automation::list(&*core_b.storage)
        .await
        .unwrap()
        .into_iter()
        .find(|rec| rec.handle() == wake_handle)
        .expect("刚登记的 once wake")
        .id;
    let (del_code, del_body) = gw_b
        .request(
            reqwest::Method::DELETE,
            &format!("/v1/automations/{wake_handle}"),
            None,
        )
        .await;
    assert_eq!(del_code, 200, "{del_body}");

    let mut wake_input = InputRequest::new("时间到");
    wake_input.request_id = Some(format!("wake:{wake_id}"));
    core_b.submit_input(s_b.as_str(), wake_input).await.unwrap();

    let (_, b1) = gw_b.get_json(&format!("/v1/matters/{g_once}")).await;
    assert_eq!(b1["status"]["display"], "in_progress", "wake Queued: {b1}");

    gate_o1.release();
    gate_o2.wait_entered(1).await;

    let (_, b2) = gw_b.get_json(&format!("/v1/matters/{g_once}")).await;
    assert_eq!(b2["status"]["display"], "in_progress", "wake Placed: {b2}");

    gate_o2.release();
    core_b.engine.wait_for_idle(Some(conv_b)).await.unwrap();

    let (_, b3) = gw_b.get_json(&format!("/v1/matters/{g_once}")).await;
    assert_eq!(b3["status"]["display"], "stale", "settled: {b3}");
    gw_b.stop().await;
}

/// 3 & 4) `Intervention` 纳入 `NeedsYou`、`GET /v1/activity` 去重 + 完整包含 Ask / Intervention / Suggestion
///        与 >12 条未截断 worker、`GET /v1/workers/{id}` 查早期与 `Archived` worker。
#[tokio::test]
async fn activity_aggregates_needs_you_without_duplication_and_workers_bypass_truncation_and_archived()
 {
    let other_bot = "019a0000-0000-7000-8000-000000000009";
    let gate = Gate::new();
    let llm = FakeLlm::new(vec![vec![
        call_round(1, "pc-gate", "gate", json!({})),
        text_round(2, "派出完成"),
    ]]);
    let mut gw = GatewayBuilder::new(&memory_config())
        .fake_llm(llm)
        .tool(gate.tool())
        .start()
        .await;
    // 在 config 上写入第二个 bot 以测试 `?bot=` 过滤。
    write_bot(&gw.home, "other", other_bot, "other", "main", "");
    post_ok(&gw, "/v1/config/reload", json!({})).await;

    let core_ref = core(&gw);
    let main_sess = gw.home_session().await;

    // Goal A（关联 Worker 有未答 Intervention → NeedsYou）
    let goal_a = create_goal(&gw, "故障排查事项").await;
    // Goal B（未答 Ask → NeedsYou）
    let goal_b = create_goal(&gw, "待确认发布事项").await;
    // Goal C（普通 Active → Planned，留在 tracked.items）
    let goal_c = create_goal(&gw, "常规迭代事项").await;
    // Goal D（Done → done.items）
    let goal_d = create_goal(&gw, "已结案事项").await;
    post_ok(&gw, &format!("/v1/matters/{goal_d}/done"), json!({})).await;

    // 让 main_sess 进入 gate 保持 Run 活着，这样以它为 caller 派出的 worker 与 ask 都会通过校验。
    let caller_run = submit(&gw, main_sess.as_str(), "caller-run", "准备派出")
        .await
        .run;
    gate.wait_entered(1).await;

    let spawn = |key: &str, title: &str, item: Option<&str>| {
        serde_json::to_value(WorkerStartRequest {
            caller: CallerIdentity {
                session: main_sess.clone(),
                run: caller_run.clone(),
                call: None,
            },
            request_key: RequestKey::new(key),
            title: title.into(),
            prompt: "做完直接交回".into(),
            model: None,
            effort: None,
            fork: false,
            contract: None,
            item: item.map(str::to_owned),
            worktree: false,
            keep_secs: None,
        })
        .unwrap()
    };
    let wa = post_ok(&gw, "/v1/tasks", spawn("w-a", "worker-a", Some(&goal_a))).await;
    let wa_handle = wa["handle"].as_str().unwrap().to_owned();

    // 再派 14 个松散 worker（总数 15 > WORKERS_SHOWN=12），验证不被截断且可查早期/归档详情。
    let mut loose_handles = Vec::new();
    for i in 0..14 {
        let resp = post_ok(
            &gw,
            "/v1/tasks",
            spawn(&format!("w-loose-{i}"), &format!("松散任务-{i:02}"), None),
        )
        .await;
        loose_handles.push(resp["handle"].as_str().unwrap().to_owned());
    }

    // 在 caller_run 还活着时给 Goal B 写一条未答 Ask（顶层 session / run 字段）。
    post_ok(
        &gw,
        &format!("/v1/matters/{goal_b}/ask"),
        json!({
            "question": "要继续发版吗？",
            "options": ["继续", "回滚"],
            "session": main_sess,
            "run": caller_run,
            "request_key": "ask-goal-b"
        }),
    )
    .await;

    gate.release();
    core_ref.engine.wait_for_idle(None).await.unwrap();

    // 直接从 storage 找 worker_a 与第 2 个松散 worker，避免提前触发 FaultIndex::ensure_loaded。
    let mut all_workers = Vec::new();
    let sess_page = core_ref
        .storage
        .scan_sessions(
            &komo_kernel::durable::storage::SessionQuery {
                kind: Some(komo_kernel::durable::SessionKind::Task),
                ..Default::default()
            },
            64,
            None,
        )
        .await
        .unwrap();
    for rec in sess_page.items {
        let handle = komo_kernel::types::handle::short_handle(rec.root_conversation.get());
        all_workers.push((handle, rec));
    }
    let wa_rec = all_workers
        .iter()
        .find(|(h, _)| h == &wa_handle)
        .map(|(_, r)| r.clone())
        .expect("worker_a session");
    let wa_conv = wa_rec.root_conversation;
    let fault_id = core_ref.storage.mint::<TaskId>().await.unwrap();
    let mut fault_task = TaskRecord::pending(fault_id, wa_conv, TOOL_KIND, json!({}), json!({}));
    fault_task.state = TaskState::Terminal {
        outcome: TaskOutcome::Faulted {
            error: TaskOutcomeError {
                message: "脚本执行异常".into(),
                detail: None,
            },
        },
    };
    core_ref
        .storage
        .commit(&[StorageWrite::Task(fault_task.clone())])
        .await
        .unwrap();
    core_ref.faults().observe(&[StorageWrite::Task(fault_task)]);

    // 无关联事项的松散 Intervention，验证 attention 里照常保留。
    let loose_session = open_session(&gw).await;
    let loose_conv = core_ref
        .session(&loose_session)
        .await
        .unwrap()
        .root_conversation;
    let loose_fault_id = core_ref.storage.mint::<TaskId>().await.unwrap();
    let mut loose_fault =
        TaskRecord::pending(loose_fault_id, loose_conv, TOOL_KIND, json!({}), json!({}));
    loose_fault.state = TaskState::Terminal {
        outcome: TaskOutcome::Faulted {
            error: TaskOutcomeError {
                message: "松散故障".into(),
                detail: None,
            },
        },
    };
    core_ref
        .storage
        .commit(&[StorageWrite::Task(loose_fault.clone())])
        .await
        .unwrap();
    core_ref
        .faults()
        .observe(&[StorageWrite::Task(loose_fault)]);

    // 写一条 Pending Suggestion。
    gw.state()
        .suggestions
        .add(
            "sug-act-1",
            DEFAULT_BOT_ID,
            "run-look",
            "主动巡检发现告警",
            "错误率升高",
            "是否自动重启实例？",
            None,
            None,
            3,
            Timestamp::now(),
        )
        .await
        .unwrap();

    // 把 loose_handles[1] 标成自动归档（lifecycle = Deleted, removed = false -> TaskState::Archived）。
    let mut archived_record = all_workers
        .iter()
        .find(|(h, _)| h == &loose_handles[1])
        .map(|(_, r)| r.clone())
        .expect("archived worker session");
    let archived_sess = archived_record.id.clone();
    archived_record.lifecycle = SessionLifecycle::Deleted;
    core_ref
        .engine
        .commit(move |tx| {
            Box::pin(async move {
                tx.put_session(archived_record);
                Ok(())
            })
        })
        .await
        .unwrap();

    // P0：关联 worker 有未答 Intervention 时，事项列表与详情页均判为 `NeedsYou`。
    let (_, list_json) = gw.get_json("/v1/matters").await;
    assert_eq!(
        list_json["status"][&goal_a]["display"], "needs_you",
        "{list_json}"
    );
    assert!(
        list_json["status"][&goal_a]["intervention"].is_object(),
        "{list_json}"
    );
    let (_, detail_a) = gw.get_json(&format!("/v1/matters/{goal_a}")).await;
    assert_eq!(detail_a["status"]["display"], "needs_you", "{detail_a}");
    assert!(detail_a["status"]["intervention"].is_object(), "{detail_a}");

    // P1 GET /v1/activity
    let (status, act_json) = gw.get_json("/v1/activity").await;
    assert_eq!(status, 200, "{act_json}");
    let act: ActivityResponse = serde_json::from_value(act_json.clone()).unwrap();

    let has_ask_b = act.attention.iter().any(|card| match card {
        ActivityAttention::Ask { ask, .. } => {
            ask.item.as_str() == goal_b && ask.title == "待确认发布事项"
        }
        _ => false,
    });
    let has_int_a = act.attention.iter().any(|card| match card {
        ActivityAttention::Intervention {
            matter,
            matter_title,
            intervention,
        } => {
            matter.as_ref().map(|m| m.as_str()) == Some(goal_a.as_str())
                && matter_title.as_deref() == Some("故障排查事项")
                && intervention.question.contains("脚本执行异常")
        }
        _ => false,
    });
    let has_int_loose = act.attention.iter().any(|card| {
        matches!(
            card,
            ActivityAttention::Intervention {
                matter: None,
                intervention,
                ..
            } if intervention.question.contains("松散故障")
        )
    });
    let has_sug = act.attention.iter().any(|card| {
        matches!(
            card,
            ActivityAttention::Suggestion { suggestion }
                if suggestion.title == "主动巡检发现告警" && suggestion.handle == "s1"
        )
    });
    assert!(has_ask_b, "attention 应含 goal_b 的 Ask: {act_json}");
    assert!(
        has_int_a,
        "attention 应含关联 goal_a 的 Intervention: {act_json}"
    );
    assert!(has_int_loose, "attention 应含松散 Intervention: {act_json}");
    assert!(has_sug, "attention 应含 Pending Suggestion: {act_json}");

    let tracked_ids: Vec<&str> = act
        .tracked
        .items
        .iter()
        .map(|row| row.matter.id.as_str())
        .collect();
    assert!(
        !tracked_ids.contains(&goal_a.as_str()),
        "NeedsYou 事项 goal_a 不应重复留在 tracked.items"
    );
    assert!(
        !tracked_ids.contains(&goal_b.as_str()),
        "NeedsYou 事项 goal_b 不应重复留在 tracked.items"
    );
    assert!(
        tracked_ids.contains(&goal_c.as_str()),
        "Planned 事项 goal_c 应在 tracked.items"
    );

    assert!(
        act.done
            .items
            .iter()
            .any(|row| row.matter.id.as_str() == goal_d),
        "goal_d 应在 done.items"
    );
    // 14 条松散里 1 条已归档，剩下 13 条已完成且未挂事项的 worker 全部保留，不被 12 条截断。
    assert_eq!(act.done.workers.len(), 13, "不应被 12 条截断：{act_json}");

    let mut path = "/v1/activity?done_limit=5".to_owned();
    let mut worker_ids = Vec::new();
    let mut item_ids = Vec::new();
    for expected in [5, 5, 4] {
        let (code, page) = gw.get_json(&path).await;
        assert_eq!(code, 200);
        let done = serde_json::from_value::<ActivityResponse>(page)
            .unwrap()
            .done;
        assert_eq!(done.total, Some(14));
        assert_eq!(done.items.len() + done.workers.len(), expected);
        worker_ids.extend(done.workers.into_iter().map(|w| w.task.session));
        item_ids.extend(done.items.into_iter().map(|row| row.matter.id));
        if expected == 4 {
            assert_eq!(done.next_cursor, None);
        } else {
            path = format!(
                "/v1/activity?done_limit=5&done_cursor={}",
                done.next_cursor.unwrap()
            );
        }
    }
    assert_eq!(item_ids, vec![act.done.items[0].matter.id.clone()]);
    assert_eq!(
        worker_ids,
        act.done
            .workers
            .iter()
            .map(|w| w.task.session.clone())
            .collect::<Vec<_>>()
    );

    // 按 `?bot=` 过滤：other_bot 名下为空。
    let (s2, other_act_json) = gw.get_json(&format!("/v1/activity?bot={other_bot}")).await;
    assert_eq!(s2, 200, "{other_act_json}");
    let other_act: ActivityResponse = serde_json::from_value(other_act_json).unwrap();
    assert!(other_act.attention.is_empty());
    assert!(other_act.tracked.items.is_empty());
    assert!(other_act.done.workers.is_empty());

    // P1 GET /v1/workers/{id}
    let (_, oldest_by_handle) = gw
        .get_json(&format!("/v1/workers/{}", loose_handles[0]))
        .await;
    let oldest_sess = oldest_by_handle["task"]["session"]
        .as_str()
        .unwrap()
        .to_owned();
    let (s_old, oldest_by_sess_json) = gw.get_json(&format!("/v1/workers/{oldest_sess}")).await;
    assert_eq!(s_old, 200, "{oldest_by_sess_json}");
    let oldest_detail: WorkerDetailResponse = serde_json::from_value(oldest_by_sess_json).unwrap();
    assert_eq!(oldest_detail.task.title, "松散任务-00");
    assert_eq!(oldest_detail.bot.id, DEFAULT_BOT_ID);

    let (s_arch1, arch_by_handle_json) = gw
        .get_json(&format!("/v1/workers/{}", loose_handles[1]))
        .await;
    assert_eq!(s_arch1, 200, "{arch_by_handle_json}");
    let arch_detail: WorkerDetailResponse = serde_json::from_value(arch_by_handle_json).unwrap();
    assert_eq!(arch_detail.task.state, HttpTaskState::Archived);
    let (s_arch2, _) = gw.get_json(&format!("/v1/workers/{archived_sess}")).await;
    assert_eq!(s_arch2, 200);

    let (s_404, _) = gw.get_json("/v1/workers/not-exists-xyz").await;
    assert_eq!(s_404, 404);

    gw.stop().await;
}

/// 5) P2 `start_monitor_with_item`：长命令转 `Waiting` + `waiting_wake`、秒退降级 `Link`、
///    版本冲突拦截、同请求键幂等重试。
#[tokio::test]
async fn p2_monitor_start_item_wait_paths_via_service_orchestration() {
    let gate = Gate::new();
    let llm = FakeLlm::always(vec![
        call_round(1, "pc-gate", "gate", json!({})),
        text_round(2, "好"),
    ]);
    let mut gateway = GatewayBuilder::new(&memory_config())
        .fake_llm(llm)
        .tool(gate.tool())
        .start()
        .await;

    let session_raw = open_session(&gateway).await;
    let session = SessionId::from_raw(&session_raw);
    let run = submit(&gateway, &session_raw, "p2-caller", "开始")
        .await
        .run;
    gate.wait_entered(1).await;

    // 1. 长命令（sleep 30）转 Waiting 并写 waiting_wake。
    let goal_long = create_goal(&gateway, "长监听事项").await;
    let long_req = monitor_req(
        &session,
        &run,
        "p2-long-1",
        "长任务",
        "sleep 30",
        Some(&goal_long),
        Some("等 30 秒"),
        Some(1),
    );
    let (code, body) = gateway.post_json("/v1/monitors", long_req.clone()).await;
    assert_eq!(code, 200, "{body}");
    let long_handle = body["handle"].as_str().unwrap().to_owned();
    let (_, d_long) = gateway.get_json(&format!("/v1/matters/{goal_long}")).await;
    assert_eq!(d_long["matter"]["state"], "waiting", "{d_long}");
    assert_eq!(d_long["matter"]["waiting_wake"]["monitor"], long_handle);

    // 2. 同请求键幂等重试：返回相同 handle、不报错、不再多建一条监听。
    let (code_dup, body_dup) = gateway.post_json("/v1/monitors", long_req).await;
    assert_eq!(code_dup, 200, "{body_dup}");
    assert_eq!(body_dup["handle"].as_str(), Some(long_handle.as_str()));
    let (_, all_mons) = gateway.get_json("/v1/monitors?all=true").await;
    assert_eq!(all_mons["monitors"].as_array().unwrap().len(), 1);

    // 3. 期望版本冲突（expected_revision 过旧）：返回 409 且不新增监听。
    let (code_conflict, conflict_body) = gateway
        .post_json(
            "/v1/monitors",
            monitor_req(
                &session,
                &run,
                "p2-stale-rev",
                "版本冲突",
                "sleep 30",
                Some(&goal_long),
                Some("再来"),
                Some(1),
            ),
        )
        .await;
    assert_eq!(code_conflict, 409, "{conflict_body}");
    let (_, all_mons_after_conflict) = gateway.get_json("/v1/monitors?all=true").await;
    assert_eq!(
        all_mons_after_conflict["monitors"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    // 4. 秒退命令（true）走完后写入 triggers（具体秒退降级 Link 的确定性边界另在 `service::item_wait::tests` 测，这里验端到端不报错、记进 triggers 并推动 revision）。
    let goal_fast = create_goal(&gateway, "秒退事项").await;
    let (code_fast, body_fast) = gateway
        .post_json(
            "/v1/monitors",
            monitor_req(
                &session,
                &run,
                "p2-fast-1",
                "秒退命令",
                "true",
                Some(&goal_fast),
                Some("等 true"),
                Some(1),
            ),
        )
        .await;
    assert_eq!(code_fast, 200, "{body_fast}");
    let (_, d_fast) = gateway.get_json(&format!("/v1/matters/{goal_fast}")).await;
    assert_eq!(d_fast["matter"]["revision"], 2, "{d_fast}");
    assert_eq!(d_fast["matter"]["triggers"].as_array().unwrap().len(), 1);

    post_ok(
        &gateway,
        &format!("/v1/monitors/{long_handle}/stop"),
        json!({}),
    )
    .await;
    gate.release();
    wait_run(gateway.state(), &run).await;
    gateway.stop().await;
}

#[tokio::test]
async fn activity_filtered_by_bot_keeps_children_of_unassigned_items() {
    let gate = Gate::new();
    let mut gateway = GatewayBuilder::new(&memory_config())
        .fake_llm(FakeLlm::always(vec![
            call_round(1, "pc-gate", "gate", json!({})),
            text_round(2, "好"),
        ]))
        .tool(gate.tool())
        .start()
        .await;
    let session = gateway.home_session().await;
    let run = submit(&gateway, session.as_str(), "caller", "跑起来")
        .await
        .run;
    gate.wait_entered(1).await;
    let id = create_goal(&gateway, "未分配事项").await;
    let caller = json!({"session":session,"run":run});
    let worker = post_ok(
        &gateway,
        "/v1/tasks",
        json!({
            "caller": caller, "request_key":"worker", "title":"后台", "prompt":"待命","item":id
        }),
    )
    .await;
    gate.wait_entered(2).await;
    post_ok(
        &gateway,
        "/v1/automations",
        json!({
            "caller":caller,"request_key":"wake","prompt":"时间到","after_secs":300,"item":id
        }),
    )
    .await;
    for _ in 0..60 {
        open_session(&gateway).await;
    }
    let (_, panel) = gateway
        .get_json(&format!("/v1/bots/{DEFAULT_BOT_ID}/activity"))
        .await;
    let reply = post_ok(
        &gateway,
        "/v1/monitors",
        monitor_req(
            &session,
            &run,
            "mon",
            "监听",
            "sleep 30",
            Some(&id),
            None,
            None,
        ),
    )
    .await;
    let handle = reply["handle"].as_str().unwrap();
    let (_, all) = gateway.get_json("/v1/activity").await;
    let (_, filtered) = gateway
        .get_json(&format!("/v1/activity?bot={DEFAULT_BOT_ID}"))
        .await;
    post_ok(&gateway, &format!("/v1/monitors/{handle}/stop"), json!({})).await;
    gate.release();
    wait_run(gateway.state(), &run).await;
    gateway.stop().await;
    assert_eq!(all["tracked"]["items"][0]["attached_count"], 3, "{all}");
    assert_eq!(panel["workers"][0]["handle"], worker["handle"], "{panel}");
    assert_eq!(
        filtered["tracked"]["workers"][0]["task"]["handle"], worker["handle"],
        "{filtered}"
    );
    assert_eq!(filtered["tracked"]["wakes"][0]["item"], id, "{filtered}");
    assert_eq!(
        filtered["tracked"]["monitors"][0]["monitor"]["session_kind"], "main",
        "{filtered}"
    );
    assert_eq!(
        filtered["tracked"]["monitors"][0]["monitor"]["handle"], handle,
        "{filtered}"
    );
}
