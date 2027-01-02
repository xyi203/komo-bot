//! `komo.generation`：prepare / request / retry / 预算 / 截断 / 失败（设计 §4.5；pi spec §8.3）。
//! 对应 pi 的 `harness-generation` / `harness-generation-recovery`。

use komo_kernel::types::model::ModelConfig;
use std::sync::Arc;
use std::time::Duration;

use komo_kernel::durable::{
    InputState, Message, StopReason, SubmissionKind, TaskOutcome, TaskState,
};
use komo_kernel::types::turn::LlmError;
use serde_json::json;
use tokio::sync::Notify;

use super::super::PromptSection;
use super::super::hooks::{HookError, RetryPolicy, RunBudget};
use super::support::*;

fn input_state(record: &komo_kernel::durable::SubmissionRecord) -> InputState {
    match &record.kind {
        SubmissionKind::Input { state } => state.clone(),
        other => panic!("an input submission expected, got {other:?}"),
    }
}

fn unanswered(record: &komo_kernel::durable::SubmissionRecord) -> (String, Option<String>) {
    match input_state(record) {
        InputState::Unanswered { reason, detail, .. } => (
            reason,
            detail.map(|d| d.as_str().map_or_else(|| d.to_string(), str::to_owned)),
        ),
        other => panic!("unanswered expected, got {other:?}"),
    }
}

fn outcome(task: &komo_kernel::durable::TaskRecord) -> &TaskOutcome {
    match &task.state {
        TaskState::Terminal { outcome } => outcome,
        other => panic!("terminal expected, got {other:?}"),
    }
}

fn assistant_stop(entry: &komo_kernel::durable::EntryRecord) -> StopReason {
    match &entry.model.as_ref().unwrap()[0] {
        Message::Assistant(message) => message.stop_reason,
        other => panic!("assistant expected, got {other:?}"),
    }
}

/// 设计 §3.6 / D4b 验收："进度提交真的走 commit_progress"；pi harness-generation "commits partials
/// no more often than progress.partialIntervalMs"。部分回复节流提交：只替换 `komo.live` 的整值，
/// 所以经 `Line` 走 `commit_progress`；结构性提交（entry、任务、submission）从不走它。
#[tokio::test(start_paused = true)]
async fn a_partial_reply_is_throttled_and_committed_through_commit_progress() {
    let world = World::new();
    let gate = Arc::new(Notify::new());
    let partials: Vec<_> = ["a", "ab", "abc", "abcd", "abcde"].map(partial).into();
    world.script.push(Step::Stream {
        partials,
        gap: Duration::from_millis(100),
        end: Box::new(Step::Gate(
            gate.clone(),
            Box::new(Step::Reply(text_reply("abcde"))),
        )),
    });
    let engine = world.open().await;
    let id = world.submit(&engine, "hi").await;

    world
        .until(|| async {
            world
                .live()
                .await
                .generation
                .is_some_and(|g| g.message.is_some())
        })
        .await;
    let live = world.live().await;
    let message = live.generation.unwrap().message.unwrap();
    assert_eq!(message["content"][0]["type"], "text");
    gate.notify_one();
    world.harness.wait(&engine, id).await.unwrap();

    let live = world.live().await;
    assert!(
        live.generation.is_none(),
        "the partial is cleared with the outcome"
    );
    let progress = world.storage.progress_commits();
    assert!(!progress.is_empty(), "partials were committed");
    // 500 ms 的流、250 ms 的节流：至多三次，绝不是每个 token 一次。
    assert!(progress.len() <= 3, "{} progress commits", progress.len());
    for commit in &progress {
        assert_eq!(commit.writes, ["document.change"], "{commit:?}");
    }
    // 反过来：任何带 entry / 任务 / submission 的提交都是结构性的。
    for commit in world.storage.commit_log() {
        let structural = commit
            .writes
            .iter()
            .any(|kind| ["entry", "task", "submission", "document.create"].contains(kind));
        if structural {
            assert!(!commit.progress, "{commit:?}");
        }
    }
    engine.close().await.unwrap();
}

/// pi harness-generation "converts the committed partial when aborted during streaming"；设计 §4.5
/// request 一行：已节流提交的部分回复转成 `aborted` 的 assistant entry。
#[tokio::test(start_paused = true)]
async fn aborting_a_stream_converts_the_committed_partial_and_settles_the_input() {
    let world = World::new();
    world.script.push(Step::Stream {
        partials: vec![partial("half an ans")],
        gap: Duration::from_millis(10),
        end: Box::new(Step::Hang),
    });
    let engine = world.open().await;
    let id = world.submit(&engine, "hi").await;
    world
        .until(|| async {
            world
                .live()
                .await
                .generation
                .is_some_and(|g| g.message.is_some())
        })
        .await;

    world
        .harness
        .abort_conversation(&engine, CONV)
        .await
        .unwrap();
    let settled = world.harness.wait(&engine, id).await.unwrap();

    assert_eq!(unanswered(&settled).0, "aborted");
    let assistants = world.entries_of("komo.assistant").await;
    assert_eq!(assistants.len(), 1);
    assert_eq!(assistant_stop(&assistants[0]), StopReason::Aborted);
    assert_eq!(
        text_of(&assistants[0].model.as_ref().unwrap()[0]),
        "half an ans"
    );
    let tasks = world.tasks("komo.generation").await;
    assert!(matches!(outcome(&tasks[0]), TaskOutcome::Aborted { .. }));
    let live = world.live().await;
    assert!(live.run.is_none() && live.generation.is_none());
    engine.close().await.unwrap();
}

