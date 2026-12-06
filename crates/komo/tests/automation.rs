//! `komo automation`（`docs/lean.md` §2.2、§6.4）：模型在脚本的 shell 里跑**真的 `komo` 命令行**登记 / 清单 /
//! 取消一次性定时唤醒，重复的 automation 要挂 Item。到点触发、重启后过期即发、只交回一次、限额的细分用例
//! 在 `komo-runtime` 的 `durable/harness/tests/wake.rs`（暂停时钟）；这里是端到端的命令行与 HTTP 面。
//!
//! 真数据目录、真 `service::start`、真子进程；模型是按输入分流的脚本。

use std::sync::Arc;

use komo_gateway::service::test_support::driver_stream::{DriverStream, open_session, say};
use komo_gateway::service::test_support::harness::{
    GatewayBuilder, TestGateway, call_round, text_round,
};
use komo_kernel::traits::{LlmClient, TurnDriver};
use komo_kernel::types::model::TokenUsage;
use komo_kernel::types::turn::{LlmError, Round, RoundInput, TurnRequest};

fn config() -> String {
    komo_gateway::service::test_support::harness::config_toml("")
}

/// `跑：<参数>` → 调 `bash` 跑 `komo <参数>`，再把工具结果原样念出来；其他原样回一句。
struct CliLlm;

fn last_user_text(req: &TurnRequest) -> String {
    req.messages
        .iter()
        .rev()
        .find(|message| message.role == komo_kernel::types::turn::Role::User)
        .and_then(|message| message.text.clone())
        .unwrap_or_default()
}

#[async_trait::async_trait]
impl LlmClient for CliLlm {
    async fn begin_turn(&self, req: TurnRequest) -> Result<Box<dyn TurnDriver>, LlmError> {
        let input = last_user_text(&req);
        let script = match input.strip_prefix("跑：") {
            Some(args) => Some(format!("{} {args}", env!("CARGO_BIN_EXE_komo"))),
            None => None,
        };
        Ok(Box::new(Driver { script, input }))
    }
}

struct Driver {
    script: Option<String>,
    input: String,
}

#[async_trait::async_trait]
impl TurnDriver for Driver {
    async fn next(&mut self, input: RoundInput) -> Result<Round, LlmError> {
        match (&self.script, input) {
            (None, _) => text_round(1, &self.input),
            (Some(command), RoundInput::First) => call_round(
                1,
                "pc-bash",
                "bash",
                serde_json::json!({ "command": command }),
            ),
            (Some(_), RoundInput::ToolResults { results, .. }) => {
                let text = results
                    .first()
                    .map(|result| result.content.clone())
                    .unwrap_or_default();
                text_round(2, &text)
            }
        }
    }

    fn usage(&self) -> TokenUsage {
        TokenUsage::default()
    }
}

async fn start() -> TestGateway {
    let llm = Arc::new(CliLlm) as Arc<dyn LlmClient>;
    GatewayBuilder::new(&config())
        .llm(Arc::clone(&llm))
        .stream(DriverStream::new(llm))
        .start()
        .await
}

/// 回执里 `handle=` 那一行。
fn handle_of(reply: &str) -> String {
    reply
        .lines()
        .find_map(|line| line.trim().strip_prefix("handle="))
        .unwrap_or_else(|| panic!("回执里没有句柄：{reply}"))
        .trim()
        .to_owned()
}

async fn all_automations(gateway: &TestGateway, query: &str) -> Vec<serde_json::Value> {
    let (status, body) = gateway.get_json(&format!("/v1/automations{query}")).await;
    assert_eq!(status, 200, "{body}");
    body["automations"].as_array().expect("数组").clone()
}

async fn automations(gateway: &TestGateway, query: &str) -> Vec<serde_json::Value> {
    all_automations(gateway, query)
        .await
        .into_iter()
        .filter(|row| !row["builtin"].as_bool().unwrap_or(false))
        .collect()
}

