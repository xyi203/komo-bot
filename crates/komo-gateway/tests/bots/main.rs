//! 主页 = bot（`docs/lean.md` §9.7）：`/v1/bots` 的列表与状态、新建、设置，以及每个 bot 的 `SOUL.md` / `MEMORY.md`。
//! 真数据目录、真 `service::start`、真 TCP。

use komo_gateway::bot_files::{BotFiles, bot_dir};
use komo_gateway::service::test_support::Gate;
use komo_gateway::service::test_support::harness::{
    FakeLlm, GatewayBuilder, Home, TestGateway, call_round, config_toml, text_round,
};
use komo_kernel::types::ids::SessionId;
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
    assert!(
        ids(&mine).contains(&"tidy-up:assistant".to_owned()),
        "{mine}"
    );
    assert!(!ids(&mine).contains(&"tidy-up:ledger".to_owned()), "{mine}");
    assert!(
        ids(&theirs).contains(&"tidy-up:ledger".to_owned()),
        "{theirs}"
    );
    assert!(
        !ids(&theirs).contains(&"tidy-up:assistant".to_owned()),
        "{theirs}"
    );
    assert!(
        !ids(&theirs)
            .iter()
            .any(|id| id.starts_with("look-around:assistant")),
        "{theirs}"
    );

    let (status, _) = gateway.get_json("/v1/bots/ghost/activity").await;
    assert_eq!(status, 404);
}

/// 一个 bot 的 Run 里 `item ask` 了：这个 bot 读成「等你回答」、排到最前，导航上的数字加一；答复之后恢复。
/// 提问归哪个 bot 由发起它的会话定（这里是 ledger 的主会话，不是默认的 assistant）。
#[tokio::test]
async fn an_open_question_makes_the_asking_bot_wait_for_you_and_sorts_it_first() {
    let config = komo_gateway::service::test_support::harness::config_toml(
        "[agents.ledger]\ntools = [\"gate\"]\n",
    );
    // `config_toml` 的 `[agents.assistant]` 在 extra 之前；两个 Agent 都在
    let home = Home::with_config(&config);
    let gate = Gate::new();
    home.install_tools(vec![gate.tool()]);
    let llm = FakeLlm::new(vec![vec![
        call_round(1, "c1", "gate", json!({})),
        text_round(2, "问完了"),
    ]]);
    let gateway = home.start(llm).await;

    let (_, list) = gateway.get_json("/v1/bots").await;
    let ledger = list["bots"]
        .as_array()
        .unwrap()
        .iter()
        .find(|bot| bot["id"] == "ledger")
        .expect("ledger 在列表里")["session"]
        .as_str()
        .unwrap()
        .to_owned();

    let (status, added) = gateway
        .post_json(
            "/v1/matters",
            json!({"kind": "goal", "title": "回滚发布", "done_means": "5xx 回到正常"}),
        )
        .await;
    assert_eq!(status, 200, "{added}");
    let item = added["matter"]["id"].as_str().unwrap().to_owned();

    // ledger 的 Run 停在 gate 里（还在跑），在这条 Run 里提问。
    let run = gateway
        .submit(&SessionId::from_raw(&ledger), "ask-1", "盯一下发布")
        .await
        .run;
    gate.wait_entered(1).await;
    let (status, asked) = gateway
        .post_json(
            &format!("/v1/matters/{item}/ask"),
            json!({
                "session": ledger, "run": run, "request_key": "q-1",
                "question": "要不要现在回滚？", "options": ["A. 回滚", "B. 观察"], "recommend": "B. 观察",
            }),
        )
        .await;
    assert_eq!(status, 200, "{asked}");

    let (_, list) = gateway.get_json("/v1/bots").await;
    let order: Vec<&str> = list["bots"]
        .as_array()
        .unwrap()
        .iter()
        .map(|bot| bot["id"].as_str().unwrap())
        .collect();
    assert_eq!(order, ["ledger", "assistant"], "等你回答的排前面：{list}");
    assert_eq!(list["bots"][0]["status"], "asking");
    assert_eq!(list["bots"][0]["asks"], 1);
    assert_eq!(list["bots"][1]["status"], "idle");
    assert_eq!(list["waiting_count"], 1);

    let (_, mine) = gateway.get_json("/v1/bots/ledger/activity").await;
    assert_eq!(mine["asks"].as_array().unwrap().len(), 1, "{mine}");
    assert_eq!(mine["asks"][0]["question"]["body"], "要不要现在回滚？");
    let (_, other) = gateway.get_json("/v1/bots/assistant/activity").await;
    assert_eq!(other["asks"], json!([]), "别的 bot 的面板里没有它：{other}");

    // 答复（主人这一侧）之后不再等你。
    let (status, body) = gateway
        .post_json(
            &format!("/v1/matters/{item}/answer"),
            json!({"question": "q1", "answer": "B. 观察", "request_key": "a-1"}),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    let (_, list) = gateway.get_json("/v1/bots").await;
    assert_eq!(list["waiting_count"], 0, "{list}");
    gate.release();
}
