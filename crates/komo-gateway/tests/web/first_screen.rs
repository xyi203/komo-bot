//! `GET /v1/first-screen`：打开网页要的几样一次给齐。
use serde_json::Value;

use super::{client, start};

#[tokio::test]
async fn without_a_login_it_only_says_who_you_are_not() {
    let (gateway, _web) = start("").await;
    let base = gateway.base_url();
    let response = client()
        .get(format!("{base}/v1/first-screen"))
        .send()
        .await
        .expect("请求");
    assert_eq!(response.status(), 200);
    assert_eq!(response.headers()["cache-control"], "no-store");
    let first: Value = response.json().await.unwrap();
    let me: Value = client()
        .get(format!("{base}/auth/me"))
        .send()
        .await
        .expect("请求")
        .json()
        .await
        .unwrap();
    assert_eq!(first, serde_json::json!({ "me": me }));
}

#[tokio::test]
async fn signed_in_it_matches_the_separate_endpoints() {
    let (gateway, _web) = start("").await;
    let get = async |path: &str| -> Value {
        let response = client()
            .get(format!("{}{path}", gateway.base_url()))
            .bearer_auth(gateway.token())
            .send()
            .await
            .expect("请求");
        assert_eq!(response.status(), 200, "{path}");
        response.json().await.unwrap()
    };
    let bots = get("/v1/bots").await;
    let bot = &bots["bots"][0];
    let session = bot["session"].as_str().unwrap();
    let page = get(&format!("/v1/sessions/{session}/events?last=100&lean=true")).await;

    for path in [
        "/v1/first-screen".to_owned(),
        format!("/v1/first-screen?bot={}", bot["id"].as_str().unwrap()),
        format!("/v1/first-screen?session={session}"),
    ] {
        let first = get(&path).await;
        assert_eq!(first["me"]["authenticated"], true, "{path}");
        assert_eq!(first["bots"]["bots"][0]["session"], session, "{path}");
        assert_eq!(first["events"], page, "{path}");
    }

    let missing = get("/v1/first-screen?bot=nobody").await;
    assert!(missing.get("events").is_none() && missing.get("bots").is_some());
}
