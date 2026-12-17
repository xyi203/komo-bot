//! 编排的命令行入口（`Harness::worker_start|worker_send|worker_status|monitor_start`，`docs/lean.md`
//! §2.2、§6.5）：同一批效果（派 worker、追问、挂监听），但不挂在工具任务上——请求键账代替 checkpoint
//! 保证只发生一次，`KOMO_RUN` 核对代替"在工具任务里"。
//!
//! 父的 Run 靠一个卡住的写工具 `slow` 保持在跑，测试在它卡着的时候以那条 Run 的身份调命令。

use std::sync::Arc;

use komo_kernel::durable::storage::SubmissionQuery;
use komo_kernel::durable::{ConversationId, SubmissionId};
use komo_kernel::types::task::TASK_STATUS_DONE;
use serde_json::json;
use tokio::sync::Notify;

use super::super::orchestration::monitor::{self, Reconciled};
use super::super::orchestration::{MonitorState, Reply, TASK_RESULT_ENTRY, task};
use super::super::{CliCaller, handle_of};
use super::support::*;

fn install(world: &World) -> Arc<Notify> {
    let gate = Arc::new(Notify::new());
    let slow = Arc::new(TestTool::writer("slow", &world.log).with_gate(&gate));
    world.hooks.set_tools(vec![slow]);
    gate
}

fn spawn_request(prompt: &str, title: &str) -> task::Request {
    task::Request {
        prompt: prompt.into(),
        title: Some(title.into()),
        task_id: None,
        model: None,
        effort: None,
        contract: None,
        fork: false,
        item: None,
        workdir: None,
        keep_secs: None,
    }
}

fn monitor_request(title: &str) -> monitor::Request {
    monitor::Request {
        command: "poll-status".into(),
        title: title.into(),
        cwd: ".".into(),
        timeout_minutes: 30,
        resume_after_restart: false,
        delivery: Default::default(),
    }
}

fn finished(text: &str) -> String {
    format!("{text}\n{TASK_STATUS_DONE}")
}

/// 父的 Run 开着（卡在 `slow` 里）：返回引擎、这条 Run 的身份和放行的闸。
async fn parent_in_a_run(world: &World) -> (komo_runtime_engine::Engine, CliCaller, Arc<Notify>) {
    let gate = install(world);
    let engine = world.open().await;
    let run = world.submit(&engine, "go").await;
    world.until_log("start slow #1").await;
    let who = CliCaller {
        conversation: CONV,
        run,
    };
    (engine, who, gate)
}

use crate::durable as komo_runtime_engine;

fn handle(reply: &Reply) -> String {
    handle_of(reply).unwrap_or_else(|| panic!("回话里没有句柄：{reply:?}"))
}

/// 命令行派出的 worker 与工具派出的是同一种：在子会话里跑，交回一次；同一个请求键重发得到同一个
/// worker，不会多派。
#[tokio::test(start_paused = true)]
async fn a_command_line_worker_runs_in_a_child_and_the_same_key_dispatches_once() {
    let world = World::new();
    world.script.calls(&[("s1", "slow", json!({}))]);
    world.script.reply("parent done"); // 卡住的工具放行之后（交回的结果已并进这一轮）
    world
        .script
        .push_for("CHILD", Step::Reply(text_reply(&finished("AC is on"))));
    let (engine, who, gate) = parent_in_a_run(&world).await;

    let key = "cli:run-1:aaa".to_owned();
    let first = world
        .harness
        .worker_start(
            &engine,
            &who,
            spawn_request("CHILD check the AC", "查空调"),
            key.clone(),
        )
        .await
        .unwrap();
    assert!(!first.is_error, "{first:?}");
    assert!(first.text.starts_with("已派出 #"), "{}", first.text);
    let again = world
        .harness
        .worker_start(
            &engine,
            &who,
            spawn_request("CHILD check the AC", "查空调"),
            key,
        )
        .await
        .unwrap();
    assert_eq!(again, first, "同一个请求键得到第一次的回话");
    assert_eq!(world.children().await.len(), 1, "没有多派一个");
    assert_eq!(world.tasks(super::super::ANCHOR_KIND).await.len(), 1);

    gate.notify_one();
    world
        .until(|| async { world.entries_of(TASK_RESULT_ENTRY).await.len() == 1 })
        .await;
    let parent = world.messages().await;
    let reported = parent
        .iter()
        .filter(|message| message.is_user() && text_of(message).starts_with("[后台任务 #"))
        .count();
    assert_eq!(reported, 1, "交回一次：{:?}", outline(&parent));
    engine.close().await.unwrap();
}

