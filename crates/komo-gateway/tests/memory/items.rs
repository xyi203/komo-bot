//! Item 经 HTTP 往返（`docs/slim.md` §6）：全部动词走真 Gateway、真 aux.db；
//! Run 里改承诺（add、改完成标准、cancel）要有用户原话，推进不要；`memory = private / off` 的会话读写都被拒。
//!
//! 放在记忆这个测试二进制里：用的是同一套带记忆、带多个 Agent 的配置，少链接一个二进制。

use komo_kernel::test_support::ScriptedLlm;
use komo_kernel::types::ids::{RunId, SessionId};
use serde_json::{Value, json};

use super::{Scripted, a_run, text_round, wait_for_terminal};
use crate::harness::*;

/// 默认的 `assistant`（共享记忆）、`helper`（私有）、`quiet`（关了记忆）。
fn config() -> String {
    memory_config()
}

async fn start(replies: usize) -> TestGateway {
    let scripts = (0..replies)
        .map(|_| vec![text_round(1, "好的。")])
        .collect();
    let home = Home::with_config(&config());
    komo_gateway::service::test_support::write_bot(
        home.path(),
        "helper",
        HELPER_ID,
        "helper",
        "main",
        "memory = \"private\"\n",
    );
    komo_gateway::service::test_support::write_bot(
        home.path(),
        "quiet",
        QUIET_ID,
        "quiet",
        "main",
        "memory = \"off\"\n",
    );
    super::gateway(&config())
        .at(home.path())
        .scripted(ScriptedLlm::new(scripts))
        .start()
        .await
}

/// 一个跑完了的 Run，用户在里面说了一句话。
async fn user_run(gateway: &TestGateway, text: &str) -> (SessionId, RunId) {
    let (session, run) = a_run(gateway, "rk-matter", text).await;
    wait_for_terminal(gateway, &run).await;
    (session, run)
}

async fn post(gateway: &TestGateway, path: &str, body: Value) -> Value {
    let (status, body) = gateway.post_json(path, body).await;
    assert_eq!(status, 200, "{path}：{body}");
    body
}

fn in_run(mut body: Value, session: &SessionId, run: &RunId) -> Value {
    body["session"] = json!(session);
    body["run"] = json!(run);
    body
}

fn message_of(body: &Value) -> &str {
    body["error"]["message"].as_str().unwrap_or_default()
}

async fn add_item(gateway: &TestGateway, title: &str) -> String {
    post(
        gateway,
        "/v1/matters",
        json!({"title": title, "done_means": "做完了就算"}),
    )
    .await["matter"]["id"]
        .as_str()
        .unwrap()
        .to_string()
}