/// Tidy-up 在列表里：没整理过时没有算得准的「下一次」，所以不带 `next`（不是 epoch），
/// `schedule` 写"每天一次，Agent 空闲时"；命令行那一行同样没有「下一次」。
#[tokio::test]
async fn the_tidy_up_built_in_shows_a_daily_when_idle_schedule_and_no_made_up_next_time() {
    let mut gateway = start().await;
    let rows = all_automations(&gateway, "").await;
    let tidy = rows
        .iter()
        .find(|row| {
            row["id"]
                == format!(
                    "tidy-up:{}",
                    komo_gateway::service::test_support::DEFAULT_BOT_ID
                )
        })
        .expect("Tidy-up 默认开，就在列表里");
    assert_eq!(tidy["builtin"], true, "{tidy}");
    assert_eq!(tidy["schedule"], "每天一次，Agent 空闲时", "{tidy}");
    assert!(
        tidy.get("next").is_none(),
        "没法提前算准就不给 next：{tidy}"
    );
    gateway.stop().await;
}

/// 登记一个一次性的：回执带短号，清单里 pending，取消之后默认清单空了、`--all` 里是 cancelled；
/// 同一条命令在同一个 Run 里重发不会多登记。
#[tokio::test]
async fn a_one_shot_automation_is_registered_listed_and_removed_through_the_command_line() {
    let mut gateway = start().await;
    let initial = all_automations(&gateway, "").await;
    let expected_la = format!(
        "look-around:{}",
        komo_gateway::service::test_support::DEFAULT_BOT_ID
    );
    let look_around = initial
        .iter()
        .find(|row| row["id"] == expected_la)
        .expect("主动看看默认就在 automation 列表里");
    assert_eq!(look_around["builtin"], true, "{look_around}");
    assert_eq!(look_around["state"], "active", "{look_around}");

    let session = open_session(&gateway).await;

    let reply = say(
        &gateway,
        &session,
        "create",
        "跑：automation create --after 5m --title 看CI --note 看发布是否完成",
    )
    .await;
    assert!(reply.contains("已登记 #"), "{reply}");
    let handle = handle_of(&reply);

    let rows = automations(&gateway, "").await;
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["id"], handle.as_str());
    assert_eq!(rows[0]["kind"], "once");
    assert_eq!(rows[0]["state"], "pending");
    assert_eq!(rows[0]["title"], "看CI");
    assert_eq!(rows[0]["session"], session.as_str());

    let reply = say(
        &gateway,
        &session,
        "remove",
        &format!("跑：automation remove {handle}"),
    )
    .await;
    assert!(reply.contains("已取消"), "{reply}");
    assert!(automations(&gateway, "").await.is_empty());
    let all = automations(&gateway, "?all=true").await;
    assert_eq!(all[0]["state"], "cancelled", "{all:?}");

    gateway.stop().await;
}

/// 太近、没给时间、两种时间混着给：命令行的报错写明下一步。
#[tokio::test]
async fn a_bad_automation_request_is_refused_with_the_next_step() {
    let mut gateway = start().await;
    let initial = all_automations(&gateway, "").await;
    let expected_la = format!(
        "look-around:{}",
        komo_gateway::service::test_support::DEFAULT_BOT_ID
    );
    let look_around = initial
        .iter()
        .find(|row| row["id"] == expected_la)
        .expect("主动看看默认就在 automation 列表里");
    assert_eq!(look_around["builtin"], true, "{look_around}");
    assert_eq!(look_around["state"], "active", "{look_around}");

    let session = open_session(&gateway).await;

    let reply = say(
        &gateway,
        &session,
        "soon",
        "跑：automation create --after 10s",
    )
    .await;
    assert!(reply.contains("60 秒"), "{reply}");
    let reply = say(
        &gateway,
        &session,
        "both",
        "跑：automation create --after 5m --every 1h",
    )
    .await;
    assert!(
        reply.contains("--after") || reply.contains("cannot be used"),
        "{reply}"
    );
    let reply = say(
        &gateway,
        &session,
        "short",
        "跑：automation create --every 5m --item g-1 --note x",
    )
    .await;
    assert!(reply.contains("10 分钟"), "{reply}");
    assert!(automations(&gateway, "?all=true").await.is_empty());

    gateway.stop().await;
}