/// 设计 §4.5 retry、D4b 验收："模型错误的退避与 10 次后失败"；沿用 `RetryBudget`：2 s 起、封顶
/// 60 s、10 次。pi harness-generation "fails with model_error once retries are exhausted"。
#[tokio::test(start_paused = true)]
async fn model_errors_back_off_from_two_to_sixty_seconds_and_fail_after_ten_attempts() {
    let world = World::new();
    for _ in 0..10 {
        world.script.push(Step::Error(rejected(503)));
    }
    let engine = world.open().await;
    let id = world.submit(&engine, "hi").await;
    let settled = world.harness.wait(&engine, id).await.unwrap();

    let times = world.script.request_times();
    assert_eq!(times.len(), 10);
    let gaps: Vec<i64> = times.windows(2).map(|pair| pair[1] - pair[0]).collect();
    assert_eq!(
        gaps,
        [
            2_000, 4_000, 8_000, 16_000, 32_000, 60_000, 60_000, 60_000, 60_000
        ]
    );
    let (reason, detail) = unanswered(&settled);
    assert_eq!(reason, "model_error");
    let detail = detail.unwrap();
    assert!(detail.contains("重试预算已用完（10/10）"), "{detail}");
    // 每次失败的尝试都是一条 `error` 的 assistant entry，不进之后的上下文。
    let failures = world.entries_of("komo.assistant").await;
    assert_eq!(failures.len(), 10);
    assert!(
        failures
            .iter()
            .all(|e| assistant_stop(e) == StopReason::Error)
    );
    let tasks = world.tasks("komo.generation").await;
    assert!(matches!(outcome(&tasks[0]), TaskOutcome::Failed { .. }));
    engine.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn three_consecutive_empty_timeouts_stop_but_timeouts_after_data_retry() {
    use komo_kernel::types::turn::LlmError;
    let world = World::new();
    for _ in 0..10 {
        world.script.push(Step::Error(LlmError::Timeout));
    }
    let engine = world.open().await;
    let id = world.submit(&engine, "hi").await;
    let settled = world.harness.wait(&engine, id).await.unwrap();
    assert_eq!(world.script.request_times().len(), 3);
    let detail = unanswered(&settled).1.unwrap();
    assert!(detail.contains("连续 3 次在 5 秒内没收到数据"), "{detail}");
    engine.close().await.unwrap();

    let world = World::new();
    for _ in 0..4 {
        world.script.push(Step::Error(LlmError::TimeoutAfterData));
    }
    world.script.reply("finally");
    let engine = world.open().await;
    let id = world.submit(&engine, "hi").await;
    world.harness.wait(&engine, id).await.unwrap();
    assert_eq!(world.script.request_times().len(), 5);
    engine.close().await.unwrap();
}

/// D4b 验收："成功一轮后计数清零"；pi harness-generation "retries a retryable error after a
/// durable backoff and then answers"。
#[tokio::test(start_paused = true)]
async fn a_successful_round_clears_the_retry_count() {
    let world = World::new();
    let read = Arc::new(TestTool::reader("read", &world.log));
    world.tools(vec![read]);
    world.script.push(Step::Error(rejected(503)));
    world.script.calls(&[("c1", "read", json!({}))]);
    world.script.push(Step::Error(rejected(503)));
    world.script.reply("finally");
    let engine = world.open().await;
    let id = world.submit(&engine, "hi").await;
    world.harness.wait(&engine, id).await.unwrap();

    let times = world.script.request_times();
    assert_eq!(times.len(), 4);
    assert_eq!(times[1] - times[0], 2_000, "the first retry waits 2 s");
    assert_eq!(
        times[3] - times[2],
        2_000,
        "after a successful round the count starts over: 2 s again, not 4 s"
    );
    engine.close().await.unwrap();
}

/// 设计 §5 retry 一行："保留次数与到点时刻"；pi harness-generation-recovery "resumes a retry
/// backoff after reopen"。
#[tokio::test(start_paused = true)]
async fn a_restart_during_a_backoff_keeps_the_attempt_and_the_deadline() {
    let world = World::new();
    world.script.push(Step::Error(rejected(503)));
    world.script.push(Step::Error(rejected(503)));
    world.script.reply("ok");
    let engine = world.open().await;
    let id = world.submit(&engine, "hi").await;
    world
        .until(|| async {
            world
                .live()
                .await
                .generation
                .is_some_and(|g| g.retry.is_some())
        })
        .await;
    let first = world.script.request_times()[0];
    let due = world.live().await.generation.unwrap().retry.unwrap().at;
    assert_eq!(due, first + 2_000);

    let engine = world.restart(engine).await;
    // 重开之后 checkpoint 还是 `retry`，到点时刻没变。
    let task = &world.tasks("komo.generation").await[0];
    let TaskState::Pending { checkpoint } = &task.state else {
        panic!("pending expected after reopen, got {:?}", task.state);
    };
    assert_eq!(checkpoint["phase"], "retry");
    assert_eq!(checkpoint["until"], due);
    world.harness.wait(&engine, id).await.unwrap();

    let times = world.script.request_times();
    assert_eq!(
        times[1], due,
        "the retry fires at the stored deadline, not earlier"
    );
    assert_eq!(
        times[2] - times[1],
        4_000,
        "the attempt count survived the restart: the second failure waits 4 s"
    );
    engine.close().await.unwrap();
}

/// 设计 §4.5 prepare："重试回到这里，所以配置的变化在下一次尝试生效"；pi harness-generation "retry
/// sleeps until `until`, then returns to `prepare`"。模型与 effort 在一次请求里冻结。
#[tokio::test(start_paused = true)]
async fn a_retry_prepares_again_so_a_new_model_applies_from_the_next_attempt() {
    let world = World::new();
    world.script.push(Step::Error(rejected(503)));
    world.script.reply("ok");
    let engine = world.open().await;
    let id = world.submit(&engine, "hi").await;
    world
        .until(|| async {
            world
                .live()
                .await
                .generation
                .is_some_and(|g| g.retry.is_some())
        })
        .await;
    let mut other = model_config();
    other.model = "better-model".into();
    world.hooks.set_model(Some(other.clone()));
    world.harness.wait(&engine, id).await.unwrap();

    let models = world.script.models();
    assert_eq!(models[0], model_config());
    assert_eq!(models[1], other);
    engine.close().await.unwrap();
}

fn truncated_text(text: &str) -> Step {
    let mut message = text_reply(text);
    message.stop_reason = StopReason::Length;
    Step::Reply(message)
}

/// §6：有字的回复被输出上限截断不让 run 失败——这一段照常落账，补一条 `komo.continue`（"接着写"），
/// 下一轮从断开处接着写；最终回答的 `data.text` 是接起来的整段（渠道投递、任务交回读它）。
#[tokio::test(start_paused = true)]
async fn a_truncated_answer_is_continued_and_the_answer_is_stitched_whole() {
    let world = World::new();
    world.script.push(truncated_text("第一段，写到一半"));
    world.script.reply("接着写完。");
    let engine = world.open().await;
    let id = world.submit(&engine, "写一份长报告").await;
    let settled = world.harness.wait(&engine, id).await.unwrap();

    assert!(matches!(input_state(&settled), InputState::Done { .. }));
    let requests = world.script.requests();
    assert_eq!(requests.len(), 2);
    let second = outline(&requests[1]);
    assert_eq!(second[second.len() - 2], "assistant: 第一段，写到一半");
    let note_line = second.last().unwrap();
    assert!(note_line.starts_with("user: [komo] turn 1 |"), "{second:?}");
    assert!(
        note_line.contains("[komo] 你上一条回复超出了单次输出上限"),
        "{second:?}"
    );
    assert_eq!(world.entries_of("komo.note").await.len(), 1);
    let assistants = world.entries_of("komo.assistant").await;
    assert_eq!(assistants.len(), 2);
    assert_eq!(assistant_stop(&assistants[0]), StopReason::Length);
    let data = assistants[1]
        .data
        .as_ref()
        .expect("续写收尾的回答带整段正文");
    assert_eq!(data["text"], "第一段，写到一半接着写完。");
    assert_eq!(data["continued"], json!([assistants[0].id]));
    assert!(world.live().await.run.is_none());
    engine.close().await.unwrap();
}

/// 续写有上限：连续 3 次之后再截断，按"模型回复被截断"失败；截断回复里的
/// 调用从不执行。
#[tokio::test(start_paused = true)]
async fn a_truncated_answer_fails_the_run_after_three_continuations() {
    let world = World::new();
    let read = Arc::new(TestTool::reader("read", &world.log));
    world.tools(vec![read.clone()]);
    for n in 0..4 {
        world.script.push(truncated_text(&format!("段{n}")));
    }
    let engine = world.open().await;
    let id = world.submit(&engine, "hi").await;
    let settled = world.harness.wait(&engine, id).await.unwrap();

    let (reason, detail) = unanswered(&settled);
    assert_eq!(reason, "model_error");
    assert!(detail.unwrap().contains("模型回复被截断"));
    assert_eq!(world.script.request_count(), 4);
    assert_eq!(read.runs(), 0);
    let assistants = world.entries_of("komo.assistant").await;
    assert_eq!(assistants.len(), 4);
    assert_eq!(assistant_stop(&assistants[2]), StopReason::Length);
    assert_eq!(assistant_stop(&assistants[3]), StopReason::Error);
    engine.close().await.unwrap();
}

/// 只有思考、一个字没写就被截断：续写没有可接的，照旧失败，这一条不进之后的上下文。
#[tokio::test(start_paused = true)]
async fn a_truncated_reply_without_text_fails_the_run() {
    let world = World::new();
    let mut truncated = text_reply("");
    truncated.content.clear();
    truncated.stop_reason = StopReason::Length;
    world.script.push(Step::Reply(truncated));
    let engine = world.open().await;
    let id = world.submit(&engine, "hi").await;
    let settled = world.harness.wait(&engine, id).await.unwrap();

    let (reason, _) = unanswered(&settled);
    assert_eq!(reason, "model_error");
    let assistants = world.entries_of("komo.assistant").await;
    assert_eq!(assistants.len(), 1);
    assert_eq!(assistant_stop(&assistants[0]), StopReason::Error);
    assert!(world.entries_of("komo.note").await.is_empty());
    engine.close().await.unwrap();
}

/// 同一个调用原样连发 6 次：第 7 次请求末尾多一句 `komo.nudge` 提醒；只提醒、不停 run。
#[tokio::test(start_paused = true)]
async fn identical_calls_in_a_row_get_one_nudge_and_the_run_goes_on() {
    let world = World::new();
    let read = Arc::new(TestTool::reader("read", &world.log));
    world.tools(vec![read.clone()]);
    for n in 0..6 {
        world
            .script
            .calls(&[(&format!("c{n}"), "read", json!({"path": "a"}))]);
    }
    world.script.reply("换个办法");
    let engine = world.open().await;
    let id = world.submit(&engine, "看看 a").await;
    let settled = world.harness.wait(&engine, id).await.unwrap();

    assert!(matches!(input_state(&settled), InputState::Done { .. }));
    assert_eq!(read.runs(), 6);
    let requests = world.script.requests();
    assert_eq!(requests.len(), 7);
    for request in &requests[..6] {
        assert!(!last_user_text(request).contains("完全相同的参数"));
    }
    let last = outline(&requests[6]);
    assert!(
        last.last()
            .unwrap()
            .contains("连续 6 次用完全相同的参数调用 `read`"),
        "{last:?}"
    );
    let notes = world.entries_of("komo.note").await;
    let nudges: Vec<_> = notes
        .iter()
        .filter(|entry| entry.data.as_ref().and_then(|d| d.get("count")).is_some())
        .collect();
    assert_eq!(nudges.len(), 1);
    assert_eq!(nudges[0].data.as_ref().unwrap()["count"], 6);
    engine.close().await.unwrap();
}

/// 参数不同的连续调用不算打转。
#[tokio::test(start_paused = true)]
async fn different_arguments_are_not_a_streak() {
    let world = World::new();
    let read = Arc::new(TestTool::reader("read", &world.log));
    world.tools(vec![read.clone()]);
    for n in 0..7 {
        world
            .script
            .calls(&[(&format!("c{n}"), "read", json!({"path": format!("f{n}")}))]);
    }
    world.script.reply("读完了");
    let engine = world.open().await;
    let id = world.submit(&engine, "都读一遍").await;
    world.harness.wait(&engine, id).await.unwrap();

    assert!(
        world.entries_of("komo.note").await.iter().all(|entry| entry
            .data
            .as_ref()
            .and_then(|d| d.get("count"))
            .is_none())
    );
    let notes = world.entries_of("komo.note").await;
    let checkpoints = notes
        .iter()
        .filter_map(|e| e.data.as_ref()?.get("workingCheckpoint"))
        .collect::<Vec<_>>();
    assert_eq!(checkpoints.len(), 1);
    assert_eq!(checkpoints[0]["rounds"], 6);
    assert_eq!(checkpoints[0]["results"].as_array().unwrap().len(), 6);
    assert!(last_user_text(&world.script.requests()[6]).contains("tools.context 的 notes"));
    assert!(world.entries_of("komo.working").await.is_empty());
    engine.close().await.unwrap();
}

/// 429 带了 Retry-After：退避至少等服务端要的那么久（这里 30 s，比指数退避的 2 s 长）。
#[tokio::test(start_paused = true)]
async fn a_throttled_request_waits_for_retry_after() {
    let world = World::new();
    world.script.push(Step::Error(LlmError::Throttled {
        message: "slow down".into(),
        retry_after_ms: Some(30_000),
    }));
    world.script.push(Step::Error(LlmError::Throttled {
        message: "slow down".into(),
        retry_after_ms: None,
    }));
    world.script.reply("ok");
    let engine = world.open().await;
    let id = world.submit(&engine, "hi").await;
    world.harness.wait(&engine, id).await.unwrap();

    let times = world.script.request_times();
    assert_eq!(times.len(), 3);
    assert_eq!(times[1] - times[0], 30_000, "Retry-After wins over 2 s");
    assert_eq!(
        times[2] - times[1],
        4_000,
        "no Retry-After: the exponential backoff as before"
    );
    engine.close().await.unwrap();
}

fn out_of_quota(hours: u64) -> Step {
    Step::Error(LlmError::Throttled {
        message: "usage limit reached".into(),
        retry_after_ms: Some(hours * 3_600_000),
    })
}

/// 额度用完：挂着等恢复，不吃重试次数，等多少次探测都行；对话里只多一条失败记录和一句说明。
#[tokio::test(start_paused = true)]
async fn an_exhausted_quota_waits_past_the_retry_budget_and_then_answers() {
    let world = World::new();
    for _ in 0..15 {
        world.script.push(out_of_quota(3));
    }
    world.script.push(Step::Error(rejected(503)));
    world.script.reply("回来了");
    let engine = world.open().await;
    let id = world.submit(&engine, "hi").await;
    let settled = world.harness.wait(&engine, id).await.unwrap();
    assert!(matches!(input_state(&settled), InputState::Done { .. }));

    let times = world.script.request_times();
    assert_eq!(times.len(), 17, "more probes than the retry budget allows");
    assert!(
        times[..16]
            .windows(2)
            .all(|pair| pair[1] - pair[0] == 600_000)
    );
    assert_eq!(
        times[16] - times[15],
        2_000,
        "an ordinary failure afterwards still starts at the first backoff"
    );
    let notices = world.entries_of("main.reply").await;
    assert_eq!(notices.len(), 1, "said once, not at every probe");
    assert!(notices[0].model.is_none(), "the model never sees it");
    let text = notices[0].data.as_ref().unwrap()["text"].as_str().unwrap();
    assert!(text.contains("额度用完"), "{text}");
    let failures = world.entries_of("komo.assistant").await;
    let failures = failures
        .iter()
        .filter(|entry| assistant_stop(entry) == StopReason::Error)
        .count();
    assert_eq!(failures, 2, "one for the quota, one for the 503");
    engine.close().await.unwrap();
}

/// 等额度时重启：还是同一次等待，不重新说一句、不重新算起点。
#[tokio::test(start_paused = true)]
async fn a_restart_while_waiting_for_quota_keeps_waiting() {
    let world = World::new();
    world.script.push(out_of_quota(3));
    world.script.push(out_of_quota(2));
    world.script.reply("ok");
    let engine = world.open().await;
    let id = world.submit(&engine, "hi").await;
    world
        .until(|| async {
            world
                .live()
                .await
                .generation
                .is_some_and(|g| g.retry.is_some())
        })
        .await;
    let started = world.script.request_times()[0];
    let retry = world.live().await.generation.unwrap().retry.unwrap();
    assert_eq!(retry.at, started + 3 * 3_600_000, "shows when it is back");
    engine.close().await.unwrap();

    let engine = world.open().await;
    let settled = world.harness.wait(&engine, id).await.unwrap();
    assert!(matches!(input_state(&settled), InputState::Done { .. }));
    assert_eq!(world.script.request_times().len(), 3);
    assert_eq!(world.entries_of("main.reply").await.len(), 1);
    engine.close().await.unwrap();
}

/// 要等好几天的（周额度）不挂着：马上失败，说清什么时候恢复。
#[tokio::test(start_paused = true)]
async fn a_quota_that_is_days_away_fails_at_once() {
    let world = World::new();
    world.script.push(out_of_quota(72));
    let engine = world.open().await;
    let id = world.submit(&engine, "hi").await;
    let settled = world.harness.wait(&engine, id).await.unwrap();
    let (reason, detail) = unanswered(&settled);
    assert_eq!(reason, "model_error");
    let detail = detail.unwrap();
    assert!(
        detail.contains("额度用完") && detail.contains("恢复"),
        "{detail}"
    );
    assert_eq!(world.script.request_times().len(), 1);
    assert!(world.entries_of("main.reply").await.is_empty());
    engine.close().await.unwrap();
}

/// 等额度时可以停掉这一轮。
#[tokio::test(start_paused = true)]
async fn a_run_waiting_for_quota_can_be_stopped() {
    let world = World::new();
    world.script.push(out_of_quota(3));
    let engine = world.open().await;
    let id = world.submit(&engine, "hi").await;
    world
        .until(|| async {
            world
                .live()
                .await
                .generation
                .is_some_and(|g| g.retry.is_some())
        })
        .await;
    world.harness.abort_run(&engine, CONV).await.unwrap();
    let settled = world.harness.wait(&engine, id).await.unwrap();
    assert_eq!(unanswered(&settled).0, "aborted");
    assert_eq!(world.script.request_times().len(), 1);
    engine.close().await.unwrap();
}

/// 一轮里的只读调用一组至多 10 个同时在飞，多出来的等前一组收尾。
#[tokio::test(start_paused = true)]
async fn at_most_ten_read_only_calls_run_at_once() {
    let world = World::new();
    let gate = Arc::new(Notify::new());
    let read = Arc::new(TestTool::reader("read", &world.log).with_gate(&gate));
    world.tools(vec![read.clone()]);
    let calls: Vec<(String, serde_json::Value)> = (0..12)
        .map(|n| (format!("c{n}"), json!({"path": format!("f{n}")})))
        .collect();
    let calls: Vec<(&str, &str, serde_json::Value)> = calls
        .iter()
        .map(|(id, args)| (id.as_str(), "read", args.clone()))
        .collect();
    world.script.calls(&calls);
    world.script.reply("读完了");
    let engine = world.open().await;
    let id = world.submit(&engine, "都读一遍").await;
    world.until_log("start read #10").await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(read.runs(), 10, "the eleventh waits for the first group");
    let wait = world.harness.wait(&engine, id);
    tokio::pin!(wait);
    let settled = loop {
        gate.notify_one();
        tokio::select! {
            settled = &mut wait => break settled.unwrap(),
            _ = tokio::time::sleep(Duration::from_millis(5)) => {}
        }
    };
    assert!(matches!(input_state(&settled), InputState::Done { .. }));
    assert_eq!(read.runs(), 12);
    engine.close().await.unwrap();
}

fn truncated_calls(calls: &[(&str, &str, serde_json::Value)]) -> Step {
    let mut message = call_reply(calls);
    message.stop_reason = StopReason::Length;
    Step::Reply(message)
}

/// 模型调用容错：带工具调用的截断不让任务失败——保留 assistant entry，给每个
/// 调用落一条错误结果，下一轮请求让模型重发；截断的调用一个也不执行。
#[tokio::test(start_paused = true)]
async fn a_truncated_reply_with_calls_gets_error_results_and_the_model_resends() {
    let world = World::new();
    let write = Arc::new(TestTool::writer("write", &world.log));
    world.tools(vec![write.clone()]);
    world
        .script
        .push(truncated_calls(&[("c1", "write", json!({"path": "a"}))]));
    world.script.calls(&[("c2", "write", json!({"path": "a"}))]);
    world.script.reply("done");
    let engine = world.open().await;
    let id = world.submit(&engine, "write it").await;
    let settled = world.harness.wait(&engine, id).await.unwrap();

    assert!(matches!(input_state(&settled), InputState::Done { .. }));
    assert_eq!(write.runs(), 1, "only the resent call runs");
    let requests = world.script.requests();
    assert_eq!(requests.len(), 3);
    let second = outline(&requests[1]);
    assert_eq!(
        &second[..4],
        [
            "system",
            "user: write it",
            "assistant calls write(c1)",
            "result(c1)"
        ]
    );
    assert_eq!(second.len(), 5);
    assert!(second[4].starts_with("user: [komo] turn 1 |"), "{second:?}");
    let Message::ToolResult(result) = &requests[1][3] else {
        panic!("tool result expected");
    };
    assert!(result.is_error);
    assert!(text_of(&requests[1][3]).contains("输出上限"));
    let results = world.entries_of("komo.tool-result").await;
    assert_eq!(results[0].data.as_ref().unwrap()["harness"], "truncated");
    let assistants = world.entries_of("komo.assistant").await;
    assert_eq!(assistant_stop(&assistants[0]), StopReason::Length);
    engine.close().await.unwrap();
}

/// 连续截断有上限：两次可以重发，第三次按不带调用的截断那样失败。
#[tokio::test(start_paused = true)]
async fn consecutive_truncated_replies_fail_the_run_after_two_retries() {
    let world = World::new();
    let write = Arc::new(TestTool::writer("write", &world.log));
    world.tools(vec![write.clone()]);
    for n in 0..3 {
        world
            .script
            .push(truncated_calls(&[(&format!("c{n}"), "write", json!({}))]));
    }
    let engine = world.open().await;
    let id = world.submit(&engine, "write it").await;
    let settled = world.harness.wait(&engine, id).await.unwrap();

    let (reason, detail) = unanswered(&settled);
    assert_eq!(reason, "model_error");
    assert!(detail.unwrap().contains("模型回复被截断"));
    assert_eq!(world.script.request_count(), 3);
    assert_eq!(write.runs(), 0);
    engine.close().await.unwrap();
}

/// 中间有一轮正常的工具调用，连续截断的计数就清零。
#[tokio::test(start_paused = true)]
async fn a_normal_tool_round_resets_the_truncation_count() {
    let world = World::new();
    let write = Arc::new(TestTool::writer("write", &world.log));
    world.tools(vec![write.clone()]);
    for n in 0..2 {
        world
            .script
            .push(truncated_calls(&[(&format!("t{n}"), "write", json!({}))]));
    }
    world.script.calls(&[("ok", "write", json!({}))]);
    for n in 2..4 {
        world
            .script
            .push(truncated_calls(&[(&format!("t{n}"), "write", json!({}))]));
    }
    world.script.reply("done");
    let engine = world.open().await;
    let id = world.submit(&engine, "write it").await;
    let settled = world.harness.wait(&engine, id).await.unwrap();

    assert!(matches!(input_state(&settled), InputState::Done { .. }));
    assert_eq!(write.runs(), 1);
    engine.close().await.unwrap();
}

/// 重启后回放必须与首次一致：截断那一轮的 assistant 与错误结果在同一次提交里落地，重启后
/// 重发的请求与重启前那次逐条相同。
#[tokio::test(start_paused = true)]
async fn a_restart_after_a_truncated_round_resends_the_same_context() {
    let world = World::new();
    let write = Arc::new(TestTool::writer("write", &world.log));
    world.tools(vec![write.clone()]);
    world
        .script
        .push(truncated_calls(&[("c1", "write", json!({"path": "a"}))]));
    world.script.push(Step::Hang);
    let engine = world.open().await;
    let id = world.submit(&engine, "write it").await;
    world
        .until(|| async { world.script.request_count() == 2 })
        .await;

    world.script.reply("done");
    let engine = world.restart(engine).await;
    world.harness.wait(&engine, id).await.unwrap();

    let requests = world.script.requests();
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[1], requests[2]);
    assert_eq!(write.runs(), 0);
    engine.close().await.unwrap();
}

