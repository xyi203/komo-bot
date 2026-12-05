//! 目标与领域经 HTTP 往返（`docs/goals.md` §4、§9 P1a）：全部动词走真 Gateway、真 aux.db；
//! Run 里改承诺要有用户原话，推进不要；`memory = private / off` 的会话读写都被拒。
//!
//! 放在记忆这个测试二进制里：用的是同一套带记忆、带多个 Agent 的配置，少链接一个二进制。

use komo_kernel::test_support::ScriptedLlm;
use komo_kernel::types::ids::{RunId, SessionId};
use serde_json::{Value, json};

use super::{Scripted, a_run, text_round, wait_for_terminal};
use crate::harness::*;

/// 默认的 `assistant`（共享记忆）、`helper`（私有）、`quiet`（关了记忆）。
fn config() -> String {
    memory_config().replace(
        "[agents.assistant]",
        "[agents.assistant]\n\n[agents.helper]\nmemory = \"private\"\n\n\
         [agents.quiet]\nmemory = \"off\"",
    )
}

async fn start(replies: usize) -> TestGateway {
    let scripts = (0..replies)
        .map(|_| vec![text_round(1, "好的。")])
        .collect();
    super::gateway(&config())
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

/// §9 P1a：add → next → wait → resume → done → reopen 全走 HTTP；状态不允许的报错并写出
/// 当前状态；清单默认藏结案的；每个响应带 Gateway 的今天。
#[tokio::test]
async fn a_goal_walks_its_whole_life_over_http() {
    let gateway = start(1).await;
    let (session, run) = user_run(&gateway, "开始做 owl 的发布观察，这周做完").await;

    let added = post(
        &gateway,
        "/v1/matters",
        in_run(
            json!({"kind": "goal", "title": "这周把 owl 的发布观察做完",
                   "next": "看 AB 组的 5xx", "due": "2020-01-01",
                   "done_means": "线上 5xx 低于 0.1% 持续 1 小时"}),
            &session,
            &run,
        ),
    )
    .await;
    let goal = &added["matter"];
    let id = goal["id"].as_str().unwrap().to_string();
    assert_eq!(goal["state"], "active");
    assert_eq!(goal["revision"], 1);
    assert_eq!(goal["due"], "2020-01-01");
    assert_eq!(
        goal["evidence"].as_array().map(Vec::len),
        Some(1),
        "Run 里新建引这个 Run 里用户的那句话：{goal}"
    );
    assert!(added["today"].as_str().is_some(), "{added}");

    let act = |verb: &'static str, body: Value| {
        let gateway = &gateway;
        let path = format!("/v1/matters/{id}/{verb}");
        async move { post(gateway, &path, body).await["matter"].clone() }
    };
    // 推进：Run 里不要求原话（这里的 Run 有原话，也不追加）。
    let next = act(
        "next",
        in_run(json!({"next": "提发布工单"}), &session, &run),
    )
    .await;
    assert_eq!(next["revision"], 2);
    assert_eq!(next["next"], "提发布工单");
    // waiting 必须挂着会叫醒你的东西：先给它一个定时（定时的 id 就是目标 id），再拿它当唤醒。
    act(
        "schedule",
        in_run(
            json!({"schedule": {"schedule": "0 9 * * *", "timezone": "UTC", "command": "true"}}),
            &session,
            &run,
        ),
    )
    .await;
    let waiting = act(
        "wait",
        in_run(
            json!({"waiting_for": "SRE 审批", "wake": id}),
            &session,
            &run,
        ),
    )
    .await;
    assert_eq!(waiting["state"], "waiting");
    assert_eq!(waiting["waiting_for"], "SRE 审批");
    let resumed = act("resume", json!({"next": "看审批意见"})).await;
    assert_eq!(resumed["state"], "active");
    assert!(
        resumed.get("waiting_for").is_none(),
        "离开 waiting 清空：{resumed}"
    );
    assert_eq!(resumed["next"], "看审批意见");

    let done = act(
        "done",
        in_run(json!({"expected_revision": 4}), &session, &run),
    )
    .await;
    assert_eq!(done["state"], "done");
    assert_eq!(done["revision"], 5);
    assert!(done["closed_at"].as_str().is_some(), "{done}");

    // 状态不允许：报错、写出当前状态，什么都不改。
    let (status, body) = gateway
        .post_json(&format!("/v1/matters/{id}/next"), json!({"next": "再看看"}))
        .await;
    assert_eq!(status, 409, "{body}");
    assert!(
        body["error"]["message"].as_str().unwrap().contains("done"),
        "{body}"
    );
    // 已经是 done 再 done：原样返回、不升版。
    assert_eq!(act("done", json!({})).await["revision"], 5);
    // 预期版本不符：版本冲突。
    let (status, body) = gateway
        .post_json(
            &format!("/v1/matters/{id}/reopen"),
            json!({"expected_revision": 1}),
        )
        .await;
    assert_eq!(status, 409, "{body}");
    assert_eq!(body["error"]["code"], "version_conflict", "{body}");

    // 清单默认只给未结案的。
    let (_, open) = gateway.get_json("/v1/matters").await;
    assert_eq!(open["matters"].as_array().unwrap().len(), 0, "{open}");
    let (_, all) = gateway.get_json("/v1/matters?all=true").await;
    assert_eq!(all["matters"].as_array().unwrap().len(), 1, "{all}");

    let reopened = act("reopen", json!({})).await;
    assert_eq!(reopened["state"], "active");
    assert!(reopened.get("closed_at").is_none(), "{reopened}");
    let (status, shown) = gateway.get_json(&format!("/v1/matters/{id}")).await;
    assert_eq!(status, 200, "{shown}");
    assert_eq!(shown["matter"]["revision"], 6);
}

