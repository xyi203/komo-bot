//! 编排命令（`komo worker start|send|status`、`komo monitor start`，`docs/lean.md` §2.2、§6.5）派出去的东西
//! 之后怎么走：子会话跑完怎么交回、父忙时怎么排队、取消与重启不丢内部输入、监听的登记与对账
//! （设计 §4.6、§12.4；`docs/background-tasks.md`、`docs/monitor.md`）。
//!
//! 命令入口自己的校验（请求键、`KOMO_RUN`、任务里不许再派、追问归属）在 `commands.rs`。这里父的 Run 靠一个
//! 卡住的写工具 `slow` 保持在跑，测试在它卡着的时候以那条 Run 的身份调命令；子会话与父共用一个脚本模型：
//! 子的步骤用 `Script::push_for`（按最后一条用户消息认领）出牌，"子什么时候收尾"用 `Step::Gate` 控制。

use std::sync::Arc;
use std::time::Duration;

use komo_kernel::durable::storage::SubmissionQuery;
use komo_kernel::durable::{
    ConversationId, InputState, Message, SubmissionKind, SubmissionRecord, TaskOutcome, TaskState,
};
use komo_kernel::types::handle::short_handle;
use komo_kernel::types::task::{TASK_STATUS_BLOCKED, TASK_STATUS_DONE};
use serde_json::json;
use tokio::sync::Notify;

use super::super::orchestration::monitor::{self, Reconciled};
use super::super::orchestration::{
    ANCHOR_KIND, MonitorState, Reply, TASK_CONTINUE_ENTRY, TASK_CONTINUE_PROMPT, TASK_RESULT_ENTRY,
    task, task_doc,
};
use super::super::{CliCaller, InboxItem, SubmissionDraft, handle_of};
use super::support::*;
use crate::durable::Engine;

// ------------------------------------------------------------ 脚手架

/// 子任务做完时的回答：末行是状态行，不写会被自动续跑（`report` 模块文档）。
fn finished(text: &str) -> String {
    format!("{text}\n{TASK_STATUS_DONE}")
}

