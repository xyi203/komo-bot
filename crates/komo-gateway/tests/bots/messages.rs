//! bot 之间发消息（`docs/redesign-bots.md` §3）与用户换事项负责人（§4）。

use komo_app::bot::bot_messages::{self, Sent};
use komo_app::error::OperationResult;
use komo_gateway::service::test_support::harness::{Gw, outcome};
use komo_kernel::durable::legacy_ids;
use komo_kernel::protocol::http::CallerIdentity;
use komo_runtime::durable::harness::Harness;

use super::*;

const LEDGER_ID: &str = "019a0000-0000-7000-8000-000000000002";
const QUIET_ID: &str = "019a0000-0000-7000-8000-000000000003";

/// 每个 bot 的主会话 id。
async fn sessions(gateway: &Gw) -> std::collections::BTreeMap<String, String> {
    let (_, list) = gateway.get_json("/v1/bots").await;
    list["bots"]
        .as_array()
        .unwrap()
        .iter()
        .map(|bot| {
            (
                bot["id"].as_str().unwrap().to_owned(),
                bot["session"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}

/// 会话里此刻在跑的那一轮（Run id）。
async fn live_run(gateway: &Gw, session: &str) -> Option<String> {
    let core = gateway.state().core().unwrap();
    let record = core.session(session).await.unwrap();
    let live = Harness::live(&*core.storage, record.current_branch)
        .await
        .unwrap();
    live.run
        .and_then(|run| run.inputs.first().copied())
        .map(|first| legacy_ids::run_id(first).to_string())
}

async fn send(
    gateway: &Gw,
    (session, run): (&str, &str),
    key: &str,
    to: &str,
    kind: &str,
    body: &str,
) -> (u16, Value) {
    let request = json!({
        "caller": {"session": session, "run": run},
        "request_key": key, "to": to, "kind": kind, "body": body,
    });
    let request = serde_json::from_value(request).unwrap();
    mail(bot_messages::send(gateway.state().bots(), request).await)
}

/// 护栏拒掉的（内层 `Err`）记成 403，发出去的回消息编号与是不是重发。
fn mail(result: OperationResult<Result<Sent, String>>) -> (u16, Value) {
    match result {
        Ok(Ok(sent)) => (
            200,
            json!({ "handle": sent.view.id, "repeated": sent.repeated }),
        ),
        Ok(Err(text)) => (403, json!(text)),
        Err(error) => outcome::<()>(Err(error)),
    }
}

/// 提问唤醒收件方；护栏（自己、不存在、不接受、答复轮只答复、每天条数）都拒并说原因；答复写回原消息；
/// bot 发起的那一轮不能改设置。
#[tokio::test]
async fn a_question_wakes_the_other_bot_and_the_guards_refuse_with_reasons() {
    let home = Home::with_config(&config_toml(""));
    write_bot(
        home.path(),
        "ledger",
        LEDGER_ID,
        "ledger",
        "main",
        "bot_messages_per_day = 3\n",
    );
    write_bot(
        home.path(),
        "quiet",
        QUIET_ID,
        "quiet",
        "main",
        "accept_bot_messages = false\n",
    );
    let gate = Gate::new();
    home.install_tools(vec![gate.tool()]);
    let llm = FakeLlm::new(vec![
        vec![
            call_round(1, "c1", "gate", json!({})),
            text_round(2, "问完了"),
        ],
        vec![
            call_round(1, "c2", "gate", json!({})),
            text_round(2, "答完了"),
        ],
    ]);
    let gateway = home.start(llm).await;
    let homes = sessions(&gateway).await;
    let ledger = homes[LEDGER_ID].clone();
    let assistant = homes[DEFAULT_BOT_ID].clone();

    let run = gateway
        .submit(&SessionId::from_raw(&ledger), "work-1", "对一下这个月的账")
        .await
        .run
        .to_string();
    gate.wait_entered(1).await;
    let me = (ledger.as_str(), run.as_str());

    let (status, body) = send(&gateway, me, "k0", "ledger", "question", "自问自答").await;
    assert_eq!(status, 400, "不能发给自己：{body}");
    let (status, body) = send(&gateway, me, "k0", "ghost", "question", "在吗").await;
    assert_eq!(status, 404, "{body}");
    let (status, body) = send(&gateway, me, "k0", "quiet", "question", "在吗").await;
    assert_eq!(status, 403, "{body}");
    assert!(body.to_string().contains("不接受"), "{body}");

    let (status, sent) = send(
        &gateway,
        me,
        "k1",
        "assistant",
        "question",
        "上月报销交了吗？",
    )
    .await;
    assert_eq!(status, 200, "{sent}");
    assert_eq!(sent["handle"], "m1", "{sent}");
    let (status, again) = send(
        &gateway,
        me,
        "k1",
        "assistant",
        "question",
        "上月报销交了吗？",
    )
    .await;
    assert_eq!(status, 200, "{again}");
    assert_eq!(again["repeated"], true, "{again}");
    // 发件方对话里那一行（bot.sent → line.reply），网页据首行画成「已问 assistant：…」。
    let shown =
        serde_json::to_string(&gateway.events(&SessionId::from_raw(&ledger)).await).unwrap();
    assert!(
        shown.contains("[已发给 bot assistant · question m1]"),
        "{shown}"
    );

    // 提问唤醒了 assistant：它那一轮停在 gate 里。
    gate.wait_entered(2).await;
    let woken = live_run(&gateway, &assistant)
        .await
        .expect("assistant 被唤醒");
    let them = (assistant.as_str(), woken.as_str());
    let (status, body) = send(&gateway, them, "k2", "ledger", "handoff", "你来交").await;
    assert_eq!(status, 403, "答复轮只能答复：{body}");
    assert!(body.to_string().contains("只能"), "{body}");
    let (status, body) = gateway
        .post_json(
            "/v1/tidy-up",
            json!({"enabled": false, "caller": {"session": assistant, "run": woken}}),
        )
        .await;
    assert_eq!(status, 403, "bot 发起的轮次不能改设置：{body}");

    let caller: CallerIdentity =
        serde_json::from_value(json!({"session": assistant, "run": woken})).unwrap();
    let reply = async |key: &str, text: &str| {
        let bots = gateway.state().bots();
        mail(bot_messages::reply(bots, &caller, key.into(), "m1", text.into()).await)
    };
    let (status, body) = reply("r1", "交了，12 号").await;
    assert_eq!(status, 200, "{body}");
    let (status, body) = reply("r2", "改个说法").await;
    assert_eq!(status, 403, "{body}");
    assert!(body.to_string().contains("已经答复过"), "{body}");

    let (_, mail) = gateway
        .get_json(&format!("/v1/bots/{LEDGER_ID}/messages"))
        .await;
    let first = &mail["messages"][0];
    assert_eq!(first["kind"], "question", "{mail}");
    assert_eq!(first["from_name"], "ledger", "{mail}");
    assert_eq!(first["to_name"], "assistant", "{mail}");
    assert_eq!(first["reply"]["body"], "交了，12 号", "{mail}");

    // 每天条数：ledger 上限 3，已经发了 1 条。
    for key in ["s1", "s2"] {
        let (status, body) =
            send(&gateway, me, key, "assistant", "status", "进度：对到 20 号").await;
        assert_eq!(status, 200, "{body}");
    }
    let (status, body) = send(&gateway, me, "s3", "assistant", "status", "进度：对完了").await;
    assert_eq!(status, 403, "{body}");
    assert!(body.to_string().contains("上限 3"), "{body}");

    assert_eq!(bot_messages::peers(gateway.state().bots(), None).len(), 3);
    gate.release();
}

/// 用户在事项详情里换负责人：转给 bot 记一条 handoff（发件方是用户），转回用户清掉；存量事项都归用户。
#[tokio::test]
async fn the_owner_hands_an_item_to_a_bot_and_takes_it_back() {
    let home = Home::with_config(&config_toml(""));
    write_bot(home.path(), "ledger", LEDGER_ID, "ledger", "main", "");
    let gateway = home.start(FakeLlm::finisher("好")).await;

    let (status, added) = gateway
        .post_json(
            "/v1/matters",
            json!({"kind": "goal", "title": "报销 11 月", "done_means": "报销单提交"}),
        )
        .await;
    assert_eq!(status, 200, "{added}");
    let item = added["matter"]["id"].as_str().unwrap().to_owned();
    assert!(added["matter"].get("assignee").is_none(), "{added}");

    let (status, body) = gateway
        .post_json(
            &format!("/v1/matters/{item}/assignee"),
            json!({"assignee": "ledger", "note": "发票在邮箱里"}),
        )
        .await;
    assert_eq!(status, 204, "{body}");
    let (_, detail) = gateway.get_json(&format!("/v1/matters/{item}")).await;
    assert_eq!(detail["matter"]["assignee"], LEDGER_ID, "{detail}");
    let (_, mail) = gateway
        .get_json(&format!("/v1/bots/{LEDGER_ID}/messages"))
        .await;
    assert_eq!(mail["messages"][0]["kind"], "handoff", "{mail}");
    assert_eq!(mail["messages"][0]["from"], "owner", "{mail}");
    assert_eq!(mail["messages"][0]["item"], item.as_str(), "{mail}");
    assert_eq!(mail["messages"][0]["body"], "发票在邮箱里", "{mail}");

    let (status, _) = gateway
        .post_json(
            &format!("/v1/matters/{item}/assignee"),
            json!({"assignee": "owner"}),
        )
        .await;
    assert_eq!(status, 204);
    let (_, detail) = gateway.get_json(&format!("/v1/matters/{item}")).await;
    assert!(detail["matter"].get("assignee").is_none(), "{detail}");
    let (_, mail) = gateway
        .get_json(&format!("/v1/bots/{LEDGER_ID}/messages"))
        .await;
    assert_eq!(
        mail["messages"].as_array().unwrap().len(),
        1,
        "转回用户不发消息：{mail}"
    );
}
