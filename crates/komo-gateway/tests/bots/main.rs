//! 主页 = bot（`docs/lean.md` §9.7、§9.8）：`/v1/bots` 的列表与状态、新建（只填名字、中文与空格、英文 slug）、
//! 改名（uuid 与目录不变）、设置（稀疏 `bot.toml`），以及每个 bot 的 `SOUL.md` / `MEMORY.md`。

use komo_app::agent::context::NAME_UPDATE_HEAD;
use komo_app::memory::docs;
use komo_gateway::service::test_support::harness::{
    DEFAULT_BOT_ID, FakeLlm, GatewayBuilder, Home, TestGateway, call_round, config_toml, outcome,
    text_round, wait_run,
};
use komo_gateway::service::test_support::{BotFiles, Gate, PROJECTION_HEADER, write_bot};
use komo_kernel::durable::{Content, Message};
use komo_kernel::types::ids::{ItemId, SessionId};
use serde_json::{Value, json};

mod messages;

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

async fn memory_edit(gateway: &TestGateway, request: Value) -> (u16, Value) {
    let request = serde_json::from_value(request).unwrap();
    let edited = docs::edit(gateway.state().memories(), request).await;
    outcome(edited.map(|text| json!({ "text": text })))
}

async fn memory_read(gateway: &TestGateway, request: Value) -> (u16, Value) {
    let request = serde_json::from_value(request).unwrap();
    let read = docs::read(gateway.state().memories(), request).await;
    outcome(read.map(|text| json!({ "text": text })))
}

fn files_of(gateway: &TestGateway) -> BotFiles {
    gateway.state().bot_files(DEFAULT_BOT_ID)
}

#[tokio::test]
async fn the_list_starts_with_the_default_bot_and_a_new_bot_gets_its_own_home_chat() {
    let gateway = start().await;

    let (status, list) = gateway.get_json("/v1/bots").await;
    assert_eq!(status, 200, "{list}");
    assert_eq!(ids(&list), [DEFAULT_BOT_ID]);
    let first = &list["bots"][0];
    assert_eq!(first["name"], "assistant");
    assert_eq!(first["default"], true);
    assert_eq!(first["status"], "idle");
    assert_eq!(first["sandbox"], "full");
    let home = gateway.home_session().await;
    assert_eq!(
        first["session"],
        home.as_str(),
        "默认 bot 的主会话就是 /v1/home-session"
    );

    // 新建 bot 时只填名字即可（允许中文与空格）；不传 model 继承 default_bot 的 model。
    let (status, cn) = gateway
        .post_json("/v1/bots", json!({"name": "工作 助手"}))
        .await;
    assert_eq!(status, 200, "{cn}");
    let cn_id = cn["id"].as_str().unwrap().to_owned();
    assert_ne!(cn_id, DEFAULT_BOT_ID);
    assert_eq!(cn["name"], "工作 助手");
    assert_eq!(cn["default"], false);
    assert_eq!(cn["model"], "main");
    assert_ne!(cn["session"], first["session"], "每个 bot 一个主会话");

    // 中文名字生成 `bots/bot/bot.toml`，且只写 id / name / model。
    let cn_toml = std::fs::read_to_string(gateway.home.join("bots/bot/bot.toml")).unwrap();
    assert!(cn_toml.contains(&format!("id = \"{cn_id}\"")), "{cn_toml}");
    assert!(cn_toml.contains("name = \"工作 助手\""), "{cn_toml}");
    assert!(cn_toml.contains("model = \"main\""), "{cn_toml}");
    assert!(!cn_toml.contains("sandbox"), "{cn_toml}");
    assert!(!cn_toml.contains("tidy_up"), "{cn_toml}");
    assert!(!cn_toml.contains("look_around"), "{cn_toml}");

    // 显式指定模型/沙箱也照常支持。
    let (status, ledger) = gateway
        .post_json(
            "/v1/bots",
            json!({"name": "ledger", "model": "job", "sandbox": "read-only"}),
        )
        .await;
    assert_eq!(status, 200, "{ledger}");
    let ledger_id = ledger["id"].as_str().unwrap().to_owned();
    assert_eq!(ledger["name"], "ledger");
    assert_eq!(ledger["model"], "job");
    assert_eq!(ledger["sandbox"], "read-only");
    let ledger_toml = std::fs::read_to_string(gateway.home.join("bots/ledger/bot.toml")).unwrap();
    assert!(ledger_toml.contains(&format!("id = \"{ledger_id}\"")));

    // `config.toml` 里不写任何 `[agents.*]`。
    let config = std::fs::read_to_string(gateway.home.join("config.toml")).unwrap();
    assert!(!config.contains("[agents"), "{config}");

    let (_, list) = gateway.get_json("/v1/bots").await;
    let mut got = ids(&list);
    got.sort();
    let mut expected = vec![DEFAULT_BOT_ID.to_owned(), cn_id, ledger_id];
    expected.sort();
    assert_eq!(got, expected);
}

#[tokio::test]
async fn creating_a_bot_rejects_taken_names_and_invalid_inputs() {
    let gateway = start().await;
    // 默认 bot 的原名、显示的名字都算占用，不分大小写。
    for taken in ["assistant", " Assistant ", "komo bot"] {
        let (status, body) = gateway.post_json("/v1/bots", json!({"name": taken})).await;
        assert_eq!(status, 409, "{taken:?}：{body}");
    }
    // 名字不同、目录名撞了：生成带 `-2` 后缀的目录与新 uuid。
    let (status, dup) = gateway
        .post_json("/v1/bots", json!({"name": "Assistant!"}))
        .await;
    assert_eq!(status, 200, "{dup}");
    let dup_id = dup["id"].as_str().unwrap().to_owned();
    assert_ne!(dup_id, DEFAULT_BOT_ID);
    assert!(gateway.home.join("bots/assistant-2/bot.toml").is_file());

    for bad in ["", "  ", "bad\nname", &"字".repeat(61)] {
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
    assert_eq!(ids(&list).len(), 2);
}

/// 改名：撞了别的 bot 就拒绝、名字不动；自己换大小写、原样再存都行。
#[tokio::test]
async fn renaming_a_bot_to_a_taken_name_is_refused() {
    let gateway = start().await;
    for name in ["Scout", "Shelf"] {
        let (status, body) = gateway.post_json("/v1/bots", json!({"name": name})).await;
        assert_eq!(status, 200, "{body}");
    }
    let (_, list) = gateway.get_json("/v1/bots").await;
    let scout = list["bots"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["name"] == "Scout")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let path = format!("/v1/bots/{scout}");
    let (status, body) = put_json(&gateway, &path, json!({"name": "shelf"})).await;
    assert_eq!(status, 409, "{body}");
    assert!(
        body.to_string().contains("已经有叫「shelf」的 bot"),
        "{body}"
    );
    for name in ["SCOUT", "SCOUT"] {
        let (status, body) = put_json(&gateway, &path, json!({"name": name})).await;
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["name"], "SCOUT");
    }
}

