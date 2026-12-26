//! 设置里的 Tailscale 开关（`komo_gateway::tailscale`）：真 Gateway、真 TCP，`tailscale` 命令是一段
//! 替身脚本——状态与转发配置就是它目录里的两个 JSON 文件，测试改文件等于用户在应用里改了什么。
//! 「tailscaled 转来的请求」由测试照它的样子发：转发目标 + 路径，`Host` 是 tailnet 名字，带账号头。

use std::path::Path;

use komo_gateway::service::test_support::harness::{
    FakeLlm, GatewayBuilder, TestGateway, config_toml,
};
use serde_json::{Value, json};

use super::client;

const HOST: &str = "mac.tail.ts.net";
const ME: &str = "me@example.com";

const FAKE: &str = r#"#!/bin/sh
cd "$(dirname "$0")"
echo "$*" >> calls
case "$*" in
  "status --json --peers=false") cat status.json ;;
  "serve status --json") cat serve.json ;;
  *" off") echo '{}' > serve.json ;;
  serve\ --bg\ --yes\ --https=*)
    if [ -f consent ]; then
      printf '\nServe is not enabled on your tailnet.\nTo enable, visit:\n\n         https://login.tailscale.com/f/serve?node=n1\n\n'
      exec sleep 60
    fi
    if [ -f denied ]; then echo "Access denied: serve config denied" >&2; exit 1; fi
    port=${4#--https=}
    printf '{"TCP":{"%s":{"HTTPS":true}},"Web":{"mac.tail.ts.net:%s":{"Handlers":{"/":{"Proxy":"%s"}}}}}' "$port" "$port" "$5" > serve.json
    printf 'Available within your tailnet:\n\nhttps://mac.tail.ts.net/\n' ;;
  *) exit 2 ;;
esac
"#;

struct Fixture {
    gateway: TestGateway,
    fake: tempfile::TempDir,
    _web: tempfile::TempDir,
}

fn status_json(backend: &str, login: &str) -> String {
    json!({
        "BackendState": backend,
        "Self": { "DNSName": format!("{HOST}."), "UserID": 1 },
        "User": { "1": { "LoginName": login } },
    })
    .to_string()
}

fn builder(web: &Path, fake: &Path) -> GatewayBuilder {
    let config = config_toml(&format!("[web]\ndir = \"{}\"\n", web.display()));
    GatewayBuilder::new(&config)
        .fake_llm(FakeLlm::finisher("好"))
        .tailscale_cli(&fake.join("tailscale"))
}

async fn fixture() -> Fixture {
    use std::os::unix::fs::PermissionsExt;
    let fake = tempfile::tempdir().unwrap();
    let bin = fake.path().join("tailscale");
    std::fs::write(&bin, FAKE).unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(fake.path().join("status.json"), status_json("Running", ME)).unwrap();
    std::fs::write(fake.path().join("serve.json"), "{}").unwrap();
    let web = tempfile::tempdir().unwrap();
    std::fs::write(web.path().join("_shell.html"), "<html>shell</html>").unwrap();
    let gateway = builder(web.path(), fake.path()).start().await;
    Fixture {
        gateway,
        fake,
        _web: web,
    }
}

impl Fixture {
    async fn set(&self, enabled: bool) -> (u16, Value) {
        let (code, body) = self
            .gateway
            .request(
                reqwest::Method::PUT,
                "/v1/tailscale",
                Some(json!({ "enabled": enabled })),
            )
            .await;
        (code, serde_json::from_str(&body).expect("JSON"))
    }

    async fn status(&self) -> Value {
        self.gateway.get_json("/v1/tailscale").await.1
    }

    fn write(&self, name: &str, text: &str) {
        std::fs::write(self.fake.path().join(name), text).unwrap();
    }

    /// serve 现在转去哪（带密钥）。
    fn target(&self) -> String {
        let text = std::fs::read_to_string(self.fake.path().join("serve.json")).unwrap();
        let config: Value = serde_json::from_str(&text).unwrap();
        let web = config["Web"].as_object().expect("配上了");
        let site = web.values().next().unwrap();
        site["Handlers"]["/"]["Proxy"].as_str().unwrap().to_string()
    }
}

/// tailscaled 转来的一个请求。
fn forwarded(
    method: reqwest::Method,
    target: &str,
    path: &str,
    login: &str,
) -> reqwest::RequestBuilder {
    client()
        .request(method, format!("{target}{path}"))
        .header("host", HOST)
        .header("tailscale-user-login", login)
}

async fn code(request: reqwest::RequestBuilder) -> u16 {
    request.send().await.expect("请求").status().as_u16()
}

use reqwest::Method;

