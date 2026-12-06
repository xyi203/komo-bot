//! 主页 = bot（`docs/lean.md` §9.7）：`/v1/bots` 的列表与状态、新建、设置，以及每个 bot 的 `SOUL.md` / `MEMORY.md`。
//! 真数据目录、真 `service::start`、真 TCP。

use komo_gateway::bot_files::{BotFiles, bot_dir};
use komo_gateway::service::test_support::harness::{
    FakeLlm, GatewayBuilder, TestGateway, config_toml,
};
use serde_json::{Value, json};

async fn start() -> TestGateway {
    GatewayBuilder::new(&config_toml(""))
        .fake_llm(FakeLlm::finisher("好"))
        .start()
        .await
}

async fn put_json(gateway: &TestGateway, path: &str, body: Value) -> (u16, Value) {
    let (code, text) = gateway
        .request(reqwest::Method::PUT, path, Some(body))
        .await;
    (code, serde_json::from_str(&text).unwrap_or(Value::Null))
}

fn ids(list: &Value) -> Vec<String> {
    list["bots"]
        .as_array()
        .unwrap()
        .iter()
        .map(|bot| bot["id"].as_str().unwrap().to_owned())
        .collect()
}

fn files_of(gateway: &TestGateway, agent: &str) -> BotFiles {
    BotFiles::new(bot_dir(&gateway.home, agent))
}

#[tokio::test]
async fn the_list_starts_with_the_default_bot_and_a_new_bot_gets_its_own_home_chat() {
    let gateway = start().await;

    let (status, list) = gateway.get_json("/v1/bots").await;
    assert_eq!(status, 200, "{list}");
    assert_eq!(ids(&list), ["assistant"]);
    let first = &list["bots"][0];
    assert_eq!(first["default"], true);
    assert_eq!(first["status"], "idle");
    assert_eq!(first["sandbox"], "full");
    let home = gateway.home_session().await;
    assert_eq!(
        first["session"],
        home.as_str(),
        "默认 bot 的主会话就是 /v1/home-session"
    );

    let (status, created) = gateway
        .post_json(
            "/v1/bots",
            json!({"name": "ledger", "purpose": "管账\n每月对一次", "model": "job", "sandbox": "read-only"}),
        )
        .await;
    assert_eq!(status, 200, "{created}");
    assert_eq!(created["id"], "ledger");
    assert_eq!(created["default"], false);
    assert_eq!(created["purpose"], "管账");
    assert_eq!(created["model"], "job");
    assert_eq!(created["sandbox"], "read-only");
    assert_ne!(created["session"], first["session"], "每个 bot 一个主会话");
    let config = std::fs::read_to_string(gateway.home.join("config.toml")).unwrap();
    assert!(config.contains("[agents.ledger]"), "{config}");

    let (_, list) = gateway.get_json("/v1/bots").await;
    let mut names = ids(&list);
    names.sort();
    assert_eq!(names, ["assistant", "ledger"]);
}

#[tokio::test]
async fn creating_a_bot_refuses_a_taken_name_an_unsafe_name_and_an_unknown_model() {
    let gateway = start().await;
    let (status, _) = gateway
        .post_json("/v1/bots", json!({"name": "assistant"}))
        .await;
    assert_eq!(status, 409);
    for bad in ["", "a b", "../x", "名字"] {
        let (status, body) = gateway.post_json("/v1/bots", json!({"name": bad})).await;
        assert_eq!(status, 400, "{bad:?}：{body}");
    }
    let (status, body) = gateway
        .post_json("/v1/bots", json!({"name": "x", "sandbox": "wide-open"}))
        .await;
    assert_eq!(status, 400, "{body}");
    let (status, body) = gateway
        .post_json("/v1/bots", json!({"name": "y", "model": "no-such-model"}))
        .await;
    assert!(status >= 400, "未知模型要被配置校验拦下：{status} {body}");
    // 拦下的都没落盘。
    let (_, list) = gateway.get_json("/v1/bots").await;
    assert_eq!(ids(&list), ["assistant"]);
    let config = std::fs::read_to_string(gateway.home.join("config.toml")).unwrap();
    assert!(
        !config.contains("agents.y") && !config.contains("agents.x"),
        "{config}"
    );
}

#[tokio::test]
async fn settings_round_trip_and_an_empty_value_goes_back_to_the_default() {
    let gateway = start().await;
    let (status, body) = put_json(
        &gateway,
        "/v1/bots/assistant",
        json!({"purpose": "家里的总管", "model": "job", "sandbox": "workspace-write"}),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["purpose"], "家里的总管");
    assert_eq!(body["sandbox"], "workspace-write");
    assert_eq!(body["tidy_up"], true);
    assert_eq!(body["look_around_enabled"], true);

    let (_, body) = put_json(
        &gateway,
        "/v1/bots/assistant",
        json!({"model": "", "sandbox": "full"}),
    )
    .await;
    assert_eq!(body["model"], Value::Null);
    assert_eq!(body["sandbox"], "full");
    assert_eq!(body["purpose"], "家里的总管", "没给的不动");

    let (status, _) = put_json(&gateway, "/v1/bots/ghost", json!({"purpose": "x"})).await;
    assert_eq!(status, 404);
    let (status, _) = gateway.get_json("/v1/bots/ghost/files").await;
    assert_eq!(status, 404);
}