/// 领域：add → edit → retire → reopen；目标的动词用在领域上被拒，种类专属字段也是。
#[tokio::test]
async fn an_area_retires_and_reopens_and_refuses_goal_verbs() {
    let gateway = start(0).await;
    let added = post(
        &gateway,
        "/v1/matters",
        json!({"kind": "area", "title": "告警值班轮换", "standard": "每周一前完成"}),
    )
    .await;
    let id = added["matter"]["id"].as_str().unwrap().to_string();
    assert!(added["matter"]["evidence"].is_null(), "终端里不带证据");

    let (status, body) = gateway
        .post_json(&format!("/v1/matters/{id}/park"), json!({}))
        .await;
    assert_eq!(status, 400, "{body}");
    let (status, body) = gateway
        .post_json(
            &format!("/v1/matters/{id}/edit"),
            json!({"due": "2026-11-01"}),
        )
        .await;
    assert_eq!(status, 400, "领域没有截止日期：{body}");
    let (status, body) = gateway
        .post_json(
            "/v1/matters",
            json!({"kind": "area", "title": "家里的设备", "due": "2026-11-01"}),
        )
        .await;
    assert_eq!(status, 400, "{body}");

    let edited = post(
        &gateway,
        &format!("/v1/matters/{id}/edit"),
        json!({"standard": "每周一 10 点前完成", "kind": "area"}),
    )
    .await;
    assert_eq!(edited["matter"]["standard"], "每周一 10 点前完成");
    let retired = post(&gateway, &format!("/v1/matters/{id}/retire"), json!({})).await;
    assert_eq!(retired["matter"]["state"], "retired");
    let reopened = post(&gateway, &format!("/v1/matters/{id}/reopen"), json!({})).await;
    assert_eq!(reopened["matter"]["state"], "active");
    let (_, list) = gateway.get_json("/v1/matters?kind=area").await;
    assert_eq!(list["matters"].as_array().unwrap().len(), 1, "{list}");
    let (_, goals) = gateway.get_json("/v1/matters?kind=goal").await;
    assert_eq!(goals["matters"].as_array().unwrap().len(), 0, "{goals}");
}

/// Run 里没有用户原话：改承诺被拒、推进照常。只给 session 不给 run 也被拒。
#[tokio::test]
async fn a_run_without_user_words_can_progress_but_not_commit() {
    let gateway = start(1).await;
    let (session, _run) = user_run(&gateway, "随便聊聊").await;
    let silent = RunId::from_raw("not-a-run-of-this-session");

    let (status, body) = gateway
        .post_json(
            "/v1/matters",
            in_run(
                json!({"kind": "goal", "title": "发布观察", "done_means": "做完了就算"}),
                &session,
                &silent,
            ),
        )
        .await;
    assert_eq!(status, 400, "{body}");
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("找不到用户说的话"),
        "{body}"
    );
    let (status, body) = gateway
        .post_json(
            "/v1/matters",
            json!({"kind": "goal", "title": "发布观察", "done_means": "做完了就算", "session": session}),
        )
        .await;
    assert_eq!(status, 400, "{body}");

    let id = post(
        &gateway,
        "/v1/matters",
        json!({"kind": "goal", "title": "发布观察", "done_means": "做完了就算"}),
    )
    .await["matter"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let next = post(
        &gateway,
        &format!("/v1/matters/{id}/next"),
        in_run(json!({"next": "提工单"}), &session, &silent),
    )
    .await;
    assert_eq!(next["matter"]["revision"], 2);
    let (status, body) = gateway
        .post_json(
            &format!("/v1/matters/{id}/drop"),
            in_run(json!({}), &session, &silent),
        )
        .await;
    assert_eq!(status, 400, "{body}");
}

