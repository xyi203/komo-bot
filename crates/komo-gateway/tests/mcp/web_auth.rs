//! 网页里完成 MCP 的 OAuth（`POST /v1/mcp/{name}/oauth/start` → 浏览器授权 → `GET …/oauth/callback`）：
//! 发起的 400 / 404 分支、state 单次使用、回调要求登录但不要求是发起的那条凭据（手机 App 发起、浏览器收尾）、
//! 没登录先去登录且不烧掉 state、错误页转义、成功后凭证落盘并重连。授权服务器是 `oauth_server.py`（带动态
//! 注册与换 token）。

use komo_gateway::service::test_support::harness::{DEFAULT_ENV, FakeLlm, Gw, Home, config_toml};
use komo_kernel::types::digest::ContentHash;
use komo_store::{NewAuthSession, TursoAuthRepo};
use serde_json::Value;

use super::OAuthServer;

const PUBLIC_URL: &str = "https://komo.example.com";

pub(super) fn oidc_block() -> String {
    format!(
        "[auth.oidc]\nissuer = \"https://id.example.com\"\nclient_id = \"komo\"\n\
         allowed_subjects = [\"u-1\"]\npublic_url = \"{PUBLIC_URL}\"\n"
    )
}

fn secure_block(port: u16) -> String {
    format!(
        "[mcp.servers.secure]\nurl = \"http://127.0.0.1:{port}/mcp\"\noauth = true\nexposure = \"direct\"\n"
    )
}

/// 直接在 `auth_sessions` 里放一条网页会话（登录过程本身由 `tests/web/oidc.rs` 覆盖），返回令牌。
async fn web_session(gw: &Gw, label: &str) -> String {
    let token = format!("{label}_{}", komo_kernel::pkce::random_token());
    TursoAuthRepo::new(gw.state().db.clone())
        .create(NewAuthSession {
            token_hash: ContentHash::of_str(&token).as_str().to_string(),
            subject: "u-1".into(),
            email: None,
            label: label.into(),
            now: jiff::Timestamp::now(),
            expires_at: None,
        })
        .await
        .unwrap();
    token
}

/// 带上这条网页会话的 cookie（写请求还要同源的 `Origin`）；不给就用本机令牌。
fn signed_in(
    gw: &Gw,
    session: Option<&str>,
    request: reqwest::RequestBuilder,
) -> reqwest::RequestBuilder {
    match session {
        Some(session) => request
            .header("cookie", format!("komo_session={session}"))
            .header("origin", gw.base_url()),
        None => request.bearer_auth(&gw.state().token),
    }
}

pub(super) async fn start_as(gw: &Gw, session: Option<&str>, name: &str) -> (u16, Value) {
    let url = format!("{}/v1/mcp/{name}/oauth/start", gw.base_url());
    let request = signed_in(gw, session, reqwest::Client::new().post(url));
    let response = request.send().await.unwrap();
    let status = response.status().as_u16();
    (status, response.json().await.unwrap_or(Value::Null))
}

pub(super) async fn callback_as(
    gw: &Gw,
    session: Option<&str>,
    name: &str,
    query: &[(&str, &str)],
) -> (u16, String) {
    let url = reqwest::Url::parse_with_params(
        &format!("{}/v1/mcp/{name}/oauth/callback", gw.base_url()),
        query,
    )
    .unwrap();
    let request = signed_in(gw, session, reqwest::Client::new().get(url));
    let response = request.send().await.unwrap();
    (response.status().as_u16(), response.text().await.unwrap())
}

pub(super) fn param(url: &str, name: &str) -> String {
    reqwest::Url::parse(url)
        .unwrap()
        .query_pairs()
        .find(|(key, _)| key == name)
        .unwrap_or_else(|| panic!("授权地址里没有 {name}：{url}"))
        .1
        .into_owned()
}

