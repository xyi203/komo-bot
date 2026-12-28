//! Item 相关的执行保证（`docs/lean.md` §7.2、§7.3、§7.5、§7.6）：答复唤醒、worker 交回的提交内钩子、
//! worker 与 Item 的绑定。评论日志、提问与答复的规则（去重、一个未答、撤回、过期 Run 被拒、重复答复）在
//! komo-app 的 `item::notes`，这里只用 [`TestOrchestration`] 替身验证 runtime 给它的原语。
//!
//! 父的 Run 靠一个卡住的写工具 `slow` 保持在跑，测试在它卡着的时候以那条 Run 的身份调命令（同 `commands.rs`）。

use std::sync::Arc;
use std::time::Duration;

use komo_kernel::durable::ConversationId;
use komo_kernel::types::task::TASK_STATUS_DONE;
use serde_json::json;
use tokio::sync::Notify;

use super::super::orchestration::{Reply, TASK_RESULT_ENTRY, task};
use super::super::{CliCaller, ITEM_ANSWER_ENTRY, InboxItem, handle_of};
use super::support::*;

fn spawn_request(prompt: &str, title: &str, item: Option<&str>) -> task::Request {
    task::Request {
        prompt: prompt.into(),
        title: Some(title.into()),
        task_id: None,
        model: None,
        effort: None,
        contract: None,
        fork: false,
        item: item.map(str::to_owned),
        workdir: None,
        keep_secs: None,
        secrets: Vec::new(),
    }
}

fn finished(text: &str) -> String {
    format!("{text}\n{TASK_STATUS_DONE}")
}

/// 父的 Run 开着（卡在 `slow` 里）：返回引擎、这条 Run 的身份、放行的闸、对外工具 `send`。
async fn parent_in_a_run(
    world: &World,
) -> (
    crate::durable::Engine,
    CliCaller,
    Arc<Notify>,
    Arc<TestTool>,
) {
    let gate = Arc::new(Notify::new());
    let slow = Arc::new(TestTool::writer("slow", &world.log).with_gate(&gate));
    let send = Arc::new(TestTool::writer("send", &world.log).outward());
    world.hooks.set_tools(vec![slow, send.clone()]);
    world.script.calls(&[("s1", "slow", json!({}))]);
    world.script.reply("asked");
    let engine = world.open().await;
    let run = world.submit(&engine, "go").await;
    world.until_log("start slow #1").await;
    let who = CliCaller {
        conversation: CONV,
        run,
    };
    (engine, who, gate, send)
}

fn handle(reply: &Reply) -> String {
    handle_of(reply).unwrap_or_else(|| panic!("回话里没有句柄：{reply:?}"))
}

/// 答复唤醒：在调用方的提交里往提问的会话放一条 `item.answer` 输入；会话正忙时排成内部 FollowUp，
/// 不并进当前 Run（那一轮可能是无人值守的），等它收尾后单独起一轮。
#[tokio::test(start_paused = true)]
async fn an_answer_during_a_busy_run_starts_its_own_run() {
    let world = World::new();
    let (engine, _who, gate, _) = parent_in_a_run(&world).await;
    assert!(wake(&world, &engine, CONV, "[唤醒] 先观察", "item-answer:i-3:q1").await);
    assert!(matches!(
        world.inbox().await.items.as_slice(),
        [InboxItem::FollowUp { internal: true, entry: Some(entry), .. }] if entry.kind == ITEM_ANSWER_ENTRY
    ));
    assert!(world.entries_of(ITEM_ANSWER_ENTRY).await.is_empty());
    world.script.reply("收到");
    gate.notify_one();
    world
        .until(|| async { world.live().await.run.is_none() })
        .await;
    assert_eq!(world.entries_of(ITEM_ANSWER_ENTRY).await.len(), 1);
    engine.close().await.unwrap();
}

/// 答复唤醒的输入是 `item.answer`，那一轮按有人值守处理：会话空闲时自己起一轮，被点名的对外工具直接放行；
/// 文字原样进模型的上下文；同一个 `request_id` 不重复放。
#[tokio::test(start_paused = true)]
async fn an_answer_wakes_the_asking_session_and_that_run_may_call_the_outward_tool() {
    let world = World::new();
    let (engine, _who, gate, send) = parent_in_a_run(&world).await;
    // 提问的这一轮结束。
    gate.notify_one();
    world
        .until(|| async { world.live().await.run.is_none() })
        .await;
    assert_eq!(send.runs(), 0);

    // 唤醒的那一轮要调对外工具。
    world.script.calls(&[("c1", "send", json!({}))]);
    world.script.reply("已回滚");
    let text =
        "[唤醒 · 用户答复 i-3「owl 发布观察」 #q1] 问：要不要现在回滚？\n答：B. 先观察 30 分钟";
    assert!(wake(&world, &engine, CONV, text, "item-answer:i-3:q1").await);
    world.until(|| async { send.runs() == 1 }).await;
    let woken = world.entries_of(ITEM_ANSWER_ENTRY).await;
    assert_eq!(woken.len(), 1);
    let messages = world.messages().await;
    assert!(
        messages
            .iter()
            .any(|message| message.is_user() && text_of(message).contains(text)),
        "{:?}",
        outline(&messages)
    );

    // 同一个 request_id 再放：不会再起一轮。
    assert!(wake(&world, &engine, CONV, text, "item-answer:i-3:q1").await);
    world
        .until(|| async { world.live().await.run.is_none() })
        .await;
    assert_eq!(world.entries_of(ITEM_ANSWER_ENTRY).await.len(), 1);
    engine.close().await.unwrap();
}

