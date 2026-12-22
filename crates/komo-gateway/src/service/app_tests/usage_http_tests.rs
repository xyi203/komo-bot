use komo_kernel::protocol::http::UsageReport;
use komo_kernel::types::status::RunState;

use crate::service::test_support::harness::{FakeLlm, Home, text_round};

/// `GET /v1/usage` 的 HTTP 形态：200 + `UsageReport` JSON；`bot=nope` 解析不出 → 404。
/// 聚合本身的断言在 komo-app 的 `activity::usage_report_tests`。
#[tokio::test]
async fn the_usage_endpoint_answers_json_and_404s_an_unknown_bot() {
    let home = Home::new();
    let gateway = home
        .start(FakeLlm::new(vec![vec![text_round(1, "好了。")]]))
        .await;
    let session = gateway.open_session().await;
    let run = gateway.submit(&session, "ins-1", "看一下").await.run;
    gateway
        .wait_db_state(&run, RunState::is_terminal, "终态")
        .await;

    let (status, body) = gateway.get("/v1/usage?days=7").await;
    assert_eq!(status, 200, "{body}");
    let report: UsageReport = serde_json::from_str(&body).unwrap();
    assert_eq!(report.bots.len(), 1, "{body}");
    assert_eq!(report.bots[0].days.len(), 7, "{body}");

    let (status, body) = gateway.get("/v1/usage?bot=nope").await;
    assert_eq!(status, 404, "{body}");
}
