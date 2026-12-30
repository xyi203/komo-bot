//! 主动看看（`docs/lean.md` §7.8、§10「5d 自维护」）：
//! - 默认开启、频率 twice-daily、在定时清单里作为内置项；`PUT /v1/look-around` 更新配置；
//! - 到点起只读新会话，shell 子调用按 `;` `&&` `||` 切段校验白名单，白名单外 / 管道 / `$(...)` / 重定向被拒；
//! - 提建议（`tools.item` 的 suggest）只在这个 Run 里可用，每次最多 3 条；
//! - 采纳把 `ask` 当成用户消息送进主会话；忽略记为否掉，并在下次主动看看提示里带上历史。

use std::sync::{Arc, Mutex};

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

const DEFAULT_BOT_ID: &str = komo_gateway::service::test_support::DEFAULT_BOT_ID;

fn last_user_text(req: &TurnRequest) -> String {
    req.messages
        .iter()
        .rev()
        .find(|message| message.role == komo_kernel::types::turn::Role::User)
        .and_then(|message| message.text.clone())
        .unwrap_or_default()
}

struct LookAroundLlm {
    prompts: Mutex<Vec<String>>,
}

impl LookAroundLlm {
    fn new() -> Self {
        Self {
            prompts: Mutex::new(Vec::new()),
        }
    }
}

#[async_trait::async_trait]
impl LlmClient for LookAroundLlm {
    async fn begin_turn(&self, req: TurnRequest) -> Result<Box<dyn TurnDriver>, LlmError> {
        let input = last_user_text(&req);
        if input.contains("这是一次只读的「主动看看」") {
            self.prompts.lock().unwrap().push(input.clone());
            let run_index = self.prompts.lock().unwrap().len();
            return Ok(Box::new(LookAroundDriver {
                step: 0,
                run_index,
                tool_outputs: Vec::new(),
            }));
        }
        if let Some(args) = input.strip_prefix("item：") {
            return Ok(Box::new(SingleCallDriver {
                call: Some(serde_json::from_str(args).unwrap()),
            }));
        }
        Ok(Box::new(EchoDriver { input }))
    }
}

struct EchoDriver {
    input: String,
}

#[async_trait::async_trait]
impl TurnDriver for EchoDriver {
    async fn next(&mut self, _input: RoundInput) -> Result<Round, LlmError> {
        text_round(1, &format!("主会话收到：{}", self.input))
    }

    fn usage(&self) -> TokenUsage {
        TokenUsage {
            input: Some(100),
            output: Some(50),
            ..Default::default()
        }
    }
}

struct SingleCallDriver {
    call: Option<serde_json::Value>,
}

#[async_trait::async_trait]
impl TurnDriver for SingleCallDriver {
    async fn next(&mut self, input: RoundInput) -> Result<Round, LlmError> {
        match (self.call.take(), input) {
            (Some(args), RoundInput::First) => call_round(1, "c-single", "item", args),
            (None, RoundInput::ToolResults { results, .. }) => {
                let text = results
                    .first()
                    .map(|r| r.content.clone())
                    .unwrap_or_default();
                text_round(2, &text)
            }
            _ => text_round(2, "unexpected"),
        }
    }

    fn usage(&self) -> TokenUsage {
        TokenUsage::default()
    }
}

struct LookAroundDriver {
    step: u32,
    run_index: usize,
    tool_outputs: Vec<String>,
}

#[async_trait::async_trait]
impl TurnDriver for LookAroundDriver {
    async fn next(&mut self, input: RoundInput) -> Result<Round, LlmError> {
        // 用量跟在 `Round` 上（`TurnDriver::usage` 已经没有人读）：成本才算得出来。
        let mut round = self.step_round(input)?;
        round.usage = self.usage();
        Ok(round)
    }

    fn usage(&self) -> TokenUsage {
        TokenUsage {
            input: Some(1_000),
            output: Some(200),
            ..Default::default()
        }
    }
}

