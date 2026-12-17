//! 一次性定时唤醒（`komo automation create --after|--at`，`docs/lean.md` §6.2、§6.4）：到点触发、取消、
//! 重启后过期的立刻触发、只交回一次、限额、删会话级联、唤醒起的 Run 算无人值守。
//!
//! 父的 Run 靠一个卡住的写工具 `slow` 保持在跑（登记要在 Run 里）；时间用 tokio 的暂停时钟。

use std::sync::Arc;
use std::time::Duration;

use komo_kernel::durable::{TaskOutcome, TaskState};
use serde_json::json;
use tokio::sync::Notify;

use super::super::orchestration::automation::{
    self, AUTOMATION_FIRE_ENTRY, AUTOMATION_KIND, AutomationRequest, AutomationState,
    AutomationWhen, MAX_FROM_AUTOMATION_PER_DAY, MAX_PENDING,
};
use super::super::{CliCaller, Reply, handle_of, is_trigger_input};
use super::support::*;

fn install(world: &World) -> Arc<Notify> {
    let gate = Arc::new(Notify::new());
    let slow = Arc::new(TestTool::writer("slow", &world.log).with_gate(&gate));
    world.hooks.set_tools(vec![slow]);
    gate
}

fn request(after_secs: i64, note: &str) -> AutomationRequest {
    AutomationRequest {
        when: AutomationWhen::After(after_secs * 1000),
        note: note.into(),
        title: None,
        item: None,
        command: format!("komo automation create --after {after_secs}s"),
    }
}

/// 父的 Run 开着（卡在 `slow` 里）。
async fn parent_in_a_run(world: &World) -> (crate::durable::Engine, CliCaller, Arc<Notify>) {
    let gate = install(world);
    let engine = world.open().await;
    let run = world.submit(&engine, "go").await;
    world.until_log("start slow #1").await;
    (
        engine,
        CliCaller {
            conversation: CONV,
            run,
        },
        gate,
    )
}

async fn fires(world: &World) -> usize {
    world.entries_of(AUTOMATION_FIRE_ENTRY).await.len()
}

async fn records(world: &World) -> Vec<automation::AutomationRecord> {
    automation::list(&*world.storage_handle()).await.unwrap()
}

fn handle(reply: &Reply) -> String {
    handle_of(reply).unwrap_or_else(|| panic!("回话里没有句柄：{reply:?}"))
}

/// 到点：往登记它的会话放一条 `wake.fire`，抬头写明登记于哪个 Run、哪条命令与备注，会话起一轮。
#[tokio::test(start_paused = true)]
async fn a_wake_fires_at_its_time_and_the_session_runs_a_round() {
    let world = World::new();
    world.script.calls(&[("s1", "slow", json!({}))]);
    world.script.reply("parent done");
    world.script.reply("woke up");
    let (engine, who, gate) = parent_in_a_run(&world).await;

    let reply = world
        .harness
        .automation_create(
            &engine,
            &who,
            request(120, "看发布是否完成"),
            "cli:w:1".into(),
        )
        .await
        .unwrap();
    assert!(!reply.is_error, "{reply:?}");
    assert!(reply.text.starts_with("已登记 #"), "{}", reply.text);
    gate.notify_one();
    world
        .until(|| async { world.live().await.run.is_none() })
        .await;
    assert_eq!(fires(&world).await, 0, "没到点不会触发");

    tokio::time::sleep(Duration::from_secs(121)).await;
    world
        .until(|| async {
            outline(&world.messages().await).contains(&"assistant: woke up".to_owned())
        })
        .await;
    assert_eq!(fires(&world).await, 1);
    let text = user_texts(&world.messages().await).pop().unwrap();
    assert!(
        text.starts_with(&format!(
            "[唤醒 · automation #{} 到点] 登记于",
            handle(&reply)
        )),
        "{text}"
    );
    assert!(
        text.contains("komo automation create --after 120s"),
        "{text}"
    );
    assert!(text.contains("备注：看发布是否完成"), "{text}");
    assert!(text.contains("NO_REPLY"), "{text}");
    assert!(matches!(
        records(&world).await[0].state,
        AutomationState::Fired { .. }
    ));
    engine.close().await.unwrap();
}

fn user_texts(messages: &[komo_kernel::durable::Message]) -> Vec<String> {
    messages
        .iter()
        .filter(|message| message.is_user())
        .map(text_of)
        .collect()
}