#[tokio::test]
async fn soul_is_written_whole_and_a_secret_is_refused() {
    let gateway = start().await;
    let (status, body) = gateway.get_json("/v1/bots/assistant/files").await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body, json!({"soul": "", "memory": ""}));

    let (status, body) = put_json(
        &gateway,
        "/v1/bots/assistant/soul",
        json!({"text": "我是管家。\n"}),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["soul"], "我是管家。\n");
    assert_eq!(
        files_of(&gateway, "assistant").read_soul().unwrap(),
        "我是管家。\n"
    );

    let (status, _) = put_json(
        &gateway,
        "/v1/bots/assistant/soul",
        json!({"text": "token sk-abcdefghijklmnopqrstuvwxyz0123456789ABCD"}),
    )
    .await;
    assert_eq!(status, 400);
    assert_eq!(
        files_of(&gateway, "assistant").read_soul().unwrap(),
        "我是管家。\n"
    );
}

/// 网页上改 `MEMORY.md` 走 forget 的语义：删与换的行进 archive，下次装配提示不会被放回；整份覆盖做不到这一点。
#[tokio::test]
async fn memory_edits_archive_what_they_remove_so_nothing_is_put_back() {
    let gateway = start().await;
    let files = files_of(&gateway, "assistant");
    std::fs::create_dir_all(files.dir()).unwrap();
    std::fs::write(
        files.memory_path(),
        "# 记忆\n2026-12-01 喜欢简短的回复\n2026-11-20 部署在 homelab\n",
    )
    .unwrap();
    files.restore_missing().unwrap();

    let edit = |body: Value| {
        let gateway = &gateway;
        async move { gateway.post_json("/v1/bots/assistant/memory", body).await }
    };

    let (status, body) = edit(json!({"op": "replace", "line": "2026-12-01 喜欢简短的回复", "text": "2026-12-06 喜欢详细的回复"})).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        body["memory"],
        "# 记忆\n2026-12-06 喜欢详细的回复\n2026-11-20 部署在 homelab\n"
    );

    let (status, body) = edit(json!({"op": "forget", "line": "2026-11-20 部署在 homelab"})).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["memory"], "# 记忆\n2026-12-06 喜欢详细的回复\n");

    let (status, body) = edit(json!({"op": "add", "text": "2026-12-06 喜欢茶"})).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        body["memory"],
        "# 记忆\n2026-12-06 喜欢详细的回复\n2026-12-06 喜欢茶\n"
    );

    let archive = std::fs::read_to_string(files.archive_path()).unwrap();
    assert!(
        archive.contains("replace] 2026-12-01 喜欢简短的回复"),
        "{archive}"
    );
    assert!(
        archive.contains("forget] 2026-11-20 部署在 homelab"),
        "{archive}"
    );
    assert!(
        files.restore_missing().unwrap().is_empty(),
        "删掉和换掉的行都在 archive 里，装配提示时不放回"
    );
    assert_eq!(
        files.read_memory().unwrap(),
        "# 记忆\n2026-12-06 喜欢详细的回复\n2026-12-06 喜欢茶\n"
    );

    // 行已经不在（刚被 bot 自己改过）：409，文件不动；密钥、空行、跨行：400。
    let (status, _) = edit(json!({"op": "forget", "line": "2026-11-20 部署在 homelab"})).await;
    assert_eq!(status, 409);
    for body in [
        json!({"op": "add", "text": "key sk-abcdefghijklmnopqrstuvwxyz0123456789ABCD"}),
        json!({"op": "add", "text": "  "}),
        json!({"op": "add", "text": "a\nb"}),
    ] {
        let (status, body) = edit(body).await;
        assert_eq!(status, 400, "{body}");
    }
    let (status, _) = edit(json!({"op": "unknown"})).await;
    assert!(status >= 400, "不认的动作被拒：{status}");
    assert_eq!(
        files.read_memory().unwrap(),
        "# 记忆\n2026-12-06 喜欢详细的回复\n2026-12-06 喜欢茶\n"
    );
}

#[tokio::test]
async fn the_activity_of_a_bot_holds_only_what_belongs_to_it() {
    let gateway = start().await;
    let (status, _) = gateway
        .post_json("/v1/bots", json!({"name": "ledger"}))
        .await;
    assert_eq!(status, 200);

    let (status, mine) = gateway.get_json("/v1/bots/assistant/activity").await;
    assert_eq!(status, 200, "{mine}");
    for key in ["asks", "interventions", "workers"] {
        assert_eq!(mine[key], json!([]), "{key}");
    }
    // 内置的 Tidy-up 与主动看看按 Agent 各算各的。
    let ids = |activity: &Value| -> Vec<String> {
        activity["automations"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| a["id"].as_str().unwrap().to_owned())
            .collect()
    };
    let (_, theirs) = gateway.get_json("/v1/bots/ledger/activity").await;
    assert!(ids(&mine).contains(&"tidy-up:assistant".to_owned()), "{mine}");
    assert!(!ids(&mine).contains(&"tidy-up:ledger".to_owned()), "{mine}");
    assert!(ids(&theirs).contains(&"tidy-up:ledger".to_owned()), "{theirs}");
    assert!(!ids(&theirs).contains(&"tidy-up:assistant".to_owned()), "{theirs}");
    assert!(
        !ids(&theirs).iter().any(|id| id.starts_with("look-around:assistant")),
        "{theirs}"
    );

    let (status, _) = gateway.get_json("/v1/bots/ghost/activity").await;
    assert_eq!(status, 404);
}
