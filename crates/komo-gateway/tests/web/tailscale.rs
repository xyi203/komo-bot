//! 设置里的 Tailscale 开关（`komo_gateway::tailscale`）：真 Gateway、真 TCP，`komo-tailscale` 是一段
//! 替身脚本——把收到的配置记进 `config.json`，把 `lines` 文件里的状态照样吐出来，测试往里加行等于
//! Tailscale 那边有了进展。「它转来的请求」由测试照它的样子发：`Host` 是 tailnet 名字，带密钥和账号头。

use std::path::Path;
use std::time::Duration;

use komo_gateway::service::test_support::harness::{
    FakeLlm, GatewayBuilder, TestGateway, config_toml,
};
use reqwest::Method;
use serde_json::{Value, json};

use super::client;

const HOST: &str = "komo.tail.ts.net";
const ME: &str = "me@example.com";

const FAKE: &str = r#"#!/bin/sh
cd "$(dirname "$0")"
read -r config
case "$config" in
  *'"logout":true'*)
    echo logout >> calls
    [ ! -f offline ]
    exit ;;
esac
echo start >> calls
printf '%s' "$config" > config.partial
mv config.partial config.json
if [ -f broken ]; then echo '{"state":"failed","message":"坏了"}'; exit 1; fi
tail -n +1 -f lines &
cat > /dev/null
kill $!
echo stop >> calls
"#;

struct Fixture {
    gateway: TestGateway,
    fake: tempfile::TempDir,
    web: tempfile::TempDir,
}

fn builder(web: &Path, fake: &Path) -> GatewayBuilder {
    let config = config_toml(&format!("[web]\ndir = \"{}\"\n", web.display()));
    GatewayBuilder::new(&config)
        .fake_llm(FakeLlm::finisher("好"))
        .tailscale_bin(&fake.join("komo-tailscale"))
}

async fn fixture() -> Fixture {
    use std::os::unix::fs::PermissionsExt;
    let fake = tempfile::tempdir().unwrap();
    let bin = fake.path().join("komo-tailscale");
    std::fs::write(&bin, FAKE).unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(fake.path().join("lines"), "").unwrap();
    let web = tempfile::tempdir().unwrap();
    std::fs::write(web.path().join("_shell.html"), "<html>shell</html>").unwrap();
    let gateway = builder(web.path(), fake.path()).start().await;
    Fixture { gateway, fake, web }
}

fn ready(login: &str) -> Value {
    json!({ "state": "ready", "name": HOST, "login": login })
}

impl Fixture {
    async fn set(&self, enabled: bool) -> (u16, Value) {
        let body = Some(json!({ "enabled": enabled }));
        self.call(Method::PUT, body).await
    }

    async fn call(&self, method: Method, body: Option<Value>) -> (u16, Value) {
        let (code, body) = self.gateway.request(method, "/v1/tailscale", body).await;
        (code, serde_json::from_str(&body).expect("JSON"))
    }

    async fn status(&self) -> Value {
        self.gateway.get_json("/v1/tailscale").await.1
    }

