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
    assert_eq!((status, body), (200, json!({ "models": [] })), "能用");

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

/// 一个默认 Bot 由假 agent 驱动的 Gateway。
fn driven_home() -> Home {
    let home = Home::with_config(&config_toml(""));
    let script = home.path().join("fake_agent.py");
    std::fs::write(
        &script,
        include_str!("../../../komo-tools/src/acp/fake_agent.py"),
    )
    .unwrap();
    let agents = format!(
        "[acp.agents.fake]\ncommand = \"python3\"\nargs = ['{}', '--agy']\nmodels = [\"large\"]\n",
        script.display()
    );
    std::fs::write(home.path().join("config.toml"), config_toml(&agents)).unwrap();
    home
}

#[tokio::test]
async fn an_agent_driving_a_bot_uses_komo_tools_only_during_its_turn() {
    let home = driven_home();
    let gw = home.start(FakeLlm::finisher("普通模型")).await;
    let (_, menu) = send(&gw, Method::GET, "/v1/models", None).await;
    let menu: Vec<&str> = (menu["models"].as_array().unwrap().iter())
        .map(|model| model["id"].as_str().unwrap())
        .collect();
    assert!(
        menu.contains(&"fake") && menu.contains(&"fake/large"),
        "{menu:?}"
    );

    let session = gw.open_session().await;
    let path = format!("/v1/sessions/{session}/model");
    let pick = json!({ "model": "fake/large" });
    let (status, body) = send(&gw, Method::PUT, &path, Some(pick)).await;
    assert_eq!(status, 200, "{body}");

    let words = [
        "tools",
        "tool item {\"action\":\"add\",\"title\":\"买牛奶\"}",
        "tool bash {}",
    ];
    let run = gw.submit(&session, "k1", &words.join("\n")).await.run;
    let said = gw.wait_terminal(&run).await.final_message.unwrap();
    let listed = said.lines().next().unwrap();
    for name in ["memory", "item", "task", "context"] {
        assert!(listed.split(' ').any(|tool| tool == name), "{said}");
    }
    assert!(
        !listed.contains("bash") && !listed.contains("codemode"),
        "{said}"
    );
    assert!(said.contains("看不懂"), "没开放的照规矩问用户：{said}");
    let (_, items) = send(&gw, Method::GET, "/v1/matters", None).await;
    assert!(items.to_string().contains("买牛奶"), "{items}");

    let log = std::fs::read_to_string(home.workspace().join("agent.log")).unwrap();
    let (_, rest) = log.split_once("Bearer ").unwrap();
    let token = &rest[..rest.find('"').unwrap()];
    let list = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" });
    for token in [token, "", "wrong"] {
        let reply = reqwest::Client::new()
            .post(format!("{}/mcp/agent", gw.base_url()))
            .bearer_auth(token)
            .json(&list)
            .send()
            .await
            .unwrap();
        assert_eq!(reply.status(), 401, "这一轮结束就作废");
    }

    let gone = json!({ "models": [] });
    let (status, _) = send(&gw, Method::PUT, "/v1/acp/fake", Some(gone)).await;
    assert_eq!(status, 200, "只是一段对话选了它，不挡");
    let run = gw.submit(&session, "k2", "say hi").await.run;
    let detail = gw.wait_terminal(&run).await;
    assert!(detail.final_message.is_some() || detail.failure.is_some());
    gw.stop().await;
}

#[tokio::test]
async fn a_bot_set_to_an_agent_keeps_it_in_place() {
    let home = driven_home();
    let gw = home.start(FakeLlm::finisher("普通模型")).await;
    let (_, bots) = send(&gw, Method::GET, "/v1/bots", None).await;
    let bot = bots["bots"][0]["id"].as_str().unwrap().to_owned();
    let path = format!("/v1/bots/{bot}");

    let change = json!({ "model": "fake" });
    let (status, body) = send(&gw, Method::PUT, &path, Some(change)).await;
    assert_eq!(status, 200, "{body}");
    let session = gw.open_session().await;
    let run = gw.submit(&session, "k1", "say hi").await.run;
    let detail = gw.wait_terminal(&run).await;
    assert_eq!(detail.final_message.as_deref(), Some("hi"));

    let off = json!({ "enabled": false });
    let (status, body) = send(&gw, Method::PUT, "/v1/acp/fake", Some(off)).await;
    assert_eq!(status, 400, "还有 Bot 在用：{body}");
    let (status, _) = send(&gw, Method::DELETE, "/v1/acp/fake", None).await;
    assert_eq!(status, 400);

    let read_only = json!({ "sandbox": "read-only" });
    let (status, body) = send(&gw, Method::PUT, &path, Some(read_only)).await;
    assert_eq!(status, 200, "只读的 Bot 也能用 agent：{body}");
    gw.stop().await;
}
