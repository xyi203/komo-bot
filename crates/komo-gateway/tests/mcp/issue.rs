//! 连不上、登录发不起来时，接口给的是人看得懂的原因（docs/mcp.md §2.6）。

use std::io::BufRead as _;
use std::path::Path;

use komo_gateway::service::test_support::harness::{FakeLlm, Gw, Home, config_toml};
use serde_json::{Value, json};

use super::web_auth::{oidc_block, start_as};

struct Forbidden {
    child: std::process::Child,
    port: u16,
    dir: tempfile::TempDir,
}

impl Forbidden {
    fn start() -> Forbidden {
        let dir = tempfile::tempdir().unwrap();
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/mcp/forbidden_server.py");
        let mut child = std::process::Command::new("python3")
            .arg(script)
            .arg(dir.path().join("calls"))
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        std::io::BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        Forbidden {
            child,
            port: line.trim().parse().unwrap(),
            dir,
        }
    }

    fn calls(&self) -> String {
        std::fs::read_to_string(self.dir.path().join("calls")).unwrap_or_default()
    }
}

impl Drop for Forbidden {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// 等第一台服务器有了结论。
async fn settled(gw: &Gw) -> Value {
    for _ in 0..200 {
        let (_, body) = gw.get_json("/v1/mcp").await;
        if body["servers"][0]["state"] != "connecting" {
            return body["servers"][0].clone();
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("一直在连");
}

async fn view_of(block: &str) -> Value {
    let home = Home::with_config(&config_toml(block));
    let gw = home.start(FakeLlm::finisher("好")).await;
    let view = settled(&gw).await;
    gw.stop().await;
    view
}

/// 列工具被 403 又没说原因：拿一个认定只读的工具问出来；响应里那份工具清单不给人看。
#[tokio::test]
async fn a_403_without_a_reason_is_asked_through_a_read_only_tool() {
    let server = Forbidden::start();
    let view = view_of(&format!(
        "[mcp.servers.demo]\nurl = \"http://127.0.0.1:{}/mcp\"\nread_only = [\"look\"]\n",
        server.port
    ))
    .await;
    assert_eq!(view["state"], "failed", "{view}");
    assert_eq!(
        view["issue"],
        json!({
            "kind": "forbidden",
            "status": 403,
            "reason": "Demo API is disabled. Enable it by visiting https://console.example.com/apis?project=1 then retry.",
            "link": "https://console.example.com/apis?project=1",
        })
    );
    assert!(!view.to_string().contains("SECRET-LISTING"), "{view}");
    assert!(server.calls().lines().all(|name| name == "look"));
}

/// 没有认定只读的工具：一个也不调，照实说没给原因。
#[tokio::test]
async fn a_403_never_calls_a_tool_nobody_declared_read_only() {
    let server = Forbidden::start();
    let view = view_of(&format!(
        "[mcp.servers.demo]\nurl = \"http://127.0.0.1:{}/mcp\"\n",
        server.port
    ))
    .await;
    assert_eq!(view["issue"], json!({ "kind": "forbidden", "status": 403 }));
    assert!(!view.to_string().contains("SECRET-LISTING"), "{view}");
    assert_eq!(server.calls(), "");
}

/// 一个没人听的端口。
fn closed_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

#[tokio::test]
async fn an_unreachable_server_and_a_missing_program_say_so() {
    let view = view_of(&format!(
        "[mcp.servers.demo]\nurl = \"http://127.0.0.1:{}/mcp\"\n",
        closed_port()
    ))
    .await;
    assert_eq!(view["issue"]["kind"], "unreachable", "{view}");
    let reason = view["issue"]["reason"].as_str().unwrap();
    assert!(reason.contains("refused"), "{view}");
    assert!(!view.to_string().contains("rmcp::"), "{view}");

    let view = view_of("[mcp.servers.demo]\ncommand = \"/no/such/program\"\n").await;
    assert_eq!(view["issue"]["kind"], "spawn", "{view}");
}

/// 登录发不起来：正文带着最底下那层原因。
#[tokio::test]
async fn a_login_that_cannot_start_says_why() {
    let home = Home::with_config(&config_toml(&format!(
        "{}\n[mcp.servers.secure]\nurl = \"http://127.0.0.1:{}/mcp\"\noauth = true\n",
        oidc_block(),
        closed_port()
    )));
    let gw = home.start(FakeLlm::finisher("好")).await;
    let (status, body) = start_as(&gw, None, "secure").await;
    assert_eq!(status, 500, "{body}");
    let message = body["error"]["message"].as_str().unwrap();
    assert!(message.contains("refused"), "{body}");
    gw.stop().await;
}