/// 截断后重发的那一轮同样计 token 预算：超了就以 `budget` 收场，不再发下一次请求。
#[tokio::test(start_paused = true)]
async fn a_truncated_round_counts_against_the_token_budget() {
    let world = World::new();
    let write = Arc::new(TestTool::writer("write", &world.log));
    world.tools(vec![write.clone()]);
    world.hooks.set_budget(RunBudget {
        max_tokens: Some(50),
        ..RunBudget::default()
    });
    world
        .script
        .push(truncated_calls(&[("c1", "write", json!({}))]));
    world.script.reply("never asked");
    let engine = world.open().await;
    let id = world.submit(&engine, "write it").await;
    let settled = world.harness.wait(&engine, id).await.unwrap();

    let (reason, detail) = unanswered(&settled);
    assert_eq!(reason, "budget");
    assert_eq!(detail.unwrap(), "超过 token 预算（50）");
    assert_eq!(
        world.script.request_count(),
        1,
        "no resend after the budget stop"
    );
    assert_eq!(write.runs(), 0);
    engine.close().await.unwrap();
}

/// pi harness-generation "fails with no_model when no model is configured or the model is unknown"。
#[tokio::test(start_paused = true)]
async fn no_model_fails_the_input_with_no_model() {
    let world = World::new();
    world.hooks.set_model(None);
    let engine = world.open().await;
    let id = world.submit(&engine, "hi").await;
    let settled = world.harness.wait(&engine, id).await.unwrap();

    let (reason, detail) = unanswered(&settled);
    assert_eq!(reason, "no_model");
    assert_eq!(detail.unwrap(), "No model is configured");
    assert_eq!(world.script.request_count(), 0);
    engine.close().await.unwrap();
}

