//! Item 绑定支线（`docs/redesign.md` P22），走真 Gateway、真 aux.db：`/chat` 绑定与解除、定时结果投到
//! 绑定的支线（没绑定投主对话）、`GET /v1/chats` 的 `goal`。定时本身归 Automation，在别的测试文件里。

use komo_kernel::events::EventPayload;
use komo_kernel::types::ids::{CronJobId, SessionId};
use serde_json::{Value, json};

use crate::harness::*;

fn prompt_schedule(notify: &str) -> Value {
    json!({ "schedule": "0 9 * * *", "timezone": "UTC", "prompt": "整理今天的技术动态",
            "notify": notify })
}

async fn ok(gw: &Gw, path: &str, body: Value) -> Value {
    let (status, body) = gw.post_json(path, body).await;
    assert_eq!(status, 200, "{path}：{body}");
    body
}

/// 新建一个 Item，返回 id。
async fn goal(gw: &Gw, title: &str) -> String {
    let body = json!({ "title": title, "done_means": "做完了就算" });
    let created = ok(gw, "/v1/matters", body).await;
    created["matter"]["id"].as_str().unwrap().to_string()
}

async fn detail(gw: &Gw, id: &str) -> Value {
    let (status, body) = gw.get_json(&format!("/v1/matters/{id}")).await;
    assert_eq!(status, 200, "{body}");
    body
}

async fn chats(gw: &Gw) -> Value {
    let (status, body) = gw.get_json("/v1/chats").await;
    assert_eq!(status, 200, "{body}");
    body
}

fn row<'a>(chats: &'a Value, session: &str) -> Option<&'a Value> {
    chats["chats"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == session)
}

/// 等某段对话里 Komo 说了满足条件的话。
async fn wait_line_in(gw: &Gw, session: &str, wanted: impl Fn(&str) -> bool) -> String {
    let id = SessionId::from_raw(session);
    for _ in 0..200 {
        let lines = gw
            .events(&id)
            .await
            .into_iter()
            .filter_map(|e| match e.payload {
                EventPayload::LineReply(line) => Some(line.text),
                _ => None,
            });
        if let Some(line) = lines.into_iter().find(|line| wanted(line)) {
            return line;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("等了 10 秒，{session} 里没有想要的话");
}

async fn fire(gw: &Gw, id: &str) -> komo_kernel::types::ids::RunId {
    let job = CronJobId::from_raw(id);
    gw.make_due(&job).await;
    let run = gw.tick().await.fired[0].run.clone();
    gw.wait_state(&run, |s| s.is_terminal(), "终态").await;
    run
}

#[tokio::test]
async fn binding_a_side_chat_to_a_goal() {
    let gw = Home::new().start(FakeLlm::finisher("好")).await;
    let id = goal(&gw, "发布观察").await;
    let url = format!("/v1/matters/{id}/chat");

    let first = ok(&gw, &url, json!({})).await;
    assert_eq!(first["created"], true);
    assert_eq!(first["chat"]["title"], "发布观察");
    let session = first["chat"]["session"].as_str().unwrap().to_string();
    let again = ok(&gw, &url, json!({})).await;
    assert_eq!(again["created"], false, "重复绑定返回原来那段");
    assert_eq!(again["chat"]["session"], session.as_str());

    let list = chats(&gw).await;
    let side = row(&list, &session).expect("支线在对话列表里");
    assert_eq!(
        side["goal"],
        json!({ "id": id, "title": "发布观察" }),
        "{list}"
    );
    assert_eq!(side["main"], false);
    assert!(list["chats"][0]["goal"].is_null(), "主对话没有：{list}");
    assert_eq!(
        detail(&gw, &id).await["overview"]["chat"]["session"],
        session.as_str()
    );

    // 解除：支线留着，变回普通支线；再解除一次也成功。
    for _ in 0..2 {
        let (status, body) = gw.request(reqwest::Method::DELETE, &url, None).await;
        assert_eq!(status, 200, "{body}");
        assert!(serde_json::from_str::<Value>(&body).unwrap()["chat"].is_null());
    }
    let list = chats(&gw).await;
    assert!(
        row(&list, &session).expect("支线还在")["goal"].is_null(),
        "{list}"
    );
    assert!(
        detail(&gw, &id).await["overview"]
            .get("chat")
            .is_none_or(Value::is_null)
    );

    // 绑定的支线被归档（删除）：视为未绑定，读不出旗，再绑是新开一段。
    let rebound = ok(&gw, &url, json!({})).await;
    assert_eq!(rebound["created"], true);
    let second = rebound["chat"]["session"].as_str().unwrap().to_string();
    assert_ne!(second, session);
    ok(&gw, &format!("/v1/sessions/{second}/delete"), json!({})).await;
    assert!(
        detail(&gw, &id).await["overview"]
            .get("chat")
            .is_none_or(Value::is_null),
        "归档的支线读成未绑定"
    );
    assert!(row(&chats(&gw).await, &second).is_none());
    let third = ok(&gw, &url, json!({})).await;
    assert_eq!(third["created"], true);
    assert_ne!(third["chat"]["session"], second.as_str());

    // 结案的目标：没绑定时不给新绑（409）；解除照常。
    let closed = goal(&gw, "已办完").await;
    ok(&gw, &format!("/v1/matters/{closed}/done"), json!({})).await;
    let (status, body) = gw
        .post_json(&format!("/v1/matters/{closed}/chat"), json!({}))
        .await;
    assert_eq!(status, 409, "{body}");
    let (status, _) = gw
        .request(
            reqwest::Method::DELETE,
            &format!("/v1/matters/{closed}/chat"),
            None,
        )
        .await;
    assert_eq!(status, 200);
    for method in [reqwest::Method::POST, reqwest::Method::DELETE] {
        let (status, body) = gw.request(method, "/v1/matters/nope/chat", None).await;
        assert_eq!(status, 404, "{body}");
    }
    gw.stop().await;
}

/// 定时结果投到绑定的支线；没绑定（或解除之后）投主对话。
#[tokio::test]
async fn a_scheduled_result_lands_in_the_bound_chat_or_else_the_main_chat() {
    let gw = Home::new()
        .start(FakeLlm::always(vec![text_round(1, "整理好了")]))
        .await;
    let id = goal(&gw, "每日巡检").await;
    // 定时关联这个 Item（`automations.item_id`）：结果跟着 Item 绑定的支线走。
    let job = komo_gateway::service::test_support::cron::add_job(
        gw.state(),
        "每日巡检",
        Some(komo_kernel::types::ids::ItemId::from_raw(id.as_str())),
        &serde_json::from_value(prompt_schedule("always")).unwrap(),
    )
    .await
    .unwrap();
    let bound = ok(&gw, &format!("/v1/matters/{id}/chat"), json!({})).await;
    let side = bound["chat"]["session"].as_str().unwrap().to_string();

    fire(&gw, job.id.as_str()).await;
    let line = wait_line_in(&gw, &side, |line| line.contains("整理好了")).await;
    assert!(line.starts_with("定时任务「每日巡检」"), "{line}");
    let main = crate::notify::main_lines(&gw).await;
    assert!(main.is_empty(), "绑定了就不投主对话：{main:?}");

    // 解除之后，下一次回主对话。
    let (status, _) = gw
        .request(
            reqwest::Method::DELETE,
            &format!("/v1/matters/{id}/chat"),
            None,
        )
        .await;
    assert_eq!(status, 200);
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    fire(&gw, job.id.as_str()).await;
    crate::notify::wait_line(&gw, "回到主对话", |line| line.contains("整理好了")).await;
    gw.stop().await;
}