/// add → set status → link → done → set status（重开）→ cancel 全走 HTTP；状态不允许的报错并写出当前状态；
/// 清单默认藏结案的。
#[tokio::test]
async fn an_item_walks_its_whole_life_over_http() {
    let gateway = start(0).await;
    let created = post(
        &gateway,
        "/v1/matters",
        json!({"title": "发布观察", "done_means": "线上 5xx 低于 0.1%", "description": "看 AB 组"}),
    )
    .await;
    let id = created["matter"]["id"].as_str().unwrap().to_string();
    assert_eq!(created["matter"]["status"], "in_progress", "{created}");
    assert_eq!(created["matter"]["number"], 1);
    assert_eq!(created["matter"]["revision"], 1);

    // 状态：waiting 要带说明，说明记成一条评论。
    let (status, body) = gateway
        .post_json(
            &format!("/v1/matters/{id}/set"),
            json!({"status": "waiting"}),
        )
        .await;
    assert_eq!(status, 400, "{body}");
    assert!(message_of(&body).contains("--note"), "{body}");
    let waiting = post(
        &gateway,
        &format!("/v1/matters/{id}/set"),
        json!({"status": "waiting", "note": "等 CI 跑完"}),
    )
    .await;
    assert_eq!(waiting["matter"]["status"], "waiting");
    assert_eq!(waiting["matter"]["revision"], 2);
    let planned = post(
        &gateway,
        &format!("/v1/matters/{id}/set"),
        json!({"status": "planned", "title": "发布观察（灰度）"}),
    )
    .await;
    assert_eq!(planned["matter"]["status"], "planned");
    // 结案用 done / cancel，needs_you 由提问进入：set 都拒。
    for status in ["done", "canceled", "needs_you"] {
        let (code, body) = gateway
            .post_json(&format!("/v1/matters/{id}/set"), json!({"status": status}))
            .await;
        assert_eq!(code, 400, "{status}：{body}");
    }

    // 关联资源：挂、重复挂不升版、摘。
    let link = json!({"link": {"kind": "url", "url": "https://example.com/pr/1"}});
    let linked = post(&gateway, &format!("/v1/matters/{id}/link"), link.clone()).await;
    let revision = linked["matter"]["revision"].clone();
    assert_eq!(
        linked["matter"]["links"][0]["url"],
        "https://example.com/pr/1"
    );
    let again = post(&gateway, &format!("/v1/matters/{id}/link"), link.clone()).await;
    assert_eq!(again["matter"]["revision"], revision, "重复挂不升版");
    let removed = post(
        &gateway,
        &format!("/v1/matters/{id}/link"),
        json!({"link": link["link"], "remove": true}),
    )
    .await;
    assert!(removed["matter"].get("links").is_none(), "{removed}");

    // 结案：再 cancel 报错并写出当前状态；清单藏结案的。
    let done = post(&gateway, &format!("/v1/matters/{id}/done"), json!({})).await;
    assert_eq!(done["matter"]["status"], "done");
    assert!(done["matter"]["closed_at"].is_string(), "{done}");
    let (status, body) = gateway
        .post_json(&format!("/v1/matters/{id}/cancel"), json!({}))
        .await;
    assert_eq!(status, 409, "{body}");
    assert!(message_of(&body).contains("done"), "{body}");
    let listed = gateway.get_json("/v1/matters").await.1;
    assert!(listed["matters"].as_array().unwrap().is_empty(), "{listed}");
    let all = gateway.get_json("/v1/matters?all=true").await.1;
    assert_eq!(all["matters"].as_array().unwrap().len(), 1);

    // 对已结案的项给 status 就是重开；旧动词没有了。
    let reopened = post(
        &gateway,
        &format!("/v1/matters/{id}/set"),
        json!({"status": "in_progress"}),
    )
    .await;
    assert_eq!(reopened["matter"]["status"], "in_progress");
    assert!(reopened["matter"].get("closed_at").is_none(), "{reopened}");
    for verb in [
        "next", "wait", "park", "resume", "drop", "edit", "retire", "reopen",
    ] {
        let (status, _) = gateway
            .post_json(&format!("/v1/matters/{id}/{verb}"), json!({}))
            .await;
        assert_eq!(status, 400, "{verb} 已经没有了");
    }
    let canceled = post(&gateway, &format!("/v1/matters/{id}/cancel"), json!({})).await;
    assert_eq!(canceled["matter"]["status"], "canceled");
}