/// 提问的会话已经不在了：不放输入，返回 `false`（调用方只记答复）。
#[tokio::test(start_paused = true)]
async fn waking_a_conversation_that_is_gone_puts_nothing() {
    let world = World::new();
    let engine = world.open().await;
    let gone = ConversationId::new(999);
    assert!(!wake(&world, &engine, gone, "[唤醒]", "item-answer:i-3:q1").await);
    assert!(world.entries_of(ITEM_ANSWER_ENTRY).await.is_empty());
    engine.close().await.unwrap();
}

/// 在调用方的提交里放唤醒输入：同一次提交里的其他写入与输入一起落下或一起回滚。
#[tokio::test(start_paused = true)]
async fn the_wake_input_is_committed_with_the_callers_own_writes() {
    let world = World::new();
    let (engine, _who, gate, _) = parent_in_a_run(&world).await;
    let harness = world.harness.clone();
    let failed = engine
        .commit(move |tx| {
            Box::pin(async move {
                tx.put_document(report_doc_address("i-3"), 1, json!({ "answered": true }))
                    .await?;
                harness
                    .wake_with_user_answer(
                        tx,
                        CONV,
                        json!({}),
                        "[唤醒]".into(),
                        "item-answer:i-3:q1".into(),
                    )
                    .await?;
                Err::<(), _>(crate::durable::DurableError::rejected("回滚这一笔"))
            })
        })
        .await;
    assert!(failed.is_err());
    assert!(world.inbox().await.items.is_empty(), "输入跟着提交回滚");
    assert!(
        world
            .storage_handle()
            .find_document(&report_doc_address("i-3"))
            .await
            .unwrap()
            .is_none()
    );
    gate.notify_one();
    engine.close().await.unwrap();
}

/// 在 `conversation` 里以调用方提交的身份放一条答复唤醒输入，返回有没有放。
async fn wake(
    world: &World,
    engine: &crate::durable::Engine,
    conversation: ConversationId,
    text: &str,
    request_id: &str,
) -> bool {
    let harness = world.harness.clone();
    let text = text.to_owned();
    let request_id = request_id.to_owned();
    engine
        .commit(move |tx| {
            Box::pin(async move {
                harness
                    .wake_with_user_answer(
                        tx,
                        conversation,
                        json!({ "item": "i-3", "question": "q1", "answer": "先观察" }),
                        text,
                        request_id,
                    )
                    .await
            })
        })
        .await
        .expect("提交")
}

/// worker 为 Item 工作：交回时提交内钩子 `worker_reported` 在 `task.result` 同一次提交里被调，
/// 带着 Item、短号、会话、正文与去重键（与 `task.result` 的请求键同源）；钩子写的 document 与交回的输入
/// 一起可见，中间没有可观察的空档。父照常被唤醒。
#[tokio::test(start_paused = true)]
async fn a_worker_bound_to_an_item_runs_the_report_hook_with_its_result() {
    let world = World::new();
    world
        .script
        .push_for("CHILD", Step::Reply(text_reply(&finished("AC is on"))));
    let (engine, who, gate, _send) = parent_in_a_run(&world).await;

    let started = world
        .harness
        .worker_start(
            &engine,
            &who,
            spawn_request("CHILD check the AC", "查空调", Some("i-3")),
            "cli:run:w1".into(),
        )
        .await
        .unwrap();
    assert!(!started.is_error, "{started:?}");
    gate.notify_one();
    // 交回的输入一出现，钩子写的 document 就已经在：两样在同一次提交里写下。
    world
        .until(|| async { world.entries_of(TASK_RESULT_ENTRY).await.len() == 1 })
        .await;
    assert!(
        world
            .storage_handle()
            .find_document(&report_doc_address("i-3"))
            .await
            .unwrap()
            .is_some(),
        "钩子在提交里写的 document 与 task.result 同时可见"
    );

    let reports = world.orch.reports.lock().unwrap().clone();
    assert_eq!(reports.len(), 1, "{reports:?}");
    let report = &reports[0];
    assert_eq!(report.item, "i-3");
    assert_eq!(report.handle, handle(&started));
    assert!(report.session.is_some());
    assert!(report.body.contains("「查空调」已完成"), "{}", report.body);
    assert!(report.body.contains("AC is on"), "{}", report.body);
    let child = world.child().await;
    assert!(
        report.key.starts_with(&format!("task-result:{child}:")),
        "{}",
        report.key
    );

    engine.close().await.unwrap();
}