impl LookAroundDriver {
    fn step_round(&mut self, input: RoundInput) -> Result<Round, LlmError> {
        if let RoundInput::ToolResults { results, .. } = input {
            for r in results {
                self.tool_outputs.push(r.content);
            }
        }
        if self.run_index > 1 {
            return text_round(1, "NO_REPLY");
        }
        self.step += 1;
        let suggest = |title: &str, why: &str, ask: &str| {
            let args =
                serde_json::json!({ "action": "suggest", "title": title, "why": why, "ask": ask });
            ("item", args)
        };
        let bash = |command: &str| ("bash", serde_json::json!({ "command": command }));
        let (tool, args) = match self.step {
            // 只读的动作：应放行
            1 => ("item", serde_json::json!({ "action": "list" })),
            // 白名单外命令：应拒绝
            2 => bash("ls -la"),
            // 管道：应拒绝
            3 => bash("git log | cat"),
            // $(...)：应拒绝
            4 => bash("git log $(pwd)"),
            // 重定向：应拒绝
            5 => bash("git status > /tmp/look-around-out"),
            // 提 3 条建议，第 4 条应被拒
            6 => {
                let (tool, mut args) =
                    suggest("查看 PR 评审", "有个 PR 等你批", "帮我看下待评审的 PR");
                args["link"] = "https://github.com/org/repo/pull/1".into();
                (tool, args)
            }
            7 => suggest(
                "检查挂掉的 CI",
                "主分支检查失败",
                "查一下主分支 CI 为什么挂了",
            ),
            8 => suggest("跟进未回复的问题", "有事项在等你", "看看有什么需要我确认的"),
            9 => suggest("第四条建议", "超限测试", "这条不该成功"),
            // 要改东西的动作：应拒绝
            10 => (
                "item",
                serde_json::json!({ "action": "add", "title": "不该建出来" }),
            ),
            _ => {
                return text_round(self.step, &self.tool_outputs.join("\n---\n"));
            }
        };
        call_round(self.step, &format!("la-{}", self.step), tool, args)
    }
}

async fn start(llm: Arc<LookAroundLlm>) -> TestGateway {
    let dyn_llm: Arc<dyn LlmClient> = llm;
    GatewayBuilder::new(&config())
        .llm(Arc::clone(&dyn_llm))
        .stream(DriverStream::new(dyn_llm))
        .start()
        .await
}

