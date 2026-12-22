use crate::activity::usage_report::session_usage;
use komo_kernel::protocol::http::UsageReport;

/// `GET /v1/usage` 背后的 `Activity::usage_report`：一轮报了用量的对话，按 bot、天、会话加总；
/// 没人报的缓存写入是未知。（HTTP 的 200 + JSON 形态与 `bot=nope` → 404 在 gateway 的 `usage_http_tests`。）
#[tokio::test]
async fn the_usage_endpoint_sums_a_reported_round() {
    use crate::test_support::harness::{FakeLlm, Home, text_round};
    use komo_kernel::types::model::TokenUsage;
    use komo_kernel::types::status::RunState;

    let round = komo_kernel::types::turn::Round {
        usage: TokenUsage {
            input: Some(50),
            output: Some(5),
            cache_read: Some(30),
            ..TokenUsage::default()
        },
        ..text_round(1, "好了。").unwrap()
    };
    let home = Home::new();
    let gateway = home.start(FakeLlm::new(vec![vec![Ok(round)]])).await;
    let session = gateway.open_session().await;
    let run = gateway.submit(&session, "ins-1", "看一下").await.run;
    gateway
        .wait_db_state(&run, RunState::is_terminal, "终态")
        .await;

    let report = gateway
        .state()
        .activity()
        .usage_report(None, 7)
        .await
        .expect("用量报得出");
    assert_eq!(report.bots.len(), 1, "{report:?}");
    let bot = &report.bots[0];
    assert_eq!(bot.totals.requests, 1, "{report:?}");
    assert_eq!(bot.totals.input, 50);
    assert_eq!(bot.totals.cache_read, Some(30));
    assert_eq!(bot.totals.cache_write, None);
    assert_eq!(bot.totals.hit_rate, Some(0.6));
    assert_eq!(bot.days.len(), 7);
    assert_eq!(bot.days.last().unwrap().date, report.until);
    assert_eq!(bot.days.last().unwrap().totals.requests, 1);
    assert_eq!(bot.sessions.len(), 1);
    assert_eq!(bot.sessions[0].session, session.to_string());
}

/// 读缓存（`UsageCache`）：读过一次之后同一会话再说一轮、再开一个会话，第二次读都看得到，
/// 且与不带缓存直接扫存储的结果相同。
#[tokio::test]
async fn the_usage_cache_follows_new_rounds_and_sessions() {
    use crate::test_support::harness::{FakeLlm, Home, text_round};
    use komo_kernel::types::model::TokenUsage;
    use komo_kernel::types::status::RunState;

    let round = |input: u64| komo_kernel::types::turn::Round {
        usage: TokenUsage {
            input: Some(input),
            output: Some(1),
            ..TokenUsage::default()
        },
        ..text_round(1, "好了。").unwrap()
    };
    let home = Home::new();
    let gateway = home
        .start(FakeLlm::new(vec![
            vec![Ok(round(10))],
            vec![Ok(round(20))],
            vec![Ok(round(40))],
        ]))
        .await;
    let inputs = |report: &UsageReport| -> (u64, u64, usize) {
        let bot = &report.bots[0];
        (bot.totals.requests, bot.totals.input, bot.sessions.len())
    };
    let usage = || async {
        gateway
            .state()
            .activity()
            .usage_report(None, 7)
            .await
            .expect("用量报得出")
    };
    let session = gateway.open_session().await;
    let run = gateway.submit(&session, "ins-1", "一").await.run;
    gateway
        .wait_db_state(&run, RunState::is_terminal, "终态")
        .await;
    let report = usage().await;
    assert_eq!(inputs(&report), (1, 10, 1), "{report:?}");

    let run = gateway.submit(&session, "ins-2", "二").await.run;
    gateway
        .wait_db_state(&run, RunState::is_terminal, "终态")
        .await;
    let report = usage().await;
    assert_eq!(
        inputs(&report),
        (2, 30, 1),
        "同一会话的新一轮要作废缓存：{report:?}"
    );

    let other = gateway.open_session().await;
    let run = gateway.submit(&other, "ins-3", "三").await.run;
    gateway
        .wait_db_state(&run, RunState::is_terminal, "终态")
        .await;
    let report = usage().await;
    assert_eq!(inputs(&report), (3, 70, 2), "新会话要算进来：{report:?}");

    // 与不带缓存逐个会话直接扫存储的结果一致。
    let core = gateway.state().core().unwrap();
    let zone = jiff::tz::TimeZone::UTC;
    let cutoff = jiff::Timestamp::now().as_millisecond() - 7 * 86_400_000;
    for id in [&session, &other] {
        let record = core
            .storage
            .session(id.as_str())
            .await
            .unwrap()
            .expect("会话在");
        let cached = session_usage(
            &*core.storage,
            Some(&gateway.state().activity().usage),
            &record,
            cutoff,
            &zone,
        )
        .await
        .unwrap();
        let plain = session_usage(&*core.storage, None, &record, cutoff, &zone)
            .await
            .unwrap();
        assert_eq!(cached, plain);
    }
}