    /// 等到走到这一步。
    async fn wait(&self, phase: &str) -> Value {
        let mut last = Value::Null;
        for _ in 0..200 {
            last = self.status().await;
            if last["phase"] == phase {
                return last;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("没等到 {phase}：{last}");
    }

    /// Tailscale 那边有了进展。
    fn tell(&self, line: &Value) {
        use std::io::Write;
        let mut lines = std::fs::OpenOptions::new()
            .append(true)
            .open(self.fake.path().join("lines"))
            .unwrap();
        writeln!(lines, "{line}").unwrap();
    }

    async fn on(&self) -> Sidecar {
        let (status, body) = self.set(true).await;
        assert_eq!(status, 200, "{body}");
        self.tell(&ready(ME));
        self.wait("ready").await;
        self.sidecar()
    }

    fn sidecar(&self) -> Sidecar {
        let text = std::fs::read_to_string(self.fake.path().join("config.json")).unwrap();
        let config: Value = serde_json::from_str(&text).unwrap();
        let text = |key: &str| config[key].as_str().unwrap().to_string();
        Sidecar {
            target: text("target"),
            secret: text("secret"),
            dir: text("dir"),
        }
    }

    fn calls(&self) -> String {
        std::fs::read_to_string(self.fake.path().join("calls")).unwrap_or_default()
    }
}

/// `komo-tailscale` 收到的配置，和它转来的请求。
struct Sidecar {
    target: String,
    secret: String,
    dir: String,
}

impl Sidecar {
    fn send(&self, method: Method, path: &str, login: &str) -> reqwest::RequestBuilder {
        client()
            .request(method, format!("{}{path}", self.target))
            .header("host", HOST)
            .header("komo-tailscale-secret", &self.secret)
            .header("komo-tailscale-login", login)
    }
}

async fn code(request: reqwest::RequestBuilder) -> u16 {
    request.send().await.expect("请求").status().as_u16()
}

/// 从没登录过到能用：每一步缺什么都说得出来，齐了本人就能进，不用登录 Komo。
#[tokio::test]
async fn signing_in_from_settings_lets_the_owner_in() {
    let f = fixture().await;
    let off = json!({ "phase": "off", "enabled": false });
    assert_eq!(f.status().await, off);

    let (status, on) = f.set(true).await;
    assert_eq!(
        (status, on),
        (200, json!({ "phase": "starting", "enabled": true }))
    );
    let login = "https://login.tailscale.com/a/1";
    f.tell(&json!({ "state": "sign_in", "url": login }));
    assert_eq!(f.wait("sign_in").await["action_url"], login);
    // 还没有主人，谁都不放。
    let sidecar = f.sidecar();
    assert_eq!(code(sidecar.send(Method::GET, "/", "")).await, 403);
    assert_eq!(code(sidecar.send(Method::GET, "/", ME)).await, 403);

    f.tell(&json!({ "state": "https", "url": "javascript:alert(1)", "login": ME }));
    assert!(f.wait("https").await.get("action_url").is_none());
    f.tell(&json!({ "state": "certificate", "name": HOST, "login": ME, "message": "慢" }));
    let waiting = f.wait("certificate").await;
    assert_eq!(waiting["message"], "慢");
    assert!(waiting.get("url").is_none());
    f.tell(&ready(ME));
    assert_eq!(
        f.wait("ready").await,
        json!({ "phase": "ready", "enabled": true, "login": ME, "url": format!("https://{HOST}") })
    );

    let page = sidecar.send(Method::GET, "/", ME).send().await.unwrap();
    assert_eq!(page.status(), 200);
    assert_eq!(page.headers()["x-frame-options"], "DENY");
    assert!(page.text().await.unwrap().contains("shell"));
    let me = sidecar.send(Method::GET, "/auth/me", ME).send().await;
    let me: Value = me.unwrap().json().await.unwrap();
    assert_eq!(me["authenticated"], true);
    assert_eq!(me["credential"], "tailscale");
    assert_eq!(me["subject"], ME);
    assert_eq!(
        code(sidecar.send(Method::GET, "/v1/bots?x=1", ME)).await,
        200
    );
    let health = sidecar.send(Method::GET, "/healthz", ME).send().await;
    let health: Value = health.unwrap().json().await.unwrap();
    assert!(health["protocol_version"].is_number(), "{health}");
    // 本机登录链接仍只发给本机令牌。
    let link = sidecar
        .send(Method::POST, "/v1/auth/local-link", ME)
        .header("origin", format!("https://{HOST}"));
    assert_eq!(code(link).await, 403);
}

#[tokio::test]
async fn everyone_else_is_kept_out_even_from_the_static_page() {
    let f = fixture().await;
    let sidecar = f.on().await;
    for path in ["/", "/v1/bots", "/auth/me", "/healthz"] {
        // 别的账号（同一个 tailnet 的别人、共享进来的人）。
        let other = sidecar.send(Method::GET, path, "you@example.com");
        assert_eq!(code(other).await, 403, "别的账号 {path}");
        let bare = |secret: &str| {
            client()
                .get(format!("{}{path}", sidecar.target))
                .header("host", HOST)
                .header("komo-tailscale-secret", secret)
        };
        // 带标签的设备没有账号。
        assert_eq!(code(bare(&sidecar.secret)).await, 403, "没有账号 {path}");
        let twice = sidecar
            .send(Method::GET, path, ME)
            .header("komo-tailscale-login", "x");
        assert_eq!(code(twice).await, 403, "两个账号头 {path}");
        // 本机别的程序直接连这个端口、伪造账号头，但不知道密钥。
        for secret in ["", "guess"] {
            let forged = bare(secret).header("komo-tailscale-login", ME);
            assert_eq!(code(forged).await, 404, "伪造 {path}");
        }
        // 别的域名解析到这里。
        let rebound = client()
            .get(format!("{}{path}", sidecar.target))
            .header("host", "evil.example.com")
            .header("komo-tailscale-secret", &sidecar.secret)
            .header("komo-tailscale-login", ME);
        assert_eq!(code(rebound).await, 403, "别的 Host {path}");
    }
}

/// 主监听不认这些头：本机程序、别的反向代理往 7777 带上也没有用。
#[tokio::test]
async fn the_main_listener_ignores_the_identity_header() {
    let f = fixture().await;
    let sidecar = f.on().await;
    let forged = |host: Option<&str>| {
        let request = client()
            .get(format!("{}/v1/bots", f.gateway.base_url()))
            .header("komo-tailscale-secret", &sidecar.secret)
            .header("komo-tailscale-login", ME);
        match host {
            Some(host) => request.header("host", host),
            None => request,
        }
    };
    assert_eq!(code(forged(None)).await, 401);
    assert_eq!(code(forged(Some(HOST))).await, 403, "Host 也没放行");
}

/// 身份是自动带上的，所以别的网站借手机发来的请求要挡住。
#[tokio::test]
async fn requests_made_by_other_sites_are_refused() {
    let f = fixture().await;
    let sidecar = f.on().await;
    let put = |origin: Option<&str>| {
        let request = sidecar
            .send(Method::PUT, "/v1/tailscale", ME)
            .json(&json!({ "enabled": true }));
        match origin {
            Some(origin) => request.header("origin", origin),
            None => request,
        }
    };
    assert_eq!(code(put(None)).await, 403);
    assert_eq!(code(put(Some("https://evil.example.com"))).await, 403);
    assert_eq!(code(put(Some("https://other.tail.ts.net"))).await, 403);
    let get = |site: &str, mode: &str| {
        sidecar
            .send(Method::GET, "/v1/bots", ME)
            .header("sec-fetch-site", site)
            .header("sec-fetch-mode", mode)
    };
    assert_eq!(code(get("cross-site", "no-cors")).await, 403);
    assert_eq!(code(get("same-site", "no-cors")).await, 403);
    assert_eq!(code(get("same-origin", "cors")).await, 200);
    assert_eq!(code(get("cross-site", "navigate")).await, 200);
    assert_eq!(code(put(Some(&format!("https://{HOST}")))).await, 200);
}

/// 关掉以后立刻进不来：新请求连不上，开着的事件流断开，进程也退出；登录留着。
#[tokio::test]
async fn turning_it_off_cuts_everything_at_once() {
    use futures_util::StreamExt;
    let f = fixture().await;
    let sidecar = f.on().await;
    let stream = sidecar
        .send(Method::GET, "/v1/events/stream", ME)
        .header("accept", "text/event-stream")
        .send()
        .await
        .unwrap();
    assert_eq!(stream.status(), 200);
    let kind = stream.headers()["content-type"].to_str().unwrap();
    assert!(kind.starts_with("text/event-stream"), "{kind}");
    let mut stream = stream.bytes_stream();

    let (status, off) = f.set(false).await;
    assert_eq!(
        (status, off),
        (
            200,
            json!({ "phase": "off", "enabled": false, "login": ME })
        )
    );
    tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(Ok(_)) = stream.next().await {}
    })
    .await
    .expect("事件流断开");
    let late = sidecar.send(Method::GET, "/v1/bots", ME).send().await;
    assert!(late.is_err(), "端口已经关了：{late:?}");
    assert_eq!(f.calls(), "start\nstop\n");
}