#[tokio::test]
async fn turning_it_on_lets_the_owner_in_without_a_login() {
    let f = fixture().await;
    let before = f.status().await;
    assert_eq!(
        before,
        json!({ "app": "ready", "enabled": false, "login": ME })
    );

    let (status, on) = f.set(true).await;
    assert_eq!(status, 200, "{on}");
    assert_eq!(
        on,
        json!({ "app": "ready", "enabled": true, "login": ME, "url": format!("https://{HOST}") })
    );

    let target = f.target();
    let page = forwarded(Method::GET, &target, "/", ME)
        .send()
        .await
        .unwrap();
    assert_eq!(page.status(), 200);
    assert_eq!(page.headers()["x-frame-options"], "DENY");
    assert!(page.text().await.unwrap().contains("shell"));

    let me: Value = forwarded(Method::GET, &target, "/auth/me", ME)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(me["authenticated"], true);
    assert_eq!(me["credential"], "tailscale");
    assert_eq!(me["subject"], ME);
    assert_eq!(
        code(forwarded(Method::GET, &target, "/v1/bots?x=1", ME)).await,
        200
    );
    // 本机登录链接仍只发给本机令牌。
    let link = forwarded(Method::POST, &target, "/v1/auth/local-link", ME)
        .header("origin", format!("https://{HOST}"));
    assert_eq!(code(link).await, 403);
}

#[tokio::test]
async fn everyone_else_is_kept_out_even_from_the_static_page() {
    let f = fixture().await;
    f.set(true).await;
    let target = f.target();
    let (origin, _secret) = target.rsplit_once('/').unwrap();

    for path in ["/", "/v1/bots", "/auth/me", "/healthz"] {
        // 别的账号（同一个 tailnet 的别人、共享进来的人）。
        let other = forwarded(Method::GET, &target, path, "you@example.com");
        assert_eq!(code(other).await, 403, "别的账号 {path}");
        // Funnel 来的公网请求：没有账号；就算带着账号头也不认。
        let public = client()
            .get(format!("{target}{path}"))
            .header("host", HOST)
            .header("tailscale-funnel-request", "?1");
        assert_eq!(code(public).await, 403, "公网 {path}");
        let public =
            forwarded(Method::GET, &target, path, ME).header("tailscale-funnel-request", "?1");
        assert_eq!(code(public).await, 403, "公网带账号头 {path}");
        // 带标签的设备：tailscaled 不给账号头。
        let tagged = client().get(format!("{target}{path}")).header("host", HOST);
        assert_eq!(code(tagged).await, 403, "没有账号 {path}");
        // 两个账号头：不猜哪个是真的。
        let twice = forwarded(Method::GET, &target, path, ME).header("tailscale-user-login", "x");
        assert_eq!(code(twice).await, 403, "两个账号头 {path}");
        // 本机别的程序直接连这个端口、伪造账号头，但不知道密钥。
        for base in [origin.to_string(), format!("{origin}/guess")] {
            let forged = forwarded(Method::GET, &base, path, ME);
            assert_eq!(code(forged).await, 404, "伪造 {base}{path}");
        }
        // 别的域名解析到这里。
        let rebound = client()
            .get(format!("{target}{path}"))
            .header("host", "evil.example.com")
            .header("tailscale-user-login", ME);
        assert_eq!(code(rebound).await, 403, "别的 Host {path}");
    }
}

/// 主监听不认账号头：本机程序、别的反向代理往 7777 带这个头没有用。
#[tokio::test]
async fn the_main_listener_ignores_the_identity_header() {
    let f = fixture().await;
    f.set(true).await;
    let forged = client()
        .get(format!("{}/v1/bots", f.gateway.base_url()))
        .header("tailscale-user-login", ME);
    assert_eq!(code(forged).await, 401);
    let as_tailnet = forwarded(Method::GET, f.gateway.base_url(), "/v1/bots", ME);
    assert_eq!(code(as_tailnet).await, 403, "Host 也没放行");
}

/// 身份是自动带上的，所以别的网站借手机发来的请求要挡住。
#[tokio::test]
async fn requests_made_by_other_sites_are_refused() {
    let f = fixture().await;
    f.set(true).await;
    let target = f.target();
    let put = |origin: Option<&str>| {
        let request =
            forwarded(Method::PUT, &target, "/v1/tailscale", ME).json(&json!({ "enabled": true }));
        match origin {
            Some(origin) => request.header("origin", origin),
            None => request,
        }
    };
    assert_eq!(code(put(None)).await, 403);
    assert_eq!(code(put(Some("https://evil.example.com"))).await, 403);
    assert_eq!(code(put(Some("https://other.tail.ts.net"))).await, 403);
    let get = |site: &str, mode: &str| {
        forwarded(Method::GET, &target, "/v1/bots", ME)
            .header("sec-fetch-site", site)
            .header("sec-fetch-mode", mode)
    };
    assert_eq!(code(get("cross-site", "no-cors")).await, 403);
    assert_eq!(code(get("same-site", "no-cors")).await, 403);
    assert_eq!(code(get("same-origin", "cors")).await, 200);
    assert_eq!(code(get("cross-site", "navigate")).await, 200);
    assert_eq!(code(put(Some(&format!("https://{HOST}")))).await, 200);
}

