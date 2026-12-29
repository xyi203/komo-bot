//! 自带的 Outlook（`docs/mcp.md` §2.10）：配上客户端 ID，在网页里登录就连上；登录失效变回"要登录"，
//! 重新登录后接着能用。微软的登录服务与 Graph 是本机的假服务。

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use axum::Router;
use axum::http::{StatusCode, Uri};
use komo_gateway::service::test_support::harness::{
    FakeLlm, Gw, Home, call_round, config_toml, text_round,
};
use komo_kernel::types::refs::ToolResultStatus;
use serde_json::json;

use super::tool_results;
use super::web_auth::{callback_as, oidc_block, param, start_as};

/// `revoked` 打开后刷新一律被拒；access token 一发就过期，所以每次调用都要刷新。
async fn microsoft(revoked: Arc<AtomicBool>) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = Router::new().fallback(move |uri: Uri, body: String| {
        let revoked = Arc::clone(&revoked);
        async move {
            let (status, value) = if uri.path().starts_with("/graph") {
                (
                    200,
                    json!({ "value": [{ "id": "m1", "subject": "季度报价" }] }),
                )
            } else if body.contains("grant_type=refresh_token") && revoked.load(Ordering::SeqCst) {
                (400, json!({ "error": "invalid_grant" }))
            } else {
                (
                    200,
                    json!({ "access_token": "a", "refresh_token": "r", "expires_in": 0 }),
                )
            };
            (StatusCode::from_u16(status).unwrap(), value.to_string())
        }
    });
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    base
}

async fn log_in(gw: &Gw) {
    let (status, started) = start_as(gw, None, "outlook").await;
    assert_eq!(status, 200, "{started}");
    let url = started["authorization_url"].as_str().unwrap();
    assert_eq!(param(url, "client_id"), "my-app");
    assert_eq!(
        param(url, "redirect_uri"),
        "https://komo.example.com/v1/mcp/outlook/oauth/callback"
    );
    let state = param(url, "state");
    let query = [("code", "the-code"), ("state", state.as_str())];
    let (status, page) = callback_as(gw, None, "outlook", &query).await;
    assert_eq!(status, 200, "{page}");
    wait_state(gw, "connected").await;
}

async fn wait_state(gw: &Gw, state: &str) -> serde_json::Value {
    for _ in 0..200 {
        let (_, body) = gw.get_json("/v1/mcp").await;
        if body["servers"][0]["state"] == state {
            return body["servers"][0].clone();
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("没有变成 {state}");
}

#[tokio::test]
async fn outlook_connects_by_web_sign_in_and_asks_again_when_the_sign_in_dies() {
    let revoked = Arc::new(AtomicBool::new(false));
    komo_tools::outlook::test_support::use_microsoft_at(&microsoft(Arc::clone(&revoked)).await);
    let home = Home::with_config(&config_toml(&format!(
        "{}\n[mcp.servers.outlook]\nbuiltin = \"outlook\"\noauth_client_id = \"my-app\"\n\
         exposure = \"direct\"\nread_only = [\"list_messages\"]\noutward = [\"send_draft\"]\n",
        oidc_block()
    )));
    let list = |pc: &str| {
        vec![
            call_round(1, pc, "mcp__outlook__list_messages", json!({})),
            text_round(2, "好"),
        ]
    };
    let llm = FakeLlm::new(vec![list("pc-1"), list("pc-2"), list("pc-3")]);
    let gw = home.start(Arc::clone(&llm)).await;

    let before = wait_state(&gw, "needs_auth").await;
    assert_eq!(before["oauth"], true, "网页据此给登录按钮");
    let hint = before["detail"].as_str().unwrap();
    assert!(!hint.contains("komo auth"), "没有命令行可跑：{hint}");

    log_in(&gw).await;
    let tools = wait_state(&gw, "connected").await["tools"].clone();
    assert_eq!(tools.as_array().unwrap().len(), 7);
    let session = gw.open_session().await;
    let run = gw.submit(&session, "one", "看看邮件").await.run;
    gw.wait_terminal(&run).await;
    assert!(tool_results(&llm).last().unwrap().contains("季度报价"));

    revoked.store(true, Ordering::SeqCst);
    let run = gw.submit(&session, "two", "再看看").await.run;
    gw.wait_terminal(&run).await;
    let result = gw
        .events(&session)
        .await
        .into_iter()
        .rev()
        .find_map(|event| match event.payload {
            komo_kernel::events::EventPayload::ToolResult(result) => Some(result),
            _ => None,
        })
        .unwrap();
    assert_eq!(
        result.status,
        ToolResultStatus::Failed,
        "没发出去，不是结果不明"
    );
    assert!(tool_results(&llm).last().unwrap().contains("点「登录」"));
    wait_state(&gw, "needs_auth").await;

    revoked.store(false, Ordering::SeqCst);
    log_in(&gw).await;
    let run = gw.submit(&session, "three", "再看看").await.run;
    gw.wait_terminal(&run).await;
    assert!(tool_results(&llm).last().unwrap().contains("季度报价"));
    gw.stop().await;
}