fn gated(gate: &Arc<Notify>, text: &str) -> Step {
    Step::Gate(gate.clone(), Box::new(Step::Reply(text_reply(text))))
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

fn follow_request(task_id: &str, prompt: &str) -> task::Request {
    task::Request {
        task_id: Some(task_id.into()),
        title: None,
        ..spawn_request(prompt, "")
    }
}

fn monitor_request(title: &str, resumable: bool, minutes: u64, on_exit: bool) -> monitor::Request {
    monitor::Request {
        command: "poll-status".into(),
        title: title.into(),
        cwd: ".".into(),
        timeout_minutes: minutes,
        resume_after_restart: resumable,
        delivery: if on_exit {
            monitor::MonitorDelivery::Exit
        } else {
            monitor::MonitorDelivery::Events
        },
    }
}

/// 装上卡住的写工具 `slow`：返回放行它的闸。
fn install(world: &World) -> Arc<Notify> {
    let gate = Arc::new(Notify::new());
    let slow = Arc::new(TestTool::writer("slow", &world.log).with_gate(&gate));
    world.hooks.set_tools(vec![slow]);
    gate
}

/// 父的 Run 开着（卡在 `slow` 里）：返回引擎、这条 Run 的身份和放行的闸。调用方先排好脚本，
/// 第一步必须是 `slow` 调用。
async fn parent_in_a_run(world: &World) -> (Engine, CliCaller, Arc<Notify>) {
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

fn slow_call() -> [(&'static str, &'static str, serde_json::Value); 1] {
    [("s1", "slow", json!({}))]
}

/// 以父的 Run 的身份派出一个 worker，请求键按序号取。
async fn spawn(
    world: &World,
    engine: &Engine,
    who: &CliCaller,
    request: task::Request,
    nonce: &str,
) -> Reply {
    let reply = world
        .harness
        .worker_start(engine, who, request, format!("cli:{}:{nonce}", who.run))
        .await
        .unwrap();
    assert!(!reply.is_error, "{reply:?}");
    reply
}

fn handle(reply: &Reply) -> String {
    handle_of(reply).unwrap_or_else(|| panic!("回话里没有句柄：{reply:?}"))
}

fn user_texts(messages: &[Message]) -> Vec<String> {
    messages
        .iter()
        .filter(|message| matches!(message, Message::User(user) if user.host_origin().is_none()))
        .map(text_of)
        .collect()
}

fn input_state(record: &SubmissionRecord) -> InputState {
    match &record.kind {
        SubmissionKind::Input { state } => state.clone(),
        other => panic!("an input submission expected, got {other:?}"),
    }
}

/// 父 conversation 里请求键以 `prefix` 开头的 submission。
async fn submissions_with(
    world: &World,
    conversation: ConversationId,
    prefix: &str,
) -> Vec<SubmissionRecord> {
    let page = world
        .storage_handle()
        .scan_submissions(
            &SubmissionQuery {
                conversation: Some(conversation),
                ..SubmissionQuery::default()
            },
            1000,
            None,
        )
        .await
        .unwrap();
    page.items
        .into_iter()
        .filter(|record| {
            record
                .request_id
                .as_deref()
                .is_some_and(|id| id.starts_with(prefix))
        })
        .collect()
}

fn terminal_completed(task: &komo_kernel::durable::TaskRecord) -> bool {
    matches!(
        task.state,
        TaskState::Terminal {
            outcome: TaskOutcome::Completed { .. }
        }
    )
}

async fn relayed(world: &World, text: &str) {
    world
        .until(|| async {
            outline(&world.messages().await).contains(&format!("assistant: {text}"))
        })
        .await;
}

/// 子 conversation 里自动续跑放进去的输入。
async fn continues(world: &World, child: ConversationId) -> usize {
    world
        .entries_in(child)
        .await
        .iter()
        .filter(|entry| entry.kind == TASK_CONTINUE_ENTRY)
        .count()
}

/// 派出一个子任务、等它交回，返回子 conversation 与父收到的那条交回正文。子的脚本由调用方先排好；
/// 父在放行之后回 `relayed`（交回在父收尾前后到都行，所以排两份）。
async fn dispatch_and_collect(world: &World, request: task::Request) -> (ConversationId, String) {
    world.script.calls(&slow_call());
    world.script.reply("relayed");
    world.script.reply("relayed");
    let (engine, who, gate) = parent_in_a_run(world).await;
    spawn(world, &engine, &who, request, "a").await;
    let child = world.child().await;
    gate.notify_one();
    world
        .until(|| async {
            world.entries_of(TASK_RESULT_ENTRY).await.len() == 1 && world.live().await.run.is_none()
        })
        .await;
    let text = user_texts(&world.messages().await).remove(1);
    engine.close().await.unwrap();
    (child, text)
}

// ------------------------------------------------------------ worker

/// 设计 §4.6：派出 = 一次提交里建锚任务 + 子 conversation + 第一条输入；子 run 跑完，结果以
/// `task-result:{子}:{首个输入}` 交回父，父接着跑一轮。
#[tokio::test(start_paused = true)]
async fn a_dispatched_task_runs_in_a_child_and_its_result_reaches_the_parent() {
    let world = World::new();
    let child_gate = Arc::new(Notify::new());
    world.script.calls(&slow_call());
    world.script.reply("dispatched"); // 父：放行之后
    world.script.reply("the task says it is on"); // 父：收到交回之后
    world
        .script
        .push_for("CHILD", gated(&child_gate, &finished("AC is on")));
    let (engine, who, gate) = parent_in_a_run(&world).await;
    let reply = spawn(
        &world,
        &engine,
        &who,
        spawn_request("CHILD check the AC", "查空调"),
        "a",
    )
    .await;
    gate.notify_one();
    world.harness.wait(&engine, who.run).await.unwrap();

    // 子会话已经在了，父的 run 已经收尾：父不等它。
    let child = world.child().await;
    assert!(
        !world.live_of(child).await.run.is_none(),
        "the child is still running"
    );
    assert_eq!(
        reply.text,
        format!("已派出 #{}：查空调", short_handle(child.get()))
    );

    child_gate.notify_one();
    relayed(&world, "the task says it is on").await;

    // 父收到的是一条带前缀的内部输入，原文是子的最终回复。
    let parent = world.messages().await;
    assert_eq!(
        user_texts(&parent)[1],
        format!(
            "[后台任务 #{}「查空调」已完成 · 0 轮工具调用 · 0 秒]\n\nAC is on\n{TASK_STATUS_DONE}\n\n\
             （这是后台任务交回的结果，不是用户发来的消息；用户看不到上面这段，请把结论转告用户。）",
            short_handle(child.get())
        )
    );
    let results = world.entries_of(TASK_RESULT_ENTRY).await;
    assert_eq!(results.len(), 1);
    assert_eq!(
        results[0].data.as_ref().unwrap()["task"]["conversation"],
        json!(child)
    );
    // 请求键 `task-result:{子}:{首个输入}`：一条，已经答完。
    let delivered = submissions_with(&world, CONV, &format!("task-result:{child}:")).await;
    assert_eq!(delivered.len(), 1);
    assert!(matches!(
        input_state(&delivered[0]),
        InputState::Done { .. }
    ));
    // 子自己的对话：系统段、任务、回复；输入 done。
    assert_eq!(
        outline(&world.messages_in(child).await),
        [
            "system".to_owned(),
            "user: CHILD check the AC".to_owned(),
            format!("assistant: {}", finished("AC is on")),
        ]
    );
    // 锚任务 completed，子 conversation 的 owner 就是它。
    let anchors = world.tasks(ANCHOR_KIND).await;
    assert_eq!(anchors.len(), 1);
    assert!(anchors[0].background);
    world
        .until(|| async { terminal_completed(&world.tasks(ANCHOR_KIND).await[0]) })
        .await;
    engine.close().await.unwrap();
}

/// 收尾那次提交写进 `komo.task.lastRun` 的 `(state, status, rounds)`（任务清单读它）。
async fn last_run_of(
    world: &World,
    child: ConversationId,
) -> (String, Option<String>, Option<u32>) {
    let last = task_doc(&*world.storage_handle(), child)
        .await
        .unwrap()
        .unwrap()
        .last_run
        .expect("收尾了");
    (last.state, last.status, last.rounds)
}

/// `docs/background-tasks.md` §2c：回答末行没写状态，先不交回，在任务会话里自动续跑一次；父只收到
/// 续跑之后那条回答，标题注明续跑过。
#[tokio::test(start_paused = true)]
async fn an_answer_without_a_status_line_is_continued_once_before_it_is_reported() {
    let world = World::new();
    world.script.reply_for("CHILD fix", "改了一半");
    world
        .script
        .reply_for("komo 自动发的", &finished("全部改完，测试通过"));
    let (child, text) = dispatch_and_collect(&world, spawn_request("CHILD fix", "修")).await;

    assert!(
        text.starts_with(&format!(
            "[后台任务 #{}「修」已完成 · 0 轮工具调用 · ",
            short_handle(child.get())
        )),
        "{text}"
    );
    assert!(text.contains(" · 自动续跑过一次]"), "{text}");
    assert!(text.contains("全部改完，测试通过"), "{text}");
    assert!(
        !text.contains("改了一半"),
        "only the continued answer is reported: {text}"
    );
    assert_eq!(
        outline(&world.messages_in(child).await),
        [
            "system".to_owned(),
            "user: CHILD fix".to_owned(),
            "assistant: 改了一半".to_owned(),
            format!("user: {TASK_CONTINUE_PROMPT}"),
            format!("assistant: {}", finished("全部改完，测试通过")),
        ]
    );
    assert_eq!(continues(&world, child).await, 1);
}

/// 续跑之后还是没写状态：不再续跑，照样交回，标题说它没说做完没有。
#[tokio::test(start_paused = true)]
async fn a_continued_answer_is_reported_even_without_a_status_line() {
    let world = World::new();
    world.script.reply_for("CHILD fix", "改了一半");
    world.script.reply_for("komo 自动发的", "还是一半");
    let (child, text) = dispatch_and_collect(&world, spawn_request("CHILD fix", "修")).await;

    assert!(
        text.starts_with(&format!(
            "[后台任务 #{}「修」交回了，没说做完没有 · 0 轮工具调用 · ",
            short_handle(child.get())
        )),
        "{text}"
    );
    assert!(text.contains(" · 自动续跑过一次]\n\n还是一半"), "{text}");
    assert_eq!(continues(&world, child).await, 1);
    let data = world.entries_of(TASK_RESULT_ENTRY).await[0]
        .data
        .clone()
        .unwrap();
    assert_eq!(data["task"]["status"], json!("unstated"));
    assert_eq!(
        last_run_of(&world, child).await.1.as_deref(),
        Some("unstated")
    );
}

/// 写了"受阻"的回答直接交回，不续跑。
#[tokio::test(start_paused = true)]
async fn a_blocked_answer_is_reported_without_continuing() {
    let world = World::new();
    world.script.reply_for(
        "CHILD fix",
        &format!("方案的前提不成立。\n{TASK_STATUS_BLOCKED}：直播投影不存历史帧"),
    );
    let (child, text) = dispatch_and_collect(&world, spawn_request("CHILD fix", "修")).await;

    assert!(
        text.starts_with(&format!(
            "[后台任务 #{}「修」受阻 · 0 轮工具调用 · ",
            short_handle(child.get())
        )),
        "{text}"
    );
    assert!(!text.contains("自动续跑"), "{text}");
    assert_eq!(continues(&world, child).await, 0);
    let data = world.entries_of(TASK_RESULT_ENTRY).await[0]
        .data
        .clone()
        .unwrap();
    assert_eq!(data["task"]["status"], json!("blocked"));
    // 同一次提交里 `lastRun` 也记了状态与轮数，清单不用翻交回的 entry 就认得出"受阻"。
    assert_eq!(
        last_run_of(&world, child).await,
        ("completed".to_owned(), Some("blocked".to_owned()), Some(0))
    );
}

/// 带结果契约的回答只放 JSON：不看状态行、不续跑，结局看契约复验。
#[tokio::test(start_paused = true)]
async fn an_answer_under_a_contract_is_reported_without_a_status_line() {
    let world = World::new();
    world.script.reply_for("CHILD check", r#"{"ok": true}"#);
    let request = task::Request {
        contract: Some(
            // HTTP 层把 `--contract` 的裸 schema 包成 `{schema}`（`http/v2/orchestrate.rs::contract_of`），这里直接给包好的。
            serde_json::from_value(json!({ "schema": {
                "type": "object",
                "required": ["ok"],
                "properties": { "ok": { "type": "boolean" } }
            }}))
            .expect("契约"),
        ),
        item: Some("i-3".into()),
        ..spawn_request("CHILD check", "查")
    };
    let (child, text) = dispatch_and_collect(&world, request).await;

    assert!(
        text.starts_with(&format!(
            "[后台任务 #{}「查」已完成 · 0 轮工具调用 · ",
            short_handle(child.get())
        )),
        "{text}"
    );
    assert!(text.contains("（结果契约复验：符合"), "{text}");
    assert_eq!(continues(&world, child).await, 0);
    assert!(
        world.entries_of(TASK_RESULT_ENTRY).await[0]
            .data
            .as_ref()
            .unwrap()
            .get("batchItem")
            .is_none()
    );
    // 契约任务不看状态行，`lastRun` 记成 done（与标题"已完成"一致）。
    assert_eq!(
        last_run_of(&world, child).await,
        ("completed".to_owned(), Some("done".to_owned()), Some(0))
    );
}

/// 父所在的 Session 已经在删（`closing`）时，子任务跑完不再往父交回：交回是内部输入，会在父里起
/// 后继 run，删除流程撤过一遍之后晚到的结果不能再让已删的会话动起来。
#[tokio::test(start_paused = true)]
async fn a_task_finishing_after_its_parent_session_started_closing_reports_nothing() {
    use komo_kernel::durable::{SessionLifecycle, SessionRecord};

    let world = World::new();
    let gate = install(&world);
    let child_gate = Arc::new(Notify::new());
    world.script.calls(&slow_call());
    world.script.reply("dispatched");
    world
        .script
        .push_for("CHILD", gated(&child_gate, &finished("AC is on")));
    let engine = world.open().await;
    let parent = engine
        .commit(|tx| {
            Box::pin(async move {
                let parent = tx
                    .create_conversation_in(
                        "sess-closing",
                        crate::durable::tx::ConversationOwnership::Ownerless,
                    )
                    .await?
                    .id;
                tx.put_session(SessionRecord::new("sess-closing", parent));
                Ok(parent)
            })
        })
        .await
        .unwrap();
    let id = world
        .harness
        .submit(&engine, parent, SubmissionDraft::input("go"))
        .await
        .unwrap();
    world.until_log("start slow #1").await;
    let who = CliCaller {
        conversation: parent,
        run: id,
    };
    spawn(
        &world,
        &engine,
        &who,
        spawn_request("CHILD check the AC", "查空调"),
        "a",
    )
    .await;
    gate.notify_one();
    world.harness.wait(&engine, id).await.unwrap();
    let child = world.child().await;

    // 删除流程开始：父的 Session 进 `closing`。
    engine
        .commit(|tx| {
            Box::pin(async move {
                let mut session = tx.session("sess-closing").await?.expect("session row");
                session.lifecycle = SessionLifecycle::Closing;
                tx.put_session(session);
                Ok(())
            })
        })
        .await
        .unwrap();
    child_gate.notify_one();
    world
        .until(|| async { world.live_of(child).await.run.is_none() })
        .await;

    assert!(world.entries_of(TASK_RESULT_ENTRY).await.is_empty());
    assert!(
        submissions_with(&world, parent, "task-result:")
            .await
            .is_empty()
    );
    assert!(
        world.live_of(parent).await.run.is_none(),
        "the closing parent was not woken up"
    );
    engine.close().await.unwrap();
}

/// D5 契约：派出的同一次提交里给子 conversation 写一条 komo Session 行——`kind=task`、UUIDv7、
/// `parent_session` 是父 conversation 的 Session、title 是任务标题、根与当前分支都是子 conversation；
/// 子 conversation 属于这个新 Session（fork 出来的也是，不继承父的）。
#[tokio::test(start_paused = true)]
async fn a_spawned_task_has_its_own_session_row() {
    use komo_kernel::durable::storage::ConversationQuery;
    use komo_kernel::durable::{SessionKind, SessionRecord};

    let world = World::new();
    let gate = install(&world);
    let child_gate = Arc::new(Notify::new());
    world.script.calls(&slow_call());
    world.script.reply("dispatched");
    world
        .script
        .push_for("CHILD", gated(&child_gate, &finished("ok")));
    world
        .script
        .push_for("CHILD", gated(&child_gate, &finished("ok")));
    let engine = world.open().await;
    // 父是一个属于 komo Session `sess-parent` 的 conversation。
    let parent = engine
        .commit(|tx| {
            Box::pin(async move {
                let parent = tx
                    .create_conversation_in(
                        "sess-parent",
                        crate::durable::tx::ConversationOwnership::Ownerless,
                    )
                    .await?
                    .id;
                tx.put_session(SessionRecord::new("sess-parent", parent));
                Ok(parent)
            })
        })
        .await
        .unwrap();
    let id = world
        .harness
        .submit(&engine, parent, SubmissionDraft::input("go"))
        .await
        .unwrap();
    world.until_log("start slow #1").await;
    let who = CliCaller {
        conversation: parent,
        run: id,
    };
    spawn(
        &world,
        &engine,
        &who,
        spawn_request("CHILD plain", "查空调"),
        "a",
    )
    .await;
    let forked = task::Request {
        fork: true,
        ..spawn_request("CHILD forked", "分支")
    };
    spawn(&world, &engine, &who, forked, "b").await;
    gate.notify_one();
    world.harness.wait(&engine, id).await.unwrap();

    let children = world.children().await;
    assert_eq!(children.len(), 2);
    let storage = world.storage_handle();
    let mut ids = Vec::new();
    for (index, child) in children.iter().enumerate() {
        let record = storage.conversation(*child).await.unwrap().unwrap();
        let session_id = record
            .session
            .clone()
            .expect("a task conversation has a session");
        assert_ne!(session_id, "sess-parent", "not the parent's session");
        assert_eq!(
            record.parent.is_some(),
            index == 1,
            "the second task is the fork"
        );
        let session = storage
            .session(&session_id)
            .await
            .unwrap()
            .expect("its Session row");
        assert_eq!(session.kind, SessionKind::Task);
        assert_eq!(session.parent_session.as_deref(), Some("sess-parent"));
        assert_eq!(session.root_conversation, *child);
        assert_eq!(session.current_branch, *child);
        assert_eq!(
            session.lifecycle,
            komo_kernel::durable::SessionLifecycle::Active
        );
        assert_eq!(
            session.title.as_deref(),
            Some(["查空调", "分支"][index]),
            "the session is named after the task"
        );
        assert!(session.created_at > 0 && session.changed_at == session.created_at);
        // UUIDv7 的字符串。
        let uuid = uuid::Uuid::parse_str(&session_id).unwrap();
        assert_eq!(uuid.get_version_num(), 7);
        ids.push(session_id.clone());
        // 按 Session 能找到它的 conversation。
        let found = storage
            .scan_conversations(
                &ConversationQuery {
                    session: Some(session_id),
                    ..Default::default()
                },
                10,
                None,
            )
            .await
            .unwrap();
        assert_eq!(found.items.len(), 1);
    }
    assert_ne!(ids[0], ids[1]);
    // 父会话的 Session 行没动。
    let parent_session = storage.session("sess-parent").await.unwrap().unwrap();
    assert_eq!(parent_session.kind, SessionKind::Normal);
    child_gate.notify_waiters();
    engine.close().await.unwrap();
}

/// 设计 §4.6 / spec §5.4：子会话是 background 的，不挡父的 idle——子还在跑，父的
/// `wait_for_idle`（含全局）照样返回；锚任务停在 `completing`，子安静了才 terminal。
#[tokio::test(start_paused = true)]
async fn a_running_child_does_not_hold_the_parent_idle() {
    let world = World::new();
    let child_gate = Arc::new(Notify::new());
    world.script.calls(&slow_call());
    world.script.reply("dispatched");
    world.script.reply("noted");
    world
        .script
        .push_for("CHILD", gated(&child_gate, &finished("finally")));
    let (engine, who, gate) = parent_in_a_run(&world).await;
    spawn(
        &world,
        &engine,
        &who,
        spawn_request("CHILD wait", "等"),
        "a",
    )
    .await;
    gate.notify_one();
    world.harness.wait(&engine, who.run).await.unwrap();

    tokio::time::timeout(Duration::from_secs(5), engine.wait_for_idle(Some(CONV)))
        .await
        .expect("the parent is idle")
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), engine.wait_for_idle(None))
        .await
        .expect("the whole session is idle")
        .unwrap();
    let child = world.child().await;
    assert!(world.live_of(child).await.run.is_some());
    let anchor = world.tasks(ANCHOR_KIND).await.remove(0);
    assert!(
        matches!(anchor.state, TaskState::Completing { .. }),
        "the anchor holds while the child works: {:?}",
        anchor.state
    );

    child_gate.notify_one();
    world
        .until(|| async { terminal_completed(&world.tasks(ANCHOR_KIND).await[0]) })
        .await;
    engine.close().await.unwrap();
}

/// 背景任务文档 §2a：追问 = 往已有的子 conversation 提交新输入，它带着自己的历史接着做，结果再交回一次
/// （各自一个请求键）。
#[tokio::test(start_paused = true)]
async fn a_follow_up_goes_into_the_same_child_and_reports_again() {
    let world = World::new();
    let (first, second) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    world.script.calls(&slow_call());
    world.script.reply("dispatched");
    world.script.reply("forwarded");
    world.script.reply("all done");
    world
        .script
        .push_for("CHILD one", gated(&first, &finished("first done")));
    world
        .script
        .push_for("FOLLOW more", gated(&second, &finished("second done")));
    let (engine, who, gate) = parent_in_a_run(&world).await;
    let started = spawn(&world, &engine, &who, spawn_request("CHILD one", "活"), "a").await;
    let child = world.child().await;
    gate.notify_one();
    world.harness.wait(&engine, who.run).await.unwrap();

    // 第一份结果到父（空闲）→ 父跑一轮；那条 Run 里追问（命令带着新 Run 的身份）。
    first.notify_one();
    relayed(&world, "forwarded").await;
    let run = world
        .live_of(CONV)
        .await
        .run
        .and_then(|run| run.inputs.first().copied());
    // 父收到交回后的那一轮已经收尾：追问用一条新的 Run 开着。
    assert!(run.is_none(), "父已经空闲");
    let who = CliCaller {
        conversation: CONV,
        run: world.submit(&engine, "follow up").await,
    };
    let sent = world
        .harness
        .worker_send(
            &engine,
            &who,
            &handle(&started),
            follow_request(&handle(&started), "FOLLOW more"),
            "cli:f:1".into(),
        )
        .await
        .unwrap();
    assert!(!sent.is_error, "{sent:?}");
    assert_eq!(
        world.children().await,
        vec![child],
        "no second child was made"
    );

    second.notify_one();
    relayed(&world, "all done").await;
    assert_eq!(
        outline(&world.messages_in(child).await),
        [
            "system".to_owned(),
            "user: CHILD one".to_owned(),
            format!("assistant: {}", finished("first done")),
            "user: FOLLOW more".to_owned(),
            format!("assistant: {}", finished("second done")),
        ]
    );
    let delivered = submissions_with(&world, CONV, &format!("task-result:{child}:")).await;
    assert_eq!(delivered.len(), 2, "one hand-back per run");
    engine.close().await.unwrap();
}

/// 设计 §4.3：父忙时交回按收件箱规则排队——steer，在 postTools boundary 并进当前 run。
#[tokio::test(start_paused = true)]
async fn a_result_for_a_busy_parent_waits_in_the_inbox_for_the_boundary() {
    let world = World::new();
    world.script.calls(&slow_call());
    world.script.reply("saw the result");
    world
        .script
        .reply_for("CHILD quick", &finished("quick answer"));
    let (engine, who, slow_gate) = parent_in_a_run(&world).await;
    spawn(
        &world,
        &engine,
        &who,
        spawn_request("CHILD quick", "快"),
        "a",
    )
    .await;

    // 子很快跑完；父卡在 `slow` 上，交回的输入在收件箱里排着。
    world
        .until(|| async {
            let inbox = world.inbox().await;
            !inbox.items.is_empty()
        })
        .await;
    let inbox = world.inbox().await;
    assert_eq!(inbox.items.len(), 1);
    let queued = match &inbox.items[0] {
        InboxItem::Steer {
            id,
            content,
            entry,
            internal,
        } => {
            assert!(*internal, "交回的结果是内部输入");
            assert_eq!(entry.as_ref().unwrap().kind, TASK_RESULT_ENTRY);
            assert!(
                matches!(content, komo_kernel::durable::Content::Text(text) if text.starts_with("[后台任务")),
                "{content:?}"
            );
            *id
        }
        other => panic!("a steer item expected, got {other:?}"),
    };
    assert!(matches!(
        world.submission(queued).await.kind,
        SubmissionKind::Input {
            state: InputState::Queued
        }
    ));
    // 放行：postTools boundary 把它放进当前 run，下一次请求看得见。
    slow_gate.notify_one();
    world.harness.wait(&engine, who.run).await.unwrap();
    let outline_now = outline(&world.messages().await);
    assert_eq!(
        &outline_now[..4],
        [
            "system",
            "user: go",
            "assistant calls slow(s1)",
            "result(s1)",
        ]
    );
    assert!(outline_now[4].starts_with("user: [后台任务 #"));
    assert!(
        outline_now[5].starts_with("user: [komo] turn 1 |"),
        "{outline_now:?}"
    );
    assert_eq!(outline_now[6], "assistant: saw the result");
    assert!(world.inbox().await.items.is_empty());
    assert!(matches!(
        input_state(&world.submission(queued).await),
        InputState::Done { .. }
    ));
    engine.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn queued_successes_for_one_item_share_a_parent_answer_without_losing_results() {
    let world = World::new();
    world.script.calls(&slow_call());
    world.script.reply("combined");
    world.script.reply("other item");
    world.script.reply("blocked");
    world.script.reply("separate");
    let (engine, who, gate) = parent_in_a_run(&world).await;
    let long = finished(&format!("{}tail detail", "a".repeat(600)));
    for (index, (item, result)) in [
        ("i-1", long),
        ("i-1", finished("second detail")),
        ("i-2", finished("other detail")),
        ("i-2", TASK_STATUS_BLOCKED.to_owned()),
    ]
    .into_iter()
    .enumerate()
    {
        let prompt = format!("CHILD {index}");
        world.script.reply_for(&prompt, &result);
        let mut request = spawn_request(&prompt, &prompt);
        request.item = Some(item.into());
        spawn(&world, &engine, &who, request, &index.to_string()).await;
        world
            .until(|| async { world.inbox().await.items.len() == index + 1 })
            .await;
    }
    let queued = world.inbox().await.items;
    let mut external = queued[0].clone();
    let InboxItem::Steer { internal, .. } = &mut external else {
        panic!()
    };
    *internal = false;
    assert!(super::super::orchestration::report::batch_item(&external).is_none());
    gate.notify_one();
    let mut answers = Vec::new();
    for item in queued {
        let delivered = world.harness.wait(&engine, item.id()).await.unwrap();
        let InputState::Done { answer, .. } = input_state(&delivered) else {
            panic!("{delivered:?}");
        };
        answers.push(answer);
    }
    assert_eq!(answers[0], answers[1]);
    assert_ne!(answers[1], answers[2]);
    assert_ne!(answers[2], answers[3]);
    let results = world.entries_of(TASK_RESULT_ENTRY).await;
    assert_eq!(results.len(), 4);
    assert!(text_of(&results[0].model.as_ref().unwrap()[0]).contains("tail detail"));
    assert!(text_of(&results[1].model.as_ref().unwrap()[0]).contains("second detail"));
    engine.close().await.unwrap();
}

/// 设计 §5 / spec §6：重启不会让同一次收尾交两次。子 run 在飞时重启 → 重启后跑完交一次；交回
/// 之后再重启 → 还是一条；同一个请求键再受理拿回原来那条。
#[tokio::test(start_paused = true)]
async fn a_restart_never_hands_the_same_result_back_twice() {
    let world = World::new();
    world.script.calls(&slow_call());
    world.script.reply("dispatched");
    world.script.reply("noted once");
    world.script.push_for("CHILD flaky", Step::Hang);
    world
        .script
        .reply_for("CHILD flaky", &finished("survived the restart"));
    let (engine, who, gate) = parent_in_a_run(&world).await;
    spawn(
        &world,
        &engine,
        &who,
        spawn_request("CHILD flaky", "不稳"),
        "a",
    )
    .await;
    gate.notify_one();
    world.harness.wait(&engine, who.run).await.unwrap();
    let child = world.child().await;
    world
        .until(|| async { world.script.requests_for("CHILD flaky").len() == 1 })
        .await;

    // 子的请求在飞时重启：重启后重发，跑完，交回一次。
    let engine = world.restart(engine).await;
    relayed(&world, "noted once").await;
    let delivered = submissions_with(&world, CONV, &format!("task-result:{child}:")).await;
    assert_eq!(delivered.len(), 1);
    let key = delivered[0].request_id.clone().unwrap();

    // 交回之后再重启：什么都不会补交。
    let engine = world.restart(engine).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(
        submissions_with(&world, CONV, "task-result:").await.len(),
        1
    );
    assert_eq!(world.entries_of(TASK_RESULT_ENTRY).await.len(), 1);
    // 同一个请求键再来一次，拿回原来那条，不新增。
    let again = world
        .harness
        .submit(
            &engine,
            CONV,
            SubmissionDraft::input("dup").with_request_id(key),
        )
        .await
        .unwrap();
    assert_eq!(again, delivered[0].id);
    assert_eq!(world.entries_of(TASK_RESULT_ENTRY).await.len(), 1);
    engine.close().await.unwrap();
}

/// 现行规则（`docs/background-tasks.md`）：任务是独立的会话，取消父的 run 不连带它；子跑完照样
/// 交回，父空闲了就开一轮。
#[tokio::test(start_paused = true)]
async fn cancelling_the_parent_leaves_the_child_running() {
    let world = World::new();
    let child_gate = Arc::new(Notify::new());
    world.script.calls(&slow_call());
    world.script.reply("noted the late result");
    world
        .script
        .push_for("CHILD long", gated(&child_gate, &finished("long result")));
    let (engine, who, slow_gate) = parent_in_a_run(&world).await;
    spawn(
        &world,
        &engine,
        &who,
        spawn_request("CHILD long", "长"),
        "a",
    )
    .await;

    world
        .harness
        .abort_conversation(&engine, CONV)
        .await
        .unwrap();
    let settled = world.harness.wait(&engine, who.run).await.unwrap();
    assert!(matches!(
        input_state(&settled),
        InputState::Unanswered { ref reason, .. } if reason == "aborted"
    ));
    let child = world.child().await;
    assert!(
        world.live_of(child).await.run.is_some(),
        "the child was not cancelled"
    );
    let anchor = world.tasks(ANCHOR_KIND).await.remove(0);
    assert!(!anchor.abort_requested);

    child_gate.notify_one();
    drop(slow_gate);
    relayed(&world, "noted the late result").await;
    assert!(
        user_texts(&world.messages().await)
            .last()
            .unwrap()
            .contains("long result")
    );
    engine.close().await.unwrap();
}

/// 显式取消子任务走引擎的 abort：子的 run 以 aborted 收尾，父收到一条"没有完成"。
#[tokio::test(start_paused = true)]
async fn aborting_the_child_reports_that_it_did_not_finish() {
    let world = World::new();
    world.script.calls(&slow_call());
    world.script.reply("dispatched");
    world.script.reply("it was cancelled");
    world.script.push_for("CHILD stuck", Step::Hang);
    let (engine, who, gate) = parent_in_a_run(&world).await;
    spawn(
        &world,
        &engine,
        &who,
        task::Request {
            item: Some("i-3".into()),
            ..spawn_request("CHILD stuck", "卡住")
        },
        "a",
    )
    .await;
    gate.notify_one();
    world.harness.wait(&engine, who.run).await.unwrap();
    let child = world.child().await;
    world
        .until(|| async { world.script.requests_for("CHILD stuck").len() == 1 })
        .await;

    world
        .harness
        .abort_conversation(&engine, child)
        .await
        .unwrap();
    relayed(&world, "it was cancelled").await;
    let text = user_texts(&world.messages().await).remove(1);
    assert!(
        text.starts_with(&format!(
            "[后台任务 #{}「卡住」没有完成 · 0 轮工具调用 · ",
            short_handle(child.get())
        )),
        "{text}"
    );
    assert!(text.contains("]\n\n已取消"), "{text}");
    assert!(world.live_of(child).await.run.is_none());
    assert!(
        world.entries_of(TASK_RESULT_ENTRY).await[0]
            .data
            .as_ref()
            .unwrap()
            .get("batchItem")
            .is_none()
    );
    // 没完成的收尾没有状态，轮数照记。
    assert_eq!(
        last_run_of(&world, child).await,
        ("cancelled".to_owned(), None, Some(0))
    );
    engine.close().await.unwrap();
}

/// 查进度（`komo worker status`）：只读，不往子里提交任何东西；运行中与已完成都说得清。
#[tokio::test(start_paused = true)]
async fn a_status_query_reads_the_child_without_disturbing_it() {
    let world = World::new();
    let child_gate = Arc::new(Notify::new());
    world.script.calls(&slow_call());
    world.script.reply("dispatched");
    world.script.reply("noted the result");
    world
        .script
        .push_for("CHILD slow work", gated(&child_gate, &finished("AC is on")));
    let (engine, who, gate) = parent_in_a_run(&world).await;
    spawn(
        &world,
        &engine,
        &who,
        spawn_request("CHILD slow work", "慢活"),
        "a",
    )
    .await;
    let child = world.child().await;
    gate.notify_one();
    world.harness.wait(&engine, who.run).await.unwrap();
    world
        .until(|| async { world.script.requests_for("CHILD slow work").len() == 1 })
        .await;
    let before = world.entries_in(child).await.len();

    let running = world
        .harness
        .worker_status(&engine, Some(CONV), &child.to_string())
        .await
        .unwrap();
    assert!(
        running
            .text
            .starts_with(&format!("#{}「慢活」：运行中", short_handle(child.get()))),
        "{}",
        running.text
    );
    assert_eq!(
        world.entries_in(child).await.len(),
        before,
        "nothing was submitted"
    );

    child_gate.notify_one();
    relayed(&world, "noted the result").await;
    let done = world
        .harness
        .worker_status(&engine, Some(CONV), &format!("#{child}"))
        .await
        .unwrap();
    assert!(
        done.text.contains("已完成") && done.text.contains("最终回复：AC is on"),
        "{}",
        done.text
    );
    engine.close().await.unwrap();
}

// ------------------------------------------------------------ monitor

async fn monitors(world: &World) -> Vec<monitor::MonitorRecord> {
    monitor::list(&*world.storage_handle()).await.unwrap()
}

async fn start_monitor(
    world: &World,
    engine: &Engine,
    who: &CliCaller,
    request: monitor::Request,
    nonce: &str,
) -> Reply {
    world
        .harness
        .monitor_start(engine, who, request, format!("cli:{}:{nonce}", who.run))
        .await
        .unwrap()
}

/// 登记在新存储里：谁挂的、命令、时限、截止、`resume_after_restart`；重启后照样读得出来。
#[tokio::test(start_paused = true)]
async fn a_monitor_is_registered_started_and_readable_after_a_restart() {
    let world = World::new();
    world.script.calls(&slow_call());
    world.script.reply("watching");
    let (engine, who, gate) = parent_in_a_run(&world).await;
    let reply = start_monitor(
        &world,
        &engine,
        &who,
        monitor_request("盯日志", true, 30, false),
        "a",
    )
    .await;
    gate.notify_one();
    world.harness.wait(&engine, who.run).await.unwrap();

    let records = monitors(&world).await;
    assert_eq!(records.len(), 1);
    let record = &records[0];
    assert_eq!(record.state, MonitorState::Running);
    assert!(record.resume_after_restart);
    assert_eq!(record.conversation, CONV);
    assert_eq!(record.command, "poll-status");
    assert_eq!(record.deadline - record.started_at, 30 * 60_000);
    assert_eq!(
        reply.text,
        format!(
            "已开始监听 #{}：盯日志（最长 30 分钟）。事件会以 [监听 #{}…] 开头的消息交回。",
            record.handle(),
            record.handle()
        )
    );
    assert_eq!(
        world.orch.launches(),
        vec![(
            super::super::orchestration::LaunchMode::Fresh,
            record.id,
            30 * 60_000
        )]
    );

    let before = records.clone();
    let engine = world.restart(engine).await;
    assert_eq!(monitors(&world).await, before);
    engine.close().await.unwrap();
}

/// `--on-exit`：登记里记着 `Exit`（gateway 的运行器据此不交回中途的输出），回执说明只在退出时唤醒一次。
#[tokio::test(start_paused = true)]
async fn an_on_exit_monitor_is_registered_as_such_and_the_receipt_says_it_wakes_once() {
    let world = World::new();
    world.script.calls(&slow_call());
    world.script.reply("waiting");
    let (engine, who, gate) = parent_in_a_run(&world).await;
    let reply = start_monitor(
        &world,
        &engine,
        &who,
        monitor_request("跑全量测试", false, 30, true),
        "a",
    )
    .await;
    gate.notify_one();
    world.harness.wait(&engine, who.run).await.unwrap();

    let records = monitors(&world).await;
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].delivery, monitor::MonitorDelivery::Exit);
    assert!(reply.text.contains("进程退出时会"), "{}", reply.text);
    assert!(reply.text.contains("唤醒你一次"), "{}", reply.text);
    assert!(!reply.text.contains("事件会以"), "{}", reply.text);
    engine.close().await.unwrap();
}