/// `KOMO_RUN` 不是这个会话此刻的 Run：拒绝，什么都没建（含 Run 已经结束之后的后台进程）。
#[tokio::test(start_paused = true)]
async fn a_command_from_a_run_that_is_not_current_is_refused() {
    let world = World::new();
    world.script.calls(&[("s1", "slow", json!({}))]);
    world.script.reply("parent done");
    let (engine, who, gate) = parent_in_a_run(&world).await;

    let stale = CliCaller {
        conversation: CONV,
        run: SubmissionId::new(who.run.get() + 1000),
    };
    let refused = world
        .harness
        .worker_start(
            &engine,
            &stale,
            spawn_request("CHILD x", "x"),
            "cli:stale:1".into(),
        )
        .await
        .unwrap();
    assert!(refused.is_error);
    assert!(refused.text.contains("Run 已结束"), "{}", refused.text);
    let refused = world
        .harness
        .monitor_start(&engine, &stale, monitor_request("m"), "cli:stale:2".into())
        .await
        .unwrap();
    assert!(refused.is_error && refused.text.contains("Run 已结束"));

    // Run 自己收尾之后，它留下的进程同样不能再派活。
    gate.notify_one();
    world
        .until(|| async { world.live().await.run.is_none() })
        .await;
    let late = world
        .harness
        .worker_start(
            &engine,
            &who,
            spawn_request("CHILD y", "y"),
            "cli:late:1".into(),
        )
        .await
        .unwrap();
    assert!(
        late.is_error && late.text.contains("Run 已结束"),
        "{late:?}"
    );
    assert!(world.children().await.is_empty());
    assert!(monitors(&world).await.is_empty());
    engine.close().await.unwrap();
}

async fn monitors(world: &World) -> Vec<monitor::MonitorRecord> {
    monitor::list(&*world.storage_handle()).await.unwrap()
}

/// worker 里不许再派 worker：命令行的入口同样拒绝（调用方 conversation 自己带着 `komo.task`）。
#[tokio::test(start_paused = true)]
async fn a_worker_cannot_start_another_worker_from_the_command_line() {
    let world = World::new();
    world.script.calls(&[("s1", "slow", json!({}))]);
    world.script.reply("parent done");
    world.script.reply("relayed");
    let child_gate = Arc::new(Notify::new());
    world.script.push_for(
        "CHILD",
        Step::Gate(
            child_gate.clone(),
            Box::new(Step::Reply(text_reply(&finished("done")))),
        ),
    );
    let (engine, who, gate) = parent_in_a_run(&world).await;
    let started = world
        .harness
        .worker_start(
            &engine,
            &who,
            spawn_request("CHILD a", "a"),
            "cli:w:1".into(),
        )
        .await
        .unwrap();
    assert!(!started.is_error);
    let child = world.child().await;
    let child_run = world
        .live_of(child)
        .await
        .run
        .and_then(|run| run.inputs.first().copied())
        .expect("子的 Run 在跑");

    let nested = world
        .harness
        .worker_start(
            &engine,
            &CliCaller {
                conversation: child,
                run: child_run,
            },
            spawn_request("CHILD b", "b"),
            "cli:w:2".into(),
        )
        .await
        .unwrap();
    assert!(nested.is_error);
    assert!(nested.text.contains("不能再派任务"), "{}", nested.text);
    assert_eq!(world.children().await.len(), 1);

    child_gate.notify_one();
    gate.notify_one();
    engine.close().await.unwrap();
}