/// 改名之后，进行中的对话下一轮就知道：系统提示一个字节都不换，新名字补在输入后面，同一个名字只补一次。
#[tokio::test]
async fn a_rename_reaches_a_running_conversation_without_touching_its_system_prompt() {
    let llm = FakeLlm::finisher("好");
    let home = Home::with_config(&config_toml(""));
    let gateway = home.start(llm.clone()).await;
    let session = gateway.open_session().await;
    let rename = |name: &'static str| {
        let gateway = &gateway;
        async move {
            let path = format!("/v1/bots/{DEFAULT_BOT_ID}");
            let (status, body) = gateway
                .request(reqwest::Method::PUT, &path, Some(json!({ "name": name })))
                .await;
            assert_eq!(status, 200, "{body}");
        }
    };
    let ask = |key: &'static str| {
        let (gateway, session) = (&gateway, &session);
        async move {
            let run = gateway.submit(session, key, "在吗").await.run;
            gateway.wait_terminal(&run).await;
            let core = gateway.state().core().expect("Durable 模式");
            let branch = core.session(session.as_str()).await.unwrap().current_branch;
            let view = core.engine.context(branch, None).await.unwrap();
            let told: Vec<String> = (view.messages.iter())
                .filter_map(|message| match message {
                    Message::User(user) => match &user.content {
                        Content::Text(text) if text.starts_with(NAME_UPDATE_HEAD) => {
                            Some(text.clone())
                        }
                        _ => None,
                    },
                    _ => None,
                })
                .collect();
            told
        }
    };
    let prompt = |index: usize| llm.requests.lock().unwrap()[index].system_prompt.clone();

    assert!(ask("name-1").await.is_empty());
    assert!(prompt(0).starts_with("你是 Komo Bot，"), "{}", prompt(0));

    rename("小管家").await;
    let told = ask("name-2").await;
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(told[0].contains("你现在叫 小管家"), "{told:?}");
    assert_eq!(prompt(1), prompt(0), "系统提示不换");
    assert_eq!(ask("name-3").await.len(), 1, "同一个名字不再补");

    rename("Komo").await;
    let told = ask("name-4").await;
    assert_eq!(told.len(), 2, "{told:?}");
    assert!(
        told[1].contains("你现在叫 Komo。"),
        "填什么就叫什么：{told:?}"
    );

    rename("assistant").await;
    let told = ask("name-5").await;
    assert_eq!(told.len(), 3, "改回去也要说：{told:?}");
    assert!(told[2].contains("你现在叫 Komo Bot"), "{told:?}");
    gateway.stop().await;
}

/// 没设过时只有默认 bot 置顶；两边都能改，写进各自的 `bot.toml`。
#[tokio::test]
async fn only_the_default_bot_is_pinned_until_someone_changes_it() {
    let gateway = start().await;
    let (_, created) = gateway
        .post_json("/v1/bots", json!({"name": "Code Helper"}))
        .await;
    let bot_id = created["id"].as_str().unwrap().to_owned();
    let pinned = |list: &Value, id: &str| {
        list["bots"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == id)
            .unwrap()["pinned"]
            .clone()
    };
    let (_, list) = gateway.get_json("/v1/bots").await;
    assert_eq!(pinned(&list, DEFAULT_BOT_ID), true);
    assert_eq!(pinned(&list, &bot_id), false);

    for (id, next) in [(DEFAULT_BOT_ID, false), (bot_id.as_str(), true)] {
        let (status, body) =
            put_json(&gateway, &format!("/v1/bots/{id}"), json!({"pinned": next})).await;
        assert_eq!(status, 200, "{body}");
        let (_, list) = gateway.get_json("/v1/bots").await;
        assert_eq!(pinned(&list, id), next);
    }
    let raw = std::fs::read_to_string(gateway.home.join("bots/code-helper/bot.toml")).unwrap();
    assert!(raw.contains("pinned = true"), "{raw}");
}

#[tokio::test]
async fn renaming_keeps_uuid_and_directory_and_clearing_drops_default_keys() {
    let gateway = start().await;
    let (status, created) = gateway
        .post_json("/v1/bots", json!({"name": "Code Helper"}))
        .await;
    assert_eq!(status, 200, "{created}");
    let bot_id = created["id"].as_str().unwrap().to_owned();
    let dir_path = gateway.home.join("bots/code-helper");
    assert!(dir_path.join("bot.toml").is_file());

    // 写入 SOUL 验证目录没搬家。
    let (status, _) = put_json(
        &gateway,
        &format!("/v1/bots/{bot_id}/documents/SOUL.md"),
        json!({"text": "代码助手。\n"}),
    )
    .await;
    assert_eq!(status, 200);

    // 改名 + 设 avatar / model / effort / sandbox。
    let (status, body) = put_json(
        &gateway,
        &format!("/v1/bots/{bot_id}"),
        json!({
            "name": "全新 名字",
            "avatar": "🦊",
            "model": "job",
            "sandbox": "workspace-write"
        }),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["id"], bot_id);
    assert_eq!(body["name"], "全新 名字");
    assert_eq!(body["avatar"], "🦊");
    assert_eq!(body["model"], "job");
    assert_eq!(body["sandbox"], "workspace-write");
    assert_eq!(body["tidy_up"], true);
    assert_eq!(body["look_around_enabled"], true);

    // 目录与 uuid 不因改名变化，SOUL 仍是那一份，投影仍在原目录。
    assert!(dir_path.join("bot.toml").is_file());
    assert_eq!(
        gateway.state().bot_files(&bot_id).read_soul(),
        "代码助手。\n"
    );
    assert!(
        std::fs::read_to_string(dir_path.join("SOUL.md"))
            .unwrap()
            .ends_with("\n代码助手。\n")
    );

    // model 必填，给空串报错。
    let (status, _) = put_json(
        &gateway,
        &format!("/v1/bots/{bot_id}"),
        json!({"model": ""}),
    )
    .await;
    assert_eq!(status, 400);

    // 把可选键改回默认值后，bot.toml 里只留 id / name / model。
    let (status, body) = put_json(
        &gateway,
        &format!("/v1/bots/{bot_id}"),
        json!({"avatar": "", "sandbox": "full"}),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["avatar"], Value::Null);
    assert_eq!(body["sandbox"], "full");
    let raw = std::fs::read_to_string(dir_path.join("bot.toml")).unwrap();
    assert!(raw.contains(&format!("id = \"{bot_id}\"")), "{raw}");
    assert!(raw.contains("name = \"全新 名字\""), "{raw}");
    assert!(raw.contains("model = \"job\""), "{raw}");
    assert!(!raw.contains("avatar"), "{raw}");
    assert!(!raw.contains("instructions"), "{raw}");
    assert!(!raw.contains("sandbox"), "{raw}");

    let (status, _) = put_json(&gateway, "/v1/bots/ghost", json!({"name": "x"})).await;
    assert_eq!(status, 404);
    let (status, _) = gateway.get_json("/v1/bots/ghost/documents").await;
    assert_eq!(status, 404);
}

