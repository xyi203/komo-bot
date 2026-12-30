//! 自带的 Outlook（`docs/mcp.md` §2.10）：配上客户端 ID，在网页里登录就连上；登录失效变回"要登录"，
//! 重新登录后接着能用。没登录时的连接卡片、写草稿后的邮件卡片也在这里（`docs/confirm.md`）。
//! 微软的登录服务与 Graph 是本机的假服务。

use std::collections::BTreeMap;
use std::sync::{Arc, LazyLock, Mutex};

use axum::Router;
use axum::http::{Method, StatusCode, Uri};
use komo_gateway::service::test_support::harness::{
    DEFAULT_BOT_ID, FakeLlm, Gw, Home, call_round, config_toml, text_round,
};
use komo_kernel::types::refs::ToolResultStatus;
use serde_json::{Value, json};

use super::tool_results;
use super::web_auth::{callback_as, oidc_block, param, start_as};

type Script = Vec<Result<komo_kernel::types::turn::Round, komo_kernel::types::turn::LlmError>>;

/// 假的微软。access token 一发就过期，所以每次调用都要刷新。
#[derive(Default)]
struct Microsoft {
    /// 打开后刷新一律被拒。
    revoked: bool,
    drafts: BTreeMap<String, Value>,
    sent: Vec<Value>,
}

impl Microsoft {
    fn answer(&mut self, method: &Method, path: &str, body: &str) -> (u16, Value) {
        let Some(path) = path.strip_prefix("/graph/me/") else {
            return if body.contains("grant_type=refresh_token") && self.revoked {
                (400, json!({ "error": "invalid_grant" }))
            } else {
                let token = json!({ "access_token": "a", "refresh_token": "r", "expires_in": 0 });
                (200, token)
            };
        };
        let given: Value = serde_json::from_str(body).unwrap_or_default();
        let parts: Vec<&str> = path.split('/').collect();
        match (method.as_str(), parts.as_slice()) {
            ("POST", ["messages"]) => {
                let id = format!("d{}", self.drafts.len() + 1);
                let mut draft = json!({
                    "id": id, "isDraft": true, "ccRecipients": [], "bccRecipients": [],
                    "from": { "emailAddress": { "address": "me@example.com" } },
                });
                merge(&mut draft, &given);
                self.drafts.insert(id, draft.clone());
                (201, draft)
            }
            ("PATCH", ["messages", id]) => {
                let draft = self.drafts.get_mut(*id).unwrap();
                merge(draft, &given);
                (200, draft.clone())
            }
            ("POST", ["messages", id, "send"]) => {
                let draft = self.drafts.get_mut(*id).unwrap();
                draft["isDraft"] = json!(false);
                self.sent.push(draft.clone());
                (202, Value::Null)
            }
            ("GET", ["messages", id]) => (200, self.drafts[*id].clone()),
            _ => (
                200,
                json!({ "value": [{ "id": "m1", "subject": "季度报价" }] }),
            ),
        }
    }
}

fn merge(into: &mut Value, from: &Value) {
    for (key, value) in from.as_object().unwrap() {
        into[key] = value.clone();
    }
}

/// 地址整个进程只认一份，所以假服务也只起一台，在自己的线程里；用它的测试轮着来。
static MICROSOFT: LazyLock<Arc<Mutex<Microsoft>>> = LazyLock::new(|| {
    let state = Arc::new(Mutex::new(Microsoft::default()));
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let shared = Arc::clone(&state);
    let app = Router::new().fallback(move |method: Method, uri: Uri, body: String| {
        let (status, value) = shared.lock().unwrap().answer(&method, uri.path(), &body);
        std::future::ready((StatusCode::from_u16(status).unwrap(), value.to_string()))
    });
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(async move {
            let listener = tokio::net::TcpListener::from_std(listener).unwrap();
            axum::serve(listener, app).await.unwrap();
        });
    });
    komo_tools::outlook::test_support::use_microsoft_at(&base);
    state
});
static TURN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn microsoft() -> (
    tokio::sync::MutexGuard<'static, ()>,
    &'static Mutex<Microsoft>,
) {
    let turn = TURN.lock().await;
    *MICROSOFT.lock().unwrap() = Microsoft::default();
    (turn, &MICROSOFT)
}