/// 追问：自己派出去的才能追问，同键只说一次；别人的、不存在的被拒并说明。
#[tokio::test(start_paused = true)]
async fn a_command_line_follow_up_reaches_only_a_worker_this_session_started() {
    let world = World::new();
    world.script.calls(&[("s1", "slow", json!({}))]);
    world.script.reply("parent done");
    world.script.reply("relayed");
    world.script.reply("relayed again");
    let child_gate = Arc::new(Notify::new());
    world.script.push_for(
        "CHILD",
        Step::Gate(
            child_gate.clone(),
            Box::new(Step::Reply(text_reply(&finished("first")))),
        ),
    );
    world
        .script
        .push_for("MORE", Step::Reply(text_reply(&finished("second"))));
    let (engine, who, gate) = parent_in_a_run(&world).await;
    let started = world
        .harness
        .worker_start(
            &engine,
            &who,
            spawn_request("CHILD a", "a"),
            "cli:f:1".into(),
        )
        .await
        .unwrap();
    let handle = handle(&started);
    let follow = |text: &str| task::Request {
        prompt: text.into(),
        title: None,
        task_id: Some(handle.clone()),
        model: None,
        effort: None,
        contract: None,
        fork: false,
        item: None,
        workdir: None,
        keep_secs: None,
    };

    let sent = world
        .harness
        .worker_send(
            &engine,
            &who,
            &handle,
            follow("MORE please"),
            "cli:f:2".into(),
        )
        .await
        .unwrap();
    assert!(!sent.is_error, "{sent:?}");
    let resent = world
        .harness
        .worker_send(
            &engine,
            &who,
            &handle,
            follow("MORE please"),
            "cli:f:2".into(),
        )
        .await
        .unwrap();
    assert_eq!(resent, sent);
    let child = world.child().await;
    let page = world
        .storage_handle()
        .scan_submissions(
            &SubmissionQuery {
                conversation: Some(child),
                ..SubmissionQuery::default()
            },
            1000,
            None,
        )
        .await
        .unwrap();
    let follow_ups = page
        .items
        .iter()
        .filter(|record| record.request_id.as_deref() == Some("cli:f:2"))
        .count();
    assert_eq!(follow_ups, 1, "同一个键只追问一次");

    let stranger = world
        .harness
        .worker_send(&engine, &who, "zzzzzz", follow("MORE"), "cli:f:3".into())
        .await
        .unwrap();
    assert!(stranger.is_error);
    assert!(
        stranger.text.contains("不是这个会话派出去的任务"),
        "{}",
        stranger.text
    );

    // 查进度：自己派的看得到，别的会话（`parent` 不同）看不到。
    let status = world
        .harness
        .worker_status(&engine, Some(CONV), &handle)
        .await
        .unwrap();
    assert!(!status.is_error, "{status:?}");
    let other = world
        .harness
        .worker_status(&engine, Some(ConversationId::new(999_999)), &handle)
        .await
        .unwrap();
    assert!(other.is_error);
    let operator = world
        .harness
        .worker_status(&engine, None, &handle)
        .await
        .unwrap();
    assert!(!operator.is_error);

    child_gate.notify_one();
    gate.notify_one();
    engine.close().await.unwrap();
}

