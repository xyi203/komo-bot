use komo_kernel::types::ids::SessionId;

use crate::automation::tidy_up::*;
use crate::bot_files::BotFiles;
use crate::test_support::harness::{
    DEFAULT_BOT_ID, FakeLlm, TestGateway, bare_config_toml, events_of, text_round,
};
use komo_kernel::events::{Event, EventPayload};
use komo_kernel::types::reply::{ReplyKind, ReplyReceipt};
use std::sync::Arc;
use std::time::Duration;

async fn gateway(llm: Arc<FakeLlm>) -> TestGateway {
    TestGateway::with(&bare_config_toml(""), llm).await
}

fn files(gateway: &TestGateway) -> BotFiles {
    files_of(gateway.state().automations(), DEFAULT_BOT_ID)
}

fn memory(lines: &[&str]) -> String {
    lines.join("\n") + "\n"
}

#[tokio::test]
async fn a_valid_reply_is_applied_in_one_commit_with_journal_and_main_summary_and_no_tools() {
    let text = memory(&[
        "2026-12-05 最新的事",
        "2026-12-04 PR #9 pending 等评审",
        "2026-12-03 部署在 homelab",
        "2026-12-02 周报写在 Notion",
        "2026-12-01 旧工具栈",
        "2026-11-30 保留一行",
    ]);
    let today = jiff::Timestamp::now()
        .to_zoned_datetime(jiff::tz::TimeZone::system())
        .date();
    let reply = format!(
        "BEGIN MEMORY.md\n\
             - {today} 周报改为用表格（用户决定）\n\
             2026-12-05 最新的事\n\
             2026-12-03 部署在 homelab\n\
             2026-12-02 周报写在 Notion\n\
             2026-11-30 保留一行\n\
             END MEMORY.md\n\
             BEGIN REPLACED\n\
             2026-12-01 旧工具栈\n\
             END"
    );
    let llm = FakeLlm::new(vec![vec![text_round(1, &reply)]]);
    let gateway = gateway(Arc::clone(&llm)).await;
    let files = files(&gateway);
    files.put(crate::bot_files::MEMORY, &text).await;

    let outcome = run_once(gateway.state().automations(), DEFAULT_BOT_ID, true)
        .await
        .unwrap();

    assert!(outcome.contains("记下了 1 条"), "{outcome}");
    assert!(outcome.contains("替换 1 条"), "{outcome}");
    assert!(outcome.contains("去掉了 1 条"), "{outcome}");
    let disk = files.read_memory();
    assert!(disk.contains("周报改为用表格（用户决定）"), "{disk}");
    assert!(!disk.contains("PR #9 pending"), "{disk}");
    assert!(!disk.contains("2026-12-01 旧工具栈"), "{disk}");

    let archive = files.read_archive();
    assert!(
        archive.contains(&format!("[{today} replaced] 2026-12-01 旧工具栈")),
        "{archive}"
    );
    assert!(
        archive.contains(&format!(
            "[{today} removed] 2026-12-04 PR #9 pending 等评审"
        )),
        "{archive}"
    );
    let journal = std::fs::read_to_string(files.journal_path(today)).unwrap();
    assert!(
        journal.contains("整理记忆：记下了 1 条、替换 1 条、去掉了 1 条"),
        "{journal}"
    );
    let (main, _) = gateway
        .state()
        .core()
        .unwrap()
        .main_session(DEFAULT_BOT_ID)
        .await
        .unwrap();
    let main_log = events_of(gateway.state(), &SessionId::from_raw(main.id)).await;
    assert!(
        serde_json::to_string(&main_log)
            .unwrap()
            .contains("整理记忆：记下了 1 条、替换 1 条、去掉了 1 条"),
        "主会话应该收到摘要：{main_log:?}"
    );
    assert_eq!(load_state(&files).failures, 0);

    let requests = llm.requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert!(requests[0].tools.is_empty(), "这个 Run 没有工具");
    let input = requests[0].messages[0].text.as_deref().unwrap();
    assert!(input.contains("2026-12-04 PR #9 pending 等评审"));
}