/// 起不来：登记收成 `ended{start_failed}`，结果是失败。
#[tokio::test(start_paused = true)]
async fn a_monitor_that_cannot_start_is_recorded_as_ended() {
    let world = World::new();
    *world.orch.fail_start.lock().unwrap() = Some("bwrap 不见了".into());
    world.script.calls(&slow_call());
    world.script.reply("sorry");
    let (engine, who, gate) = parent_in_a_run(&world).await;
    let reply = start_monitor(
        &world,
        &engine,
        &who,
        monitor_request("x", false, 5, false),
        "a",
    )
    .await;
    assert!(reply.is_error);
    assert_eq!(reply.text, "挂不上监听：bwrap 不见了");
    assert!(matches!(
        monitors(&world).await[0].state,
        MonitorState::Ended { ref reason, .. } if reason == "start_failed"
    ));
    gate.notify_one();
    engine.close().await.unwrap();
}

/// 结束消息与登记状态同一次提交：只有第一个结束它的人赢；停掉之后再 `finish` 是空操作；事件按
/// 请求键幂等。
#[tokio::test(start_paused = true)]
async fn a_finished_monitor_hands_back_exactly_one_end_message() {
    let world = World::new();
    world.script.calls(&slow_call());
    world.script.reply("watching");
    world.script.reply("saw the event");
    world.script.reply("saw the end");
    let (engine, who, gate) = parent_in_a_run(&world).await;
    start_monitor(
        &world,
        &engine,
        &who,
        monitor_request("盯", false, 30, false),
        "a",
    )
    .await;
    gate.notify_one();
    world.harness.wait(&engine, who.run).await.unwrap();
    let monitor_id = monitors(&world).await[0].id;

    // 事件：同一个请求键再来一次拿回原来那条。
    let draft = || monitor::event_draft(monitor_id, "盯", "1:1", "[监听 #x「盯」]\nline");
    let event = world.harness.submit(&engine, CONV, draft()).await.unwrap();
    assert_eq!(
        world.harness.submit(&engine, CONV, draft()).await.unwrap(),
        event
    );
    world.harness.wait(&engine, event).await.unwrap();

    let message = format!("[监听 #{monitor_id}「盯」已结束]\n\nexit=0");
    assert!(
        world
            .harness
            .finish_monitor(
                &engine,
                monitor_id,
                "exit",
                Some("已结束：脚本退出（exit=0）"),
                message.clone()
            )
            .await
            .unwrap()
    );
    assert!(
        !world
            .harness
            .finish_monitor(&engine, monitor_id, "exit", None, message.clone())
            .await
            .unwrap(),
        "the second finish is a no-op"
    );
    relayed(&world, "saw the end").await;
    assert_eq!(
        submissions_with(&world, CONV, &format!("monitor-end:{monitor_id}"))
            .await
            .len(),
        1
    );
    assert!(user_texts(&world.messages().await).contains(&message));
    engine.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn monitor_delivery_filters_wakes_but_always_records_the_outcome() {
    use monitor::{
        MonitorDelivery::{Failure, Silent},
        MonitorEnd,
    };
    let world = World::new();
    world.script.calls(&slow_call());
    world.script.reply("done");
    let (engine, who, gate) = parent_in_a_run(&world).await;
    for (key, delivery, end, wakes) in [
        ("ok", Failure, MonitorEnd::Exit(Some(0)), false),
        ("error", Failure, MonitorEnd::Exit(Some(1)), true),
        ("signal", Failure, MonitorEnd::Exit(None), true),
        ("timeout", Failure, "timeout".into(), true),
        ("quiet", Silent, MonitorEnd::Exit(Some(1)), false),
        ("restart", Silent, "interrupted".into(), false),
    ] {
        let mut request = monitor_request(key, false, 30, false);
        request.delivery = delivery;
        let reply = start_monitor(&world, &engine, &who, request, key).await;
        let id = reply.result["id"].as_u64().unwrap();
        assert!(
            world
                .harness
                .finish_monitor(&engine, id, end, Some(key), key.into())
                .await
                .unwrap()
        );
        let records = monitors(&world).await;
        let record = records.iter().find(|record| record.id == id).unwrap();
        assert!(
            matches!(&record.state, MonitorState::Ended { detail: Some(detail), .. } if detail == key)
        );
        // 结束消息、退出码、交回没有都记在登记里（不交回的也记），界面的监听详情看它。
        let MonitorState::Ended {
            code,
            output,
            delivered,
            ..
        } = &record.state
        else {
            unreachable!()
        };
        assert_eq!(output.as_deref(), Some(key), "{key}");
        assert_eq!(*delivered, Some(wakes), "{key}");
        let want_code = match key {
            "ok" => Some(0),
            "error" | "quiet" => Some(1),
            _ => None,
        };
        assert_eq!(*code, want_code, "{key}");
        assert_eq!(
            submissions_with(&world, CONV, &format!("monitor-end:{id}"))
                .await
                .len(),
            usize::from(wakes),
            "{key}"
        );
    }
    gate.notify_one();
    world.harness.wait(&engine, who.run).await.unwrap();
    engine.close().await.unwrap();
}

/// gateway 接手的、不是 `monitor start` 挂的进程（`bash` 转后台，`docs/monitor.md` §8）：`register_monitor`
/// 登记之后，结束消息与登记同一次提交，重启对账把没结束的判为中断。
#[tokio::test(start_paused = true)]
async fn a_registered_foreign_process_is_finishable_and_reconciled() {
    let world = World::new();
    let engine = world.open().await;
    let record = |id: u64, title: &str| monitor::MonitorRecord {
        id,
        conversation: CONV,
        title: title.into(),
        command: "sleep 600".into(),
        cwd: ".".into(),
        timeout_minutes: 0,
        resume_after_restart: true,
        detached: true,
        script: false,
        delivery: monitor::MonitorDelivery::Exit,
        started_at: 0,
        deadline: i64::MAX,
        state: MonitorState::Running,
    };
    for (id, title) in [(9001, "转后台甲"), (9002, "转后台乙")] {
        world
            .harness
            .register_monitor(&engine, record(id, title))
            .await
            .unwrap();
    }
    assert_eq!(monitors(&world).await.len(), 2);

    // 一条自己结束：结束消息交回一次，再结束是空操作。
    let message = "[后台命令 #9002「转后台乙」结束] 退出码 0".to_owned();
    world.script.reply("saw the end");
    assert!(
        world
            .harness
            .finish_monitor(&engine, 9002, "exit", Some("退出码 0"), message.clone())
            .await
            .unwrap()
    );
    assert!(
        !world
            .harness
            .finish_monitor(&engine, 9002, "exit", None, message)
            .await
            .unwrap()
    );

    // 没结束的重启之后判为中断，不重挂。
    world
        .harness
        .register_monitor(&engine, record(9003, "转后台丙"))
        .await
        .unwrap();
    world.script.reply("saw the interruption");
    let engine = world.restart(engine).await;
    let done = world.harness.reconcile_monitors(&engine).await.unwrap();
    let ended: Vec<u64> = done
        .iter()
        .filter_map(|item| match item {
            Reconciled::Ended(id, reason) if reason == "interrupted" => Some(*id),
            _ => None,
        })
        .collect();
    assert!(ended.contains(&9003), "{done:?}");
    engine.close().await.unwrap();
}

/// 重启后对账（`docs/monitor.md` §5）：声明了 `resume_after_restart` 且还有 ≥1 分钟的重挂（同一个
/// id、时限接着算），没声明的交回"已中断"，临近截止的交回"时限已经到了"；再对一次不会重复。
#[tokio::test(start_paused = true)]
async fn reconciling_after_a_restart_resumes_the_declared_and_interrupts_the_rest() {
    let world = World::new();
    world.script.calls(&slow_call());
    world.script.reply("three watchers");
    let (engine, who, gate) = parent_in_a_run(&world).await;
    for (nonce, title, resumable, minutes) in [
        ("a", "可重挂", true, 30),
        ("b", "不可重挂", false, 30),
        ("c", "快到期", true, 1),
    ] {
        start_monitor(
            &world,
            &engine,
            &who,
            monitor_request(title, resumable, minutes, false),
            nonce,
        )
        .await;
    }
    gate.notify_one();
    world.harness.wait(&engine, who.run).await.unwrap();
    let ids: Vec<u64> = monitors(&world).await.iter().map(|r| r.id).collect();
    assert_eq!(ids.len(), 3);
    // 之后的请求都卡住：这里只看登记与交回，不关心父怎么答。
    for _ in 0..4 {
        world.script.push(Step::Hang);
    }
    tokio::time::sleep(Duration::from_secs(20)).await;

    let engine = world.restart(engine).await;
    world.orch.forget_processes();
    let done = world.harness.reconcile_monitors(&engine).await.unwrap();
    assert_eq!(
        done,
        vec![
            Reconciled::Resumed(ids[0]),
            Reconciled::Ended(ids[1], "interrupted".into()),
            Reconciled::Ended(ids[2], "timeout".into()),
        ]
    );
    let resume = world
        .orch
        .launches()
        .into_iter()
        .find(|launch| launch.0 == super::super::orchestration::LaunchMode::Resume)
        .unwrap();
    assert_eq!(resume.1, ids[0]);
    assert_eq!(
        resume.2,
        30 * 60_000 - 20_000,
        "the remaining time carries on"
    );
    let states: Vec<_> = monitors(&world)
        .await
        .into_iter()
        .map(|r| r.state)
        .collect();
    assert_eq!(states[0], MonitorState::Running);
    assert!(matches!(&states[1], MonitorState::Ended { reason, .. } if reason == "interrupted"));
    assert!(matches!(&states[2], MonitorState::Ended { reason, .. } if reason == "timeout"));
    for ended in [ids[1], ids[2]] {
        assert_eq!(
            submissions_with(&world, CONV, &format!("monitor-end:{ended}"))
                .await
                .len(),
            1
        );
    }
    // 再对一次：只剩还在跑的那个被再问一遍，已结束的不会再交回。
    let again = world.harness.reconcile_monitors(&engine).await.unwrap();
    assert_eq!(again, vec![Reconciled::Resumed(ids[0])]);
    assert_eq!(
        submissions_with(&world, CONV, "monitor-end:").await.len(),
        2
    );
    engine.close().await.unwrap();
}

// ------------------------------------------------------------ 取消与失败不丢内部输入

/// 父忙时排着的任务结果是内部输入：取消父不撤它。父的 run 一收尾就在同一次提交里用它起后继 run，
/// 模型看到 `task.result` 并把结论转告用户（旧 komo 取消 home 的 Run 不动任务结果；
/// `docs/background-tasks.md`）。
#[tokio::test(start_paused = true)]
async fn a_task_result_queued_for_a_busy_parent_survives_cancelling_the_parent() {
    let world = World::new();
    world.script.calls(&slow_call());
    world.script.reply("told the user");
    world
        .script
        .reply_for("CHILD quick", &finished("quick answer"));
    let (engine, who, _gate) = parent_in_a_run(&world).await;
    spawn(
        &world,
        &engine,
        &who,
        spawn_request("CHILD quick", "快"),
        "a",
    )
    .await;
    world
        .until(|| async { !world.inbox().await.items.is_empty() })
        .await;
    let queued = world.inbox().await.items[0].id();

    world
        .harness
        .abort_conversation(&engine, CONV)
        .await
        .unwrap();
    let settled = world.harness.wait(&engine, who.run).await.unwrap();
    assert!(matches!(
        input_state(&settled),
        InputState::Unanswered { ref reason, .. } if reason == "aborted"
    ));
    let delivered = world.harness.wait(&engine, queued).await.unwrap();

    assert!(matches!(input_state(&delivered), InputState::Done { .. }));
    assert!(world.inbox().await.items.is_empty());
    let entries = world.entries_of(TASK_RESULT_ENTRY).await;
    assert_eq!(entries.len(), 1, "the result became a task.result input");
    let last = world.script.requests().last().unwrap().clone();
    assert!(
        user_texts(&last).last().unwrap().contains("quick answer"),
        "the model saw the task result"
    );
    assert_eq!(
        outline(&world.messages().await).last().unwrap(),
        "assistant: told the user"
    );
    engine.close().await.unwrap();
}

/// 父的 run 模型失败（`model_error`）时排着的任务结果也紧接着跑，不卡到用户下次说话。
#[tokio::test(start_paused = true)]
async fn a_task_result_queued_for_a_parent_whose_model_fails_runs_right_after() {
    let world = World::new();
    let (model_gate, child_gate) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    world.script.calls(&slow_call());
    world.script.push(Step::Gate(
        model_gate.clone(),
        Box::new(Step::Error(rejected(400))),
    ));
    world.script.reply("told the user");
    world
        .script
        .push_for("CHILD slow", gated(&child_gate, &finished("late answer")));
    let (engine, who, gate) = parent_in_a_run(&world).await;
    spawn(
        &world,
        &engine,
        &who,
        spawn_request("CHILD slow", "慢"),
        "a",
    )
    .await;
    gate.notify_one();
    // 父的第二次请求卡在 `model_gate` 上（父忙），这时子收尾：交回的结果排进收件箱。
    world
        .until(|| async { world.script.request_count() >= 2 })
        .await;
    child_gate.notify_one();
    world
        .until(|| async { !world.inbox().await.items.is_empty() })
        .await;
    let queued = world.inbox().await.items[0].id();

    model_gate.notify_one();
    let failed = world.harness.wait(&engine, who.run).await.unwrap();
    assert!(matches!(
        input_state(&failed),
        InputState::Unanswered { ref reason, .. } if reason == "model_error"
    ));
    let delivered = world.harness.wait(&engine, queued).await.unwrap();

    assert!(matches!(input_state(&delivered), InputState::Done { .. }));
    assert!(
        user_texts(&world.messages().await)
            .last()
            .unwrap()
            .contains("late answer")
    );
    assert_eq!(
        outline(&world.messages().await).last().unwrap(),
        "assistant: told the user"
    );
    engine.close().await.unwrap();
}

/// 监听的事件与结束消息同样是内部输入：父被取消后仍送达，父再跑一轮。
#[tokio::test(start_paused = true)]
async fn monitor_messages_queued_for_a_busy_parent_survive_cancelling_it() {
    let world = World::new();
    world.script.calls(&slow_call());
    world.script.reply("told the user");
    world.script.reply("and the rest");
    let (engine, who, _gate) = parent_in_a_run(&world).await;
    start_monitor(
        &world,
        &engine,
        &who,
        monitor_request("盯", false, 30, false),
        "a",
    )
    .await;
    let monitor_id = monitors(&world).await[0].id;

    let event = world
        .harness
        .submit(
            &engine,
            CONV,
            monitor::event_draft(monitor_id, "盯", "1:1", "[监听 #x「盯」]\nline"),
        )
        .await
        .unwrap();
    let message = format!("[监听 #{monitor_id}「盯」已结束]\n\nexit=0");
    assert!(
        world
            .harness
            .finish_monitor(&engine, monitor_id, "exit", None, message.clone())
            .await
            .unwrap()
    );
    let end = submissions_with(&world, CONV, "monitor-end:")
        .await
        .remove(0)
        .id;
    assert_eq!(world.inbox().await.items.len(), 2);

    world
        .harness
        .abort_conversation(&engine, CONV)
        .await
        .unwrap();
    world.harness.wait(&engine, who.run).await.unwrap();
    for submission in [event, end] {
        let settled = world.harness.wait(&engine, submission).await.unwrap();
        assert!(
            matches!(input_state(&settled), InputState::Done { .. }),
            "{settled:?}"
        );
    }
    let texts = user_texts(&world.messages().await);
    assert!(texts.contains(&message), "{texts:?}");
    assert!(texts.iter().any(|text| text.contains("line")), "{texts:?}");
    assert_eq!(world.entries_of("monitor.event").await.len(), 1);
    assert_eq!(world.entries_of("monitor.end").await.len(), 1);
    assert!(world.inbox().await.items.is_empty());
    engine.close().await.unwrap();
}

// ------------------------------------------------------------ Turso 文件库

/// 派出 → 子 run → 交回，全在 Turso 的提交线上：锚任务 / 子 conversation / 第一条输入同一次提交，
/// 交回与子 run 的收尾同一次提交；关库重开之后一切都在，也不会补交第二次。
#[tokio::test]
async fn a_dispatched_task_reports_back_once_on_a_turso_database() {
    let dir = tempfile::tempdir().unwrap();
    let world = World::turso(dir.path());
    let child_gate = Arc::new(Notify::new());
    world.script.calls(&slow_call());
    world.script.reply("dispatched");
    world.script.reply("got it");
    world
        .script
        .push_for("CHILD on disk", gated(&child_gate, &finished("stored")));
    let (engine, who, gate) = parent_in_a_run(&world).await;
    spawn(
        &world,
        &engine,
        &who,
        spawn_request("CHILD on disk", "落盘"),
        "a",
    )
    .await;
    gate.notify_one();
    world.harness.wait(&engine, who.run).await.unwrap();
    let child = world.child().await;
    assert!(world.live_of(child).await.run.is_some());

    child_gate.notify_one();
    relayed(&world, "got it").await;
    let delivered = submissions_with(&world, CONV, &format!("task-result:{child}:")).await;
    assert_eq!(delivered.len(), 1);

    let engine = world.restart(engine).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(world.children().await, vec![child]);
    assert_eq!(
        submissions_with(&world, CONV, "task-result:").await.len(),
        1
    );
    assert_eq!(world.entries_of(TASK_RESULT_ENTRY).await.len(), 1);
    assert_eq!(
        outline(&world.messages_in(child).await),
        [
            "system".to_owned(),
            "user: CHILD on disk".to_owned(),
            format!("assistant: {}", finished("stored")),
        ]
    );
    engine.close().await.unwrap();
}

/// 取消父之后"重启"：排着的任务结果没丢——取消提交里它已经成了后继 run 的输入，重启后那条 run 照常
/// 接着跑（重放请求），父把结论转告用户；结果不会补交第二次。
#[tokio::test]
async fn a_task_result_kept_through_a_cancel_runs_on_after_reopening_a_turso_database() {
    let dir = tempfile::tempdir().unwrap();
    let world = World::turso(dir.path());
    let stuck = Arc::new(Notify::new());
    world.script.calls(&slow_call());
    // 后继 run 的请求卡住，"重启"落在它进行中；重启后重放的请求拿下一步。
    world
        .script
        .push(Step::Gate(stuck.clone(), Box::new(Step::Hang)));
    world.script.reply("told the user");
    world.script.reply_for("CHILD on disk", &finished("stored"));
    let (engine, who, _gate) = parent_in_a_run(&world).await;
    spawn(
        &world,
        &engine,
        &who,
        spawn_request("CHILD on disk", "落盘"),
        "a",
    )
    .await;
    world
        .until(|| async { !world.inbox().await.items.is_empty() })
        .await;
    let queued = world.inbox().await.items[0].id();

    world
        .harness
        .abort_conversation(&engine, CONV)
        .await
        .unwrap();
    assert!(matches!(
        input_state(&world.harness.wait(&engine, who.run).await.unwrap()),
        InputState::Unanswered { ref reason, .. } if reason == "aborted"
    ));
    // 取消之后：结果是后继 run 的输入（已放置），收件箱空了。
    assert!(world.inbox().await.items.is_empty());
    assert!(matches!(
        input_state(&world.submission(queued).await),
        InputState::Placed { .. }
    ));
    assert!(world.live().await.run.is_some());

    let engine = world.restart(engine).await;
    relayed(&world, "told the user").await;
    let delivered = world.harness.wait(&engine, queued).await.unwrap();
    assert!(matches!(input_state(&delivered), InputState::Done { .. }));
    assert_eq!(world.entries_of(TASK_RESULT_ENTRY).await.len(), 1);
    assert_eq!(
        submissions_with(&world, CONV, "task-result:").await.len(),
        1
    );
    assert!(world.live().await.run.is_none());
    engine.close().await.unwrap();
}

/// 监听的登记在 Turso 上：挂上、关库重开仍读得出 `resume_after_restart` 与截止；对账按它决定
/// 重挂还是交回"已中断"。
#[tokio::test]
async fn the_monitor_registry_survives_reopening_a_turso_database() {
    let dir = tempfile::tempdir().unwrap();
    let world = World::turso(dir.path());
    world.script.calls(&slow_call());
    world.script.reply("two watchers");
    let (engine, who, gate) = parent_in_a_run(&world).await;
    start_monitor(
        &world,
        &engine,
        &who,
        monitor_request("可重挂", true, 30, false),
        "a",
    )
    .await;
    start_monitor(
        &world,
        &engine,
        &who,
        monitor_request("不可重挂", false, 30, false),
        "b",
    )
    .await;
    gate.notify_one();
    world.harness.wait(&engine, who.run).await.unwrap();
    let before = monitors(&world).await;
    assert_eq!(before.len(), 2);

    let engine = world.restart(engine).await;
    world.orch.forget_processes();
    assert_eq!(monitors(&world).await, before);
    // 之后父的请求卡住：只看登记与交回。
    world.script.push(Step::Hang);
    let done = world.harness.reconcile_monitors(&engine).await.unwrap();
    assert_eq!(
        done,
        vec![
            Reconciled::Resumed(before[0].id),
            Reconciled::Ended(before[1].id, "interrupted".into()),
        ]
    );
    assert_eq!(
        submissions_with(&world, CONV, &format!("monitor-end:{}", before[1].id))
            .await
            .len(),
        1
    );
    engine.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn working_memory_is_fork_only_and_handoff_does_not_overwrite_the_parent() {
    use super::super::working;
    for fork in [false, true] {
        let world = World::new();
        let child_gate = Arc::new(Notify::new());
        world.script.calls(&slow_call());
        world.script.reply("dispatched");
        world.script.reply("relayed");
        world
            .script
            .push_for("CHILD", gated(&child_gate, &finished("ok")));
        let (engine, who, gate) = parent_in_a_run(&world).await;
        let save = |id, goal: &'static str| {
            engine.commit(move |tx| {
                Box::pin(async move {
                    working::save(
                        tx,
                        id,
                        Some(serde_json::from_value(json!({"goal":goal})).unwrap()),
                    )
                    .await
                })
            })
        };
        save(CONV, "parent-goal").await.unwrap();
        spawn(
            &world,
            &engine,
            &who,
            task::Request {
                fork,
                ..spawn_request("CHILD", "child")
            },
            "a",
        )
        .await;
        let child = world.child().await;
        let storage = world.storage_handle();
        let state = storage
            .find_document(&working::address(child))
            .await
            .unwrap();
        assert_eq!(state.is_some(), fork);
        save(child, "worker-goal").await.unwrap();
        gate.notify_one();
        world.harness.wait(&engine, who.run).await.unwrap();
        child_gate.notify_one();
        world
            .until(|| async {
                world.entries_of(TASK_RESULT_ENTRY).await.len() == 1
                    && world.live().await.run.is_none()
            })
            .await;
        let result = world.entries_of(TASK_RESULT_ENTRY).await.pop().unwrap();
        assert!(text_of(&result.model.unwrap()[0]).contains("worker-goal"));
        let parent = storage
            .find_document(&working::address(CONV))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(parent.value["memory"]["goal"], "parent-goal");
        engine.close().await.unwrap();
    }
}