/// 认不出的短号说清它到底是什么（2026-12-10：模型在对话 #kz161b 里查 #kz161b，得到"不是这个会话派出去的
/// 任务"，以为是别人派的 worker）：调用方自己、对话、定时会话、主对话、别的会话派的 worker 各有各的说法；
/// 认领规则不变——别的会话派的照样查不到，操作者照样都查得到。
#[tokio::test(start_paused = true)]
async fn a_refused_handle_says_what_it_really_is() {
    use komo_kernel::durable::{SessionKind, SessionRecord};
    use komo_kernel::types::handle::short_handle;

    use super::super::SubmissionDraft;

    let world = World::new();
    world.script.calls(&[("s1", "slow", json!({}))]);
    world.script.reply("parent done");
    world
        .script
        .push_for("CHILD", Step::Reply(text_reply(&finished("ok"))));
    let gate = install(&world);
    let engine = world.open().await;
    let made = engine
        .commit(|tx| {
            Box::pin(async move {
                let mut made = Vec::new();
                for (id, kind, title) in [
                    (
                        "sess-home",
                        SessionKind::Normal,
                        Some("借鉴pi的codemode api()工具查找"),
                    ),
                    ("sess-side", SessionKind::Normal, Some("支线")),
                    ("sess-cron", SessionKind::Cron, Some("每天早上看告警")),
                    ("sess-main", SessionKind::Main, None),
                ] {
                    let conversation = tx
                        .create_conversation_in(
                            id,
                            crate::durable::tx::ConversationOwnership::Ownerless,
                        )
                        .await?
                        .id;
                    let mut record = SessionRecord::new(id, conversation);
                    record.kind = kind;
                    record.title = title.map(str::to_owned);
                    tx.put_session(record);
                    made.push(conversation);
                }
                Ok(made)
            })
        })
        .await
        .unwrap();
    let [home, side, cron, main] = made[..] else {
        panic!("{made:?}")
    };
    let run = world
        .harness
        .submit(&engine, home, SubmissionDraft::input("go"))
        .await
        .unwrap();
    world.until_log("start slow #1").await;
    let who = CliCaller {
        conversation: home,
        run,
    };
    let started = world
        .harness
        .worker_start(
            &engine,
            &who,
            spawn_request("CHILD check", "查空调"),
            "cli:r:1".into(),
        )
        .await
        .unwrap();
    let worker = handle(&started);
    let at = |conversation: ConversationId| short_handle(conversation.get());
    let status = |parent: Option<ConversationId>, raw: String| {
        let world = &world;
        let engine = &engine;
        async move {
            world
                .harness
                .worker_status(engine, parent, &raw)
                .await
                .unwrap()
        }
    };
    let refused = |reply: Reply| {
        assert!(reply.is_error, "{reply:?}");
        reply.text
    };

    let me = at(home);
    assert_eq!(
        refused(status(Some(home), me.clone()).await),
        format!("查不到进度：#{me} 就是你现在所在的会话，不是 worker")
    );
    let sent = world
        .harness
        .worker_send(
            &engine,
            &who,
            &me,
            task::Request {
                title: None,
                task_id: Some(me.clone()),
                ..spawn_request("MORE", "")
            },
            "cli:r:2".into(),
        )
        .await
        .unwrap();
    assert_eq!(
        refused(sent),
        format!("转不过去：#{me} 就是你现在所在的会话，不是 worker")
    );
    assert_eq!(
        refused(status(Some(home), format!("#{}", at(side))).await),
        format!("查不到进度：#{}「支线」 是对话，不是 worker", at(side))
    );
    assert_eq!(
        refused(status(Some(home), at(cron)).await),
        format!(
            "查不到进度：#{}「每天早上看告警」 是定时会话，不是 worker",
            at(cron)
        )
    );
    assert_eq!(
        refused(status(Some(home), at(main)).await),
        format!("查不到进度：#{} 是主对话，不是 worker", at(main))
    );
    // 别的会话看这个 worker：说出派它的是谁，但照样不给看。
    assert_eq!(
        refused(status(Some(side), worker.clone()).await),
        format!(
            "查不到进度：#{worker} 是 #{me}（借鉴pi的codemode api()工具查找）派的 worker，\
             只有派它的会话能查或追问"
        )
    );
    // 操作者（终端）什么 worker 都查得到，对话照样不是 worker。
    assert!(!status(None, worker.clone()).await.is_error);
    assert_eq!(
        refused(status(None, at(side)).await),
        format!("查不到进度：#{}「支线」 是对话，不是 worker", at(side))
    );
    // 派它的会话照旧查得到；对不上任何会话的短号照旧认不出。
    assert!(!status(Some(home), worker.clone()).await.is_error);
    assert_eq!(
        refused(status(Some(home), "zzzzzz".into()).await),
        "查不到进度：#zzzzzz 不是这个会话派出去的任务"
    );

    gate.notify_one();
    engine.close().await.unwrap();
}