/// 取消：到点也不触发；任务以 aborted 收尾；已经取消的再取消不算失败。
#[tokio::test(start_paused = true)]
async fn a_cancelled_wake_does_not_fire() {
    let world = World::new();
    world.script.calls(&[("s1", "slow", json!({}))]);
    world.script.reply("parent done");
    let (engine, who, gate) = parent_in_a_run(&world).await;
    let reply = world
        .harness
        .automation_create(&engine, &who, request(120, "x"), "cli:c:1".into())
        .await
        .unwrap();
    let handle = handle(&reply);
    let cancelled = world
        .harness
        .automation_cancel(&engine, Some(CONV), &handle)
        .await
        .unwrap();
    assert!(
        !cancelled.is_error && cancelled.text.starts_with("已取消"),
        "{cancelled:?}"
    );
    let again = world
        .harness
        .automation_cancel(&engine, Some(CONV), &handle)
        .await
        .unwrap();
    assert!(again.text.contains("已经取消了"), "{}", again.text);
    let foreign = world
        .harness
        .automation_cancel(
            &engine,
            Some(komo_kernel::durable::ConversationId::new(999_999)),
            &handle,
        )
        .await
        .unwrap();
    assert!(foreign.is_error);

    gate.notify_one();
    tokio::time::sleep(Duration::from_secs(300)).await;
    assert_eq!(fires(&world).await, 0);
    let tasks = world.tasks(AUTOMATION_KIND).await;
    assert!(
        matches!(
            tasks[0].state,
            TaskState::Terminal {
                outcome: TaskOutcome::Aborted { .. }
            }
        ),
        "{:?}",
        tasks[0].state
    );
    engine.close().await.unwrap();
}

/// 重启后：还没到点的接着睡，已经过期的立刻触发；再重启也只交回一次。
#[tokio::test(start_paused = true)]
async fn a_wake_overdue_at_restart_fires_right_away_and_only_once() {
    let world = World::new();
    world.script.calls(&[("s1", "slow", json!({}))]);
    world.script.reply("parent done");
    world.script.reply("woke up");
    let (engine, who, gate) = parent_in_a_run(&world).await;
    world
        .harness
        .automation_create(&engine, &who, request(600, "晚点看"), "cli:r:1".into())
        .await
        .unwrap();
    gate.notify_one();
    world
        .until(|| async { world.live().await.run.is_none() })
        .await;

    // 停机期间过了截止：重启时已经过期。
    engine.close().await.unwrap();
    tokio::time::sleep(Duration::from_secs(700)).await;
    let engine = world.open().await;
    world
        .until(|| async {
            outline(&world.messages().await).contains(&"assistant: woke up".to_owned())
        })
        .await;
    assert_eq!(fires(&world).await, 1);

    // 再重启：已经 fired 的不会再来一遍。
    let engine = world.restart(engine).await;
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert_eq!(fires(&world).await, 1, "只交回一次");
    assert_eq!(
        world
            .storage_handle()
            .scan_submissions(
                &komo_kernel::durable::storage::SubmissionQuery {
                    conversation: Some(CONV),
                    ..Default::default()
                },
                1000,
                None
            )
            .await
            .unwrap()
            .items
            .iter()
            .filter(|record| record
                .request_id
                .as_deref()
                .is_some_and(|key| key.starts_with("wake:")))
            .count(),
        1
    );
    engine.close().await.unwrap();
}