/// pi harness-generation "faults a run task, settling its inputs and converting the committed
/// partial"：钩子失败只让这个任务 `faulted`；调度器写的结局由 `HarnessHooks` 清理 run。
#[tokio::test(start_paused = true)]
async fn a_hook_failure_faults_the_generation_and_settles_its_input() {
    let world = World::new();
    world
        .hooks
        .set_failure(Some(HookError::Failed("the registry is on fire".into())));
    let engine = world.open().await;
    let id = world.submit(&engine, "hi").await;
    let settled = world.harness.wait(&engine, id).await.unwrap();

    let (reason, detail) = unanswered(&settled);
    assert_eq!(reason, "faulted");
    assert!(detail.unwrap().contains("the registry is on fire"));
    let tasks = world.tasks("komo.generation").await;
    assert!(matches!(outcome(&tasks[0]), TaskOutcome::Faulted { .. }));
    assert!(world.live().await.run.is_none());
    engine.close().await.unwrap();
}

/// 设计 §4.5 预算："预算（轮数、token）……照现有规则"，重启不重置（§8.5）：计数在 `komo.live.run`。
#[tokio::test(start_paused = true)]
async fn the_round_budget_stops_a_run_before_its_next_request() {
    let world = World::new();
    let read = Arc::new(TestTool::reader("read", &world.log));
    world.tools(vec![read]);
    world.hooks.set_budget(RunBudget {
        max_rounds: Some(2),
        ..RunBudget::default()
    });
    world.script.calls(&[("c1", "read", json!({}))]);
    world.script.calls(&[("c2", "read", json!({}))]);
    let engine = world.open().await;
    let id = world.submit(&engine, "hi").await;
    let settled = world.harness.wait(&engine, id).await.unwrap();

    let (reason, detail) = unanswered(&settled);
    assert_eq!(reason, "budget");
    assert_eq!(detail.unwrap(), "超过总轮数预算（2）");
    assert_eq!(world.script.request_count(), 2, "no third request");
    engine.close().await.unwrap();
}

