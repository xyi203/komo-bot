//! 网页壳的网关侧（`docs/clients.md` D5）：Host 校验、静态文件、登录路由的未登录行为。真数据目录、
//! 真 `service::start`、真 TCP。
//!
//! 配对码已删（`docs/redesign.md` P21）。原先靠配对码换 cookie 的几条测试（cookie 的写请求核对
//! Origin、cookie 开 SSE、cookie 不能再铸别的凭据）已删除，待统一验证阶段改成「直接往 `auth_sessions`
//! 写一条会话再带 cookie 请求」重写。

mod oidc;
#[cfg(unix)]
mod tailscale;

use komo_gateway::service::test_support::harness::{
    FakeLlm, GatewayBuilder, TestGateway, config_toml,
};

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("客户端")
}

/// 起一台带静态目录的 Gateway。目录跟着返回，测试结束才删。
async fn start(extra: &str) -> (TestGateway, tempfile::TempDir) {
    let web = tempfile::tempdir().expect("静态目录");
    std::fs::write(web.path().join("_shell.html"), "<html>shell</html>").unwrap();
    std::fs::create_dir(web.path().join("assets")).unwrap();
    std::fs::write(web.path().join("assets/app.js"), "console.log(1)").unwrap();
    let config = config_toml(&format!(
        "[web]\ndir = \"{}\"\n{extra}",
        web.path().display()
    ));
    let gateway = GatewayBuilder::new(&config)
        .fake_llm(FakeLlm::finisher("好"))
        .start()
        .await;
    (gateway, web)
}

#[tokio::test]
async fn a_foreign_host_is_refused_on_every_route() {
    let (gateway, _web) = start("").await;
    for path in ["/healthz", "/", "/v1/sessions", "/assets/app.js"] {
        let response = client()
            .get(format!("{}{path}", gateway.base_url()))
            .header("host", "evil.example.com")
            .bearer_auth(gateway.token())
            .send()
            .await
            .expect("请求");
        assert_eq!(response.status(), 403, "{path}");
    }
    let login = client()
        .get(format!("{}/auth/me", gateway.base_url()))
        .header("host", "evil.example.com")
        .send()
        .await
        .expect("请求");
    assert_eq!(login.status(), 403);
}

#[tokio::test]
async fn a_trusted_host_from_config_is_let_through() {
    let (gateway, _web) = start("\n[gateway]\ntrusted_hosts = [\"komo.example.com\"]\n").await;
    let response = client()
        .get(format!("{}/healthz", gateway.base_url()))
        .header("host", "komo.example.com")
        .send()
        .await
        .expect("请求");
    assert_eq!(response.status(), 200);
}

#[tokio::test]
async fn without_a_login_the_api_is_closed_and_me_says_so() {
    let (gateway, _web) = start("").await;
    let base = gateway.base_url();
    let bare = client()
        .get(format!("{base}/v1/sessions"))
        .send()
        .await
        .expect("请求");
    assert_eq!(bare.status(), 401);
    let forged = client()
        .get(format!("{base}/v1/sessions"))
        .header("cookie", "komo_session=forged")
        .send()
        .await
        .expect("请求");
    assert_eq!(forged.status(), 401);
    let device = client()
        .get(format!("{base}/v1/sessions"))
        .bearer_auth("komodev_forged")
        .send()
        .await
        .expect("请求");
    assert_eq!(device.status(), 401);

    // /auth/me 不要登录，永远 200；没配 OIDC 就这么说。
    let me: serde_json::Value = client()
        .get(format!("{base}/auth/me"))
        .send()
        .await
        .expect("请求")
        .json()
        .await
        .expect("JSON");
    assert_eq!(me["authenticated"], false);
    assert_eq!(me["oidc_configured"], false);

    // 本机令牌照常认，并报成 local。
    let me: serde_json::Value = client()
        .get(format!("{base}/auth/me"))
        .bearer_auth(gateway.token())
        .send()
        .await
        .expect("请求")
        .json()
        .await
        .expect("JSON");
    assert_eq!(me["authenticated"], true);
    assert_eq!(me["credential"], "local");

    // 没配 OIDC：发起登录是一张 404 页，设备登录同理。
    let login = client()
        .get(format!("{base}/auth/login"))
        .send()
        .await
        .expect("请求");
    assert_eq!(login.status(), 404);
}

#[tokio::test]
async fn static_files_need_no_auth_and_unknown_routes_fall_back_to_the_shell() {
    let (gateway, _web) = start("").await;
    let base = gateway.base_url();

    let shell = client()
        .get(format!("{base}/sessions/abc"))
        .send()
        .await
        .expect("请求");
    assert_eq!(shell.status(), 200);
    assert!(
        shell.headers()["content-type"]
            .to_str()
            .unwrap()
            .starts_with("text/html")
    );
    assert_eq!(shell.text().await.unwrap(), "<html>shell</html>");

    let asset = client()
        .get(format!("{base}/assets/app.js"))
        .send()
        .await
        .expect("请求");
    assert_eq!(asset.status(), 200);
    assert!(
        asset.headers()["cache-control"]
            .to_str()
            .unwrap()
            .contains("immutable")
    );

    let missing = client()
        .get(format!("{base}/assets/gone.js"))
        .send()
        .await
        .expect("请求");
    assert_eq!(missing.status(), 404);

    // /v1 下没有的路径是 JSON 404，不是壳。
    let api = client()
        .get(format!("{base}/v1/nope"))
        .send()
        .await
        .expect("请求");
    assert_eq!(api.status(), 404);
    assert!(api.text().await.unwrap().contains("not_found"));

    let escape = client()
        .get(format!("{base}/..%2f..%2fetc/passwd"))
        .send()
        .await
        .expect("请求");
    assert_ne!(escape.status(), 200);
}