#[tokio::test]
async fn soul_is_written_whole_and_a_secret_is_refused() {
    let gateway = start().await;
    let soul_url = format!("/v1/bots/{DEFAULT_BOT_ID}/documents/SOUL.md");

    let (status, body) = gateway.get_json(&soul_url).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["content"], "");
    assert_eq!(body["revision"], 0);

    let (status, body) = put_json(&gateway, &soul_url, json!({"text": "我是管家。\n"})).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["content"], "我是管家。\n");
    assert_eq!(body["revision"], 1);
    assert_eq!(files_of(&gateway).read_soul(), "我是管家。\n");

    // 带着旧的 revision 存：409（「它刚改过，看一下再存」），不覆盖。
    let (status, _) = put_json(&gateway, &soul_url, json!({"text": "别的", "expected": 0})).await;
    assert_eq!(status, 409);

    let (status, _) = put_json(
        &gateway,
        &soul_url,
        json!({"text": "token sk-abcdefghijklmnopqrstuvwxyz0123456789ABCD"}),
    )
    .await;
    assert_eq!(status, 400);
    assert_eq!(files_of(&gateway).read_soul(), "我是管家。\n");
}

/// 网页上逐行改 `MEMORY.md`：删与换的行进 archive，每次是一版；文件是带说明行的投影。
#[tokio::test]
async fn memory_edits_archive_what_they_remove_and_project_the_file() {
    let gateway = start().await;
    let files = files_of(&gateway);
    let memory_url = format!("/v1/bots/{DEFAULT_BOT_ID}/memory");
    let edit = |body: Value| {
        let gateway = &gateway;
        let url = &memory_url;
        async move { gateway.post_json(url, body).await }
    };

    for line in ["2026-11-20 部署在 homelab", "2026-12-01 喜欢简短的回复"] {
        let (status, body) = edit(json!({"op": "add", "text": line})).await;
        assert_eq!(status, 200, "{body}");
    }
    assert_eq!(
        files.read_memory(),
        "- 2026-12-01 喜欢简短的回复\n- 2026-11-20 部署在 homelab\n",
        "新的在前"
    );

    let (status, body) = edit(json!({"op": "replace", "line": "- 2026-12-01 喜欢简短的回复", "text": "2026-12-06 喜欢详细的回复"})).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        body["content"],
        "- 2026-12-06 喜欢详细的回复\n- 2026-11-20 部署在 homelab\n"
    );
    assert_eq!(body["limit"], 4096);

    let (status, body) = edit(json!({"op": "forget", "line": "- 2026-11-20 部署在 homelab"})).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["content"], "- 2026-12-06 喜欢详细的回复\n");

    let archive = files.read_archive();
    assert!(
        archive.contains("replace] - 2026-12-01 喜欢简短的回复"),
        "{archive}"
    );
    assert!(
        archive.contains("forget] - 2026-11-20 部署在 homelab"),
        "{archive}"
    );
    assert_eq!(files.revision("MEMORY.md"), 4);
    let projected = std::fs::read_to_string(files.memory_path()).unwrap();
    assert_eq!(
        projected,
        format!("{PROJECTION_HEADER}\n- 2026-12-06 喜欢详细的回复\n")
    );

    // 行已经不在（刚被 bot 自己改过）：409，文档不动；密钥、空行、跨行：400。
    let (status, _) = edit(json!({"op": "forget", "line": "- 2026-11-20 部署在 homelab"})).await;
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
    assert_eq!(files.read_memory(), "- 2026-12-06 喜欢详细的回复\n");
    assert_eq!(files.revision("MEMORY.md"), 4);
}

/// `memory` 工具底下的几个动作（不带会话 = 用户）。
#[tokio::test]
async fn memory_edits_and_reads_go_to_the_documents_as_the_owner() {
    let gateway = start().await;
    let edit = async |op: Value| memory_edit(&gateway, json!({"op": op})).await;

    let (status, body) = edit(json!({"kind": "add", "text": "2026-12-01 用 pnpm"})).await;
    assert_eq!(status, 200, "{body}");
    assert!(
        body["text"]
            .as_str()
            .unwrap()
            .contains("- 2026-12-01 用 pnpm"),
        "{body}"
    );
    let (status, body) = edit(json!({"kind": "add", "text": "- 2026-12-01 用 pnpm"})).await;
    assert_eq!(status, 200, "{body}");
    assert!(body["text"].as_str().unwrap().contains("已经有"), "{body}");

    let (status, body) =
        edit(json!({"kind": "write", "topic": "tooling", "text": "# 工具\n- 用 uv\n"})).await;
    assert_eq!(status, 200, "{body}");
    let (status, body) = edit(json!({"kind": "write", "topic": "archive", "text": "x"})).await;
    assert_eq!(status, 400, "{body}");

    let (status, body) = edit(json!({"kind": "soul", "text": "我是管家。"})).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(files_of(&gateway).read_soul(), "我是管家。\n");

    let (status, body) = memory_read(&gateway, json!({})).await;
    assert_eq!(status, 200, "{body}");
    let listing = body["text"].as_str().unwrap();
    assert!(listing.contains("- 2026-12-01 用 pnpm"), "{listing}");
    assert!(listing.contains("tooling"), "{listing}");
    let (status, body) = memory_read(&gateway, json!({"topic": "tooling"})).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["text"], "# 工具\n- 用 uv\n");
    let (status, _) = memory_read(&gateway, json!({"topic": "nope"})).await;
    assert_eq!(status, 400);

    // apply：几行一次做完，一条不成就都不做。
    let (status, body) = edit(json!({"kind": "apply", "ops": [
        {"add": "用户在上海 · until: 2099-01-01"},
        {"forget": "- 没有这一行"}
    ]}))
    .await;
    assert_eq!(status, 400, "{body}");
    let (status, body) = edit(json!({"kind": "apply", "ops": [
        {"replace": ["- 2026-12-01 用 pnpm", "用 bun"]},
        {"add": "喜欢茶"}
    ]}))
    .await;
    assert_eq!(status, 200, "{body}");
    let memory = files_of(&gateway).read_memory();
    assert!(
        memory.contains("用 bun") && memory.contains("喜欢茶") && !memory.contains("pnpm"),
        "{memory}"
    );
}