/// 一次整理既改了 MEMORY.md 又认出该挪进 SOUL 的行：主会话里只多**一条**整理记录（回执 + 交给 bot 挪了什么，
/// 没有建议卡、不建建议），紧跟一次 `tidy.apply` 唤醒让 bot 直接做；同样几行下次整理不再交代。
#[tokio::test]
async fn moves_found_by_tidy_up_wake_the_bot_directly_once_without_suggestions() {
    let text = memory(&[
        "2026-12-05 最新的事",
        "2026-12-03 汇报先给结论（用户决定）",
        "2026-12-01 部署在 homelab",
    ]);
    let today = jiff::Timestamp::now()
        .to_zoned_datetime(jiff::tz::TimeZone::system())
        .date();
    let reply = format!(
        "BEGIN MEMORY.md\n\
             - {today} 周报改为用表格（用户决定）\n\
             2026-12-05 最新的事\n\
             2026-12-03 汇报先给结论（用户决定）\n\
             2026-12-01 部署在 homelab\n\
             END MEMORY.md\n\
             BEGIN SOUL\n\
             - 2026-12-03 汇报先给结论（用户决定）\n\
             END SOUL"
    );
    let llm = FakeLlm::new(vec![
        vec![text_round(1, &reply)],
        vec![text_round(1, "NO_REPLY")],
        vec![text_round(1, &reply)],
    ]);
    let gateway = gateway(llm).await;
    let files = files(&gateway);
    files.put(crate::bot_files::MEMORY, &text).await;
    let (main, _) = gateway
        .state()
        .core()
        .unwrap()
        .main_session(DEFAULT_BOT_ID)
        .await
        .unwrap();
    let main_id = SessionId::from_raw(main.id);

    run_once(gateway.state().automations(), DEFAULT_BOT_ID, true)
        .await
        .unwrap();

    // 等唤醒起的那一轮跑完（FakeLlm 的脚本按请求先后取，下一次整理之前它得先取走自己那段）。
    let mut main_log = Vec::new();
    for _ in 0..200 {
        main_log = events_of(gateway.state(), &main_id).await;
        let answered = main_log.iter().any(|event| {
            matches!(&event.payload, EventPayload::MessageAssistant(body)
                    if body.text.as_deref() == Some("NO_REPLY"))
        });
        if answered {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let said = |log: &[Event]| -> Vec<komo_kernel::events::LineReply> {
        log.iter()
            .filter_map(|event| match &event.payload {
                EventPayload::LineReply(reply)
                    if reply
                        .from
                        .as_ref()
                        .is_some_and(|from| from.builtin.as_deref() == Some("tidy_up")) =>
                {
                    Some(reply.clone())
                }
                _ => None,
            })
            .collect()
    };
    let wakes = |log: &[Event]| -> Vec<(String, String)> {
        let keys = log.iter().filter_map(|event| match &event.payload {
            EventPayload::RunAccepted(body)
                if body.request_key.as_str().starts_with("tidy-apply:") =>
            {
                Some(body.request_key.as_str().to_owned())
            }
            _ => None,
        });
        let texts = log.iter().filter_map(|event| match &event.payload {
            EventPayload::MessageUser(body) => body
                .text
                .clone()
                .filter(|t| t.starts_with("[唤醒 · 每日整理]")),
            _ => None,
        });
        keys.zip(texts).collect()
    };

    let lines = said(&main_log);
    assert_eq!(lines.len(), 1, "整理一次只发一条：{lines:?}");
    let one = &lines[0];
    assert_eq!(one.kind, Some(ReplyKind::Receipt));
    assert!(
        matches!(
            one.receipt,
            Some(ReplyReceipt::TidyUp {
                learned: 1,
                merged: 0,
                ..
            })
        ),
        "{one:?}"
    );
    assert!(one.card.is_none(), "不再挂建议卡：{one:?}");
    assert!(one.text.contains("整理记忆：记下了 1 条"), "{}", one.text);
    assert!(
        one.text
            .contains("整理记忆发现 1 处该挪位置，已交给 bot 直接做"),
        "{}",
        one.text
    );
    assert!(
        one.text.contains("把 1 条做事方式挪进 SOUL"),
        "{}",
        one.text
    );
    assert!(!one.text.contains("采纳"), "{}", one.text);
    assert!(!one.text.contains("会说改了什么"), "{}", one.text);
    assert!(!one.text.contains(" 0 条"), "不写 0：{}", one.text);
    assert!(!one.text.contains("tidy-up"), "{}", one.text);

    let sent = wakes(&main_log);
    assert_eq!(sent.len(), 1, "交代一次：{main_log:?}");
    let (key, wake) = &sent[0];
    assert!(key.starts_with("tidy-apply:"), "{key}");
    assert!(
        wake.starts_with("[唤醒 · 每日整理] 记忆里有 1 处该挪位置\n"),
        "{wake}"
    );
    assert!(
        wake.contains("做成了就整段只回 NO_REPLY，不要告诉用户；只有没做成、需要用户动手时才说。"),
        "{wake}"
    );
    assert!(wake.contains("1. 把 1 条做事方式挪进 SOUL"), "{wake}");
    assert!(
        wake.contains("\n2026-12-03 汇报先给结论（用户决定）\n"),
        "{wake}"
    );
    assert!(wake.contains("topic: \"soul\""), "{wake}");
    assert!(
        wake.contains(r#"{ forget: "2026-12-03 汇报先给结论（用户决定）" }"#),
        "{wake}"
    );
    assert!(!wake.contains("用户同意把"), "不再写成用户同意：{wake}");
    assert!(
        main_log.iter().any(|event| matches!(&event.payload,
                EventPayload::MessageAssistant(body)
                    if body.text.as_deref() == Some("NO_REPLY"))),
        "bot 在唤醒的那一轮里回了话：{main_log:?}"
    );
    assert!(
        gateway
            .state()
            .suggestions
            .list(None, true)
            .await
            .unwrap()
            .is_empty(),
        "不再建建议"
    );
    assert_eq!(load_state(&files).moved.len(), 1);

    // 同样几行还在 MEMORY.md 里（bot 这次没真挪），再整理一次也不重复交代。
    run_once(gateway.state().automations(), DEFAULT_BOT_ID, true)
        .await
        .unwrap();
    let again = events_of(gateway.state(), &main_id).await;
    assert_eq!(wakes(&again).len(), 1, "同一句只交代一次");
    assert_eq!(said(&again).len(), 1, "没改动也没有新的挪动就不发");
}

/// 每日整理是静默维护：结果只记给 bot 看，不推送、不顶掉对话列表里的最后一句话。
#[tokio::test]
async fn a_tidy_result_neither_notifies_nor_becomes_the_last_words() {
    let text = memory(&["2026-12-05 最新的事", "2026-12-04 部署在 homelab"]);
    let today = jiff::Timestamp::now()
        .to_zoned_datetime(jiff::tz::TimeZone::system())
        .date();
    let reply =
        format!("BEGIN MEMORY.md\n- {today} 周报改为用表格（用户决定）\n{text}END MEMORY.md");
    let llm = FakeLlm::new(vec![
        vec![text_round(1, "好的，记下了")],
        vec![text_round(1, &reply)],
    ]);
    let gateway = gateway(llm).await;
    let files = files(&gateway);
    files.put(crate::bot_files::MEMORY, &text).await;
    let core = gateway.state().core().unwrap();
    let (main, _) = core.main_session(DEFAULT_BOT_ID).await.unwrap();
    let receipt = core
        .submit_input(&main.id, crate::chat::submit::InputRequest::new("记一下"))
        .await
        .unwrap();
    core.wait_submission(receipt.submission).await.unwrap();
    let notified = gateway.notifier().events().len();

    run_once(gateway.state().automations(), DEFAULT_BOT_ID, true)
        .await
        .unwrap();

    let log = events_of(gateway.state(), &SessionId::from_raw(main.id.clone())).await;
    assert!(
        serde_json::to_string(&log)
            .unwrap()
            .contains("整理记忆：记下了 1 条"),
        "bot 仍要读得到这次整理：{log:?}"
    );
    assert_eq!(
        gateway.notifier().events().len(),
        notified,
        "{:?}",
        gateway.notifier().events()
    );
    let record = core.session(&main.id).await.unwrap();
    assert_eq!(core.last_words(&record).await.unwrap(), "好的，记下了");
}

#[tokio::test]
async fn ten_failures_in_a_row_turn_tidy_up_off_and_say_so_in_the_main_session() {
    let llm = FakeLlm::new(vec![]);
    let gateway = gateway(llm).await;
    let files = files(&gateway);
    files
        .put(
            crate::bot_files::MEMORY,
            &memory(&["2026-12-05 a", "2026-12-04 b"]),
        )
        .await;
    let state = gateway.state();
    assert!(state.snapshot().agent.get(DEFAULT_BOT_ID).unwrap().tidy_up);

    for round in 1..MAX_FAILURES {
        let error = run_once(state.automations(), DEFAULT_BOT_ID, true)
            .await
            .unwrap_err();
        assert!(error.contains("用不了"), "{error}");
        assert_eq!(load_state(&files).failures, round);
        assert!(
            state.snapshot().agent.get(DEFAULT_BOT_ID).unwrap().tidy_up,
            "第 {round} 次还开着"
        );
    }
    run_once(state.automations(), DEFAULT_BOT_ID, true)
        .await
        .unwrap_err();

    assert!(!state.snapshot().agent.get(DEFAULT_BOT_ID).unwrap().tidy_up);
    let (main, _) = state
        .core()
        .unwrap()
        .main_session(DEFAULT_BOT_ID)
        .await
        .unwrap();
    let log = events_of(state, &SessionId::from_raw(main.id)).await;
    assert!(
        serde_json::to_string(&log)
            .unwrap()
            .contains("连续失败 10 次"),
        "{log:?}"
    );
    // 关掉了要让用户知道：照常推送，也算最后一句话。
    assert!(
        gateway.notifier().events().iter().any(|event| matches!(
            event,
            crate::notify::NotifyEvent::CronPosted { text, .. } if text.contains("连续失败 10 次")
        )),
        "{:?}",
        gateway.notifier().events()
    );
    let core = state.core().unwrap();
    let (main, _) = core.main_session(DEFAULT_BOT_ID).await.unwrap();
    let record = core.session(&main.id).await.unwrap();
    assert!(
        core.last_words(&record)
            .await
            .unwrap()
            .contains("连续失败 10 次")
    );
}

#[tokio::test]
async fn over_one_fifth_removed_counts_as_a_failure_but_unchanged_block_resets_failures() {
    let text = memory(&[
        "2026-12-05 a",
        "2026-12-04 b",
        "2026-12-03 c",
        "2026-12-02 d",
        "2026-12-01 e",
    ]);
    let bad = "BEGIN MEMORY.md\n2026-12-05 a\nEND MEMORY.md";
    let unchanged = format!("BEGIN MEMORY.md\n{text}END MEMORY.md");
    let llm = FakeLlm::new(vec![
        vec![text_round(1, bad)],
        vec![text_round(1, &unchanged)],
    ]);
    let gateway = gateway(llm).await;
    let files = files(&gateway);
    files.put(crate::bot_files::MEMORY, &text).await;

    let err = run_once(gateway.state().automations(), DEFAULT_BOT_ID, true)
        .await
        .unwrap_err();
    assert!(err.contains("1/5"), "{err}");
    assert_eq!(load_state(&files).failures, 1);

    let outcome = run_once(gateway.state().automations(), DEFAULT_BOT_ID, true)
        .await
        .unwrap();
    assert!(outcome.contains("没有要改的"), "{outcome}");
    assert_eq!(load_state(&files).failures, 0, "成功把连续失败清零");
    assert_eq!(files.read_memory(), text);
}

#[tokio::test]
async fn empty_memory_with_new_talk_still_runs_and_learns_facts() {
    let today_str = jiff::Timestamp::now()
        .to_zoned_datetime(jiff::tz::TimeZone::system())
        .date()
        .to_string();
    let reply =
        format!("BEGIN MEMORY.md\n- {today_str} 以后周报都用表格（用户决定）\nEND MEMORY.md");
    let llm = FakeLlm::new(vec![
        vec![text_round(1, "好，以后周报都用表格")],
        vec![text_round(1, &reply)],
    ]);
    let gateway = gateway(Arc::clone(&llm)).await;
    let core = gateway.state().core().unwrap();
    let (main, _) = core.main_session(DEFAULT_BOT_ID).await.unwrap();
    let receipt = core
        .submit_input(
            &main.id,
            crate::chat::submit::InputRequest::new("以后周报都用表格"),
        )
        .await
        .unwrap();
    core.wait_submission(receipt.submission).await.unwrap();

    let outcome = run_once(gateway.state().automations(), DEFAULT_BOT_ID, false)
        .await
        .unwrap();
    assert!(outcome.contains("记下了 1 条"), "{outcome}");
    let disk = files(&gateway).read_memory();
    assert!(disk.contains("以后周报都用表格（用户决定）"), "{disk}");
    let reqs = llm.requests.lock().unwrap();
    let input = reqs.last().unwrap().messages[0].text.as_deref().unwrap();
    assert!(input.contains("用户：以后周报都用表格"), "{input}");
}

#[tokio::test]
async fn the_built_in_item_is_listed_only_while_tidy_up_is_on() {
    let gateway = gateway(FakeLlm::new(vec![])).await;
    let state = gateway.state();

    let listed = listed(state.automations());
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].agent, DEFAULT_BOT_ID);
    assert_eq!(
        listed[0].next_ms, None,
        "没整理过：什么时候跑看 Agent 何时空闲，不编时刻"
    );

    set_enabled(state.automations(), DEFAULT_BOT_ID, false)
        .await
        .unwrap();
    assert!(self::listed(state.automations()).is_empty());
    set_enabled(state.automations(), DEFAULT_BOT_ID, true)
        .await
        .unwrap();
    assert_eq!(self::listed(state.automations()).len(), 1);
    assert!(
        set_enabled(state.automations(), "ghost", false)
            .await
            .unwrap_err()
            .contains("ghost")
    );
}

/// 「下一次」只在算得准时才给：没整理过（0）、或已经过了满一天的时刻，都是"空闲就跑"，不是 epoch。
#[test]
fn the_next_run_is_only_known_while_the_day_since_the_last_run_is_still_ahead() {
    let now = 1_800_000_000_000;
    assert_eq!(earliest_next(0, now), None, "没整理过");
    assert_eq!(
        earliest_next(now - INTERVAL_MS - 1, now),
        None,
        "已过期，等空闲"
    );
    assert_eq!(
        earliest_next(now - INTERVAL_MS, now),
        None,
        "正好满一天，等空闲"
    );
    assert_eq!(
        earliest_next(now - 3_600_000, now),
        Some(now - 3_600_000 + INTERVAL_MS)
    );
}

#[tokio::test]
async fn a_listed_built_in_after_a_run_shows_the_time_a_day_later() {
    let gateway = gateway(FakeLlm::new(vec![])).await;
    let state = gateway.state();
    let files = files_of(state.automations(), "assistant");
    let last = now_ms(state.automations()) - 3_600_000;
    save_state(
        &files,
        &TidyState {
            last_run_ms: last,
            ..TidyState::default()
        },
    );
    let listed = listed(state.automations());
    assert_eq!(listed[0].next_ms, Some(last + INTERVAL_MS));
}