#[tokio::test]
async fn it_comes_back_after_a_restart() {
    let mut f = fixture().await;
    let before = f.on().await;
    f.gateway.stop().await;
    assert_eq!(f.calls(), "start\nstop\n");
    let again = builder(f.web.path(), f.fake.path());
    f.gateway = again.at(&f.gateway.home).start().await;
    f.wait("ready").await;
    let after = f.sidecar();
    assert_ne!(before.secret, after.secret, "密钥每次都换");
    assert_eq!(before.dir, after.dir);
    assert_eq!(code(after.send(Method::GET, "/v1/bots", ME)).await, 200);
}

/// 登录过期、换了账号重新登录：过期期间谁都进不来，之后只认新的那个。
#[tokio::test]
async fn an_expired_login_shuts_the_door_until_someone_signs_in_again() {
    let f = fixture().await;
    let sidecar = f.on().await;
    f.tell(&json!({ "state": "sign_in", "url": "https://login.tailscale.com/a/2" }));
    f.wait("sign_in").await;
    assert_eq!(code(sidecar.send(Method::GET, "/", ME)).await, 403);
    f.tell(&ready("new@example.com"));
    assert_eq!(f.wait("ready").await["login"], "new@example.com");
    assert_eq!(code(sidecar.send(Method::GET, "/", ME)).await, 403);
    assert_eq!(
        code(sidecar.send(Method::GET, "/", "new@example.com")).await,
        200
    );
}