/// 共享记忆（「关于用户」）：工具带 `shared` 与 `/v1/shared/…` 改的是同一份，各 bot 的不受影响。
#[tokio::test]
async fn shared_memory_is_one_document_for_every_bot() {
    let gateway = start().await;
    let (status, body) = memory_edit(
        &gateway,
        json!({"op": {"kind": "add", "text": "用户叫 Yi"}, "shared": true}),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert!(body["text"].as_str().unwrap().contains("共享"), "{body}");
    assert_eq!(
        gateway.state().shared_files().read_memory().lines().count(),
        1
    );
    assert_eq!(files_of(&gateway).read_memory(), "");

    let (status, body) = memory_edit(
        &gateway,
        json!({"op": {"kind": "write", "topic": "x", "text": "y"}, "shared": true}),
    )
    .await;
    assert_eq!(status, 400, "共享记忆没有主题：{body}");

    let (status, body) = gateway.get_json("/v1/shared/documents/MEMORY.md").await;
    assert_eq!(status, 200, "{body}");
    assert!(body["content"].as_str().unwrap().contains("用户叫 Yi"));
    assert_eq!(body["limit"], 2048);
    let line = body["content"].as_str().unwrap().trim().to_owned();

    let (status, body) = gateway
        .post_json("/v1/shared/memory", json!({"op": "forget", "line": line}))
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["content"], "");
    let (status, body) = memory_read(&gateway, json!({"shared": true, "archive": true})).await;
    assert_eq!(status, 200, "{body}");
    assert!(
        body["text"].as_str().unwrap().contains("用户叫 Yi"),
        "{body}"
    );
    assert!(
        std::fs::read_to_string(gateway.home.join("shared/MEMORY.md"))
            .unwrap()
            .starts_with(PROJECTION_HEADER)
    );
}

/// 文档清单、修订历史、读历史版、恢复某一版。
#[tokio::test]
async fn documents_list_their_history_and_an_old_version_can_be_restored() {
    let gateway = start().await;
    let base = format!("/v1/bots/{DEFAULT_BOT_ID}");
    for line in ["用 pnpm", "用 bun"] {
        let (status, body) = gateway
            .post_json(
                &format!("{base}/memory"),
                json!({"op": "add", "text": line}),
            )
            .await;
        assert_eq!(status, 200, "{body}");
    }
    let (status, body) = gateway.get_json(&format!("{base}/documents")).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["documents"][0]["path"], "MEMORY.md");
    assert_eq!(body["documents"][0]["revision"], 2);

    let (status, body) = gateway
        .get_json(&format!("{base}/documents/MEMORY.md/revisions"))
        .await;
    assert_eq!(status, 200, "{body}");
    let revisions = body["revisions"].as_array().unwrap();
    assert_eq!(revisions.len(), 2);
    assert_eq!(revisions[0]["revision"], 2);
    assert_eq!(revisions[0]["author"], "owner");

    let (status, body) = gateway
        .get_json(&format!("{base}/documents/MEMORY.md?revision=1"))
        .await;
    assert_eq!(status, 200, "{body}");
    assert!(!body["content"].as_str().unwrap().contains("bun"), "{body}");

    let (status, body) = gateway
        .post_json(
            &format!("{base}/documents/MEMORY.md/restore"),
            json!({"revision": 1, "expected": 2}),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["revision"], 3);
    assert!(!files_of(&gateway).read_memory().contains("bun"));

    let (status, body) = gateway
        .post_json(
            &format!("{base}/documents/MEMORY.md/restore"),
            json!({"revision": 1, "expected": 2}),
        )
        .await;
    assert_eq!(status, 409, "{body}");

    let (status, body) = put_json(
        &gateway,
        &format!("{base}/documents/memory/tooling.md"),
        json!({"text": "# 工具\n- 用 uv\n"}),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let (status, _) = put_json(
        &gateway,
        &format!("{base}/documents/memory/archive.md"),
        json!({"text": "x"}),
    )
    .await;
    assert_eq!(status, 400, "archive 不能整份写");
    let (status, body) = gateway
        .get_json(&format!("{base}/documents/memory/tooling.md"))
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["content"], "# 工具\n- 用 uv\n");
}

#[tokio::test]
async fn the_activity_of_a_bot_holds_only_what_belongs_to_it() {
    let gateway = start().await;
    let (status, created) = gateway
        .post_json("/v1/bots", json!({"name": "ledger"}))
        .await;
    assert_eq!(status, 200, "{created}");
    let ledger_id = created["id"].as_str().unwrap().to_owned();

    let (status, mine) = gateway
        .get_json(&format!("/v1/bots/{DEFAULT_BOT_ID}/activity"))
        .await;
    assert_eq!(status, 200, "{mine}");
    for key in ["asks", "interventions", "workers"] {
        assert_eq!(mine[key], json!([]), "{key}");
    }
    // 内置的 Tidy-up 与主动看看按 bot uuid 各算各的。
    let ids = |activity: &Value| -> Vec<String> {
        activity["automations"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| a["id"].as_str().unwrap().to_owned())
            .collect()
    };
    let (_, theirs) = gateway
        .get_json(&format!("/v1/bots/{ledger_id}/activity"))
        .await;
    assert!(
        ids(&mine).contains(&format!("tidy-up:{DEFAULT_BOT_ID}")),
        "{mine}"
    );
    assert!(
        !ids(&mine).contains(&format!("tidy-up:{ledger_id}")),
        "{mine}"
    );
    assert!(
        ids(&theirs).contains(&format!("tidy-up:{ledger_id}")),
        "{theirs}"
    );
    assert!(
        !ids(&theirs).contains(&format!("tidy-up:{DEFAULT_BOT_ID}")),
        "{theirs}"
    );
    // 清单接口本身就带归属（`bot`），网页按它分组，不用再按 bot 逐个拉活动。
    let (status, list) = gateway.get_json("/v1/automations").await;
    assert_eq!(status, 200, "{list}");
    let owner_of = |id: &str| {
        list["automations"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["id"] == id)
            .unwrap_or_else(|| panic!("清单里没有 {id}：{list}"))["bot"]
            .clone()
    };
    assert_eq!(
        owner_of(&format!("tidy-up:{DEFAULT_BOT_ID}")),
        DEFAULT_BOT_ID
    );
    assert_eq!(
        owner_of(&format!("tidy-up:{ledger_id}")),
        ledger_id.as_str()
    );
    assert!(
        !ids(&theirs)
            .iter()
            .any(|id| id.starts_with(&format!("look-around:{DEFAULT_BOT_ID}"))),
        "{theirs}"
    );

    let (status, _) = gateway.get_json("/v1/bots/ghost/activity").await;
    assert_eq!(status, 404);
}