/// 设计 §4.5 预算 + D4b 验收："derive_context 产出的消息喂给 ModelStream 时调用与结果配对完整，取消或
/// 失败留下的半轮由推导规则 8 补上"：token 预算在回复落账之后、调用执行之前停下 run，那条带调用的
/// assistant entry 留在 transcript 里没有结果；下一条输入的请求里每个调用都有一条补出来的错误结果。
#[tokio::test(start_paused = true)]
async fn a_half_round_left_by_a_budget_stop_is_paired_by_derivation_rule_8() {
    let world = World::new();
    let read = Arc::new(TestTool::reader("read", &world.log));
    world.tools(vec![read.clone()]);
    world.hooks.set_budget(RunBudget {
        max_tokens: Some(50),
        ..RunBudget::default()
    });
    world
        .script
        .calls(&[("c1", "read", json!({})), ("c2", "read", json!({}))]);
    world.script.reply("fine");
    let engine = world.open().await;
    let first = world.submit(&engine, "one").await;
    let settled = world.harness.wait(&engine, first).await.unwrap();
    let (reason, detail) = unanswered(&settled);
    assert_eq!(reason, "budget");
    assert_eq!(detail.unwrap(), "超过 token 预算（50）");
    assert_eq!(read.runs(), 0, "the calls of the stopped round never ran");

    world.hooks.set_budget(RunBudget::default());
    let second = world.submit(&engine, "two").await;
    world.harness.wait(&engine, second).await.unwrap();

    let request = &world.script.requests()[1];
    assert_eq!(
        outline(request),
        [
            "system",
            "user: one",
            "assistant calls read(c1),read(c2)",
            "result(c1)",
            "result(c2)",
            "user: two",
        ]
    );
    for message in &request[3..5] {
        let Message::ToolResult(result) = message else {
            panic!("tool result expected");
        };
        assert!(result.is_error);
        assert_eq!(
            text_of(message),
            komo_kernel::durable::context::MISSING_RESULT_TEXT
        );
    }
    engine.close().await.unwrap();
}

/// pi harness-generation "renders sections ..." + 设计 §4.5 prepare："变了才写 `komo.system` entry"。
#[tokio::test(start_paused = true)]
async fn the_system_entry_is_appended_only_when_the_prompt_or_tools_change() {
    let world = World::new();
    let read = Arc::new(TestTool::reader("read", &world.log));
    let bash = Arc::new(TestTool::writer("bash", &world.log));
    world.tools(vec![read.clone()]);
    world.script.reply("one");
    world.script.reply("two");
    world.script.reply("three");
    world.script.reply("four");
    world.script.reply("five");
    let engine = world.open().await;

    for text in ["a", "b"] {
        let id = world.submit(&engine, text).await;
        world.harness.wait(&engine, id).await.unwrap();
    }
    assert_eq!(
        world.entries_of("komo.system").await.len(),
        1,
        "the prompt did not change"
    );

    world.hooks.set_sections(vec![
        PromptSection::new("preamble", "You are a test agent."),
        PromptSection::new("cwd", "/work"),
    ]);
    let id = world.submit(&engine, "c").await;
    world.harness.wait(&engine, id).await.unwrap();
    let systems = world.entries_of("komo.system").await;
    assert_eq!(systems.len(), 2);
    let Message::System(patch) = &systems[1].model.as_ref().unwrap()[0] else {
        panic!("system expected");
    };
    assert_eq!(
        serde_json::to_value(&patch.sections).unwrap(),
        json!({"cwd": "/work"}),
        "only the new section is in the patch"
    );

    // 模型的工具表只有 codemode：能力面里多了 bash 也不改它，不会再写一条 system 补丁、断缓存。
    world.tools(vec![read, bash]);
    let id = world.submit(&engine, "d").await;
    world.harness.wait(&engine, id).await.unwrap();
    assert_eq!(world.entries_of("komo.system").await.len(), 2);

    // 工具表真的变了（codemode 的声明换了）才补丁。
    world.hooks.set_tools(vec![Arc::new(
        komo_tools::tools::codemode::CodemodeTool::new(),
    )]);
    let id = world.submit(&engine, "e").await;
    world.harness.wait(&engine, id).await.unwrap();
    let systems = world.entries_of("komo.system").await;
    assert_eq!(systems.len(), 3);
    let Message::System(patch) = &systems[2].model.as_ref().unwrap()[0] else {
        panic!("system expected");
    };
    assert!(patch.sections.is_none());
    assert_eq!(patch.tools_added.as_ref().unwrap()[0]["name"], "codemode");
    engine.close().await.unwrap();
}

/// 设计 §4.5 request："checkpoint 记 `cutoff`、模型、effort"：一次请求发的就是 cutoff 之前的上下文。
#[tokio::test(start_paused = true)]
async fn the_request_checkpoint_pins_the_model_cutoff_and_limits() {
    let world = World::new();
    let gate = Arc::new(Notify::new());
    world.hooks.set_budget(RunBudget {
        retry: RetryPolicy {
            max_attempts: 3,
            base_ms: 10,
            max_wait_ms: 20,
        },
        max_tokens: Some(1_000_000),
        ..RunBudget::default()
    });
    world.script.push(Step::Gate(
        gate.clone(),
        Box::new(Step::Reply(text_reply("ok"))),
    ));
    let engine = world.open().await;
    let id = world.submit(&engine, "hi").await;
    world
        .until(|| async { world.script.request_count() == 1 })
        .await;

    let task = &world.tasks("komo.generation").await[0];
    let TaskState::Running { checkpoint } = &task.state else {
        panic!("running expected, got {:?}", task.state);
    };
    assert_eq!(checkpoint["phase"], "request");
    assert_eq!(checkpoint["attempt"], 1);
    assert_eq!(checkpoint["model"]["model"], "test-model");
    assert_eq!(checkpoint["limits"]["retry"]["maxAttempts"], 3);
    assert_eq!(checkpoint["limits"]["maxTokens"], 1_000_000);
    assert_eq!(checkpoint["cacheKey"], "cache-1");
    let cutoff = checkpoint["cutoff"].as_u64().unwrap();
    let newest = world.entries().await.last().unwrap().id.get();
    assert_eq!(
        cutoff, newest,
        "the cutoff is the newest entry the request includes"
    );
    gate.notify_one();
    world.harness.wait(&engine, id).await.unwrap();
    engine.close().await.unwrap();
}

