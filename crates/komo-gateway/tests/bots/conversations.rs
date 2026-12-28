//! 三期（`docs/redesign-product.md` §4.1、§4.2、§10）：一个 bot 多条对话（新建、按 bot 列、改名、归档）、
//! 内置模板、空对话的开场白。

use komo_gateway::service::test_support::harness::{
    DEFAULT_BOT_ID, FakeLlm, GatewayBuilder, TestGateway, config_toml,
};
use serde_json::{Value, json};

async fn start_with(llm: std::sync::Arc<FakeLlm>) -> TestGateway {
    GatewayBuilder::new(&config_toml(""))
        .fake_llm(llm)
        .start()
        .await
}

fn chat_ids(list: &Value) -> Vec<String> {
    list["chats"]
        .as_array()
        .unwrap()
        .iter()
        .map(|chat| chat["id"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn a_bot_gets_new_chats_of_its_own_that_can_be_renamed_and_archived() {
    let gateway = start_with(FakeLlm::finisher("好")).await;
    let (status, bot) = gateway.post_json("/v1/bots", json!({"name": "家务"})).await;
    assert_eq!(status, 200, "{bot}");
    let bot_id = bot["id"].as_str().unwrap().to_owned();
    let main = bot["session"].as_str().unwrap().to_owned();

    // 给这个 bot 新建一段对话：会话落在它名下。
    let (status, chat) = gateway
        .post_json("/v1/sessions", json!({"bot": bot_id}))
        .await;
    assert_eq!(status, 200, "{chat}");
    let chat_id = chat["session"].as_str().unwrap().to_owned();
    assert_eq!(chat["kind"], "normal");
    let (status, body) = gateway
        .post_json("/v1/sessions", json!({"bot": "没有这个 bot"}))
        .await;
    assert_eq!(status, 404, "{body}");

    // 按 bot 列：主对话（它的默认对话）打头，再是新的这段；默认 bot 的列表里没有它。
    let (status, list) = gateway.get_json(&format!("/v1/chats?bot={bot_id}")).await;
    assert_eq!(status, 200, "{list}");
    assert_eq!(chat_ids(&list), [main.clone(), chat_id.clone()]);
    assert_eq!(list["chats"][0]["main"], true);
    assert_eq!(list["chats"][1]["main"], false);
    assert_eq!(list["chats"][1]["bot"], bot_id.as_str());
    assert_eq!(list["chats"][1]["title"], "新对话");
    let (_, theirs) = gateway
        .get_json(&format!("/v1/chats?bot={DEFAULT_BOT_ID}"))
        .await;
    assert!(!chat_ids(&theirs).contains(&chat_id), "{theirs}");
    assert_eq!(theirs["chats"][0]["bot"], DEFAULT_BOT_ID);
    // 不带 bot 的老列表照旧（这段支线也在，行上带 bot）。
    let (_, all) = gateway.get_json("/v1/chats").await;
    let row = all["chats"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == chat_id.as_str())
        .expect("老列表里也有")
        .clone();
    assert_eq!(row["bot"], bot_id.as_str());

    // 改名。
    let (status, body) = gateway
        .post_json(
            &format!("/v1/sessions/{chat_id}/name"),
            json!({"name": "换季收纳"}),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    let (_, list) = gateway.get_json(&format!("/v1/chats?bot={bot_id}")).await;
    assert_eq!(list["chats"][1]["title"], "换季收纳");

    // 归档 = 逻辑删除：从列表里拿掉，进这个 bot 的已归档；恢复回来。
    let (status, body) = gateway
        .post_json(&format!("/v1/sessions/{chat_id}/delete"), json!({}))
        .await;
    assert_eq!(status, 200, "{body}");
    let (_, list) = gateway.get_json(&format!("/v1/chats?bot={bot_id}")).await;
    assert_eq!(chat_ids(&list), std::slice::from_ref(&main));
    let (_, archived) = gateway
        .get_json(&format!("/v1/chats?bot={bot_id}&archived=true"))
        .await;
    assert_eq!(chat_ids(&archived), std::slice::from_ref(&chat_id));
    let (_, other) = gateway
        .get_json(&format!("/v1/chats?bot={DEFAULT_BOT_ID}&archived=true"))
        .await;
    assert!(chat_ids(&other).is_empty(), "{other}");
    let (status, body) = gateway
        .post_json(&format!("/v1/sessions/{chat_id}/restore"), json!({}))
        .await;
    assert_eq!(status, 200, "{body}");
    let (_, list) = gateway.get_json(&format!("/v1/chats?bot={bot_id}")).await;
    assert_eq!(chat_ids(&list), [main, chat_id]);

    let (status, body) = gateway.get_json("/v1/chats?bot=nope-nope").await;
    assert_eq!(status, 404, "{body}");
}

#[tokio::test]
async fn a_template_writes_its_soul_and_keeps_the_default_look_around() {
    let gateway = start_with(FakeLlm::finisher("好")).await;
    let (status, list) = gateway.get_json("/v1/bot-templates").await;
    assert_eq!(status, 200, "{list}");
    let templates = list["templates"].as_array().unwrap();
    assert!((3..=5).contains(&templates.len()), "{list}");
    let reading = templates
        .iter()
        .find(|t| t["id"] == "reading")
        .expect("有阅读与剪藏")
        .clone();

    let (status, bot) = gateway
        .post_json("/v1/bots", json!({"name": "读书", "template": "reading"}))
        .await;
    assert_eq!(status, 200, "{bot}");
    let id = bot["id"].as_str().unwrap();
    let (_, soul) = gateway
        .get_json(&format!("/v1/bots/{id}/documents/SOUL.md"))
        .await;
    assert_eq!(
        soul["content"].as_str().unwrap().trim(),
        reading["soul"].as_str().unwrap().trim()
    );
    let (_, detail) = gateway.get_json(&format!("/v1/bots/{id}")).await;
    assert_eq!(detail["look_around_enabled"], true, "{detail}");
    assert_eq!(detail["look_around_every"], "mornings", "{detail}");
    let toml = std::fs::read_to_string(gateway.home.join("bots/bot/bot.toml")).unwrap();
    assert!(!toml.contains("look_around"), "{toml}");

    // 空白 bot 一样：主动看看默认开着，每天早上一次。
    let (_, plain) = gateway
        .post_json("/v1/bots", json!({"name": "plain"}))
        .await;
    let (_, detail) = gateway
        .get_json(&format!("/v1/bots/{}", plain["id"].as_str().unwrap()))
        .await;
    assert_eq!(detail["look_around_enabled"], true, "{detail}");
    assert_eq!(detail["look_around_every"], "mornings", "{detail}");

    let (status, body) = gateway
        .post_json("/v1/bots", json!({"name": "x", "template": "nope"}))
        .await;
    assert_eq!(status, 400, "{body}");
}

#[tokio::test]
async fn the_greeting_follows_soul_and_is_asked_once_per_version() {
    let llm = FakeLlm::finisher(
        "{\"line\": \"链接丢给我，我读完给你摘要。\", \"starters\": [\"存一下这篇\", \"这周读了什么\"]}",
    );
    let gateway = start_with(llm.clone()).await;
    let (_, bot) = gateway
        .post_json("/v1/bots", json!({"name": "读书", "template": "reading"}))
        .await;
    let id = bot["id"].as_str().unwrap().to_owned();

    let before = llm.turns();
    let (status, greeting) = gateway.get_json(&format!("/v1/bots/{id}/greeting")).await;
    assert_eq!(status, 200, "{greeting}");
    assert_eq!(greeting["line"], "链接丢给我，我读完给你摘要。");
    assert_eq!(greeting["starters"], json!(["存一下这篇", "这周读了什么"]));
    assert_eq!(llm.turns(), before + 1);
    let request = llm.requests.lock().unwrap().last().cloned().unwrap();
    assert!(request.tools.is_empty(), "开场白不带工具");

    // SOUL.md 没变：用缓存，不再问。
    let (_, again) = gateway.get_json(&format!("/v1/bots/{id}/greeting")).await;
    assert_eq!(again, greeting);
    assert_eq!(llm.turns(), before + 1);

    // SOUL.md 变了：再问一次。
    let (status, body) = gateway
        .request(
            reqwest::Method::PUT,
            &format!("/v1/bots/{id}/documents/SOUL.md"),
            Some(json!({"text": "# 读书\n\n只读小说。\n"})),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    gateway.get_json(&format!("/v1/bots/{id}/greeting")).await;
    assert_eq!(llm.turns(), before + 2);

    // 没有 SOUL.md 的 bot：回空的，不问模型。
    let (_, plain) = gateway
        .post_json("/v1/bots", json!({"name": "plain"}))
        .await;
    let (status, empty) = gateway
        .get_json(&format!(
            "/v1/bots/{}/greeting",
            plain["id"].as_str().unwrap()
        ))
        .await;
    assert_eq!(status, 200, "{empty}");
    assert_eq!(empty, json!({"line": "", "starters": []}));
    assert_eq!(llm.turns(), before + 2);

    let (status, _) = gateway.get_json("/v1/bots/nope-nope/greeting").await;
    assert_eq!(status, 404);
}