/// 资料页上暂停的定时还列着、没有下一次，继续之后重新排上；只响一次的和内置的不能暂停。
#[tokio::test]
async fn a_schedule_can_be_paused_and_resumed_from_the_bot_page() {
    let gateway = start().await;
    let (status, created) = gateway
        .post_json(
            "/v1/automations",
            json!({"request_key": "k1", "every": "1h", "title": "巡检", "prompt": "看一眼"}),
        )
        .await;
    assert_eq!(status, 200, "{created}");
    let id = created["handle"].as_str().unwrap().to_owned();
    let path = format!("/v1/automations/{id}");
    let row = async || {
        let (_, activity) = gateway
            .get_json(&format!("/v1/bots/{DEFAULT_BOT_ID}/activity"))
            .await;
        let rows = activity["automations"].as_array().unwrap().clone();
        rows.into_iter().find(|row| row["id"] == id.as_str())
    };
    assert_eq!(row().await.unwrap()["state"], "active");

    let (status, paused) = put_json(&gateway, &path, json!({"enabled": false})).await;
    assert_eq!(status, 200, "{paused}");
    let paused = row().await.expect("暂停的还列着");
    assert_eq!(paused["state"], "paused");
    assert!(paused.get("next").is_none(), "{paused}");

    let (status, _) = put_json(&gateway, &path, json!({"enabled": true})).await;
    assert_eq!(status, 200);
    let resumed = row().await.unwrap();
    assert_eq!(resumed["state"], "active");
    assert!(resumed["next"].is_string(), "{resumed}");

    let builtin = format!("/v1/automations/tidy-up:{DEFAULT_BOT_ID}");
    let (status, refused) = put_json(&gateway, &builtin, json!({"enabled": false})).await;
    assert!((400..500).contains(&status), "{status} {refused}");
}

