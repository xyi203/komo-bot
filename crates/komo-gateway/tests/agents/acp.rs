//! 设置页里的外部 agent（`docs/acp.md` §1）：加、改、试连、删都不用碰文件，写回 config.toml 并马上生效。

use komo_gateway::service::test_support::harness::{FakeLlm, Gw, Home, config_toml};
use reqwest::Method;
use serde_json::{Value, json};

async fn send(gw: &Gw, method: Method, path: &str, body: Option<Value>) -> (u16, Value) {
    let (status, body) = gw.request(method, path, body).await;
    (status, serde_json::from_str(&body).unwrap_or(Value::Null))
}

fn named<'a>(body: &'a Value, name: &str) -> Option<&'a Value> {
    let agents = body["agents"].as_array().unwrap();
    agents.iter().find(|agent| agent["name"] == name)
}

#[tokio::test]
async fn any_agent_is_added_tested_changed_and_removed_from_the_page() {
    let home = Home::with_config(&config_toml(""));
    let file = home.path().join("config.toml");
    let before = std::fs::read_to_string(&file).unwrap();
    let script = home.path().join("fake agent.py");
    std::fs::write(
        &script,
        include_str!("../../../komo-tools/src/acp/fake_agent.py"),
    )
    .unwrap();
    let gw = home.start(FakeLlm::finisher("好")).await;
    let (path, check) = ("/v1/acp/mine", "/v1/acp/mine/check");

    let (status, _) = send(&gw, Method::POST, check, None).await;
    assert_eq!(status, 404);

    let command = format!("python3 '{}'", script.display());
    let new = json!({ "command": command, "description": "写代码" });
    let (status, body) = send(&gw, Method::PUT, path, Some(new)).await;
    assert_eq!(status, 200, "{body}");
    let mine = named(&body, "mine").unwrap();
    assert_eq!(mine["command"], command, "看到的就是填的");
    assert_eq!(mine["enabled"], true);
    assert_eq!(mine["installed"], true);
    assert_eq!(gw.state().snapshot().acp["mine"].args.len(), 1);
    let (status, body) = send(&gw, Method::POST, check, None).await;
    assert_eq!((status, body), (200, json!({})), "能用");

    let change = json!({ "command": format!("{command} --login"), "enabled": false });
    let (_, body) = send(&gw, Method::PUT, path, Some(change)).await;
    let mine = named(&body, "mine").unwrap();
    assert_eq!(mine["enabled"], false);
    assert_eq!(mine["description"], "写代码", "没带的不动");
    let (_, body) = send(&gw, Method::POST, check, None).await;
    assert!(body["problem"].as_str().unwrap().contains("还没登录"));

    let missing = json!({ "command": "no-such-agent" });
    let (_, body) = send(&gw, Method::PUT, path, Some(missing)).await;
    assert_eq!(named(&body, "mine").unwrap()["installed"], false);
    let (_, body) = send(&gw, Method::POST, check, None).await;
    assert!(body["problem"].as_str().unwrap().contains("起不来"));

    let (status, body) = send(&gw, Method::DELETE, path, None).await;
    assert_eq!(status, 200);
    assert!(named(&body, "mine").is_none());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), before);

    for (name, body, expected) in [
        ("nope", json!({ "enabled": true }), 404),
        ("a%20b", json!({ "command": "x" }), 400),
        ("x", json!({ "command": "" }), 400),
    ] {
        let (status, body) = send(&gw, Method::PUT, &format!("/v1/acp/{name}"), Some(body)).await;
        assert_eq!(status, expected, "{name}: {body}");
    }
    gw.stop().await;
}
