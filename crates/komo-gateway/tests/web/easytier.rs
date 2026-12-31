//! 手机直连（`docs/clients.md` §5.2）里 Gateway 的那一半：真 Gateway、真 TCP，`komo-direct` 是替身脚本，
//! 它“监听”的地方由测试自己答。EasyTier 本身在 `apps/ios/tailnet/account_test.go` 里端到端测。

use std::time::Duration;

use komo_gateway::service::test_support::harness::{
    FakeLlm, GatewayBuilder, TestGateway, config_toml,
};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

use super::client;

const PUBLIC_URL: &str = "https://komo.example.com";

const FAKE: &str = r#"#!/bin/sh
cd "$(dirname "$0")"
read -r config
printf '%s' "$config" > config.partial
mv config.partial config.json
tail -n +1 -f lines &
cat > /dev/null
kill $!
"#;

struct Fixture {
    gateway: TestGateway,
    helper: TcpListener,
    fake: tempfile::TempDir,
}

async fn fixture() -> Fixture {
    use std::os::unix::fs::PermissionsExt;
    let fake = tempfile::tempdir().unwrap();
    let bin = fake.path().join("komo-direct");
    std::fs::write(&bin, FAKE).unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(fake.path().join("lines"), "").unwrap();
    let config = config_toml(&format!(
        "[auth.oidc]\nissuer = \"https://id.example.com\"\nclient_id = \"komo\"\n\
         allowed_emails = [\"me@example.com\"]\npublic_url = \"{PUBLIC_URL}\"\n\n[easytier]\nenabled = true\n"
    ));
    let gateway = GatewayBuilder::new(&config)
        .fake_llm(FakeLlm::finisher("好"))
        .direct_bin(&bin)
        .start()
        .await;
    Fixture {
        gateway,
        helper: TcpListener::bind("127.0.0.1:0").await.unwrap(),
        fake,
    }
}

impl Fixture {
    fn tell(&self, state: &str) {
        use std::io::Write;
        let at = self.helper.local_addr().unwrap().to_string();
        let url = format!("http://{at}");
        let mut lines = std::fs::OpenOptions::new()
            .append(true)
            .open(self.fake.path().join("lines"))
            .unwrap();
        writeln!(
            lines,
            "{}",
            json!({ "state": state, "url": url, "relay": at })
        )
        .unwrap();
    }

    async fn direct(&self) -> (u16, Value) {
        let (status, body) = self.gateway.get_json("/v1/direct").await;
        (status, body)
    }

    /// 等到 `/v1/direct` 答这个状态码。
    async fn wait(&self, want: u16) -> Value {
        for _ in 0..200 {
            let (status, body) = self.direct().await;
            if status == want {
                return body;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("/v1/direct 一直不是 {want}");
    }
}

async fn head(stream: &mut BufReader<TcpStream>) -> String {
    let mut head = String::new();
    while !head.ends_with("\r\n\r\n") {
        assert_ne!(stream.read_line(&mut head).await.unwrap(), 0, "{head}");
    }
    head
}

/// 证书没办好之前手机拿不到配置；办好了才给，而且只给登录过的人，内容和 `komo-direct` 收到的一致。
#[tokio::test]
async fn the_config_is_only_for_signed_in_devices_and_only_when_ready() {
    let f = fixture().await;
    assert_eq!(f.direct().await.0, 404);
    f.tell("certificate");
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(f.direct().await.0, 404);
    f.tell("ready");
    let config = f.wait(200).await;

    let text = std::fs::read_to_string(f.fake.path().join("config.json")).unwrap();
    let told: Value = serde_json::from_str(&text).unwrap();
    for key in ["network", "secret", "address"] {
        assert_eq!(config[key], told[key], "{key}");
    }
    assert!(config["secret"].as_str().unwrap().len() >= 32);
    assert_eq!(told["host"], "komo.example.com");
    assert_eq!(told["target"], f.gateway.base_url());

    let url = format!("{}/v1/direct", f.gateway.base_url());
    let stranger = client().get(url).send().await.unwrap();
    assert_eq!(stranger.status(), 401);
}

/// 接头两个方向都通：往手机是 SSE，手机往回是 POST。没登录的不接，手机断了 EasyTier 那头跟着断。
#[tokio::test]
async fn the_relay_carries_bytes_both_ways_for_signed_in_devices() {
    let f = fixture().await;
    f.tell("ready");
    f.wait(200).await;
    let url = format!("{}/v1/direct/relay", f.gateway.base_url());
    assert_eq!(client().get(&url).send().await.unwrap().status(), 401);
    let send = |id: &str, data: &'static [u8]| {
        client()
            .post(format!("{url}/{id}"))
            .bearer_auth(f.gateway.token())
            .body(data)
            .send()
    };
    assert_eq!(send("nobody", b"x").await.unwrap().status(), 404);

    let opening = client().get(&url).bearer_auth(f.gateway.token()).send();
    let (opened, accepted) = tokio::join!(opening, f.helper.accept());
    let mut down = opened.unwrap();
    assert_eq!(down.headers()["content-type"], "text/event-stream");
    let mut node = accepted.unwrap().0;
    let first = down.chunk().await.unwrap().unwrap();
    let first = std::str::from_utf8(&first).unwrap();
    let id = first
        .strip_prefix("event: open\ndata: ")
        .unwrap_or_else(|| panic!("{first}"))
        .trim();

    node.write_all(b"\x00\xffhello").await.unwrap();
    let frame = down.chunk().await.unwrap().unwrap();
    assert_eq!(&frame[..], b"data: AP9oZWxsbw==\n\n");

    assert_eq!(send(id, b"\x00\xffworld").await.unwrap().status(), 204);
    let mut got = [0; 7];
    node.read_exact(&mut got).await.unwrap();
    assert_eq!(&got, b"\x00\xffworld");

    drop(down);
    let ended = tokio::time::timeout(Duration::from_secs(5), node.read(&mut got)).await;
    assert_eq!(ended.expect("手机断了，EasyTier 那头没断").unwrap(), 0);
    assert_eq!(send(id, b"x").await.unwrap().status(), 404);
}

/// Let's Encrypt 来核对域名：不用登录，证书办好之前就要能答。
#[tokio::test]
async fn certificate_checks_reach_the_helper_without_signing_in() {
    let f = fixture().await;
    let url = format!("{}/.well-known/acme-challenge/abc", f.gateway.base_url());
    assert_eq!(client().get(&url).send().await.unwrap().status(), 404);
    f.tell("certificate");
    let helper = async {
        let (stream, _) = f.helper.accept().await.unwrap();
        let mut stream = BufReader::new(stream);
        let asked = head(&mut stream).await;
        assert!(
            asked.starts_with("GET /.well-known/acme-challenge/abc "),
            "{asked}"
        );
        let answer = "HTTP/1.1 200 OK\r\nContent-Length: 7\r\n\r\nabc.key";
        stream.write_all(answer.as_bytes()).await.unwrap();
    };
    let asking = async {
        for _ in 0..400 {
            let answer = client().get(&url).send().await.unwrap();
            if answer.status() != 404 {
                return answer.text().await.unwrap();
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("一直没转过去");
    };
    let (answer, ()) = tokio::join!(asking, helper);
    assert_eq!(answer, "abc.key");
}