/// 命令行挂监听：登记、起进程、落 `running`；同键重发不会再起一个；起不来时重发同键也照实说。
#[tokio::test(start_paused = true)]
async fn a_command_line_monitor_is_registered_started_once_and_dedupes_on_the_key() {
    let world = World::new();
    world.script.calls(&[("s1", "slow", json!({}))]);
    world.script.reply("parent done");
    let (engine, who, gate) = parent_in_a_run(&world).await;

    let key = "cli:m:1".to_owned();
    let first = world
        .harness
        .monitor_start(&engine, &who, monitor_request("盯日志"), key.clone())
        .await
        .unwrap();
    assert!(!first.is_error, "{first:?}");
    assert!(first.text.starts_with("已开始监听 #"), "{}", first.text);
    let again = world
        .harness
        .monitor_start(&engine, &who, monitor_request("盯日志"), key)
        .await
        .unwrap();
    assert_eq!(again, first);
    let records = monitors(&world).await;
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].state, MonitorState::Running);
    assert_eq!(records[0].conversation, CONV);
    assert_eq!(records[0].handle(), handle(&first));
    assert_eq!(world.orch.launches().len(), 1, "进程只起了一次");

    // 起不来：错误回话；同键重发得到同样的错误，不再尝试。
    *world.orch.fail_start.lock().unwrap() = Some("bwrap 不见了".into());
    let failed_key = "cli:m:2".to_owned();
    let failed = world
        .harness
        .monitor_start(&engine, &who, monitor_request("坏的"), failed_key.clone())
        .await
        .unwrap();
    assert!(
        failed.is_error && failed.text.contains("bwrap 不见了"),
        "{failed:?}"
    );
    let launches = world.orch.launches().len();
    let replayed = world
        .harness
        .monitor_start(&engine, &who, monitor_request("坏的"), failed_key)
        .await
        .unwrap();
    assert!(replayed.is_error && replayed.text.contains("bwrap 不见了"));
    assert_eq!(world.orch.launches().len(), launches);

    gate.notify_one();
    engine.close().await.unwrap();
}

/// 命令行登记（`starting`）之后、进程确认之前崩溃：没有工具任务接着判，重启对账把它判成中断并交回。
#[tokio::test(start_paused = true)]
async fn a_command_line_registration_that_never_started_is_interrupted_at_reconcile() {
    let world = World::new();
    world.script.calls(&[("s1", "slow", json!({}))]);
    install(&world);
    world.script.reply("saw the interruption");
    let engine = world.open().await;
    // 登记了，进程没起来（`starting`，编号不是任何任务）。
    world
        .harness
        .register_monitor(
            &engine,
            monitor::MonitorRecord {
                id: 8801,
                conversation: CONV,
                title: "半截".into(),
                command: "x".into(),
                cwd: ".".into(),
                timeout_minutes: 30,
                resume_after_restart: false,
                detached: false,
                script: false,
                delivery: Default::default(),
                started_at: 0,
                deadline: 30 * 60_000,
                state: MonitorState::Starting,
            },
        )
        .await
        .unwrap();
    let engine = world.restart(engine).await;
    let done = world.harness.reconcile_monitors(&engine).await.unwrap();
    assert_eq!(done, vec![Reconciled::Ended(8801, "interrupted".into())]);
    engine.close().await.unwrap();
}

/// `--fork`：命令行不知道自己是哪条消息发起的，取最近一条还有调用没出结果的 assistant 消息；
/// 那个调用（正在跑这条命令的 `slow`）在 fork 里补一条"这次调用派出的就是你"的结果。
#[tokio::test(start_paused = true)]
async fn a_command_line_fork_closes_the_running_call_in_the_child() {
    let world = World::new();
    world.script.calls(&[("s1", "slow", json!({}))]);
    world.script.reply("parent done");
    world.script.push_for(
        "CHILD",
        Step::Reply(text_reply(&finished("forked and done"))),
    );
    let (engine, who, gate) = parent_in_a_run(&world).await;
    let mut request = spawn_request("CHILD carry on", "分叉");
    request.fork = true;
    let started = world
        .harness
        .worker_start(&engine, &who, request, "cli:fork:1".into())
        .await
        .unwrap();
    assert!(!started.is_error, "{started:?}");
    let child = world.child().await;
    let outline = outline(&world.messages_in(child).await);
    assert!(
        outline.contains(&"result(s1)".to_owned()),
        "fork 里要有 s1 的结果：{outline:?}"
    );
    gate.notify_one();
    engine.close().await.unwrap();
}