#[tokio::test]
async fn starting_a_web_login_refuses_what_cannot_work() {
    let server = OAuthServer::start("tok-1");
    // 没配公开地址：400，说清缺什么。
    let home = Home::with_config(&config_toml(&secure_block(server.port)));
    let gw = home.start(FakeLlm::finisher("好")).await;
    let (status, body) = start_as(&gw, None, "secure").await;
    assert_eq!(status, 400, "{body}");
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("config.toml"),
        "{body}"
    );
    gw.stop().await;

    // 配了公开地址：不存在 404；不是 oauth 的 HTTP 服务器 400。
    let extra = format!(
        "{}\n{}\n[mcp.servers.plain]\nurl = \"http://127.0.0.1:{}/mcp\"\n",
        oidc_block(),
        secure_block(server.port),
        server.port
    );
    let home = Home::with_config(&config_toml(&extra));
    let gw = home.start(FakeLlm::finisher("好")).await;
    let (status, body) = start_as(&gw, None, "ghost").await;
    assert_eq!(status, 404, "{body}");
    let (status, body) = start_as(&gw, None, "plain").await;
    assert_eq!(status, 400, "{body}");
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("oauth = true"),
        "{body}"
    );
    // 没登录的人不能发起。
    let anonymous = reqwest::Client::new()
        .post(format!("{}/v1/mcp/secure/oauth/start", gw.base_url()))
        .send()
        .await
        .unwrap();
    assert_eq!(anonymous.status(), 401);
    gw.stop().await;
}