/// 给别人用的 Agent（`memory = private / off`）的会话：读写一律拒（§2）。
#[tokio::test]
async fn a_private_or_off_session_cannot_see_or_change_matters() {
    let gateway = start(0).await;
    post(
        &gateway,
        "/v1/matters",
        json!({"kind": "goal", "title": "发布观察", "done_means": "做完了就算"}),
    )
    .await;
    let core = komo_gateway::service::test_support::driver_stream::core(&gateway);
    for agent in ["helper", "quiet"] {
        let session = SessionId::from_raw(core.main_session(agent).await.unwrap().0.id);
        let (status, body) = gateway
            .get_json(&format!("/v1/matters?session={session}"))
            .await;
        assert_eq!(status, 403, "{agent}：{body}");
        assert!(
            body["error"]["message"]
                .as_str()
                .unwrap()
                .contains("memory = "),
            "{body}"
        );
        let (status, body) = gateway
            .post_json(
                "/v1/matters",
                in_run(
                    json!({"kind": "goal", "title": "替别人记的事", "done_means": "做完了就算"}),
                    &session,
                    &RunId::from_raw("any"),
                ),
            )
            .await;
        assert_eq!(status, 403, "{agent}：{body}");
    }
    // 共享记忆的默认 Agent 照常看得到。
    let assistant = SessionId::from_raw(core.main_session("assistant").await.unwrap().0.id);
    let (status, body) = gateway
        .get_json(&format!("/v1/matters?session={assistant}"))
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["matters"].as_array().unwrap().len(), 1, "{body}");
}

/// §8：goal 挂一个 monitor，show 里看得到；重复挂不升版；摘掉没挂着的报错；done 的回应带着仍挂着
/// 的触发器，结案后不能再挂、摘，重开后还在。定时不再是挂上去的引用（`docs/redesign.md` P8）：
/// 挂 `cron` 一律拒绝并说明，老数据里残留的 cron 触发器仍读得出、摘得掉。
#[tokio::test]
async fn a_goal_links_a_monitor_and_reminds_on_close() {
    let gateway = start(0).await;
    let goal = post(
        &gateway,
        "/v1/matters",
        json!({"kind": "goal", "title": "owl 发布工单", "done_means": "做完了就算"}),
    )
    .await;
    let id = goal["matter"]["id"].as_str().unwrap().to_string();
    let link = format!("/v1/matters/{id}/link");

    let monitor = json!({"kind": "monitor", "session": "sess-1", "monitor": "3f2a"});
    let first = post(&gateway, &link, json!({"trigger": monitor})).await;
    assert_eq!(first["matter"]["revision"], 2);
    let repeat = post(&gateway, &link, json!({"trigger": monitor})).await;
    assert_eq!(repeat["matter"]["revision"], 2, "重复挂是空操作：{repeat}");
    let (_, shown) = gateway.get_json(&format!("/v1/matters/{id}")).await;
    assert_eq!(shown["matter"]["triggers"], json!([monitor]));
    assert!(shown.get("still_linked").is_none(), "{shown}");

    // 挂 cron：定时是目标自己的配置，不再是引用；monitor 写得不像样：400，什么都不改。
    let (status, body) = gateway
        .post_json(
            &link,
            json!({"trigger": {"kind": "cron", "job": "no-such-job"}}),
        )
        .await;
    assert_eq!(status, 400, "{body}");
    assert!(body.to_string().contains("schedule"), "{body}");
    let (status, body) = gateway
        .post_json(
            &link,
            json!({"trigger": {"kind": "monitor", "session": "sess-1", "monitor": "a b"}}),
        )
        .await;
    assert_eq!(status, 400, "{body}");

    let (status, body) = gateway
        .post_json(
            &format!("/v1/matters/{id}/unlink"),
            json!({"trigger": {"kind": "monitor", "session": "sess-9", "monitor": "zz"}}),
        )
        .await;
    assert_eq!(status, 400, "没挂着的摘不了：{body}");

    let done = post(&gateway, &format!("/v1/matters/{id}/done"), json!({})).await;
    assert_eq!(done["still_linked"], json!([monitor]), "{done}");
    let (status, body) = gateway
        .post_json(
            &link,
            json!({"trigger": {"kind": "monitor", "session": "sess-2", "monitor": "aa"}}),
        )
        .await;
    assert_eq!(status, 409, "结案的不能再挂：{body}");
    let reopened = post(&gateway, &format!("/v1/matters/{id}/reopen"), json!({})).await;
    assert_eq!(reopened["matter"]["triggers"], json!([monitor]));
    assert!(reopened.get("still_linked").is_none(), "{reopened}");
}