/// 一个 bot 的 Run 里 `item ask` 了：这个 bot 读成「等你回答」、排到最前，导航上的数字加一；答复之后恢复。
/// 提问归哪个 bot 由发起它的会话定（这里是 ledger 的主会话，不是默认的 assistant）。
#[tokio::test]
async fn an_open_question_makes_the_asking_bot_wait_for_you_and_sorts_it_first() {
    const LEDGER_ID: &str = "019a0000-0000-7000-8000-000000000002";
    let config = config_toml("");
    let home = Home::with_config(&config);
    write_bot(
        home.path(),
        "ledger",
        LEDGER_ID,
        "ledger",
        "main",
        "tools = [\"gate\"]\n",
    );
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
        .find(|bot| bot["id"] == LEDGER_ID)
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
    let request = json!({
        "session": ledger, "run": run, "request_key": "q-1",
        "question": "要不要现在回滚？", "options": ["A. 回滚", "B. 观察"], "recommend": "B. 观察",
    });
    let (status, asked) = outcome(
        gateway
            .state()
            .item_ops()
            .ask(
                ItemId::from_raw(&item),
                serde_json::from_value(request).unwrap(),
            )
            .await,
    );
    assert_eq!(status, 200, "{asked}");

    let (_, list) = gateway.get_json("/v1/bots").await;
    let order: Vec<&str> = list["bots"]
        .as_array()
        .unwrap()
        .iter()
        .map(|bot| bot["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        order,
        [LEDGER_ID, DEFAULT_BOT_ID],
        "等你回答的排前面：{list}"
    );
    assert_eq!(list["bots"][0]["status"], "asking");
    assert_eq!(list["bots"][0]["asks"], 1);
    assert_eq!(list["bots"][1]["status"], "idle");
    assert_eq!(list["waiting_count"], 1);

    let (_, mine) = gateway
        .get_json(&format!("/v1/bots/{LEDGER_ID}/activity"))
        .await;
    assert_eq!(mine["asks"].as_array().unwrap().len(), 1, "{mine}");
    assert_eq!(mine["asks"][0]["question"]["body"], "要不要现在回滚？");
    let (_, other) = gateway
        .get_json(&format!("/v1/bots/{DEFAULT_BOT_ID}/activity"))
        .await;
    assert_eq!(other["asks"], json!([]), "别的 bot 的面板里没有它：{other}");

    // 答复（用户这一侧）之后不再等你。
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

#[tokio::test]
async fn startup_migration_rewrites_config_files_dbs_and_hindsight_idempotently() {
    use async_trait::async_trait;
    use jiff::Timestamp;
    use komo_gateway::service::test_support::{Backend, BackendError, Fact, Page, Retain, Scopes};
    use komo_kernel::cron::{
        CronFiring, CronJob, FiringStatus, JobStatus, NotifyPolicy, OverlapPolicy, TimeZone,
        Trigger,
    };
    use komo_kernel::durable::storage::{DocumentCreate, SessionQuery};
    use komo_kernel::durable::{
        ConversationRecord, DocumentAddress, DocumentId, DocumentScope, SessionKind, SessionRecord,
        Storage, StorageWrite,
    };
    use komo_kernel::traits::{CronRepo, SuggestionRepo};
    use komo_kernel::types::ids::{CronJobId, SessionId};
    use komo_store::durable::TursoStorage;
    use komo_store::{Db, TursoAutomationRepo, TursoSuggestionRepo};
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct MockMemory {
        rewrites: Mutex<Vec<(String, String)>>,
    }

    #[async_trait]
    impl Backend for MockMemory {
        fn name(&self) -> &str {
            "mock"
        }
        async fn recall(&self, _: &str, _: &Scopes, _: u32) -> Result<Vec<Fact>, BackendError> {
            Ok(vec![])
        }
        async fn retain(&self, _: &Retain<'_>) -> Result<(), BackendError> {
            Ok(())
        }
        async fn list(&self, _: &str, _: u32, _: u32) -> Result<Page, BackendError> {
            Ok(Page::default())
        }
        async fn rewrite_tag(&self, old: &str, new: &str) -> Result<usize, BackendError> {
            self.rewrites
                .lock()
                .unwrap()
                .push((old.to_owned(), new.to_owned()));
            Ok(if old.ends_with(":assistant") { 3 } else { 0 })
        }
    }

    let tmp = tempfile::tempdir().unwrap();
    let home_path = tmp.path().to_path_buf();

    let legacy_cfg = r#"default_agent = "assistant"

[models]
default = "job"
main = "main"

[model.main]
type = "completion"
api_backend = "responses"
base_url = "https://llm.example.com/v1"
model = "gpt-test"
api_key_env = "KOMO_LLM_API_KEY"

[model.job]
type = "completion"
api_backend = "responses"
base_url = "https://jobs.example.com/v1"
model = "job-model"
api_key_env = "KOMO_LLM_API_KEY"

[execution]
call_timeout_secs = 42
max_cost_usd = 5.0
daily_cost_usd = 10.0

[memory]
enabled = false

[agents.assistant]
instructions = "老管家指令"

[agents.research]
model = "job"
sandbox = "read-only"
tidy_up = false
"#;
    std::fs::write(home_path.join("config.toml"), legacy_cfg).unwrap();
    std::fs::write(home_path.join(".env"), "KOMO_LLM_API_KEY=test-key\n").unwrap();
    std::fs::create_dir_all(home_path.join("agents/assistant/memory")).unwrap();
    std::fs::create_dir_all(home_path.join("agents/research/memory")).unwrap();
    std::fs::write(home_path.join("agents/assistant/SOUL.md"), "SOUL-A").unwrap();
    std::fs::write(home_path.join("agents/assistant/MEMORY.md"), "MEM-A").unwrap();
    std::fs::write(
        home_path.join("agents/assistant/memory/.tidy-up.json"),
        "{\"failures\":1}",
    )
    .unwrap();
    std::fs::write(home_path.join("agents/research/memory/topic.md"), "T").unwrap();

    // Seed durable.db with session, komo.agent doc, and retired komo.agent_cost doc.
    let conv_id = komo_kernel::durable::ConversationId::from(2);
    let cost_addr = DocumentAddress {
        kind: "komo.agent_cost".into(),
        scope: DocumentScope::Session,
        key: Some("assistant:2026-12-01".into()),
    };
    {
        let storage = TursoStorage::open(&home_path).await.unwrap();
        let mut session = SessionRecord::new("s-legacy", conv_id);
        session.kind = SessionKind::Cron;
        session.agent = Some("assistant".into());
        session.source = Some("cron:look-around:assistant".into());
        storage
            .commit(&[
                StorageWrite::Conversation(
                    ConversationRecord::root(conv_id).in_session("s-legacy"),
                ),
                StorageWrite::Session(session),
                StorageWrite::DocumentCreate(DocumentCreate {
                    id: DocumentId::from(10),
                    address: DocumentAddress {
                        kind: "komo.agent".into(),
                        scope: DocumentScope::Conversation {
                            conversation: conv_id,
                        },
                        key: None,
                    },
                    version: 1,
                    value: json!({ "agent": "assistant" }),
                }),
                StorageWrite::DocumentCreate(DocumentCreate {
                    id: DocumentId::from(11),
                    address: cost_addr.clone(),
                    version: 1,
                    value: json!({ "spentUsd": 1.25 }),
                }),
            ])
            .await
            .unwrap();
        storage.close().await.unwrap();
    }

    // Seed aux.db with look-around:assistant automation, cron firing, and suggestion.
    let now = Timestamp::now();
    {
        let db = Db::connect(&home_path.join("aux.db")).await.unwrap();
        let cron_repo = TursoAutomationRepo::new(db.clone());
        cron_repo
            .put(CronJob {
                id: CronJobId::from_raw("look-around:assistant"),
                name: "主动看看".into(),
                item: None,
                once: false,
                until: None,
                wake: None,
                bot: None,
                version: 1,
                trigger: Trigger::Cron {
                    expr: "0 9,18 * * *".into(),
                    tz: TimeZone::utc(),
                },
                prompt: "look around".into(),
                command: None,
                precheck: None,
                workdir: None,
                overlap: OverlapPolicy::Skip,
                model: None,
                effort: None,
                skills: vec![],
                max_rounds: None,
                notify: NotifyPolicy::Never,
                status: JobStatus::Active,
                next_run_at: Some(now),
                last_error: None,
            })
            .await
            .unwrap();
        cron_repo
            .claim_firing(CronFiring {
                job: CronJobId::from_raw("look-around:assistant"),
                job_version: 1,
                scheduled_at: now,
                prompt: "prompt".into(),
                session: Some(SessionId::from_raw("s-legacy")),
                run: None,
                status: FiringStatus::Queued,
                error: None,
            })
            .await
            .unwrap();
        let sug_repo = TursoSuggestionRepo::new(db.clone());
        sug_repo
            .add(
                "sug-rk-1",
                "assistant",
                "run-1",
                "标题",
                "原因",
                "问题",
                None,
                None,
                3,
                now,
            )
            .await
            .unwrap();
        drop(cron_repo);
        drop(sug_repo);
        drop(db);
    }

    let mock_memory = Arc::new(MockMemory::default());
    let mut first = GatewayBuilder::new(legacy_cfg)
        .at(&home_path)
        .fake_llm(FakeLlm::finisher("好"))
        .memory_backend(Arc::clone(&mock_memory) as Arc<dyn Backend>)
        .start()
        .await;

    // 1. 备份与目录
    let backups: Vec<_> = std::fs::read_dir(home_path.join("backups"))
        .unwrap()
        .filter_map(|e| e.ok())
        .collect();
    assert_eq!(backups.len(), 1, "只应建立一次备份");
    let backup_dir = backups[0].path();
    assert!(backup_dir.join("config.toml").is_file());
    assert!(backup_dir.join("durable.db").is_file());
    assert!(backup_dir.join("aux.db").is_file());
    assert!(!home_path.join("agents").exists());

    // 2. 新 bot.toml 与 config.toml 清理
    let (_, bots) = first.get_json("/v1/bots").await;
    let bot_arr = bots["bots"].as_array().unwrap();
    assert_eq!(bot_arr.len(), 2, "{bots}");
    let assistant_id = bot_arr.iter().find(|b| b["name"] == "assistant").unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let research_id = bot_arr.iter().find(|b| b["name"] == "research").unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let cfg_after = std::fs::read_to_string(home_path.join("config.toml")).unwrap();
    assert!(
        cfg_after.contains(&format!("default_bot = \"{assistant_id}\"")),
        "{cfg_after}"
    );
    assert!(!cfg_after.contains("default_agent"));
    assert!(!cfg_after.contains("[agents"));
    assert!(!cfg_after.contains("[models]"));
    assert!(!cfg_after.contains("max_cost_usd"));
    assert!(!cfg_after.contains("daily_cost_usd"));
    assert!(cfg_after.contains("call_timeout_secs = 42"));

    let assistant_toml =
        std::fs::read_to_string(home_path.join("bots/assistant/bot.toml")).unwrap();
    assert!(assistant_toml.contains(&format!("id = \"{assistant_id}\"")));
    assert!(assistant_toml.contains("model = \"main\""));
    assert!(!assistant_toml.contains("instructions"));
    assert!(!assistant_toml.contains("sandbox"));
    assert!(!assistant_toml.contains("tidy_up"));

    // 改成 bot 目录之后，文件又被导进库（`docs/memory-redesign.md` §11），目录里是投影。
    assert_eq!(
        first.state().bot_files(&assistant_id).read_soul(),
        "SOUL-A\n\n<!-- 来自原 instructions -->\n老管家指令\n"
    );
    assert_eq!(
        first
            .state()
            .bot_files(&research_id)
            .topic("topic")
            .as_deref(),
        Some("T")
    );
    assert!(home_path.join("bots/assistant/SOUL.md").is_file());

    // 3. durable.db 引用全部改写，agent_cost 已退役
    let core = first.state().core().unwrap();
    let session_row = core.storage.session("s-legacy").await.unwrap().unwrap();
    assert_eq!(session_row.agent.as_deref(), Some(assistant_id.as_str()));
    assert_eq!(
        session_row.source.as_deref(),
        Some(format!("cron:look-around:{assistant_id}").as_str())
    );
    let agent_doc_val = core
        .storage
        .find_document(&DocumentAddress {
            kind: "komo.agent".into(),
            scope: DocumentScope::Conversation {
                conversation: conv_id,
            },
            key: None,
        })
        .await
        .unwrap()
        .unwrap();
    assert_eq!(agent_doc_val.value["agent"], assistant_id);
    assert!(
        core.storage
            .find_document(&cost_addr)
            .await
            .unwrap()
            .is_none(),
        "komo.agent_cost 应退役"
    );

    // 4. aux.db + Hindsight 标签改写
    let (_, automations) = first.get_json("/v1/automations").await;
    assert!(
        automations["automations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a["id"] == format!("look-around:{assistant_id}")),
        "{automations}"
    );
    let firings = first
        .state()
        .cron
        .firings(
            &CronJobId::from_raw(format!("look-around:{assistant_id}")),
            10,
        )
        .await
        .unwrap();
    assert_eq!(firings.len(), 1);
    let (_, sug_resp) = first.get_json("/v1/suggestions").await;
    let sug = &sug_resp["suggestions"].as_array().unwrap()[0];
    assert_eq!(sug["agent"], assistant_id);

    let rewrites = mock_memory.rewrites.lock().unwrap().clone();
    assert!(rewrites.contains(&(
        "scope:agent:assistant".into(),
        format!("scope:agent:{assistant_id}")
    )));
    assert!(rewrites.contains(&(
        "scope:agent:research".into(),
        format!("scope:agent:{research_id}")
    )));
    assert!(!home_path.join("runtime/bot-migration.json").exists());

    first.stop().await;

    // 5. 第二次启动幂等：不重建备份、不再调 Hindsight、配置和 bot UUID 原样保留。
    mock_memory.rewrites.lock().unwrap().clear();
    let cfg_disk = std::fs::read_to_string(home_path.join("config.toml")).unwrap();
    let mut second = GatewayBuilder::new(&cfg_disk)
        .at(&home_path)
        .fake_llm(FakeLlm::finisher("好"))
        .memory_backend(Arc::clone(&mock_memory) as Arc<dyn Backend>)
        .start()
        .await;
    let backups_after: Vec<_> = std::fs::read_dir(home_path.join("backups"))
        .unwrap()
        .filter_map(|e| e.ok())
        .collect();
    assert_eq!(backups_after.len(), 1, "幂等重跑不得新建备份");
    assert!(mock_memory.rewrites.lock().unwrap().is_empty());
    let (_, bots_2) = second.get_json("/v1/bots").await;
    assert_eq!(
        bots_2["bots"]
            .as_array()
            .unwrap()
            .iter()
            .find(|b| b["name"] == "assistant")
            .unwrap()["id"],
        assistant_id
    );
    let sessions = second
        .state()
        .core()
        .unwrap()
        .storage
        .scan_sessions(&SessionQuery::default(), 20, None)
        .await
        .unwrap();
    assert!(
        sessions
            .items
            .iter()
            .any(|s| s.id == "s-legacy" && s.agent.as_deref() == Some(assistant_id.as_str()))
    );
    second.stop().await;
}

/// 每轮的记忆回执：一个会话里按 Run 分组，`MEMORY.md` 按行给加 / 改 / 忘；撤销一条存成新的一版。
#[tokio::test]
async fn a_session_reports_the_memory_each_run_changed_and_one_line_can_be_reverted() {
    use komo_kernel::types::bot_doc::{DocAuthor, DocChange};
    let gateway = start().await;
    let files = files_of(&gateway);
    let in_run = |run: &str| {
        let mut change = DocChange::new(DocAuthor::Model, "记一行");
        change.session = Some("sess-1".into());
        change.run = Some(run.into());
        change
    };
    let day = jiff::civil::date(2026, 12, 9);
    let now = jiff::Timestamp::now();
    files
        .add_memory_line("用 pnpm", day, in_run("run-1"), now)
        .await
        .unwrap();
    files
        .replace_memory_line(
            "- 2026-12-09 用 pnpm",
            "用 bun",
            day,
            in_run("run-2"),
            now + std::time::Duration::from_millis(5),
        )
        .await
        .unwrap();

    let (status, body) = gateway.get_json("/v1/sessions/sess-1/memory-changes").await;
    assert_eq!(status, 200, "{body}");
    let runs = body["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 2, "{body}");
    assert_eq!(runs[0]["run"], "run-1");
    assert_eq!(
        runs[0]["documents"][0]["lines"],
        json!([{"new": "- 2026-12-09 用 pnpm"}])
    );
    let second = &runs[1]["documents"][0];
    assert_eq!(
        second["lines"],
        json!([{"old": "- 2026-12-09 用 pnpm", "new": "- 2026-12-09 用 bun"}])
    );
    assert_eq!(second["path"], "MEMORY.md");

    let (status, body) = gateway
        .post_json(
            &format!("/v1/bots/{DEFAULT_BOT_ID}/memory"),
            json!({"op": "revert", "remove": "- 2026-12-09 用 bun", "restore": "- 2026-12-09 用 pnpm", "expected": second["revision"]}),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["content"], "- 2026-12-09 用 pnpm\n");
    let (status, _) = gateway
        .post_json(
            &format!("/v1/bots/{DEFAULT_BOT_ID}/memory"),
            json!({"op": "revert", "remove": "- 2026-12-09 用 pnpm", "expected": second["revision"]}),
        )
        .await;
    assert_eq!(status, 409, "撤销之后又改过：带旧 revision 的撤销被拒");
}

/// 删 bot 是软删：目录改名成 `.deleted-…` 不再加载，名下会话逻辑删除；默认 bot 与还有在跑工作的 bot 不让删。
#[tokio::test]
async fn deleting_a_bot_moves_its_directory_aside_and_closes_its_sessions() {
    const LEDGER_ID: &str = "019a0000-0000-7000-8000-000000000002";
    let config = config_toml("");
    let home = Home::with_config(&config);
    write_bot(
        home.path(),
        "ledger",
        LEDGER_ID,
        "ledger",
        "main",
        "tools = [\"gate\"]\n",
    );
    let gate = Gate::new();
    home.install_tools(vec![gate.tool()]);
    let llm = FakeLlm::new(vec![vec![
        call_round(1, "c1", "gate", json!({})),
        text_round(2, "好"),
    ]]);
    let gateway = home.start(llm).await;
    let delete = |id: &str| {
        let path = format!("/v1/bots/{id}");
        let gateway = &gateway;
        async move { gateway.request(reqwest::Method::DELETE, &path, None).await }
    };

    let (status, body) = delete(DEFAULT_BOT_ID).await;
    assert_eq!(status, 409, "{body}");
    let (status, _) = delete("ghost").await;
    assert_eq!(status, 404);

    let (_, list) = gateway.get_json("/v1/bots").await;
    let session = list["bots"]
        .as_array()
        .unwrap()
        .iter()
        .find(|bot| bot["id"] == LEDGER_ID)
        .expect("ledger 在列表里")["session"]
        .as_str()
        .unwrap()
        .to_owned();

    // Run 停在 gate 里：拒绝，目录不动。
    let run = gateway
        .submit(&SessionId::from_raw(&session), "run-1", "跑一下")
        .await
        .run;
    gate.wait_entered(1).await;
    let (status, body) = delete(LEDGER_ID).await;
    assert_eq!(status, 409, "{body}");
    assert!(home.path().join("bots/ledger/bot.toml").exists());
    gate.release();
    wait_run(gateway.state(), &run).await;

    let (status, body) = delete(LEDGER_ID).await;
    assert_eq!(status, 204, "{body}");
    assert!(!home.path().join("bots/ledger").exists());
    let moved: Vec<String> = std::fs::read_dir(home.path().join("bots"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with(".deleted-ledger-"))
        .collect();
    assert_eq!(moved.len(), 1, "{moved:?}");
    assert!(
        home.path()
            .join("bots")
            .join(&moved[0])
            .join("bot.toml")
            .exists()
    );

    let (_, list) = gateway.get_json("/v1/bots").await;
    assert_eq!(ids(&list), [DEFAULT_BOT_ID]);
    let (status, _) = gateway.get_json(&format!("/v1/bots/{LEDGER_ID}")).await;
    assert_eq!(status, 404);
    let record = gateway
        .state()
        .core()
        .unwrap()
        .session(&session)
        .await
        .unwrap();
    assert_eq!(
        record.lifecycle,
        komo_kernel::durable::SessionLifecycle::Deleted
    );
}

mod conversations;

/// 网页上改 `SOUL.md`：主会话里记一条「改了身份说明」（from → to 两版，撤销就是恢复 from），网页不画，也不算最后一句话。
#[tokio::test]
async fn editing_the_soul_on_the_web_leaves_a_receipt_in_the_main_chat() {
    use komo_kernel::events::EventPayload;
    use komo_kernel::types::reply::{ReplyKind, ReplyReceipt};

    let gateway = start().await;
    let soul_url = format!("/v1/bots/{DEFAULT_BOT_ID}/documents/SOUL.md");
    let (status, _) = put_json(&gateway, &soul_url, json!({"text": "我是管家。\n"})).await;
    assert_eq!(status, 200);
    let (status, _) = put_json(
        &gateway,
        &soul_url,
        json!({"text": "我是管家，说话简短。\n", "expected": 1}),
    )
    .await;
    assert_eq!(status, 200);
    // 内容没变的保存不出回执
    let (status, _) = put_json(
        &gateway,
        &soul_url,
        json!({"text": "我是管家，说话简短。\n"}),
    )
    .await;
    assert_eq!(status, 200);

    let home = gateway.home_session().await;
    let receipts: Vec<_> = gateway
        .events(home.as_str())
        .await
        .into_iter()
        .filter_map(|event| match event.payload {
            EventPayload::LineReply(line) if line.kind == Some(ReplyKind::Receipt) => line.receipt,
            _ => None,
        })
        .collect();
    assert_eq!(receipts.len(), 2, "{receipts:?}");
    let ReplyReceipt::Soul { by, documents, .. } = &receipts[1] else {
        panic!("{receipts:?}");
    };
    assert_eq!(by, "owner");
    assert_eq!(
        (documents[0].from_revision, documents[0].to_revision),
        (1, 2)
    );
    let (_, bots) = gateway.get_json("/v1/bots").await;
    assert_eq!(bots["bots"][0]["last_message"], "", "{bots}");

    // 撤销 = 恢复第 1 版，带期望 revision；之后又改过就 409、不动。
    let (status, body) = gateway
        .post_json(
            &format!("{soul_url}/restore"),
            json!({"revision": 1, "expected": 2}),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(files_of(&gateway).read_soul(), "我是管家。\n");
    let (status, _) = gateway
        .post_json(
            &format!("{soul_url}/restore"),
            json!({"revision": 1, "expected": 2}),
        )
        .await;
    assert_eq!(status, 409);
}
