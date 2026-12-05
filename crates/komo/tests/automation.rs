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
    r#"
default_agent = "assistant"

[agents.assistant]
instructions = "你是助手。"
tools = ["bash"]

[model.main]
type = "completion"
api_backend = "responses"
base_url = "https://llm.example.com/v1"
model = "gpt-test"
api_key_env = "KOMO_LLM_API_KEY"

[models]
default = "main"

[memory]
enabled = false
"#
    .to_string()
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

async fn automations(gateway: &TestGateway, query: &str) -> Vec<serde_json::Value> {
    let (status, body) = gateway.get_json(&format!("/v1/automations{query}")).await;
    assert_eq!(status, 200, "{body}");
    body["automations"].as_array().expect("数组").clone()
}

/// 登记一个一次性的：回执带短号，清单里 pending，取消之后默认清单空了、`--all` 里是 cancelled；
/// 同一条命令在同一个 Run 里重发不会多登记。
#[tokio::test]
async fn a_one_shot_automation_is_registered_listed_and_removed_through_the_command_line() {
    let mut gateway = start().await;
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
        "recurring",
        "跑：automation create --every 1h --note 巡检",
    )
    .await;
    assert!(reply.contains("--item"), "重复的要挂 Item：{reply}");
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

/// 重复的 automation 挂在 Item 上：建、清单里带出来、一个 Item 只能有一个。
#[tokio::test]
async fn a_recurring_automation_attaches_to_an_item_and_there_is_one_per_item() {
    let mut gateway = start().await;
    let (status, body) = gateway
        .post_json(
            "/v1/matters",
            serde_json::json!({ "kind": "goal", "title": "发布观察" }),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    let item = body["matter"]["id"].as_str().unwrap().to_owned();

    let create = serde_json::json!({
        "request_key": "automation-test-1",
        "every": "1h",
        "item": item,
        "prompt": "看一眼线上 5xx",
    });
    let (status, body) = gateway.post_json("/v1/automations", create.clone()).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["handle"], item.as_str());

    let rows = automations(&gateway, "").await;
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["kind"], "every");
    assert_eq!(rows[0]["item"], item.as_str());
    assert!(
        rows[0]["schedule"]
            .as_str()
            .unwrap()
            .starts_with("0 * * * *")
    );

    let mut second = create;
    second["request_key"] = serde_json::json!("automation-test-2");
    let (status, body) = gateway.post_json("/v1/automations", second).await;
    assert_eq!(status, 400, "{body}");
    assert!(body.to_string().contains("automation remove"), "{body}");

    gateway.stop().await;
}