#[tokio::test]
async fn a_web_login_started_on_one_device_completes_in_another_logged_in_browser() {
    let server = OAuthServer::start("tok-web");
    let extra = format!("{}\n{}", oidc_block(), secure_block(server.port));
    let home = Home::with_config(&config_toml(&extra));
    let gw = home.start(FakeLlm::finisher("好")).await;
    let credentials = komo_tools::mcp_auth::credentials_path(home.path(), "secure");
    assert!(!credentials.exists());

    // 发起：授权地址指向授权服务器，回调地址由公开地址拼成，带 PKCE 与 state。
    let alice = web_session(&gw, "alice").await;
    let bob = web_session(&gw, "bob").await;
    let (status, started) = start_as(&gw, Some(&alice), "secure").await;
    assert_eq!(status, 200, "{started}");
    let url = started["authorization_url"].as_str().unwrap().to_string();
    assert!(
        url.starts_with(&format!("http://127.0.0.1:{}/authorize", server.port)),
        "{url}"
    );
    assert_eq!(
        param(&url, "redirect_uri"),
        format!("{PUBLIC_URL}/v1/mcp/secure/oauth/callback")
    );
    assert_eq!(param(&url, "code_challenge_method"), "S256");
    assert_eq!(param(&url, "client_id"), "komo-web-test");
    let state = param(&url, "state");

    // 缺参数 / 提供方报错（页面转义）/ 不认识的 state / 别的服务器名 / 别的登录状态：都 400，且不动凭证。
    let (status, _) = callback_as(&gw, Some(&alice), "secure", &[("state", &state)]).await;
    assert_eq!(status, 400, "缺 code");
    let (status, page) = callback_as(
        &gw,
        Some(&alice),
        "secure",
        &[
            ("error", "access_denied"),
            ("error_description", "<b>no</b>"),
        ],
    )
    .await;
    assert_eq!(status, 400);
    assert!(
        page.contains("access_denied") && !page.contains("<b>"),
        "{page}"
    );
    let (status, page) = callback_as(
        &gw,
        Some(&alice),
        "secure",
        &[("code", "c"), ("state", "never-issued")],
    )
    .await;
    assert_eq!(status, 400);
    assert!(page.contains("授权已失效"), "{page}");
    assert!(!credentials.exists());
    // 换成别的服务器名也不行：state 被取走作废，要重新发起。
    let (status, _) = callback_as(
        &gw,
        Some(&alice),
        "other",
        &[("code", "c"), ("state", &state)],
    )
    .await;
    assert_eq!(status, 400, "别的服务器名");
    let (status, _) = callback_as(
        &gw,
        Some(&alice),
        "secure",
        &[("code", "c"), ("state", &state)],
    )
    .await;
    assert_eq!(status, 400, "state 已经被取走作废");
    assert!(!credentials.exists());

    // 重新发起（alice = 发起的那个浏览器）。浏览器还没登录：先跳去登录，回来的地址就是这个回调，
    // 而且 state 不被烧掉——拿到授权地址的外人也就卡在这一步。
    let (_, started) = start_as(&gw, Some(&alice), "secure").await;
    let state = param(started["authorization_url"].as_str().unwrap(), "state");
    let anonymous = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap()
        .get(
            reqwest::Url::parse_with_params(
                &format!("{}/v1/mcp/secure/oauth/callback", gw.base_url()),
                &[("code", "the-code"), ("state", state.as_str())],
            )
            .unwrap(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(anonymous.status().as_u16(), 303);
    let location = anonymous.headers()["location"]
        .to_str()
        .unwrap()
        .to_string();
    let next = param(&format!("http://komo{location}"), "next");
    assert!(location.starts_with("/auth/login?"), "{location}");
    assert!(
        next.starts_with("/v1/mcp/secure/oauth/callback?") && next.contains(&state),
        "{next}"
    );
    assert!(!credentials.exists());

    // 登录后的浏览器（bob = 另一条凭据）带同一个 state 完成：凭证落盘，服务器随后连上；同一个 state
    // 不能再用。
    let (status, page) = callback_as(
        &gw,
        Some(&bob),
        "secure",
        &[("code", "the-code"), ("state", &state)],
    )
    .await;
    assert_eq!(status, 200, "{page}");
    assert!(page.contains("授权完成"), "{page}");
    let saved: Value = serde_json::from_slice(&std::fs::read(&credentials).unwrap()).unwrap();
    assert_eq!(saved["client_id"], "komo-web-test");
    assert_eq!(saved["token_response"]["access_token"], "tok-web");
    let (status, _) = callback_as(
        &gw,
        Some(&alice),
        "secure",
        &[("code", "the-code"), ("state", &state)],
    )
    .await;
    assert_eq!(status, 400, "state 单次使用");

    for _ in 0..200 {
        let (_, body) = gw.get_json("/v1/mcp").await;
        if body["servers"][0]["state"] == "connected" {
            gw.stop().await;
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("授权完成之后没有重连上");
}

/// Google 这类不支持动态注册的授权服务器：用操作者登记的客户端与点名的权限，secret 只在 `.env`；access
/// token 过期之后带着 secret 刷新，不用人重新登录。
#[tokio::test]
async fn a_registered_client_logs_in_and_refreshes_with_its_secret() {
    let server = OAuthServer::start("tok-registered");
    let extra = format!(
        "{}\n{}oauth_client_id = \"registered-app\"\noauth_client_secret_env = \"APP_SECRET\"\n\
         oauth_scopes = [\"mail.read\", \"mail.draft\"]\n",
        oidc_block(),
        secure_block(server.port)
    );
    let home = Home::with_config(&config_toml(&extra));

    // `.env` 里缺 secret：发起时就说缺哪个。
    let gw = home.start(FakeLlm::finisher("好")).await;
    let (status, body) = start_as(&gw, None, "secure").await;
    assert_eq!(status, 400, "{body}");
    assert!(body.to_string().contains("APP_SECRET"), "{body}");
    gw.stop().await;

    std::fs::write(
        home.path().join(".env"),
        format!("{DEFAULT_ENV}APP_SECRET=app-s3cret\n"),
    )
    .unwrap();
    let gw = home.start(FakeLlm::finisher("好")).await;
    let (status, started) = start_as(&gw, None, "secure").await;
    assert_eq!(status, 200, "{started}");
    let url = started["authorization_url"].as_str().unwrap();
    assert_eq!(param(url, "client_id"), "registered-app");
    assert_eq!(param(url, "scope"), "mail.read mail.draft");
    let state = param(url, "state");
    let (status, page) = callback_as(
        &gw,
        None,
        "secure",
        &[("code", "the-code"), ("state", &state)],
    )
    .await;
    assert_eq!(status, 200, "{page}");

    for _ in 0..200 {
        let (_, body) = gw.get_json("/v1/mcp").await;
        if body["servers"][0]["state"] == "connected" {
            let credentials = komo_tools::mcp_auth::credentials_path(home.path(), "secure");
            let saved = std::fs::read_to_string(credentials).unwrap();
            assert!(saved.contains("tok-registered"), "没有刷新过：{saved}");
            assert!(!saved.contains("app-s3cret"), "secret 不该落进凭证文件");
            gw.stop().await;
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("预先登记的客户端没有刷新 token 连上");
}