/// Run 里一句用户原话都没有：add / cancel / 改完成标准被拒，改状态、标题、link 照常；done 要核对说明。
#[tokio::test]
async fn a_run_without_user_words_can_progress_but_not_commit() {
    let gateway = start(1).await;
    let (session, _run) = user_run(&gateway, "随便聊聊").await;
    let silent = RunId::from_raw("not-a-run-of-this-session");

    let (status, body) = gateway
        .post_json(
            "/v1/matters",
            in_run(
                json!({"title": "发布观察", "done_means": "做完了就算"}),
                &session,
                &silent,
            ),
        )
        .await;
    assert_eq!(status, 400, "{body}");
    assert!(message_of(&body).contains("找不到用户说的话"), "{body}");
    // session 与 run 只给一个：拒。
    let (status, body) = gateway
        .post_json(
            "/v1/matters",
            json!({"title": "发布观察", "done_means": "做完了就算", "session": session}),
        )
        .await;
    assert_eq!(status, 400, "{body}");

    let id = add_item(&gateway, "发布观察").await;
    let retitled = post(
        &gateway,
        &format!("/v1/matters/{id}/set"),
        in_run(json!({"title": "发布观察 v2"}), &session, &silent),
    )
    .await;
    assert_eq!(retitled["matter"]["revision"], 2);
    for (verb, body) in [
        ("cancel", json!({})),
        ("set", json!({"done_means": "换个标准"})),
    ] {
        let (status, body) = gateway
            .post_json(
                &format!("/v1/matters/{id}/{verb}"),
                in_run(body, &session, &silent),
            )
            .await;
        assert_eq!(status, 400, "{verb}：{body}");
    }

    // done 按完成标准结案：没有原话不带核对说明被拒，带了就结案，证据是 Agent 的核对。
    let (status, body) = gateway
        .post_json(
            &format!("/v1/matters/{id}/done"),
            in_run(json!({}), &session, &silent),
        )
        .await;
    assert_eq!(status, 400, "{body}");
    assert!(message_of(&body).contains("--checked"), "{body}");
    let done = post(
        &gateway,
        &format!("/v1/matters/{id}/done"),
        in_run(json!({"checked": "推到 main，CI 通过"}), &session, &silent),
    )
    .await;
    assert_eq!(done["matter"]["status"], "done", "{done}");
    let evidence = &done["matter"]["evidence"][0];
    assert_eq!(evidence["reference"]["kind"], "check", "{done}");
    assert_eq!(
        evidence["reference"]["note"], "推到 main，CI 通过",
        "{done}"
    );
    assert_eq!(evidence["provenance"], "model_inference", "{done}");
}

/// 给别人用的 Agent（`memory = private / off`）的会话：读写一律拒。
#[tokio::test]
async fn a_private_or_off_session_cannot_see_or_change_items() {
    let gateway = start(0).await;
    add_item(&gateway, "发布观察").await;
    let core = komo_gateway::service::test_support::driver_stream::core(&gateway);
    for agent in [HELPER_ID, QUIET_ID] {
        let session = SessionId::from_raw(core.main_session(agent).await.unwrap().0.id);
        let (status, body) = gateway
            .get_json(&format!("/v1/matters?session={session}"))
            .await;
        assert_eq!(status, 403, "{agent}：{body}");
        assert!(message_of(&body).contains("memory = "), "{body}");
        let (status, body) = gateway
            .post_json(
                "/v1/matters",
                in_run(
                    json!({"title": "替别人记的事", "done_means": "做完了就算"}),
                    &session,
                    &RunId::from_raw("any"),
                ),
            )
            .await;
        assert_eq!(status, 403, "{agent}：{body}");
    }
    // 共享记忆的默认 Agent 照常看得到。
    let assistant = SessionId::from_raw(core.main_session(ASSISTANT_ID).await.unwrap().0.id);
    let (status, body) = gateway
        .get_json(&format!("/v1/matters?session={assistant}"))
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["matters"].as_array().unwrap().len(), 1, "{body}");
}