/// 删会话时它名下待触发的一次性唤醒一并取消。
#[tokio::test]
async fn deleting_the_session_cancels_its_pending_automations() {
    let mut gateway = start().await;
    let initial = all_automations(&gateway, "").await;
    let expected_la = format!(
        "look-around:{}",
        komo_gateway::service::test_support::DEFAULT_BOT_ID
    );
    let look_around = initial
        .iter()
        .find(|row| row["id"] == expected_la)
        .expect("主动看看默认就在 automation 列表里");
    assert_eq!(look_around["builtin"], true, "{look_around}");
    assert_eq!(look_around["state"], "active", "{look_around}");

    let session = open_session(&gateway).await;
    say(
        &gateway,
        &session,
        "create",
        "跑：automation create --after 5m --note 稍后",
    )
    .await;
    assert_eq!(automations(&gateway, "").await.len(), 1);

    gateway.soft_delete(&session).await;
    assert!(automations(&gateway, "").await.is_empty());
    let all = automations(&gateway, "?all=true").await;
    assert_eq!(all[0]["state"], "cancelled", "{all:?}");

    gateway.stop().await;
}

/// 重复的 automation 存在独立的表里：不挂 Item 也行；挂了就带着关联，一个 Item 可以有好几个。
#[tokio::test]
async fn a_recurring_automation_needs_no_item_and_one_item_can_have_several() {
    let mut gateway = start().await;
    let (status, body) = gateway
        .post_json(
            "/v1/matters",
            serde_json::json!({ "kind": "goal", "title": "发布观察", "done_means": "做完了就算" }),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    let item = body["matter"]["id"].as_str().unwrap().to_owned();

    let standalone_body = serde_json::json!({
        "request_key": "automation-test-1",
        "every": "1h",
        "title": "线上巡检",
        "prompt": "看一眼线上 5xx",
    });
    let (status, body) = gateway
        .post_json("/v1/automations", standalone_body.clone())
        .await;
    assert_eq!(status, 200, "不挂 Item 也能建：{body}");
    let standalone = body["handle"].as_str().unwrap().to_owned();

    for (n, prompt) in ["看 CI", "看监控"].into_iter().enumerate() {
        let (status, body) = gateway
            .post_json(
                "/v1/automations",
                serde_json::json!({
                    "request_key": format!("automation-test-item-{n}"),
                    "cron": "0 9 * * *",
                    "item": item,
                    "prompt": prompt,
                }),
            )
            .await;
        assert_eq!(status, 200, "{body}");
    }
    // 同一个键重发：同一个回话，不多建。
    let (status, again) = gateway.post_json("/v1/automations", standalone_body).await;
    assert_eq!(status, 200, "{again}");
    assert_eq!(again["handle"], standalone.as_str());

    let rows = automations(&gateway, "").await;
    assert_eq!(rows.len(), 3, "{rows:?}");
    let linked = rows
        .iter()
        .filter(|row| row["item"] == item.as_str())
        .count();
    assert_eq!(linked, 2, "{rows:?}");
    let alone = rows
        .iter()
        .find(|row| row["id"] == standalone.as_str())
        .unwrap();
    assert!(alone["item"].is_null(), "{alone}");
    assert_eq!(alone["title"], "线上巡检");

    // 挂了不存在的 Item：被拒。
    let (status, body) = gateway
        .post_json(
            "/v1/automations",
            serde_json::json!({
                "request_key": "automation-test-ghost",
                "every": "1h",
                "item": "no-such-item",
                "prompt": "x",
            }),
        )
        .await;
    assert_ne!(status, 200, "{body}");

    gateway.stop().await;
}
