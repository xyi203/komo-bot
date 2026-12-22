use crate::service::test_support::harness::{FakeLlm, GatewayBuilder, config_toml};

/// `GET /v1/session-search` 的 HTTP 形态：200 + `hits` JSON，空关键词 400。搜索本身的业务断言在 komo-app 的
/// `chat::sessions::search_tests`。
#[tokio::test]
async fn session_search_answers_json_and_rejects_a_blank_keyword() {
    let gateway = GatewayBuilder::new(&config_toml(""))
        .fake_llm(FakeLlm::finisher("收到"))
        .start()
        .await;
    let (status, body) = gateway.get_json("/v1/session-search?q=deepseek").await;
    assert_eq!(status, 200, "{body}");
    assert!(body["hits"].as_array().expect("数组").is_empty(), "{body}");

    let (status, body) = gateway.get_json("/v1/session-search?q=%20").await;
    assert_eq!(status, 400, "{body}");
}