/// 定时是目标的一项配置（P8）：创建时带上、`schedule` 改、`unschedule` 去掉，都**不升目标的版本**；
/// 清单与详情里带着它；说明（description）能写能改，是目标自己的内容、升版。
#[tokio::test]
async fn a_goal_carries_its_schedule_without_bumping_its_revision() {
    let gateway = start(0).await;
    let created = post(
        &gateway,
        "/v1/matters",
        json!({"kind": "area", "title": "每天看告警", "description": "看昨晚的告警，挑要处理的",
               "schedule": {"schedule": "0 9 * * *", "timezone": "Asia/Shanghai"}}),
    )
    .await;
    let id = created["matter"]["id"].as_str().unwrap().to_string();
    assert_eq!(created["matter"]["revision"], 1);
    assert_eq!(created["matter"]["description"], "看昨晚的告警，挑要处理的");
    let job = &created["schedule"]["job"];
    assert_eq!(job["id"], id.as_str());
    assert_eq!(job["name"], "每天看告警");
    assert_eq!(job["version"], 1);
    assert!(job["next_run_at"].is_string(), "{job}");
    // 没有写 prompt：到点做的事取目标的说明。
    assert_eq!(job["prompt"], "看昨晚的告警，挑要处理的");

    // 改定时、暂停：目标的版本不动，定时自己的版本只在改定义时 +1。
    let edited = post(
        &gateway,
        &format!("/v1/matters/{id}/schedule"),
        json!({"schedule": {"schedule": "0 10 * * *"}}),
    )
    .await;
    assert_eq!(edited["matter"]["revision"], 1, "{edited}");
    assert_eq!(edited["schedule"]["job"]["version"], 2);
    let paused = post(
        &gateway,
        &format!("/v1/matters/{id}/schedule"),
        json!({"schedule": {"enabled": false}}),
    )
    .await;
    assert_eq!(paused["matter"]["revision"], 1);
    assert_eq!(paused["schedule"]["job"]["status"], "paused");
    assert_eq!(paused["schedule"]["job"]["version"], 2, "暂停不是改定义");

    // 清单与详情里都带着它。
    let (_, list) = gateway.get_json("/v1/matters").await;
    assert_eq!(list["schedules"][0]["job"]["id"], id.as_str(), "{list}");
    let (_, shown) = gateway.get_json(&format!("/v1/matters/{id}")).await;
    assert_eq!(shown["schedule"]["job"]["status"], "paused");

    // 说明是内容：升版；说明变了，没写 prompt 的定时下一次跟着用新说明。
    let edit = post(
        &gateway,
        &format!("/v1/matters/{id}/edit"),
        json!({"description": "只看 P1 告警"}),
    )
    .await;
    assert_eq!(edit["matter"]["revision"], 2);
    assert_eq!(edit["schedule"]["job"]["prompt"], "只看 P1 告警");

    // 去掉：目标还在，定时没了；再去一次报错。
    let gone = post(&gateway, &format!("/v1/matters/{id}/unschedule"), json!({})).await;
    assert!(gone.get("schedule").is_none(), "{gone}");
    assert_eq!(gone["matter"]["revision"], 2);
    let (status, body) = gateway
        .post_json(&format!("/v1/matters/{id}/unschedule"), json!({}))
        .await;
    assert_eq!(status, 400, "{body}");

    // 结案的目标不能再设定时；没有定时的目标 run 不了。
    let done = post(&gateway, &format!("/v1/matters/{id}/retire"), json!({})).await;
    assert_eq!(done["matter"]["state"], "retired");
    let (status, body) = gateway
        .post_json(
            &format!("/v1/matters/{id}/schedule"),
            json!({"schedule": {"schedule": "0 9 * * *"}}),
        )
        .await;
    assert_eq!(status, 409, "{body}");
}

/// 领域也能挂；link 是推进，Run 里没有用户原话也行。
#[tokio::test]
async fn an_area_can_link_a_monitor_from_a_run_without_user_words() {
    let gateway = start(1).await;
    let added = post(
        &gateway,
        "/v1/matters",
        json!({"kind": "area", "title": "告警值班轮换"}),
    )
    .await;
    let id = added["matter"]["id"].as_str().unwrap().to_string();
    let (session, run) = user_run(&gateway, "看一下").await;
    // 该 Run 里有用户的话；换一个没有话的会话 id 构造不了真 Run，这里只验 link 带 session/run
    // 照样走推进那条路（不追加证据）。
    let linked = post(
        &gateway,
        &format!("/v1/matters/{id}/link"),
        in_run(
            json!({"kind": "area",
                   "trigger": {"kind": "monitor", "session": session, "monitor": "9c1d"}}),
            &session,
            &run,
        ),
    )
    .await;
    assert_eq!(
        linked["matter"]["triggers"].as_array().map(Vec::len),
        Some(1)
    );
    assert!(linked["matter"]["evidence"].is_null(), "{linked}");
    let retired = post(&gateway, &format!("/v1/matters/{id}/retire"), json!({})).await;
    assert_eq!(retired["still_linked"].as_array().map(Vec::len), Some(1));
}