/// 关掉以后立刻进不来：新请求连不上，开着的事件流断开，Tailscale 里那一条也去掉。
#[tokio::test]
async fn turning_it_off_cuts_everything_at_once() {
    use futures_util::StreamExt;
    let f = fixture().await;
    f.set(true).await;
    let target = f.target();
    let stream = forwarded(Method::GET, &target, "/v1/events/stream", ME)
        .header("accept", "text/event-stream")
        .send()
        .await
        .unwrap();
    assert_eq!(stream.status(), 200);
    let kind = stream.headers()["content-type"].to_str().unwrap();
    assert!(kind.starts_with("text/event-stream"), "{kind}");
    let mut stream = stream.bytes_stream();

    let (status, off) = f.set(false).await;
    assert_eq!(status, 200, "{off}");
    assert_eq!(off["enabled"], false);
    assert!(off.get("url").is_none());
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while let Some(Ok(_)) = stream.next().await {}
    })
    .await
    .expect("事件流断开");
    let late = forwarded(Method::GET, &target, "/v1/bots", ME).send().await;
    assert!(late.is_err(), "端口已经关了：{late:?}");
    let calls = std::fs::read_to_string(f.fake.path().join("calls")).unwrap();
    assert!(
        calls.contains("serve --yes --https=443 --set-path=/ off"),
        "{calls}"
    );
}

#[tokio::test]
async fn it_comes_back_after_a_restart_and_repairs_a_missing_entry() {
    let mut f = fixture().await;
    f.set(true).await;
    let target = f.target();
    f.gateway.stop().await;
    f.write("serve.json", "{}");

    let web = f._web.path().to_path_buf();
    let again = builder(&web, f.fake.path())
        .at(&f.gateway.home)
        .start()
        .await;
    f.gateway = again;
    let mut repaired = false;
    for _ in 0..100 {
        if f.status().await.get("problem").is_none() {
            repaired = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(repaired, "{}", f.status().await);
    assert_eq!(
        f.target().rsplit_once('/').unwrap().1,
        target.rsplit_once('/').unwrap().1
    );
    assert_eq!(
        code(forwarded(Method::GET, &f.target(), "/v1/bots", ME)).await,
        200
    );
}

/// 账号是打开时记下的那个：应用里换了账号，新账号不会自动获得访问权。
#[tokio::test]
async fn switching_accounts_does_not_hand_over_access() {
    let f = fixture().await;
    f.set(true).await;
    f.write("status.json", &status_json("Running", "new@example.com"));
    let status = f.status().await;
    assert_eq!(status["problem"], "account_changed", "{status}");
    assert_eq!(status["login"], ME);
    let target = f.target();
    assert_eq!(
        code(forwarded(
            Method::GET,
            &target,
            "/v1/bots",
            "new@example.com"
        ))
        .await,
        403
    );

    let (status, again) = f.set(true).await;
    assert_eq!((status, &again["login"]), (200, &json!("new@example.com")));
    assert_eq!(
        code(forwarded(Method::GET, &f.target(), "/v1/bots", ME)).await,
        403
    );
}

#[tokio::test]
async fn it_reports_what_is_in_the_way() {
    let f = fixture().await;
    f.set(true).await;
    f.write("serve.json", "{}");
    assert_eq!(f.status().await["problem"], "not_serving");
    f.set(true).await;
    let config = std::fs::read_to_string(f.fake.path().join("serve.json")).unwrap();
    let mut config: Value = serde_json::from_str(&config).unwrap();
    config["AllowFunnel"] = json!({ format!("{HOST}:443"): true });
    f.write("serve.json", &config.to_string());
    assert_eq!(f.status().await["problem"], "public");
    f.set(false).await;

    // tailnet 没开 HTTPS：交回同意页，不留半开的状态。
    f.write("consent", "");
    let (status, body) = f.set(true).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["enabled"], false);
    assert_eq!(
        body["consent_url"],
        "https://login.tailscale.com/f/serve?node=n1"
    );
    std::fs::remove_file(f.fake.path().join("consent")).unwrap();

    f.write("denied", "");
    let (status, body) = f.set(true).await;
    assert_eq!(status, 409, "{body}");
    assert!(body.to_string().contains("Access denied"), "{body}");
    assert_eq!(f.status().await["enabled"], false);

    f.write("status.json", &status_json("NeedsLogin", ME));
    assert_eq!(f.status().await["app"], "signed_out");
    assert_eq!(f.set(true).await.0, 409);
    std::fs::remove_file(f.fake.path().join("tailscale")).unwrap();
    assert_eq!(f.status().await["app"], "missing");
}

/// 别的程序占着 443：不动它的，换 8443。
#[tokio::test]
async fn a_taken_port_is_left_alone() {
    let f = fixture().await;
    f.write(
        "serve.json",
        &json!({
            "TCP": { "443": { "HTTPS": true } },
            "Web": { format!("{HOST}:443"): { "Handlers": { "/": { "Proxy": "http://127.0.0.1:3000" } } } },
        })
        .to_string(),
    );
    let (status, on) = f.set(true).await;
    assert_eq!(status, 200, "{on}");
    assert_eq!(on["url"], format!("https://{HOST}:8443"));
}

#[tokio::test]
async fn the_record_is_private() {
    use std::os::unix::fs::PermissionsExt;
    let f = fixture().await;
    f.set(true).await;
    let path = f.gateway.home.join("runtime/tailscale.json");
    let mode = std::fs::metadata(path).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
}