/// 钩子报错：整次收尾提交回滚，钩子写的 document 与 `task.result` 都不落（不会出现只有一边的状态）。
#[tokio::test(start_paused = true)]
async fn a_failing_report_hook_rolls_back_the_result_with_it() {
    let world = World::new();
    *world.orch.fail_report.lock().unwrap() = Some("记评论失败".into());
    world
        .script
        .push_for("CHILD", Step::Reply(text_reply(&finished("AC is on"))));
    let (engine, who, gate, _send) = parent_in_a_run(&world).await;
    world
        .harness
        .worker_start(
            &engine,
            &who,
            spawn_request("CHILD check the AC", "查空调", Some("i-3")),
            "cli:run:w6".into(),
        )
        .await
        .unwrap();
    gate.notify_one();
    world
        .until(|| async { !world.orch.reports.lock().unwrap().is_empty() })
        .await;
    // 留出时间让失败的收尾提交与它之后的处理都走完。
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert!(
        world.entries_of(TASK_RESULT_ENTRY).await.is_empty(),
        "钩子报错时 task.result 不落"
    );
    assert!(
        world
            .storage_handle()
            .find_document(&report_doc_address("i-3"))
            .await
            .unwrap()
            .is_none(),
        "钩子报错时它写的 document 不落"
    );
    engine.close().await.unwrap();
}

/// 不绑 Item 的 worker 交回不触发钩子。
#[tokio::test(start_paused = true)]
async fn a_worker_without_an_item_does_not_run_the_report_hook() {
    let world = World::new();
    world
        .script
        .push_for("CHILD", Step::Reply(text_reply(&finished("done"))));
    let (engine, who, gate, _send) = parent_in_a_run(&world).await;
    world
        .harness
        .worker_start(
            &engine,
            &who,
            spawn_request("CHILD x", "x", None),
            "cli:run:w2".into(),
        )
        .await
        .unwrap();
    gate.notify_one();
    world
        .until(|| async { world.entries_of(TASK_RESULT_ENTRY).await.len() == 1 })
        .await;
    assert!(world.orch.reports.lock().unwrap().is_empty());
    assert!(
        world
            .storage_handle()
            .find_document(&report_doc_address("i-3"))
            .await
            .unwrap()
            .is_none()
    );
    engine.close().await.unwrap();
}

/// 一个 worker 只为一个 Item 工作：换一个 Item 追问被拒，报错写明新开的命令；同一个 Item 照常。
#[tokio::test(start_paused = true)]
async fn a_worker_cannot_be_rebound_to_another_item() {
    let world = World::new();
    world
        .script
        .push_for("CHILD", Step::Reply(text_reply(&finished("ok"))));
    world
        .script
        .push_for("CHILD", Step::Reply(text_reply(&finished("again"))));
    let (engine, who, gate, _send) = parent_in_a_run(&world).await;
    let started = world
        .harness
        .worker_start(
            &engine,
            &who,
            spawn_request("CHILD a", "查空调", Some("i-3")),
            "cli:run:w3".into(),
        )
        .await
        .unwrap();
    let worker = handle(&started);

    let mut other = spawn_request("再查一下", "", Some("i-5"));
    other.task_id = Some(worker.clone());
    other.title = None;
    let refused = world
        .harness
        .worker_send(&engine, &who, &worker, other, "cli:run:w4".into())
        .await
        .unwrap();
    assert!(refused.is_error);
    assert!(
        refused
            .text
            .contains(&format!("#{worker} 已经在为 i-3 工作，不能再派 i-5 的活")),
        "{}",
        refused.text
    );
    assert!(
        refused
            .text
            .contains("komo worker start --item i-5 --title …"),
        "{}",
        refused.text
    );
    assert!(refused.text.contains("加 --fork"), "{}", refused.text);

    let mut same = spawn_request("再查一下", "", Some("i-3"));
    same.task_id = Some(worker.clone());
    same.title = None;
    let sent = world
        .harness
        .worker_send(&engine, &who, &worker, same, "cli:run:w5".into())
        .await
        .unwrap();
    assert!(!sent.is_error, "{sent:?}");
    gate.notify_one();
    engine.close().await.unwrap();
}
