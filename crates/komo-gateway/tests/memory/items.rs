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

    // done 按完成标准结案：没有原话不带核对说明被拒，带了就结案，证据是 Agent 的核对。
    let (status, body) = gateway
        .post_json(
            &format!("/v1/matters/{id}/done"),
            in_run(json!({}), &session, &silent),
        )
        .await;
    assert_eq!(status, 400, "{body}");
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("--checked"),
        "{body}"
    );
    let done = post(
        &gateway,
        &format!("/v1/matters/{id}/done"),
        in_run(json!({"checked": "推到 main，CI 通过"}), &session, &silent),
    )
    .await;
    assert_eq!(done["matter"]["state"], "done", "{done}");
    let evidence = &done["matter"]["evidence"][0];
    assert_eq!(evidence["reference"]["kind"], "check", "{done}");
    assert_eq!(
        evidence["reference"]["note"], "推到 main，CI 通过",
        "{done}"
    );
    assert_eq!(evidence["provenance"], "model_inference", "{done}");
}

/// 给别人用的 Agent（`memory = private / off`）的会话：读写一律拒（§2）。
#[tokio::test]
async fn a_private_or_off_session_cannot_see_or_change_items() {
    let gateway = start(0).await;
    post(
        &gateway,
        "/v1/matters",
        json!({"kind": "goal", "title": "发布观察", "done_means": "做完了就算"}),
    )
    .await;
    let core = komo_gateway::service::test_support::driver_stream::core(&gateway);
    for agent in [HELPER_ID, QUIET_ID] {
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
    let assistant = SessionId::from_raw(core.main_session(ASSISTANT_ID).await.unwrap().0.id);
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

fn message_of(body: &Value) -> &str {
    body["error"]["message"].as_str().unwrap_or_default()
}

/// 7.6 的校验：每条拒绝都带着下一步的命令（`docs/lean.md` §7.6），不退化成"参数错误"。
#[tokio::test]
async fn item_commands_refuse_with_the_next_step() {
    let gateway = start(1).await;
    let (session, run) = user_run(&gateway, "盯一下 owl 发布").await;

    // add：没有完成标准。
    let (status, body) = gateway
        .post_json("/v1/matters", json!({"kind": "goal", "title": "发布观察"}))
        .await;
    assert_eq!(status, 400, "{body}");
    assert!(
        message_of(&body).contains("Item 要写完成标准：--done-means"),
        "{body}"
    );
    let id = post(
        &gateway,
        "/v1/matters",
        json!({"kind": "goal", "title": "发布观察", "done_means": "线上 5xx 低于 0.1%"}),
    )
    .await["matter"]["id"]
        .as_str()
        .unwrap()
        .to_string();

    // wait：没有唤醒，或者唤醒叫不醒它。
    let wait = format!("/v1/matters/{id}/wait");
    let (status, body) = gateway
        .post_json(&wait, json!({"waiting_for": "CI 跑完"}))
        .await;
    assert_eq!(status, 400, "{body}");
    let text = message_of(&body);
    assert!(text.contains("不能只标 waiting 而不挂唤醒"), "{body}");
    assert!(
        text.contains(&format!("komo automation create --after 30m --item {id}")),
        "{body}"
    );
    for wake in ["monitor:#nope00", "worker:#nope00", "nope00"] {
        let (status, body) = gateway
            .post_json(&wait, json!({"waiting_for": "CI 跑完", "wake": wake}))
            .await;
        assert_eq!(status, 409, "{wake}：{body}");
        assert!(message_of(&body).contains("现在叫不醒"), "{body}");
        assert!(
            message_of(&body).contains("komo automation create --after 30m"),
            "{body}"
        );
    }
    let (status, body) = gateway
        .post_json(&wait, json!({"waiting_for": "CI 跑完", "wake": "a:b:c"}))
        .await;
    assert_eq!(status, 400, "{body}");
    assert!(message_of(&body).contains("--wake"), "{body}");

    // ask：只能在 Run 里问；选项 2–5 个；推荐项是其中之一。
    let ask = format!("/v1/matters/{id}/ask");
    let (status, body) = gateway
        .post_json(&ask, json!({"question": "回滚吗？", "options": ["A", "B"]}))
        .await;
    assert_eq!(status, 403, "{body}");
    assert!(message_of(&body).contains("KOMO_SESSION"), "{body}");
    let one = in_run(
        json!({"question": "回滚吗？", "options": ["A"]}),
        &session,
        &run,
    );
    let (status, body) = gateway.post_json(&ask, one).await;
    assert_eq!(status, 400, "{body}");
    assert!(
        message_of(&body).contains("选项要 2–5 个，收到 1 个"),
        "{body}"
    );
    let six = in_run(
        json!({"question": "回滚吗？", "options": ["A", "B", "C", "D", "E", "F"]}),
        &session,
        &run,
    );
    let (status, body) = gateway.post_json(&ask, six).await;
    assert_eq!(status, 400, "{body}");
    assert!(message_of(&body).contains("收到 6 个"), "{body}");
    let stray = in_run(
        json!({"question": "回滚吗？", "options": ["A", "B"], "recommend": "C"}),
        &session,
        &run,
    );
    let (status, body) = gateway.post_json(&ask, stray).await;
    assert_eq!(status, 400, "{body}");
    assert!(
        message_of(&body).contains("--recommend 要写某个选项的原文"),
        "{body}"
    );

    // answer：Run 里调用被拒（只有用户这一侧能答）。
    let answer = in_run(json!({"question": "q1", "answer": "A"}), &session, &run);
    let (status, body) = gateway
        .post_json(&format!("/v1/matters/{id}/answer"), answer)
        .await;
    assert_eq!(status, 403, "{body}");
    assert!(message_of(&body).contains("答复只能由用户给出"), "{body}");
    // 用户这一侧：没有这个问题。
    let (status, body) = gateway
        .post_json(
            &format!("/v1/matters/{id}/answer"),
            json!({"question": "q1", "answer": "A"}),
        )
        .await;
    assert_eq!(status, 409, "{body}");
    assert!(message_of(&body).contains("没有问题 #q1"), "{body}");
}

/// 评论：操作者的备注进日志，重发同一个键不重复；详情里带着，状态读出来是 planned；
/// waiting 挂着定时当唤醒是有效的，唤醒没了就标 `no_wake`。
#[tokio::test]
async fn notes_are_logged_and_a_waiting_item_loses_its_wake_flag() {
    let gateway = start(1).await;
    let (session, run) = user_run(&gateway, "盯一下 owl 发布").await;
    let id = post(
        &gateway,
        "/v1/matters",
        json!({"kind": "goal", "title": "发布观察", "done_means": "线上 5xx 低于 0.1%"}),
    )
    .await["matter"]["id"]
        .as_str()
        .unwrap()
        .to_string();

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
    let notes = shown["overview"]["notes"].as_array().unwrap();
    assert_eq!(notes.len(), 2, "{shown}");
    assert_eq!(notes[0]["author"], "operator");
    assert_eq!(shown["status"]["display"], "planned");

    // waiting 挂一个定时当唤醒；定时一去掉，没有东西会叫醒它。
    post(
        &gateway,
        &format!("/v1/matters/{id}/schedule"),
        json!({"schedule": {"schedule": "0 9 * * *", "timezone": "UTC", "command": "true"}}),
    )
    .await;
    post(
        &gateway,
        &format!("/v1/matters/{id}/wait"),
        json!({"waiting_for": "CI 跑完", "wake": id}),
    )
    .await;
    let listed = gateway.get_json("/v1/matters").await.1;
    assert_eq!(listed["status"][&id]["display"], "waiting", "{listed}");
    assert!(listed["status"][&id].get("no_wake").is_none(), "{listed}");
    post(&gateway, &format!("/v1/matters/{id}/unschedule"), json!({})).await;
    let listed = gateway.get_json("/v1/matters").await.1;
    assert_eq!(listed["status"][&id]["no_wake"], true, "{listed}");
}

#[tokio::test]
async fn unlink_current_wake_does_not_reactivate_the_previous_schedule() {
    let gw = start(1).await;
    let mut ids = Vec::new();
    for title in ["旧计划", "等 CI"] {
        let goal = post(
            &gw,
            "/v1/matters",
            json!({
                "kind":"goal", "title":title, "done_means":"核对结果",
                "schedule":{"schedule":"0 9 * * *", "timezone":"UTC", "command":"true"}
            }),
        )
        .await;
        ids.push(goal["matter"]["id"].as_str().unwrap().to_owned());
    }
    let id = &ids[1];
    for wake in &ids {
        post(
            &gw,
            &format!("/v1/matters/{id}/wait"),
            json!({"waiting_for":"等 CI", "wake":wake}),
        )
        .await;
    }
    post(
        &gw,
        &format!("/v1/matters/{id}/unlink"),
        json!({"trigger":{"kind":"cron","job":id}}),
    )
    .await;
    let (_, detail) = gw.get_json(&format!("/v1/matters/{id}")).await;
    assert_eq!(
        detail["matter"]["triggers"],
        json!([{"kind":"cron","job":ids[0]}])
    );
    assert_eq!(detail["status"]["display"], "stale");
    let (_, list) = gw.get_json("/v1/matters").await;
    assert_eq!(list["status"][id]["no_wake"], true);
}

#[tokio::test]
async fn activity_done_pages_keep_their_place_when_an_item_closes() {
    let gw = start(1).await;
    let mut ids = Vec::new();
    for title in ["一", "二", "三", "四"] {
        let goal = post(
            &gw,
            "/v1/matters",
            json!({
                "kind":"goal","title":title,"done_means":"验完"
            }),
        )
        .await;
        ids.push(goal["matter"]["id"].as_str().unwrap().to_owned());
    }
    for id in &ids[..3] {
        post(&gw, &format!("/v1/matters/{id}/done"), json!({})).await;
    }
    let (_, full) = gw.get_json("/v1/activity").await;
    let (_, page) = gw.get_json("/v1/activity?done_limit=2").await;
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