/// §3.6：只有声明了 `mark_progress` 的提交走 `commit_progress`。一笔只改 document、
/// 但没声明的提交（例如 inbox 或 agent 设置这类已经确认给客户端的改动）仍是结构性的。
#[tokio::test(start_paused = true)]
async fn only_a_declared_progress_commit_skips_the_durable_path() {
    let world = World::new();
    let engine = world.open().await;
    let address = super::super::live::live_address(CONV);
    let declared = engine
        .commit(move |tx| {
            Box::pin(async move {
                tx.put_document(address, 1, json!({"step": 1})).await?;
                Ok(())
            })
        })
        .await;
    declared.unwrap();
    let before = world.storage.commit_log().len();
    let address = super::super::live::live_address(CONV);
    engine
        .commit(move |tx| {
            Box::pin(async move {
                tx.put_document(address, 1, json!({"step": 2})).await?;
                Ok(())
            })
        })
        .await
        .unwrap();
    let address = super::super::live::live_address(CONV);
    engine
        .commit(move |tx| {
            Box::pin(async move {
                tx.mark_progress();
                tx.put_document(address, 1, json!({"step": 3})).await?;
                Ok(())
            })
        })
        .await
        .unwrap();
    let log = world.storage.commit_log();
    let undeclared = &log[before];
    assert_eq!(undeclared.writes, ["document.change"], "{undeclared:?}");
    assert!(
        !undeclared.progress,
        "an undeclared change stays structural"
    );
    let declared = &log[before + 1];
    assert_eq!(declared.writes, ["document.change"], "{declared:?}");
    assert!(
        declared.progress,
        "a declared progress commit uses commit_progress"
    );
    engine.close().await.unwrap();
}

fn priced_model() -> komo_kernel::types::model::ModelConfig {
    let mut model = model_config();
    model.context_window = Some(200_000);
    model.price = Some(komo_kernel::types::model::ModelPrice {
        input: 3.0,
        cached_input: Some(0.3),
        cache_write: Some(6.0),
        output: 15.0,
    });
    model
}

fn reply_with_usage(
    mut message: komo_kernel::durable::AssistantMessage,
    input: u64,
    cached: u64,
    written: u64,
    output: u64,
) -> Step {
    message.extra.insert(
        "usage".into(),
        json!({
            "input": input,
            "cacheRead": cached,
            "cacheWrite": written,
            "output": output,
        }),
    );
    Step::Reply(message)
}