async fn wait_cron_run_done(gateway: &TestGateway, session: &str, run: &str) {
    for _ in 0..200 {
        let events = gateway.events(session).await;
        if events.iter().any(|e| {
            e.run.as_ref().map(|r| r.as_str()) == Some(run)
                && matches!(
                    e.payload,
                    komo_kernel::events::EventPayload::RunCompleted(_)
                        | komo_kernel::events::EventPayload::RunFailed(_)
                )
        }) {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("等待主动看看 Run {run} 结束超时");
}

#[tokio::test]
async fn look_around_defaults_whitelist_suggestions_accept_dismiss_and_history() {
    let llm = Arc::new(LookAroundLlm::new());
    let mut gateway = start(Arc::clone(&llm)).await;

    let expected_job = format!("look-around:{DEFAULT_BOT_ID}");
    // 1. 默认开启，出现在 automation list 里作为内置项；不允许 remove
    let (status, list_body) = gateway.get_json("/v1/automations").await;
    assert_eq!(status, 200, "{list_body}");
    let rows = list_body["automations"].as_array().unwrap();
    let builtin = rows
        .iter()
        .find(|row| row["id"] == expected_job)
        .expect("主动看看默认就在 automation list 里");
    assert_eq!(builtin["builtin"], true);
    assert_eq!(builtin["state"], "active");
    assert!(
        builtin["schedule"]
            .as_str()
            .unwrap()
            .starts_with("0 9 * * * ")
    );

    let (status, body) = gateway
        .request(
            reqwest::Method::DELETE,
            &format!("/v1/automations/{expected_job}"),
            None,
        )
        .await;
    assert_ne!(status, 200, "内置项不能删：{body}");

    // 2. 普通会话里不能提建议
    let chat = open_session(&gateway).await;
    let reply = say(
        &gateway,
        &chat,
        "suggest-outside",
        r#"item：{"action":"suggest","title":"t","why":"w","ask":"a"}"#,
    )
    .await;
    assert!(reply.contains("主动看看"), "{reply}");

    // 3. 手动触发一次主动看看
    let (status, run_reply) = gateway
        .post_json(
            &format!("/v1/automations/{expected_job}/run"),
            serde_json::json!({}),
        )
        .await;
    assert_eq!(status, 200, "{run_reply}");
    let runs_resp = gateway
        .get_json(&format!("/v1/automations/{expected_job}/runs"))
        .await;
    let _ = runs_resp;

    // 找到刚才建出来的 cron 会话（source = cron:look-around:assistant）：它是看不见的后台会话，
    // 不进 /v1/sessions，在运行记录（/v1/run-records）里；等它跑完。
    let mut look_session_id = None;
    for _ in 0..200 {
        let (status, records) = gateway.get_json("/v1/run-records").await;
        assert_eq!(status, 200, "{records}");
        if let Some(row) = records["runs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["kind"] == "look_around")
        {
            look_session_id = Some(row["session"].as_str().unwrap().to_owned());
            if row["running"].as_bool() != Some(true) {
                break;
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let look_session_id = look_session_id.expect("应新建了主动看看会话");
    for _ in 0..200 {
        let events = gateway.events(&look_session_id).await;
        if events.iter().any(|e| {
            matches!(
                e.payload,
                komo_kernel::events::EventPayload::RunCompleted(_)
                    | komo_kernel::events::EventPayload::RunFailed(_)
            )
        }) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let (status, sessions_body) = gateway.get_json("/v1/sessions").await;
    assert_eq!(status, 200, "{sessions_body}");
    assert!(
        !sessions_body["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["session"] == look_session_id.as_str()),
        "主动看看的会话不进会话列表：{sessions_body}"
    );

    // 核对白名单拒绝文本与最多 3 条限制
    let events = gateway.events(&look_session_id).await;
    let final_msg = events
        .iter()
        .find_map(|e| match &e.payload {
            komo_kernel::events::EventPayload::RunCompleted(c) => c.final_message.clone(),
            _ => None,
        })
        .expect("主动看看 Run 应正常完成");
    let refusal =
        "这是只读的主动看看，这条命令不能跑，不要重试；需要就写成建议（tools.item 的 suggest）";
    assert!(final_msg.contains(refusal), "{final_msg}");
    assert!(final_msg.contains("最多提 3 条建议"), "{final_msg}");
    assert!(final_msg.contains("「主动看看」只读"), "{final_msg}");

    // 4. 建议列表有 3 条；采纳第一条，忽略第二条，第三条留在列表里
    let (status, sug_body) = gateway.get_json("/v1/suggestions").await;
    assert_eq!(status, 200, "{sug_body}");
    let suggestions = sug_body["suggestions"].as_array().unwrap();
    assert_eq!(suggestions.len(), 3, "{sug_body}");

    let accepted_id = suggestions
        .iter()
        .find(|s| s["title"] == "查看 PR 评审")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let dismissed_id = suggestions
        .iter()
        .find(|s| s["title"] == "检查挂掉的 CI")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let (status, accept_reply) = gateway
        .post_json(
            &format!("/v1/suggestions/{accepted_id}/accept"),
            serde_json::json!({}),
        )
        .await;
    assert_eq!(status, 200, "{accept_reply}");
    let main_session_id = accept_reply["session"].as_str().unwrap().to_owned();
    let main_run_id = accept_reply["run"].as_str().unwrap().to_owned();
    wait_cron_run_done(&gateway, &main_session_id, &main_run_id).await;
    let main_events = gateway.events(&main_session_id).await;
    assert!(
        main_events.iter().any(|e| match &e.payload {
            komo_kernel::events::EventPayload::RunCompleted(c) => {
                c.final_message
                    .as_deref()
                    .is_some_and(|m| m.contains("帮我看下待评审的 PR"))
            }
            _ => false,
        }),
        "采纳后 ask 应作为用户消息送进主会话"
    );

    let (status, dismiss_reply) = gateway
        .post_json(
            &format!("/v1/suggestions/{dismissed_id}/dismiss"),
            serde_json::json!({}),
        )
        .await;
    assert_eq!(status, 200, "{dismiss_reply}");

    // 5. 配置 look-around set：改频率和 focus，再跑一次验证历史随提示带上
    let (status, set_reply) = gateway
        .request(
            reqwest::Method::PUT,
            "/v1/look-around",
            Some(serde_json::json!({
                "every": "mornings",
                "weekdays_only": true,
                "focus": "关注待评审 PR",
            })),
        )
        .await;
    assert_eq!(status, 200, "{set_reply}");

    let (status, updated_list) = gateway.get_json("/v1/automations").await;
    assert_eq!(status, 200, "{updated_list}");
    let updated_builtin = updated_list["automations"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == expected_job)
        .unwrap();
    assert!(
        updated_builtin["schedule"]
            .as_str()
            .unwrap()
            .starts_with("0 9 * * 1-5"),
        "{updated_builtin}"
    );

    let (status, run2) = gateway
        .post_json(
            &format!("/v1/automations/{expected_job}/run"),
            serde_json::json!({}),
        )
        .await;
    assert_eq!(status, 200, "{run2}");
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;

    let prompts = llm.prompts.lock().unwrap();
    assert!(prompts.len() >= 2, "应跑了两次主动看看");
    let second_prompt = &prompts[1];
    assert!(second_prompt.contains("关注待评审 PR"), "{second_prompt}");
    assert!(
        second_prompt.contains("跟进未回复的问题"),
        "{second_prompt}"
    );
    assert!(second_prompt.contains("查看 PR 评审"), "{second_prompt}");
    assert!(second_prompt.contains("检查挂掉的 CI"), "{second_prompt}");

    // 6. 关掉后状态变 paused
    let (status, off_reply) = gateway
        .request(
            reqwest::Method::PUT,
            "/v1/look-around",
            Some(serde_json::json!({ "enabled": false })),
        )
        .await;
    assert_eq!(status, 200, "{off_reply}");
    let (status, list_after_off) = gateway.get_json("/v1/automations").await;
    assert_eq!(status, 200);
    let after_off = list_after_off["automations"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == expected_job)
        .unwrap();
    assert_eq!(after_off["state"], "paused");

    gateway.stop().await;
}