#[tokio::test]
async fn a_missing_web_dir_just_means_no_web_ui() {
    let config = config_toml("[web]\ndir = \"/nonexistent/komo/web\"\n");
    let gateway = GatewayBuilder::new(&config)
        .fake_llm(FakeLlm::finisher("好"))
        .start()
        .await;
    let root = client()
        .get(format!("{}/", gateway.base_url()))
        .send()
        .await
        .expect("请求");
    assert_eq!(root.status(), 404);
    let health = client()
        .get(format!("{}/healthz", gateway.base_url()))
        .send()
        .await
        .expect("请求");
    assert_eq!(health.status(), 200);
}

/// `[web] serve = false`：Gateway 不托管网页，非接口路径一律 404（目录里有文件也不给）；接口、`/healthz`、
/// `/auth/me` 照常。
#[tokio::test]
async fn with_serve_off_only_the_api_answers() {
    let (gateway, _web) = start("serve = false\n").await;
    let base = gateway.base_url();
    for path in ["/", "/sessions/abc", "/assets/app.js", "/_shell.html"] {
        let response = client()
            .get(format!("{base}{path}"))
            .send()
            .await
            .expect("请求");
        assert_eq!(response.status(), 404, "{path}");
    }
    let api = client()
        .get(format!("{base}/v1/nope"))
        .send()
        .await
        .expect("请求");
    assert_eq!(api.status(), 404);
    assert!(
        api.text().await.unwrap().contains("not_found"),
        "接口的 404 仍是 JSON"
    );
    for (path, status) in [("/healthz", 200), ("/auth/me", 200), ("/v1/sessions", 401)] {
        let response = client()
            .get(format!("{base}{path}"))
            .send()
            .await
            .expect("请求");
        assert_eq!(response.status(), status, "{path}");
    }
    let sessions = client()
        .get(format!("{base}/v1/sessions"))
        .bearer_auth(gateway.token())
        .send()
        .await
        .expect("请求");
    assert_eq!(sessions.status(), 200);
}

/// 没配 `[auth.oidc]` 的本机（`docs/clients.md` §9）：本机令牌换一次性链接，浏览器打开就登录；
/// 链接只能用一次；设备 / 网页凭据换不到链接，没凭据更换不到。
#[tokio::test]
async fn the_local_token_mints_a_one_time_link_that_signs_a_browser_in() {
    let (gateway, _web) = start("").await;
    let base = gateway.base_url();
    let mint = || async {
        let response = client()
            .post(format!("{base}/v1/auth/local-link"))
            .bearer_auth(gateway.token())
            .json(&serde_json::json!({}))
            .send()
            .await
            .expect("请求");
        assert_eq!(response.status(), 200);
        let body: serde_json::Value = response.json().await.unwrap();
        body["path"].as_str().unwrap().to_string()
    };

    let path = mint().await;
    assert!(path.starts_with("/auth/local?code="), "{path}");
    let opened = client()
        .get(format!("{base}{path}"))
        .send()
        .await
        .expect("请求");
    assert_eq!(opened.status(), 303);
    assert_eq!(opened.headers()["location"], "/");
    let cookie = opened
        .headers()
        .get_all("set-cookie")
        .iter()
        .map(|value| value.to_str().unwrap().to_string())
        .find(|value| value.starts_with("komo_session=") && !value.contains("Max-Age=0"))
        .expect("会话 cookie");
    let cookie = cookie.split(';').next().unwrap().to_string();

    let me: serde_json::Value = client()
        .get(format!("{base}/auth/me"))
        .header("cookie", &cookie)
        .send()
        .await
        .expect("请求")
        .json()
        .await
        .unwrap();
    assert_eq!(me["authenticated"], true, "{me}");
    assert_eq!(me["oidc_configured"], false, "{me}");
    assert_eq!(me["credential"], "web", "{me}");
    assert_eq!(me["subject"], "local", "{me}");
    let sessions = client()
        .get(format!("{base}/v1/sessions"))
        .header("cookie", &cookie)
        .send()
        .await
        .expect("请求");
    assert_eq!(sessions.status(), 200);

    // 同一条链接再开一次：作废了，不再发 cookie。
    let again = client()
        .get(format!("{base}{path}"))
        .send()
        .await
        .expect("请求");
    assert_eq!(again.status(), 401);
    assert!(again.headers().get("set-cookie").is_none());
    let bogus = client()
        .get(format!("{base}/auth/local?code=nope"))
        .send()
        .await
        .expect("请求");
    assert_eq!(bogus.status(), 401);

    // `next` 只认站内路径。
    let path = mint().await;
    let next = client()
        .get(format!("{base}{path}&next=/sessions/s-1"))
        .send()
        .await
        .expect("请求");
    assert_eq!(next.headers()["location"], "/sessions/s-1");

    // 网页会话不能再铸链接（同源写请求也不行）；没凭据是 401。
    let by_cookie = client()
        .post(format!("{base}/v1/auth/local-link"))
        .header("cookie", &cookie)
        .header("origin", base)
        .json(&serde_json::json!({}))
        .send()
        .await
        .expect("请求");
    assert_eq!(by_cookie.status(), 403);
    let bare = client()
        .post(format!("{base}/v1/auth/local-link"))
        .json(&serde_json::json!({}))
        .send()
        .await
        .expect("请求");
    assert_eq!(bare.status(), 401);
}