fn home() -> Home {
    Home::with_config(&config_toml(&format!(
        "{}\n[mcp.servers.outlook]\nbuiltin = \"outlook\"\noauth_client_id = \"my-app\"\n\
         exposure = \"direct\"\nread_only = [\"list_messages\"]\n",
        oidc_block()
    )))
}

async fn log_in(gw: &Gw) {
    let (status, started) = start_as(gw, None, "outlook").await;
    assert_eq!(status, 200, "{started}");
    let url = started["authorization_url"].as_str().unwrap();
    assert_eq!(param(url, "client_id"), "my-app");
    assert_eq!(
        param(url, "redirect_uri"),
        "https://komo.example.com/v1/mcp/outlook/oauth/callback"
    );
    let state = param(url, "state");
    let query = [("code", "the-code"), ("state", state.as_str())];
    let (status, page) = callback_as(gw, None, "outlook", &query).await;
    assert_eq!(status, 200, "{page}");
    wait_state(gw, "connected").await;
}

async fn wait_state(gw: &Gw, state: &str) -> serde_json::Value {
    for _ in 0..200 {
        let (_, body) = gw.get_json("/v1/mcp").await;
        if body["servers"][0]["state"] == state {
            return body["servers"][0].clone();
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("没有变成 {state}");
}

#[tokio::test]
async fn outlook_connects_by_web_sign_in_and_asks_again_when_the_sign_in_dies() {
    let (_turn, microsoft) = microsoft().await;
    let home = home();
    let list = |pc: &str| {
        vec![
            call_round(1, pc, "mcp__outlook__list_messages", json!({})),
            text_round(2, "好"),
        ]
    };
    let llm = FakeLlm::new(vec![
        list("pc-1"),
        list("pc-2"),
        vec![text_round(1, "连上了")],
        list("pc-3"),
    ]);
    let gw = home.start(Arc::clone(&llm)).await;

    let before = wait_state(&gw, "needs_auth").await;
    assert_eq!(before["oauth"], true, "网页据此给登录按钮");
    let hint = before["detail"].as_str().unwrap();
    assert!(!hint.contains("komo auth"), "没有命令行可跑：{hint}");

    log_in(&gw).await;
    let tools = wait_state(&gw, "connected").await["tools"].clone();
    assert_eq!(tools.as_array().unwrap().len(), 6);
    assert!(
        !tools.to_string().contains("send"),
        "Bot 没有发信的工具：{tools}"
    );
    let session = gw.open_session().await;
    let run = gw.submit(&session, "one", "看看邮件").await.run;
    gw.wait_terminal(&run).await;
    assert!(tool_results(&llm).last().unwrap().contains("季度报价"));

    microsoft.lock().unwrap().revoked = true;
    let run = gw.submit(&session, "two", "再看看").await.run;
    gw.wait_terminal(&run).await;
    let result = gw
        .events(&session)
        .await
        .into_iter()
        .rev()
        .find_map(|event| match event.payload {
            komo_kernel::events::EventPayload::ToolResult(result) => Some(result),
            _ => None,
        })
        .unwrap();
    assert_eq!(
        result.status,
        ToolResultStatus::Failed,
        "没发出去，不是结果不明"
    );
    assert!(
        tool_results(&llm)
            .last()
            .unwrap()
            .contains("「连接 Outlook」的卡片")
    );
    wait_state(&gw, "needs_auth").await;

    microsoft.lock().unwrap().revoked = false;
    log_in(&gw).await;
    wait_turns(&llm, 3).await;
    let run = gw.submit(&session, "three", "再看看").await.run;
    gw.wait_terminal(&run).await;
    assert!(tool_results(&llm).last().unwrap().contains("季度报价"));
    gw.stop().await;
}

/// 等 Bot 被叫醒：模型一共开过这么多轮。
async fn wait_turns(llm: &FakeLlm, turns: usize) {
    for _ in 0..200 {
        if llm.turns() >= turns {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("没叫醒 Bot");
}

async fn cards(gw: &Gw) -> Vec<Value> {
    let path = format!("/v1/bots/{DEFAULT_BOT_ID}/activity");
    let (status, body) = gw.get_json(&path).await;
    assert_eq!(status, 200, "{body}");
    body["cards"].as_array().unwrap().clone()
}

async fn act(gw: &Gw, card: &Value, body: Value) -> (u16, Value) {
    let path = format!("/v1/cards/{}", card["id"].as_str().unwrap());
    gw.post_json(&path, body).await
}

/// 用户在卡片上按「发送」：带着卡片上此刻的内容。
fn send(card: &Value, choice: &str) -> Value {
    let mail = &card["content"];
    json!({
        "choice": choice,
        "mail": {
            "rev": mail["rev"], "to": mail["to"], "cc": mail["cc"],
            "subject": mail["subject"], "body": mail["body"],
        },
    })
}

fn draft(call: &str, to: &[&str], subject: &str) -> Script {
    let args = json!({ "to": to, "subject": subject, "body": "周五见" });
    vec![
        call_round(1, call, "mcp__outlook__create_draft", args),
        text_round(2, "写好了"),
    ]
}

async fn say(gw: &Gw, session: &komo_kernel::types::ids::SessionId, key: &str) {
    let run = gw.submit(session, key, "写封邮件").await.run;
    gw.wait_terminal(&run).await;
}

#[tokio::test]
async fn an_app_that_is_not_signed_in_gets_a_card_that_closes_itself_after_sign_in() {
    let (_turn, _) = microsoft().await;
    let home = home();
    let args = json!({ "action": "connect", "app": "Outlook" });
    let llm = FakeLlm::new(vec![vec![
        call_round(1, "c1", "context", args.clone()),
        call_round(2, "c2", "context", args),
        text_round(3, "先连一下"),
    ]]);
    let gw = home.start(Arc::clone(&llm)).await;
    wait_state(&gw, "needs_auth").await;
    let session = gw.open_session().await;
    say(&gw, &session, "k1").await;
    let open = cards(&gw).await;
    assert_eq!(open.len(), 1, "{open:?}");
    assert_eq!(open[0]["content"]["kind"], "connect");
    assert_eq!(open[0]["content"]["server"], "outlook");

    log_in(&gw).await;
    wait_turns(&llm, 2).await;
    assert!(cards(&gw).await.is_empty());
    let heard = format!("{:?}", gw.events(&session).await);
    assert!(heard.contains("答：已连接"), "{heard}");
    gw.stop().await;
}

#[tokio::test]
async fn a_draft_is_sent_only_by_the_users_click_and_as_the_user_edited_it() {
    let (_turn, microsoft) = microsoft().await;
    let home = home();
    let llm = FakeLlm::new(vec![draft("c1", &["ann@example.com"], "周五")]);
    let gw = home.start(Arc::clone(&llm)).await;
    log_in(&gw).await;
    let session = gw.open_session().await;
    say(&gw, &session, "k1").await;
    let open = cards(&gw).await;
    assert_eq!(open.len(), 1, "{open:?}");
    let mail = &open[0]["content"];
    assert_eq!(mail["kind"], "mail");
    assert_eq!(mail["app"], "Outlook");
    assert_eq!(mail["from"], "me@example.com");
    assert_eq!(mail["to"], json!(["ann@example.com"]));
    assert_eq!(mail["body"], "周五见");
    assert!(microsoft.lock().unwrap().sent.is_empty(), "只写了草稿");
    assert!(
        tool_results(&llm)
            .last()
            .unwrap()
            .contains("草稿已经在卡片里")
    );

    microsoft.lock().unwrap().drafts.get_mut("d1").unwrap()["subject"] = json!("被改过");
    let (status, _) = act(&gw, &open[0], send(&open[0], "once")).await;
    assert_eq!(status, 409, "草稿在别处变了就先给用户看");
    assert!(microsoft.lock().unwrap().sent.is_empty());
    let fresh = cards(&gw).await;
    assert_eq!(fresh[0]["content"]["subject"], "被改过");

    let mut edited = send(&fresh[0], "once");
    edited["mail"]["to"] = json!(["bo@example.com"]);
    edited["mail"]["subject"] = json!("周六");
    edited["mail"]["body"] = json!("改到周六");
    let (first, second) = tokio::join!(
        act(&gw, &fresh[0], edited.clone()),
        act(&gw, &fresh[0], edited)
    );
    let mut codes = [first.0, second.0];
    codes.sort_unstable();
    assert_eq!(codes, [200, 409], "连点两下只发一次：{first:?} {second:?}");
    {
        let sent = &microsoft.lock().unwrap().sent;
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0]["subject"], "周六");
        assert_eq!(sent[0]["body"]["content"], "改到周六");
        let to = &sent[0]["toRecipients"][0]["emailAddress"]["address"];
        assert_eq!(to, "bo@example.com");
    }
    assert!(cards(&gw).await.is_empty());
    let receipt = gw.events(&session).await.into_iter().find_map(|event| {
        let komo_kernel::events::EventPayload::LineReply(line) = event.payload else {
            return None;
        };
        (line.source.as_deref() == Some("receipt")).then_some(line.text)
    });
    assert_eq!(receipt.as_deref(), Some("已发送给 bo@example.com：周六"));
    assert_eq!(llm.turns(), 1, "发完不叫醒 Bot");
    gw.stop().await;
}

#[tokio::test]
async fn the_bot_may_send_only_to_people_the_user_said_not_to_ask_about() {
    let (_turn, microsoft) = microsoft().await;
    let home = home();
    let send_card = |call: &str, card: &str| {
        let args = json!({ "action": "send_mail", "card": card });
        vec![call_round(1, call, "context", args), text_round(2, "好")]
    };
    let llm = FakeLlm::new(vec![
        draft("c1", &["Ann <ann@example.com>"], "一"),
        draft("c2", &["ann@example.com", "bo@example.com"], "二"),
        send_card("c3", "c2"),
        draft("c4", &["ANN@example.com"], "三"),
        send_card("c5", "#c3"),
        // 回执在这一轮中途落进对话，假模型当成新的一轮。
        vec![text_round(1, "发了")],
        draft("c6", &["ann@example.com"], "四"),
    ]);
    let gw = home.start(Arc::clone(&llm)).await;
    log_in(&gw).await;
    let session = gw.open_session().await;
    say(&gw, &session, "k1").await;
    let open = cards(&gw).await;
    let (status, body) = act(&gw, &open[0], send(&open[0], "always")).await;
    assert_eq!(status, 200, "{body}");
    let (_, rules) = gw.get_json("/v1/permissions").await;
    assert_eq!(rules["rules"][0]["label"], "ann@example.com", "{rules}");

    say(&gw, &session, "k2").await;
    say(&gw, &session, "k3").await;
    assert_eq!(
        microsoft.lock().unwrap().sent.len(),
        1,
        "还有别人就不能自己发"
    );
    let open = cards(&gw).await;
    assert_eq!(open.len(), 1);
    let (status, body) = act(&gw, &open[0], json!({ "choice": "no" })).await;
    assert_eq!(status, 200, "{body}");
    assert!(cards(&gw).await.is_empty());
    assert_eq!(
        microsoft.lock().unwrap().drafts["d2"]["isDraft"],
        true,
        "放弃不删草稿"
    );

    say(&gw, &session, "k4").await;
    assert_eq!(microsoft.lock().unwrap().sent.len(), 1, "写草稿不等于要发");
    say(&gw, &session, "k5").await;
    assert_eq!(microsoft.lock().unwrap().sent.len(), 2);
    assert!(cards(&gw).await.is_empty());

    let rule = rules["rules"][0]["id"].as_str().unwrap();
    let path = format!("/v1/permissions/{rule}");
    let (status, left) = gw.request(reqwest::Method::DELETE, &path, None).await;
    assert_eq!((status, left.contains("ann@")), (200, false), "{left}");
    say(&gw, &session, "k6").await;
    assert!(
        tool_results(&llm)
            .last()
            .unwrap()
            .contains("由用户改和发送")
    );
    gw.stop().await;
}
