//! Item 的评论日志、向用户提问与答复、worker 与 Item 的绑定（`docs/lean.md` §7.2、§7.3、§7.5、§7.6）。
//!
//! 父的 Run 靠一个卡住的写工具 `slow` 保持在跑，测试在它卡着的时候以那条 Run 的身份调命令（同 `commands.rs`）。

use std::sync::Arc;

use komo_kernel::protocol::item::NoteKind;
use komo_kernel::types::ids::SessionId;
use komo_kernel::types::task::TASK_STATUS_DONE;
use serde_json::json;
use tokio::sync::Notify;

use super::super::orchestration::item::{self, Ask};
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
    }
}

fn ask(question: &str, replace: Option<&str>) -> Ask {
    Ask {
        author: "agent:sess-1".into(),
        session: SessionId::from_raw("sess-1"),
        question: question.into(),
        options: vec!["A. 立即回滚".into(), "B. 先观察 30 分钟".into()],
        recommend: Some("B. 先观察 30 分钟".into()),
        replace: replace.map(str::to_owned),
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

/// 问题落进评论日志、进"等你"清单；同一个请求键重发得到同一条；同一个 Item 已有未答的就拒，
/// 报错写明怎么换（`--replace`）；换掉之后旧的那条有一条撤回的答复，清单里只剩新的。
#[tokio::test(start_paused = true)]
async fn a_question_is_logged_listed_deduplicated_and_only_one_may_be_open() {
    let world = World::new();
    let (engine, who, gate, _send) = parent_in_a_run(&world).await;
    let first = world
        .harness
        .item_ask(
            &engine,
            &who,
            "i-3",
            ask("要不要现在回滚？", None),
            "cli:run:1".into(),
        )
        .await
        .unwrap()
        .expect("问得出去");
    assert_eq!(first.id, "q1");
    assert_eq!(first.kind, NoteKind::Question);
    assert_eq!(first.recommend.as_deref(), Some("B. 先观察 30 分钟"));
    let again = world
        .harness
        .item_ask(
            &engine,
            &who,
            "i-3",
            ask("要不要现在回滚？", None),
            "cli:run:1".into(),
        )
        .await
        .unwrap()
        .expect("同键重发");
    assert_eq!(again, first, "同一个请求键得到同一条");

    let refused = world
        .harness
        .item_ask(
            &engine,
            &who,
            "i-3",
            ask("换个问法", None),
            "cli:run:2".into(),
        )
        .await
        .unwrap()
        .expect_err("同一个 Item 同时只有一个未答的问题");
    assert!(refused.contains("i-3 已有未答的 #q1"), "{refused}");
    assert!(refused.contains("--replace q1"), "{refused}");

    let open = item::open_asks(&*world.storage_handle()).await.unwrap();
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].0, "i-3");

    let replaced = world
        .harness
        .item_ask(
            &engine,
            &who,
            "i-3",
            ask("换个问法", Some("q1")),
            "cli:run:3".into(),
        )
        .await
        .unwrap()
        .expect("--replace 换掉未答的");
    assert_eq!(replaced.id, "q3", "撤回也占一个序号");
    let open = item::open_asks(&*world.storage_handle()).await.unwrap();
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].1.id, "q3");
    let log = item::notes_of(&*world.storage_handle(), "i-3")
        .await
        .unwrap();
    assert_eq!(
        log.iter().map(|note| note.id.as_str()).collect::<Vec<_>>(),
        ["q1", "a2", "q3"]
    );
    gate.notify_one();
    engine.close().await.unwrap();
}