/// 限额：每会话 pending ≤ 20、最短 60 秒、最远 30 天、`--at` 不在过去；报错写明下一步。
#[tokio::test(start_paused = true)]
async fn wakes_over_the_limits_are_refused_with_the_next_step() {
    let world = World::new();
    world.script.calls(&[("s1", "slow", json!({}))]);
    world.script.reply("parent done");
    let (engine, who, gate) = parent_in_a_run(&world).await;

    let too_soon = world
        .harness
        .automation_create(&engine, &who, request(30, "x"), "cli:l:soon".into())
        .await
        .unwrap();
    assert!(
        too_soon.is_error && too_soon.text.contains("60 秒"),
        "{too_soon:?}"
    );
    let too_far = world
        .harness
        .automation_create(
            &engine,
            &who,
            request(31 * 24 * 3600, "x"),
            "cli:l:far".into(),
        )
        .await
        .unwrap();
    assert!(
        too_far.is_error && too_far.text.contains("30 天"),
        "{too_far:?}"
    );
    let past = world
        .harness
        .automation_create(
            &engine,
            &who,
            AutomationRequest {
                when: AutomationWhen::At(1),
                ..request(0, "x")
            },
            "cli:l:past".into(),
        )
        .await
        .unwrap();
    assert!(past.is_error && past.text.contains("过去"), "{past:?}");

    let mut first = String::new();
    for n in 0..MAX_PENDING {
        let reply = world
            .harness
            .automation_create(
                &engine,
                &who,
                request(120 + n as i64, "x"),
                format!("cli:l:{n}"),
            )
            .await
            .unwrap();
        assert!(!reply.is_error, "{n}: {reply:?}");
        if n == 0 {
            first = handle(&reply);
        }
    }
    let over = world
        .harness
        .automation_create(&engine, &who, request(500, "x"), "cli:l:over".into())
        .await
        .unwrap();
    assert!(over.is_error, "{over:?}");
    assert!(
        over.text
            .contains(&format!("komo automation remove {first}")),
        "报错要指出最早的一个：{}",
        over.text
    );
    // 删一个就又能登记（被限额拒绝的不占键）。
    world
        .harness
        .automation_cancel(&engine, Some(CONV), &first)
        .await
        .unwrap();
    let again = world
        .harness
        .automation_create(&engine, &who, request(500, "x"), "cli:l:over".into())
        .await
        .unwrap();
    assert!(!again.is_error, "{again:?}");
    // 同键重发得到同一个回话，不多登记。
    let same = world
        .harness
        .automation_create(&engine, &who, request(500, "x"), "cli:l:over".into())
        .await
        .unwrap();
    assert_eq!(same, again);

    gate.notify_one();
    engine.close().await.unwrap();
}

/// 删会话（任务停下）时 pending 的一次性唤醒一并取消、任务停掉，到点什么都不放。
#[tokio::test(start_paused = true)]
async fn cancelling_a_conversations_wakes_stops_them_all() {
    let world = World::new();
    world.script.calls(&[("s1", "slow", json!({}))]);
    world.script.reply("parent done");
    let (engine, who, gate) = parent_in_a_run(&world).await;
    for n in 0..3 {
        world
            .harness
            .automation_create(&engine, &who, request(120, "x"), format!("cli:d:{n}"))
            .await
            .unwrap();
    }
    assert_eq!(
        world
            .harness
            .cancel_automations(&engine, &[CONV])
            .await
            .unwrap(),
        3
    );
    assert_eq!(
        world
            .harness
            .cancel_automations(&engine, &[CONV])
            .await
            .unwrap(),
        0,
        "幂等"
    );
    assert!(
        records(&world)
            .await
            .iter()
            .all(|record| matches!(record.state, AutomationState::Cancelled { .. }))
    );
    gate.notify_one();
    tokio::time::sleep(Duration::from_secs(300)).await;
    assert_eq!(fires(&world).await, 0);
    for task in world.tasks(AUTOMATION_KIND).await {
        assert!(matches!(task.state, TaskState::Terminal { .. }));
    }
    engine.close().await.unwrap();
}

/// `wake.fire` 起的 Run 算无人值守（被点名的对外工具在那里拒绝，`docs/lean.md` §6.4）；在这样的 Run
/// 里再登记，24 小时内最多 48 次，超了就拒。
#[tokio::test(start_paused = true)]
async fn a_run_started_by_a_wake_is_unattended_and_its_own_wakes_are_capped() {
    assert!(is_trigger_input(AUTOMATION_FIRE_ENTRY));

    let world = World::new();
    world.script.calls(&[("s1", "slow", json!({}))]);
    world.script.reply("parent done");
    world.script.calls(&[("s2", "slow", json!({}))]); // 唤醒起的那一轮
    world.script.reply("woke done");
    let (engine, who, gate) = parent_in_a_run(&world).await;
    world
        .harness
        .automation_create(&engine, &who, request(120, "起一轮"), "cli:u:0".into())
        .await
        .unwrap();
    gate.notify_one();
    world
        .until(|| async { world.live().await.run.is_none() })
        .await;
    tokio::time::sleep(Duration::from_secs(121)).await;
    world.until_log("start slow #2").await;

    let run = world
        .live()
        .await
        .run
        .and_then(|run| run.inputs.first().copied())
        .expect("唤醒起的 Run 在跑");
    let woken = CliCaller {
        conversation: CONV,
        run,
    };
    for n in 0..MAX_FROM_AUTOMATION_PER_DAY {
        let reply = world
            .harness
            .automation_create(&engine, &woken, request(3000, "x"), format!("cli:u:w{n}"))
            .await
            .unwrap();
        assert!(!reply.is_error, "{n}: {reply:?}");
        // 先取消，免得撞上"每会话 pending ≤ 20"：已取消的仍算这一天的次数。
        world
            .harness
            .automation_cancel(&engine, Some(CONV), &handle(&reply))
            .await
            .unwrap();
    }
    let over = world
        .harness
        .automation_create(&engine, &woken, request(3000, "x"), "cli:u:over".into())
        .await
        .unwrap();
    assert!(over.is_error, "{over:?}");
    assert!(over.text.contains("48"), "{}", over.text);

    gate.notify_one();
    engine.close().await.unwrap();
}