/// 压缩开着时用量行的分母是压缩阈值，后面附模型窗口；provider 没报用量的那一轮，上下文是估算值，标 ≈。
#[tokio::test(start_paused = true)]
async fn the_meter_divides_by_the_compaction_threshold_and_marks_estimates() {
    let world = World::new();
    let read = Arc::new(TestTool::reader("read", &world.log));
    world.tools(vec![read]);
    world.hooks.set_model(Some(priced_model()));
    world.hooks.set_compaction(
        true,
        super::super::compaction::CompactionSettings {
            keep_recent_tokens: 20_000,
            memo_tokens: 1_000,
            max_context_tokens: 150_000,
            window_ratio: 0.9,
        },
    );
    world.script.push(reply_with_usage(
        call_reply(&[("c1", "read", json!({"path": "a"}))]),
        100_000,
        80_000,
        10_000,
        1_000,
    ));
    // 第二轮 provider 什么用量都没报。
    let mut silent = call_reply(&[("c2", "read", json!({"path": "b"}))]);
    silent.extra.remove("usage");
    world.script.push(Step::Reply(silent));
    world.script.reply("all done");

    let engine = world.open().await;
    let id = world.submit(&engine, "inspect").await;
    world.harness.wait(&engine, id).await.unwrap();

    let requests = world.script.requests();
    let r2 = outline(&requests[1]);
    assert!(
        r2.last()
            .unwrap()
            .contains("context 100,000 / 150,000（压缩阈值，窗口 200,000） |"),
        "{r2:?}"
    );
    let r3 = outline(&requests[2]);
    let meter = r3.last().unwrap();
    assert!(meter.contains("turn 2 | context ≈"), "{r3:?}");
    assert!(
        meter.contains(" / 150,000（压缩阈值，窗口 200,000） |"),
        "{r3:?}"
    );
    engine.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn meter_accumulates_usage_and_cost_across_rounds_and_lands_after_tool_results() {
    let world = World::new();
    let read = Arc::new(TestTool::reader("read", &world.log));
    world.tools(vec![read]);
    world.hooks.set_model(Some(priced_model()));
    // round 1 cost: (10000*3 + 80000*0.3 + 10000*6 + 1000*15)/1e6 = (30k+24k+60k+15k)/1e6 = $0.129 -> $0.13
    world.script.push(reply_with_usage(
        call_reply(&[("c1", "read", json!({"path": "a"}))]),
        100_000,
        80_000,
        10_000,
        1_000,
    ));
    // round 2 cost: (10000*3 + 100000*0.3 + 10000*6 + 2000*15)/1e6 = (30k+30k+60k+30k)/1e6 = $0.150; cum=$0.279 -> $0.28
    world.script.push(reply_with_usage(
        call_reply(&[("c2", "read", json!({"path": "b"}))]),
        120_000,
        100_000,
        10_000,
        2_000,
    ));
    // round 3 final answer cost: (20000*3 + 100000*0.3 + 0 + 1000*15)/1e6 = $0.105; cum=$0.384
    world.script.push(reply_with_usage(
        text_reply("all done"),
        120_000,
        100_000,
        0,
        1_000,
    ));

    let engine = world.open().await;
    let id = world.submit(&engine, "inspect").await;
    let settled = world.harness.wait(&engine, id).await.unwrap();
    assert!(matches!(input_state(&settled), InputState::Done { .. }));

    let requests = world.script.requests();
    assert_eq!(requests.len(), 3);
    // round 2 request: meter sits directly after result(c1)
    let r2 = outline(&requests[1]);
    assert_eq!(r2[r2.len() - 2], "result(c1)");
    assert!(
        r2.last().unwrap().contains(
            "user: [komo] turn 1 | context 100,000 / 200,000 | in 100,000 (cached 80,000, written 10,000) out 1,000 | $0.13 |"
        ),
        "{r2:?}"
    );
    // round 3 request: cumulative sums + updated run cost, after result(c2)
    let r3 = outline(&requests[2]);
    assert_eq!(r3[r3.len() - 2], "result(c2)");
    assert!(
        r3.last().unwrap().contains(
            "user: [komo] turn 2 | context 120,000 / 200,000 | in 220,000 (cached 180,000, written 20,000) out 3,000 | $0.28 |"
        ),
        "{r3:?}"
    );

    // No extra komo.note appended after final reply.
    let notes = world.entries_of("komo.note").await;
    assert_eq!(notes.len(), 2);
    for note in &notes {
        let Message::User(user) = &note.model.as_ref().unwrap()[0] else {
            panic!("user message expected");
        };
        assert_eq!(user.host_origin(), Some("host"));
    }

    // Assistant entries record per-turn costUsd.
    let assistants = world.entries_of("komo.assistant").await;
    assert_eq!(assistants.len(), 3);
    assert!(
        (assistants[0].data.as_ref().unwrap()["costUsd"]
            .as_f64()
            .unwrap()
            - 0.129)
            .abs()
            < 1e-9
    );
    assert!(
        (assistants[1].data.as_ref().unwrap()["costUsd"]
            .as_f64()
            .unwrap()
            - 0.150)
            .abs()
            < 1e-9
    );
    assert!(
        (assistants[2].data.as_ref().unwrap()["costUsd"]
            .as_f64()
            .unwrap()
            - 0.105)
            .abs()
            < 1e-9
    );

    engine.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn unpriced_model_omits_cost_segment() {
    let world = World::new();
    let read = Arc::new(TestTool::reader("read", &world.log));
    world.tools(vec![read]);
    // default model_config has price = None.
    world.script.calls(&[("c1", "read", json!({}))]);
    world.script.reply("done");

    let engine = world.open().await;
    let id = world.submit(&engine, "hi").await;
    let settled = world.harness.wait(&engine, id).await.unwrap();
    assert!(matches!(input_state(&settled), InputState::Done { .. }));
    let r2 = outline(&world.script.requests()[1]);
    let meter = r2.last().unwrap();
    assert!(meter.starts_with("user: [komo] turn 1 |"), "{meter}");
    assert!(
        !meter.contains('$'),
        "no cost segment without price: {meter}"
    );
    engine.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn multiple_notes_in_one_turn_merge_into_a_single_komo_note() {
    let world = World::new();
    let read = Arc::new(TestTool::reader("read", &world.log));
    world.tools(vec![read]);
    // 6 identical calls triggers nudge alongside meter in round 7's prepare.
    for n in 0..6 {
        world
            .script
            .calls(&[(&format!("c{n}"), "read", json!({"path": "x"}))]);
    }
    world.script.reply("switching approach");

    let engine = world.open().await;
    let id = world.submit(&engine, "loop").await;
    let settled = world.harness.wait(&engine, id).await.unwrap();
    assert!(matches!(input_state(&settled), InputState::Done { .. }));

    let requests = world.script.requests();
    let last_req = &requests[6];
    let tail_msg = last_req.last().unwrap();
    let tail = text_of(tail_msg);
    assert!(tail.starts_with("[komo] turn 6 |"), "{tail}");
    assert!(
        tail.contains("[komo] 你已经连续 6 次用完全相同的参数调用 `read`"),
        "{tail}"
    );
    // Only one user message sits after the last tool result.
    assert!(matches!(
        last_req[last_req.len() - 2],
        Message::ToolResult(_)
    ));
    engine.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn codemode_streak_ignores_description() {
    for (variable, expected) in [(false, true), (true, true)] {
        let world = World::new();
        for n in 0..6 {
            let description = if variable {
                format!("check {n}")
            } else {
                "check".to_string()
            };
            world.script.calls(&[(
                &format!("c{n}"),
                "codemode",
                json!({"code":"return await read('a')","description":description}),
            )]);
        }
        world.script.reply("ok");
        let engine = world.open().await;
        let id = world.submit(&engine, "hi").await;
        let _ = world.harness.wait(&engine, id).await.unwrap();
        let req = world.script.requests();
        assert_eq!(req.len(), 7);
        assert_eq!(last_user_text(&req[6]).contains("完全相同的参数"), expected);
        engine.close().await.unwrap();
    }
}

#[tokio::test(start_paused = true)]
async fn frozen_request_does_not_ask_for_a_current_tool_model() {
    let world = World::new();
    world.script.reply("ok");
    world
        .hooks
        .fail_tools_once(HookError::NoModel("gone".into()));
    let engine = world.open().await;
    let id = world.submit(&engine, "hi").await;
    let settled = world.harness.wait(&engine, id).await.unwrap();
    assert!(matches!(input_state(&settled), InputState::Done { .. }));
    assert_eq!(world.script.request_count(), 1);
    engine.close().await.unwrap();
}

fn backup() -> ModelConfig {
    ModelConfig {
        model: "backup".into(),
        ..model_config()
    }
}

fn models_used(world: &World) -> Vec<String> {
    let used = world.script.models();
    used.into_iter().map(|model| model.model).collect()
}

/// 额度用完、又配了备用模型：不挂着等，马上换；说一句；下一条 run 先回主模型。
#[tokio::test(start_paused = true)]
async fn an_exhausted_quota_switches_to_the_fallback_model_for_this_run_only() {
    for hours in [3, 72] {
        let world = World::new();
        world.hooks.set_fallback(Some(backup()));
        world.script.push(out_of_quota(hours));
        world.script.reply("备用答的");
        world.script.reply("主模型答的");
        let engine = world.open().await;
        let id = world.submit(&engine, "hi").await;
        let settled = world.harness.wait(&engine, id).await.unwrap();
        assert!(matches!(input_state(&settled), InputState::Done { .. }));
        let times = world.script.request_times();
        assert_eq!(times[0], times[1], "no waiting");

        let notices = world.entries_of("main.reply").await;
        assert_eq!(notices.len(), 1);
        assert!(notices[0].model.is_none(), "the model never sees it");
        let text = notices[0].data.as_ref().unwrap()["text"].as_str().unwrap();
        assert!(
            text.contains("额度用完") && text.contains("backup"),
            "{text}"
        );

        let id = world.submit(&engine, "再来").await;
        world.harness.wait(&engine, id).await.unwrap();
        assert_eq!(
            models_used(&world),
            ["test-model", "backup", "test-model"],
            "the next run tries the primary again"
        );
        engine.close().await.unwrap();
    }
}

/// 连着失败三次才换；换过之后重启仍用备用的，重试从头数，而且不再换回去。
#[tokio::test(start_paused = true)]
async fn repeated_failures_switch_once_and_a_restart_keeps_the_fallback() {
    let world = World::new();
    world.hooks.set_fallback(Some(backup()));
    for _ in 0..3 {
        world.script.push(Step::Error(rejected(503)));
    }
    world.script.push(out_of_quota(3));
    world.script.reply("ok");
    let engine = world.open().await;
    let id = world.submit(&engine, "hi").await;
    world
        .until(|| async {
            let live = world.live().await;
            live.run.is_some_and(|run| run.fallback)
                && live.generation.is_some_and(|g| g.retry.is_some())
        })
        .await;
    engine.close().await.unwrap();

    let engine = world.open().await;
    let settled = world.harness.wait(&engine, id).await.unwrap();
    assert!(matches!(input_state(&settled), InputState::Done { .. }));
    assert_eq!(
        models_used(&world),
        ["test-model", "test-model", "test-model", "backup", "backup"]
    );
    let notices = world.entries_of("main.reply").await;
    assert_eq!(
        notices.len(),
        2,
        "switched once, then the fallback waits for its quota"
    );
    engine.close().await.unwrap();
}

/// 请求本身有问题（4xx）不换：换个模型只会把配置错误盖住。
#[tokio::test(start_paused = true)]
async fn a_rejected_request_does_not_switch_models() {
    let world = World::new();
    world.hooks.set_fallback(Some(backup()));
    world.script.push(Step::Error(rejected(401)));
    let engine = world.open().await;
    let id = world.submit(&engine, "hi").await;
    let settled = world.harness.wait(&engine, id).await.unwrap();
    assert_eq!(unanswered(&settled).0, "model_error");
    assert_eq!(models_used(&world), ["test-model"]);
    engine.close().await.unwrap();
}

/// 正常从 `prepare` 进 `request`（首轮、工具后的第二轮、重试后的下一轮）时，`live.generation`
/// 已在 `prepare` / `retry` 提交里就绪，`request` 入口短路不触发多余的 `document.change` 提交。
#[tokio::test(start_paused = true)]
async fn request_entry_skips_redundant_live_commit_across_rounds_and_retries() {
    use super::super::live::GenerationLive;

    let world = World::new();
    let read = Arc::new(TestTool::reader("read", &world.log));
    world.tools(vec![read]);
    let gate1 = Arc::new(Notify::new());
    let gate2 = Arc::new(Notify::new());
    let gate3 = Arc::new(Notify::new());
    world.script.push(Step::Gate(
        gate1.clone(),
        Box::new(Step::Reply(call_reply(&[("c1", "read", json!({}))]))),
    ));
    world.script.push(Step::Gate(
        gate2.clone(),
        Box::new(Step::Error(rejected(503))),
    ));
    world.script.push(Step::Gate(
        gate3.clone(),
        Box::new(Step::Reply(text_reply("done"))),
    ));
    let engine = world.open().await;
    let id = world.submit(&engine, "hi").await;

    for (count, attempt, gate) in [(1, 1, &gate1), (2, 1, &gate2), (3, 2, &gate3)] {
        world
            .until(|| async { world.script.request_count() == count })
            .await;
        assert_eq!(
            world.live().await.generation,
            Some(GenerationLive {
                attempt,
                message: None,
                retry: None,
            }),
            "request #{count} sees prepared generation state"
        );
        let log = world.storage.commit_log();
        let last = log.last().expect("at least one commit before request");
        assert!(
            !last.progress && last.writes.contains(&"task"),
            "request #{count} entered without a standalone document.change commit: {last:?}"
        );
        gate.notify_one();
    }

    let settled = world.harness.wait(&engine, id).await.unwrap();
    assert!(matches!(input_state(&settled), InputState::Done { .. }));
    let standalone_doc_commits: Vec<_> = world
        .storage
        .commit_log()
        .into_iter()
        .filter(|commit| !commit.progress && commit.writes == ["document.change"])
        .collect();
    assert!(
        standalone_doc_commits.is_empty(),
        "no redundant structural document.change commits expected: {standalone_doc_commits:?}"
    );
    engine.close().await.unwrap();
}

/// 带 partial 重启回到 `request` 时，`live.generation` 与期望值不符（`message` 非空），
/// 仍会把 partial 转成 `StopReason::Aborted` entry 并写回清理后的 `generation`。
#[tokio::test(start_paused = true)]
async fn request_entry_still_converts_a_partial_after_restart() {
    use super::super::live::GenerationLive;

    let world = World::new();
    let gate = Arc::new(Notify::new());
    world.script.push(Step::Stream {
        partials: vec![partial("interrupted reply")],
        gap: Duration::from_millis(10),
        end: Box::new(Step::Hang),
    });
    world.script.push(Step::Gate(
        gate.clone(),
        Box::new(Step::Reply(text_reply("whole reply"))),
    ));
    let engine = world.open().await;
    let id = world.submit(&engine, "hi").await;
    world
        .until(|| async {
            world
                .live()
                .await
                .generation
                .is_some_and(|g| g.message.is_some())
        })
        .await;

    let engine = world.restart(engine).await;
    world
        .until(|| async { world.script.request_count() == 2 })
        .await;
    assert_eq!(
        world.live().await.generation,
        Some(GenerationLive {
            attempt: 1,
            message: None,
            retry: None,
        })
    );
    let assistants = world.entries_of("komo.assistant").await;
    assert_eq!(assistants.len(), 1);
    assert_eq!(assistant_stop(&assistants[0]), StopReason::Aborted);
    assert_eq!(
        text_of(&assistants[0].model.as_ref().unwrap()[0]),
        "interrupted reply"
    );
    gate.notify_one();
    let settled = world.harness.wait(&engine, id).await.unwrap();
    assert!(matches!(input_state(&settled), InputState::Done { .. }));
    engine.close().await.unwrap();
}

/// 当 `context_entries` 的 `edits` 与 `Plan::Decay` 在同一圈 `prepare` 同时生效时，
/// `revised_from` 必须只算一次并指向两者中最早被改写的非 system 消息下标。
#[tokio::test(start_paused = true)]
async fn revised_from_tracks_earliest_change_when_context_entries_and_decay_both_apply() {
    use std::sync::Mutex;

    use async_trait::async_trait;
    use komo_kernel::durable::compaction::DECAY_ENTRY_KIND;
    use komo_kernel::durable::{ContextEdit, ConversationId};
    use komo_kernel::projection::{DEFAULT_MODEL_RESULT_BYTES, DecayPolicy, ProjectionContext};

    use super::super::compaction::{CompactionSettings, CompactionSetup};
    use super::super::hooks::{AgentHooks, AgentSetup, ContextRequest, HarnessDeps, ToolSet};
    use super::super::{Harness, SubmissionDraft};
    use crate::durable::tx::EntryDraft;
    use crate::durable::{Engine, EngineOptions, Registry};

    struct EditingHooks {
        inner: Arc<TestHooks>,
        edit_user: bool,
        armed: Mutex<bool>,
    }

    #[async_trait]
    impl AgentHooks for EditingHooks {
        async fn setup(
            &self,
            conversation: ConversationId,
            context: &[Message],
        ) -> Result<AgentSetup, HookError> {
            self.inner.setup(conversation, context).await
        }

        async fn context_entries(
            &self,
            request: ContextRequest<'_>,
        ) -> Result<Vec<EntryDraft>, HookError> {
            let result_count = request
                .entries
                .iter()
                .filter(|entry| entry.kind == "komo.tool-result")
                .count();
            if result_count != 2 {
                return Ok(Vec::new());
            }
            let mut armed = self.armed.lock().unwrap();
            if !*armed {
                return Ok(Vec::new());
            }
            *armed = false;
            drop(armed);
            let edit = if self.edit_user {
                let target = request
                    .entries
                    .iter()
                    .find(|entry| entry.kind == "komo.user")
                    .expect("user entry")
                    .id;
                ContextEdit::replace(target, vec![Message::user("rewritten user", request.now)])
            } else {
                let target = request
                    .entries
                    .iter()
                    .rfind(|entry| entry.kind == "komo.tool-result")
                    .expect("second tool result entry")
                    .id;
                ContextEdit::replace(
                    target,
                    vec![Message::tool_result(
                        "c2",
                        "rg",
                        "rewritten c2",
                        request.now,
                    )],
                )
            };
            let mut draft = EntryDraft::new("test.memory-edit");
            draft.edits = vec![edit];
            Ok(vec![draft])
        }

        async fn tools(&self, conversation: ConversationId) -> Result<ToolSet, HookError> {
            self.inner.tools(conversation).await
        }

        async fn compaction(
            &self,
            conversation: ConversationId,
        ) -> Result<CompactionSetup, HookError> {
            self.inner.compaction(conversation).await
        }
    }

    let long_output: String = (0..60)
        .map(|n| format!("line {n:03} {}\n", "x".repeat(50)))
        .collect();

    // Case A: context_entries 改写下标 1（早于 decay 的下标 3）→ revised_from = Some(1)
    // Case B: context_entries 改写下标 6（晚于 decay 的下标 3）→ revised_from = Some(3)
    for (edit_user, expected) in [(true, Some(1)), (false, Some(3))] {
        let world = World::new();
        world.hooks.set_projection(ProjectionContext {
            model_result_bytes: DEFAULT_MODEL_RESULT_BYTES,
            decay: Some(DecayPolicy {
                threshold_bytes: 500,
                full_sends: 1,
                head_bytes: 100,
                tail_bytes: 100,
            }),
        });
        let read = Arc::new(TestTool::reader("read", &world.log).with_text(&long_output));
        let rg = Arc::new(TestTool::reader("rg", &world.log).with_text(&long_output));
        world.tools(vec![read, rg]);
        world.hooks.set_model(Some(ModelConfig {
            context_window: Some(1400),
            ..model_config()
        }));
        world.hooks.set_compaction(
            false,
            CompactionSettings {
                keep_recent_tokens: 1,
                memo_tokens: 50,
                max_context_tokens: 10_000_000,
                window_ratio: 1.0,
            },
        );
        let mut c1 = call_reply(&[("c1", "read", json!({}))]);
        c1.timestamp = world.clock.now_ms();
        let mut c2 = call_reply(&[("c2", "rg", json!({}))]);
        c2.timestamp = world.clock.now_ms();
        let mut done = text_reply("done");
        done.timestamp = world.clock.now_ms();
        world.script.push(Step::Reply(c1));
        world.script.push(Step::Reply(c2));
        world.script.push(Step::Reply(done));

        let hooks = Arc::new(EditingHooks {
            inner: world.hooks.clone(),
            edit_user,
            armed: Mutex::new(true),
        });
        let harness = Harness::new(HarnessDeps::new(hooks, world.script.clone()));
        let registry = Registry::new();
        harness.install(&registry);
        world.hooks.attach(world.storage.clone());
        let engine = Engine::open(
            world.storage.clone(),
            registry,
            world.clock.clone(),
            EngineOptions {
                close_storage: false,
                hooks: harness.hooks(),
                ..EngineOptions::default()
            },
        )
        .await
        .unwrap();
        engine
            .commit(|tx| {
                Box::pin(async move {
                    if tx.conversation(CONV).await?.is_none() {
                        tx.create_root_conversation().await?;
                    }
                    Ok(())
                })
            })
            .await
            .unwrap();
        engine.resume();

        let id = harness
            .submit(&engine, CONV, SubmissionDraft::input("go"))
            .await
            .unwrap();
        let settled = harness.wait(&engine, id).await.unwrap();
        assert!(matches!(input_state(&settled), InputState::Done { .. }));

        assert_eq!(world.entries_of(DECAY_ENTRY_KIND).await.len(), 1);
        assert_eq!(world.entries_of("test.memory-edit").await.len(), 1);
        assert_eq!(
            world.script.revised_froms(),
            [None, None, expected],
            "edit_user={edit_user}"
        );
        let third = &world.script.requests()[2];
        let first_result = world
            .entries_of("komo.tool-result")
            .await
            .into_iter()
            .next()
            .unwrap();
        let decayed = first_result.data.as_ref().unwrap()["decayed"]
            .as_str()
            .unwrap();
        assert_eq!(text_of(&third[3]), decayed, "decay edit applied");
        if edit_user {
            assert_eq!(text_of(&third[1]), "rewritten user");
        } else {
            assert_eq!(text_of(&third[6]), "rewritten c2");
        }
        engine.close().await.unwrap();
    }
}
