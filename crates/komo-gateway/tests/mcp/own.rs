//! 一个 bot 单独连的应用（`docs/mcp.md` §2.11）：登录和全局那份分开存，断开一边不动另一边。

use komo_gateway::service::test_support::harness::{FakeLlm, Gw, Home, config_toml};
use komo_kernel::protocol::config::own_app_name;
use komo_tools::mcp_auth::credentials_path;
use serde_json::{Value, json};

use super::OAuthServer;
use super::web_auth::{callback_as, oidc_block, param, start_as};

async fn own_apps(gw: &Gw, bot: &str, apps: &[&str]) -> u16 {
    reqwest::Client::new()
        .put(format!("{}/v1/bots/{bot}", gw.base_url()))
        .bearer_auth(&gw.state().token)
        .json(&json!({ "own_apps": apps }))
        .send()
        .await
        .unwrap()
        .status()
        .as_u16()
}

async fn servers(gw: &Gw) -> Vec<Value> {
    let listed: Value = reqwest::Client::new()
        .get(format!("{}/v1/mcp", gw.base_url()))
        .bearer_auth(&gw.state().token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    listed["servers"].as_array().unwrap().clone()
}

#[tokio::test]
async fn a_bots_own_sign_in_is_stored_apart_and_goes_away_with_it() {
    let server = OAuthServer::start("tok-own");
    // 全局那份是断开的：自己连的照样能用
    let home = Home::with_config(&config_toml(&format!(
        "{}\n[mcp.servers.secure]\nurl = \"http://127.0.0.1:{}/mcp\"\noauth = true\nenabled = false\n",
        oidc_block(),
        server.port
    )));
    let gw = home.start(FakeLlm::finisher("好")).await;
    let bot = gw.state().snapshot().agent.default_bot.clone();
    let own = own_app_name("secure", &bot);
    assert_eq!(own_apps(&gw, &bot, &["secure"]).await, 200);

    let (status, started) = start_as(&gw, None, &own).await;
    assert_eq!(status, 200, "{started}");
    let state = param(started["authorization_url"].as_str().unwrap(), "state");
    let query = [("code", "the-code"), ("state", state.as_str())];
    let (status, page) = callback_as(&gw, None, &own, &query).await;
    assert_eq!(status, 200, "{page}");
    let saved = credentials_path(home.path(), &own);
    assert!(saved.exists());
    assert!(!credentials_path(home.path(), "secure").exists());

    gw.state().reconnect_mcp(&[own.clone()]).await.unwrap();
    let listed = servers(&gw).await;
    let find = |name: &str| listed.iter().find(|view| view["name"] == name).unwrap();
    assert_eq!(find(&own)["state"], "connected", "{listed:?}");
    assert_eq!(find(&own)["app"], "secure");
    assert_eq!(find(&own)["bot"], bot.as_str());
    assert_eq!(find("secure")["state"], "disabled");
    assert!(find("secure").get("bot").is_none());

    // 断开：登录一起删，全局那份还在
    assert_eq!(own_apps(&gw, &bot, &[]).await, 200);
    assert!(!saved.exists());
    let listed = servers(&gw).await;
    assert_eq!(listed.len(), 1, "{listed:?}");
    gw.stop().await;
}