/// 挂着的 Item 到点时已经结案：不叫醒，登记记成 cancelled；没结案的照常叫醒。
#[tokio::test(start_paused = true)]
async fn a_wake_on_a_closed_item_does_not_fire() {
    let world = World::new();
    world.orch.closed_items.lock().unwrap().insert("i-5".into());
    world.script.calls(&[("s1", "slow", json!({}))]);
    world.script.reply("parent done");
    world.script.reply("woke up");
    let (engine, who, gate) = parent_in_a_run(&world).await;
    let mut closed = request(60, "已经结案的那件");
    closed.item = Some("i-5".into());
    let mut open = request(60, "还在跟的那件");
    open.item = Some("i-3".into());
    for (at, wake) in [closed, open].into_iter().enumerate() {
        let reply = world
            .harness
            .automation_create(&engine, &who, wake, format!("cli:closed:{at}"))
            .await
            .unwrap();
        assert!(!reply.is_error, "{reply:?}");
    }
    gate.notify_one();
    tokio::time::sleep(Duration::from_secs(70)).await;
    world
        .until(|| async {
            records(&world)
                .await
                .iter()
                .all(|record| !record.is_pending())
        })
        .await;
    assert_eq!(fires(&world).await, 1);
    let states: Vec<_> = records(&world)
        .await
        .into_iter()
        .map(|record| (record.item.clone(), record.state.clone()))
        .collect();
    assert!(
        states
            .iter()
            .any(|(item, state)| item.as_deref() == Some("i-5")
                && matches!(state, automation::AutomationState::Cancelled { .. })),
        "{states:?}"
    );
    let texts = user_texts(&world.messages().await);
    assert!(
        !texts.iter().any(|text| text.contains("已经结案的那件")),
        "{texts:?}"
    );
    engine.close().await.unwrap();
}

/// 挂着 Item 的唤醒：到点时抬头带 Item 摘要（钩子给的那段）；读不到摘要的只写 Item id。
#[tokio::test(start_paused = true)]
async fn a_wake_on_an_item_carries_the_items_brief_in_its_header() {
    let world = World::new();
    world.orch.item_briefs.lock().unwrap().insert(
        "i-3".into(),
        "Item i-3「owl 发布观察」· waiting · 等：CI 跑完 · 完成标准：线上 5xx 低于 0.1%\n最近评论 #n2：已经提了工单".into(),
    );
    world.script.calls(&[("s1", "slow", json!({}))]);
    world.script.reply("parent done");
    world.script.reply("woke up");
    let (engine, who, gate) = parent_in_a_run(&world).await;
    let mut known = request(60, "看发布是否完成");
    known.item = Some("i-3".into());
    let mut unknown = request(60, "另一件");
    unknown.item = Some("i-9".into());
    for (at, wake) in [known, unknown].into_iter().enumerate() {
        let reply = world
            .harness
            .automation_create(&engine, &who, wake, format!("cli:run:{at}"))
            .await
            .unwrap();
        assert!(!reply.is_error, "{reply:?}");
    }
    gate.notify_one();
    tokio::time::sleep(Duration::from_secs(70)).await;
    world.until(|| async { fires(&world).await == 2 }).await;
    let texts = user_texts(&world.messages().await);
    let with_brief = texts
        .iter()
        .find(|text| text.contains("看发布是否完成"))
        .expect("有摘要的那条");
    assert!(
        with_brief.contains("Item i-3「owl 发布观察」· waiting · 等：CI 跑完"),
        "{with_brief}"
    );
    assert!(
        with_brief.contains("最近评论 #n2：已经提了工单"),
        "{with_brief}"
    );
    assert!(
        !with_brief.contains("\nItem i-3\n"),
        "有摘要就不再单写一行 id：{with_brief}"
    );
    let bare = texts
        .iter()
        .find(|text| text.contains("另一件"))
        .expect("没有摘要的那条");
    assert!(bare.contains("\nItem i-9\n"), "{bare}");
    engine.close().await.unwrap();
}