/// 不在当前 Run 里不能问（后台留下的进程、已结束的 Run）。
#[tokio::test(start_paused = true)]
async fn asking_from_a_run_that_is_not_current_is_refused() {
    let world = World::new();
    let (engine, who, gate, _send) = parent_in_a_run(&world).await;
    let stale = CliCaller {
        conversation: CONV,
        run: komo_kernel::durable::SubmissionId::new(who.run.get() + 1000),
    };
    let refused = world
        .harness
        .item_ask(
            &engine,
            &stale,
            "i-3",
            ask("回滚吗？", None),
            "cli:stale:1".into(),
        )
        .await
        .unwrap()
        .expect_err("Run 已结束");
    assert!(refused.contains("Run 已结束"), "{refused}");
    gate.notify_one();
    engine.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn an_answer_during_a_busy_run_starts_its_own_run() {
    let world = World::new();
    let (engine, who, gate, _) = parent_in_a_run(&world).await;
    let asked = world
        .harness
        .item_ask(
            &engine,
            &who,
            "i-3",
            ask("要现在回滚吗？", None),
            "ask:1".into(),
        )
        .await
        .unwrap()
        .unwrap();
    world
        .harness
        .item_answer(
            &engine,
            "i-3",
            "发布观察".into(),
            &asked.id,
            "先观察".into(),
            None,
        )
        .await
        .unwrap()
        .unwrap();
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

/// 答复写评论、把问题从清单里划掉，并唤醒提问的会话：唤醒的输入是 `item.answer`，那一轮按有人值守处理，
/// 被点名的对外工具直接放行；再答一次不再唤醒。
#[tokio::test(start_paused = true)]
async fn an_answer_wakes_the_asking_session_and_that_run_may_call_the_outward_tool() {
    let world = World::new();
    let (engine, who, gate, send) = parent_in_a_run(&world).await;
    let asked = world
        .harness
        .item_ask(
            &engine,
            &who,
            "i-3",
            ask("要不要现在回滚？", None),
            "cli:run:1".into(),
        )
        .await
        .unwrap()
        .unwrap();
    // 提问的这一轮结束。
    gate.notify_one();
    world
        .until(|| async { world.live().await.run.is_none() })
        .await;
    assert_eq!(send.runs(), 0);

    // 唤醒的那一轮要调对外工具。
    world.script.calls(&[("c1", "send", json!({}))]);
    world.script.reply("已回滚");
    let answered = world
        .harness
        .item_answer(
            &engine,
            "i-3",
            "i-3「owl 发布观察」".into(),
            "q1",
            "B. 先观察 30 分钟".into(),
            None,
        )
        .await
        .unwrap()
        .expect("答得出去");
    assert!(answered.woke);
    assert_eq!(answered.note.kind, NoteKind::Answer);
    assert_eq!(answered.note.answer_of.as_deref(), Some(asked.id.as_str()));
    world.until(|| async { send.runs() == 1 }).await;
    let woken = world.entries_of(ITEM_ANSWER_ENTRY).await;
    assert_eq!(woken.len(), 1);
    let messages = world.messages().await;
    assert!(
        messages.iter().any(|message| {
            message.is_user()
                && text_of(message).contains("[唤醒 · 用户答复 i-3「owl 发布观察」 #q1]")
                && text_of(message).contains("答：B. 先观察 30 分钟（推荐项）")
        }),
        "{:?}",
        outline(&messages)
    );
    assert!(
        item::open_asks(&*world.storage_handle())
            .await
            .unwrap()
            .is_empty()
    );

    // 再答：同样的话是同一条（不再唤醒）；不一样的话被拒。
    let repeat = world
        .harness
        .item_answer(
            &engine,
            "i-3",
            "i-3「owl 发布观察」".into(),
            "q1",
            "B. 先观察 30 分钟".into(),
            None,
        )
        .await
        .unwrap()
        .unwrap();
    assert!(repeat.repeated && !repeat.woke);
    let changed = world
        .harness
        .item_answer(
            &engine,
            "i-3",
            "i-3「owl 发布观察」".into(),
            "q1",
            "A. 立即回滚".into(),
            None,
        )
        .await
        .unwrap()
        .expect_err("答过的不改口");
    assert!(changed.contains("#q1 已经答过了"), "{changed}");
    assert_eq!(world.entries_of(ITEM_ANSWER_ENTRY).await.len(), 1);
    let unknown = world
        .harness
        .item_answer(&engine, "i-3", "i-3".into(), "q9", "A".into(), None)
        .await
        .unwrap()
        .expect_err("没有这个问题");
    assert!(unknown.contains("没有问题 #q9"), "{unknown}");
    engine.close().await.unwrap();
}

/// worker 为 Item 工作：交回时 report 评论与 `task.result` 同一次提交写下（请求键同源），父照常被唤醒。
#[tokio::test(start_paused = true)]
async fn a_worker_bound_to_an_item_writes_a_report_note_with_its_result() {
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
    // 交回的输入一出现，report 评论就已经在：两样在同一次提交里写下，中间没有可观察的空档。
    world
        .until(|| async { world.entries_of(TASK_RESULT_ENTRY).await.len() == 1 })
        .await;

    let log = item::notes_of(&*world.storage_handle(), "i-3")
        .await
        .unwrap();
    assert_eq!(log.len(), 1, "{log:?}");
    let report = &log[0];
    assert_eq!(report.kind, NoteKind::Report);
    assert_eq!(report.author, format!("task:{}", handle(&started)));
    assert!(report.body.contains("「查空调」已完成"), "{}", report.body);
    assert!(report.body.contains("AC is on"), "{}", report.body);
    assert!(report.session.is_some());

    engine.close().await.unwrap();
}

/// 不绑 Item 的 worker 交回不写评论。
#[tokio::test(start_paused = true)]
async fn a_worker_without_an_item_writes_no_note() {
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
    assert!(
        item::notes_of(&*world.storage_handle(), "i-3")
            .await
            .unwrap()
            .is_empty()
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