#[tokio::test]
async fn a_crash_is_reported_and_retried() {
    let f = fixture().await;
    let broken = f.fake.path().join("broken");
    std::fs::write(&broken, "").unwrap();
    f.set(true).await;
    assert_eq!(f.wait("failed").await["message"], "坏了");
    std::fs::remove_file(&broken).unwrap();
    f.tell(&ready(ME));
    f.wait("ready").await;
}

/// 退出登录：在 Tailscale 注销这台设备；通知不到也照样退出，删掉本机的登录状态，并说清楚。
#[tokio::test]
async fn signing_out_forgets_the_account() {
    let f = fixture().await;
    let dir = f.on().await.dir;
    std::fs::create_dir_all(&dir).unwrap();
    let off = json!({ "phase": "off", "enabled": false });
    let (status, out) = f.call(Method::DELETE, None).await;
    assert_eq!((status, &out), (200, &off));
    assert_eq!(f.calls(), "start\nstop\nlogout\n");
    assert!(Path::new(&dir).exists(), "留着这台机器的标识，地址不变");

    f.on().await;
    std::fs::write(f.fake.path().join("offline"), "").unwrap();
    let (status, out) = f.call(Method::DELETE, None).await;
    assert_eq!(status, 200, "{out}");
    assert!(out["message"].as_str().unwrap().contains("Tailscale"));
    assert!(!Path::new(&dir).exists());
    assert_eq!(f.status().await, off);
}

#[tokio::test]
async fn an_install_without_the_helper_says_so() {
    let f = fixture().await;
    std::fs::remove_file(f.fake.path().join("komo-tailscale")).unwrap();
    assert_eq!(f.status().await["phase"], "missing");
    assert_eq!(f.set(true).await.0, 409);
    assert_eq!(f.status().await["enabled"], false);
}

#[tokio::test]
async fn the_record_is_private() {
    use std::os::unix::fs::PermissionsExt;
    let f = fixture().await;
    f.on().await;
    let path = f.gateway.home.join("runtime/tailscale.json");
    let mode = std::fs::metadata(path).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
}