/// 评论追加不改；同一个请求键只写一条；Run 里写的作者是 `agent:`。提问进 needs_you，答复回 in_progress。
#[tokio::test]
async fn notes_are_logged_and_ask_moves_through_needs_you() {
    let gateway = start(1).await;
    let (session, run) = user_run(&gateway, "盯一下 owl 发布").await;
    let id = add_item(&gateway, "发布观察").await;

    let note = |key: &str| json!({"body": "CI 还在排队", "request_key": key});
    let first = post(&gateway, &format!("/v1/matters/{id}/note"), note("web:1")).await;
    assert_eq!(first["text"], "已记 #n1");
    let again = post(&gateway, &format!("/v1/matters/{id}/note"), note("web:1")).await;
    assert_eq!(again["note"]["id"], "n1", "同一个键不再写第二条");
    let agent = post(
        &gateway,
        &format!("/v1/matters/{id}/note"),
        in_run(
            json!({"body": "已经提了工单", "request_key": "cli:2"}),
            &session,
            &run,
        ),
    )
    .await;
    assert_eq!(agent["note"]["id"], "n2");
    assert!(
        agent["note"]["author"]
            .as_str()
            .unwrap()
            .starts_with("agent:"),
        "{agent}"
    );
    let shown = gateway.get_json(&format!("/v1/matters/{id}")).await.1;
    assert_eq!(
        shown["overview"]["notes"].as_array().unwrap().len(),
        2,
        "{shown}"
    );
    assert_eq!(shown["matter"]["status"], "in_progress");

    // 提问（只能在 Run 里）：Item 进 needs_you，清单里带着问题。
    let asked = post(
        &gateway,
        &format!("/v1/matters/{id}/ask"),
        in_run(
            json!({"question": "要回滚吗？", "options": ["A. 回滚", "B. 再观察"], "request_key": "cli:3"}),
            &session,
            &run,
        ),
    )
    .await;
    assert_eq!(asked["note"]["id"], "q3");
    let shown = gateway.get_json(&format!("/v1/matters/{id}")).await.1;
    assert_eq!(shown["matter"]["status"], "needs_you", "{shown}");
    assert_eq!(shown["attention"]["question"]["id"], "q3", "{shown}");
    let listed = gateway.get_json("/v1/matters").await.1;
    assert_eq!(listed["asks"].as_array().unwrap().len(), 1, "{listed}");

    // 答复只能由用户给（带 Run 身份被拒）；答复后回 in_progress。
    let (status, body) = gateway
        .post_json(
            &format!("/v1/matters/{id}/answer"),
            in_run(
                json!({"question": "q3", "answer": "B. 再观察"}),
                &session,
                &run,
            ),
        )
        .await;
    assert_eq!(status, 403, "{body}");
    post(
        &gateway,
        &format!("/v1/matters/{id}/answer"),
        json!({"question": "q3", "answer": "B. 再观察"}),
    )
    .await;
    let shown = gateway.get_json(&format!("/v1/matters/{id}")).await.1;
    assert_eq!(shown["matter"]["status"], "in_progress", "{shown}");
    assert!(shown.get("attention").is_none_or(Value::is_null), "{shown}");
}

/// 活动页：没结案的 Item 在「进行中」，结案的在「已完成」；done 分页翻到哪儿 Item 结案也不乱。
#[tokio::test]
async fn activity_done_pages_keep_their_place_when_an_item_closes() {
    let gw = start(1).await;
    let mut ids = Vec::new();
    for title in ["一", "二", "三", "四"] {
        ids.push(add_item(&gw, title).await);
    }
    for id in &ids[..3] {
        post(&gw, &format!("/v1/matters/{id}/done"), json!({})).await;
    }
    let (_, full) = gw.get_json("/v1/activity").await;
    let (_, page) = gw.get_json("/v1/activity?done_limit=2").await;
    assert_eq!(full["tracked"]["items"].as_array().unwrap().len(), 1);
    assert_eq!(full["done"]["items"].as_array().unwrap().len(), 3);
    assert_eq!(page["done"]["items"].as_array().unwrap().len(), 2);
    assert_eq!(page["done"]["total"], 3);
    assert_eq!(page["tracked"], full["tracked"]);
    let cursor = page["done"]["next_cursor"].as_str().unwrap();
    post(&gw, &format!("/v1/matters/{}/done", ids[3]), json!({})).await;
    let (status, more) = gw
        .get_json(&format!("/v1/activity?done_limit=2&done_cursor={cursor}"))
        .await;
    assert_eq!(status, 200);
    assert_eq!(more["done"]["items"], json!([full["done"]["items"][2]]));
    assert!(more["done"]["next_cursor"].is_null());
    for query in [
        "done_limit=0",
        "done_limit=1&done_cursor=invalid",
        "done_cursor=abc",
    ] {
        assert_eq!(gw.get_json(&format!("/v1/activity?{query}")).await.0, 400);
    }
}
