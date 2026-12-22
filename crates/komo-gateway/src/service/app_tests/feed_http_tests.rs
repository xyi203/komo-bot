use komo_app::chat::sessions::NewSession;
use komo_app::chat::submit::InputRequest;

use crate::service::test_support::harness::{FakeLlm, text_round};
use crate::service::test_support::{TestGateway, config_toml};

/// `GET /v1/sessions/{id}/events` 的 HTTP 形态：别的会话跑过之后，这个会话的补读仍是 200 + 空 `EventPage`；
/// 不存在的会话 404。补读内容本身的断言在 komo-app 的 `chat::feed::feed_tests`。
#[tokio::test]
async fn events_backfill_over_http_is_scoped_to_its_own_session() {
    let llm = FakeLlm::new(vec![vec![text_round(1, "甲的回答")]]);
    let gateway = TestGateway::with(&config_toml(""), llm).await;
    let core = gateway.state().core().unwrap().clone();
    let a = core
        .create_session(NewSession::new("assistant"))
        .await
        .expect("建会话")
        .id;
    let b = core
        .create_session(NewSession::new("assistant"))
        .await
        .expect("建会话")
        .id;
    let accepted = core
        .submit_input(&a, InputRequest::new("只给甲").request_id("k"))
        .await
        .unwrap();
    gateway.wait_run(&accepted.run).await;

    let (status, body) = gateway
        .get(&format!("/v1/sessions/{b}/events?from=0"))
        .await;
    assert_eq!(status, 200, "{body}");
    let page: komo_kernel::protocol::http::EventPage = serde_json::from_str(&body).unwrap();
    assert!(page.events.is_empty(), "{body}");
    let (status, _) = gateway.get("/v1/sessions/nope/events?from=0").await;
    assert_eq!(status, 404);
}
