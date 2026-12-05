//! `komo worker start`（`docs/lean.md` §2.2、§6.5）：模型在脚本的 shell 里跑**真的 `komo` 命令行**派 worker，
//! 命令靠 `KOMO_SESSION` / `KOMO_RUN` / `KOMO_CALL` 表明调用方（bash 工具注入，Gateway 靠 `KOMO_HOME`
//! 里的发现文件找到）。worker 交回结果、worker 里不许再派 worker、不是当前 Run 的调用被拒。
//!
//! 真数据目录、真 `service::start`、真子进程；模型是按输入分流的脚本。

use std::sync::{Arc, Mutex};
use std::time::Duration;

use komo_gateway::service::test_support::driver_stream::{
    DriverStream, open_session, say, wait_keyed,
};
use komo_gateway::service::test_support::harness::{GatewayBuilder, call_round, text_round};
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

/// 按这一段最后一条用户输入分流：
///
/// - `派：<任务>` → 调 `bash` 跑 `komo worker start`（任务从 stdin 给，以 `SUB` 开头好认），再念出工具结果；
/// - `SUB2…` → 子任务里又想派 worker：同样跑 `komo worker start`，工具结果记进 `seen`；
/// - `SUB…` → 子任务做完：回答末行写状态；
/// - `答：<句柄>` → 调 `bash` 跑 `komo intervention answer <句柄> resolve`，工具结果记进 `seen`；
/// - `[后台任务…` → 记下交回的结果，回"收到"；
/// - 其他 → 原样回一句。
struct WorkerLlm {
    events: Mutex<Vec<String>>,
    seen: Arc<Mutex<Vec<String>>>,
}

impl WorkerLlm {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            events: Mutex::new(Vec::new()),
            seen: Arc::default(),
        })
    }
}

fn last_user_text(req: &TurnRequest) -> String {
    req.messages
        .iter()
        .rev()
        .find(|message| message.role == komo_kernel::types::turn::Role::User)
        .and_then(|message| message.text.clone())
        .unwrap_or_default()
}

fn start_command(prompt: &str) -> serde_json::Value {
    let exe = env!("CARGO_BIN_EXE_komo");
    serde_json::json!({
        "command": format!("{exe} worker start --title 子任务 <<'EOF'\n{prompt}\nEOF")
    })
}

#[async_trait::async_trait]
impl LlmClient for WorkerLlm {
    async fn begin_turn(&self, req: TurnRequest) -> Result<Box<dyn TurnDriver>, LlmError> {
        let input = last_user_text(&req);
        let script = if input.starts_with("[后台任务") {
            self.events.lock().unwrap().push(input);
            Script::Reply("收到".into())
        } else if input.starts_with("SUB2") {
            Script::Call("bash", start_command("SUB3 孙任务"))
        } else if input.starts_with("SUB") {
            Script::Reply("做完了\n状态：完成".into())
        } else if let Some(handle) = input.strip_prefix("答：") {
            let exe = env!("CARGO_BIN_EXE_komo");
            Script::Call(
                "bash",
                serde_json::json!({ "command": format!("{exe} intervention answer {handle} resolve") }),
            )
        } else if let Some(task) = input.strip_prefix("派：") {
            Script::Call("bash", start_command(task))
        } else {
            Script::Reply(input)
        };
        Ok(Box::new(ScriptDriver {
            script,
            seen: Arc::clone(&self.seen),
        }))
    }
}

enum Script {
    Reply(String),
    Call(&'static str, serde_json::Value),
}

struct ScriptDriver {
    script: Script,
    seen: Arc<Mutex<Vec<String>>>,
}

#[async_trait::async_trait]
impl TurnDriver for ScriptDriver {
    async fn next(&mut self, input: RoundInput) -> Result<Round, LlmError> {
        match (&self.script, input) {
            (Script::Reply(text), _) => text_round(1, text),
            (Script::Call(tool, args), RoundInput::First) => {
                call_round(1, &format!("pc-{tool}"), tool, args.clone())
            }
            (Script::Call(..), RoundInput::ToolResults { results, .. }) => {
                let text = results
                    .first()
                    .map(|result| result.content.clone())
                    .unwrap_or_default();
                self.seen.lock().unwrap().push(text.clone());
                text_round(2, &text)
            }
        }
    }

    fn usage(&self) -> TokenUsage {
        TokenUsage::default()
    }
}

async fn start(llm: &Arc<WorkerLlm>) -> komo_gateway::service::test_support::harness::TestGateway {
    GatewayBuilder::new(&config())
        .llm(Arc::clone(llm) as Arc<dyn LlmClient>)
        .stream(DriverStream::new(Arc::clone(llm) as Arc<dyn LlmClient>))
        .start()
        .await
}

/// 命令行派出 worker：回执带短号，worker 在自己的会话里做完，结果以 `[后台任务 …]` 交回派它的会话。
#[tokio::test]
async fn a_worker_started_from_the_command_line_reports_back_to_the_session() {
    let llm = WorkerLlm::new();
    let mut gateway = start(&llm).await;
    let session = open_session(&gateway).await;

    // worker 很快就交回，可能赶在派它的这一轮收尾之前（交回是插话，并进这一轮），所以 `say` 回的未必是
    // 回执；回执看这一轮里 bash 调用的结果。
    say(&gateway, &session, "dispatch", "派：SUB 查空调").await;
    let events = gateway.events(&session).await;
    let previews: Vec<String> = events
        .iter()
        .filter_map(|event| match &event.payload {
            komo_kernel::events::EventPayload::ToolResult(result) => result.preview.clone(),
            _ => None,
        })
        .collect();
    let receipt = previews
        .iter()
        .find(|text| text.contains("已派出 #"))
        .unwrap_or_else(|| panic!("没有派出回执：{previews:#?}"));
    assert!(receipt.contains("handle="), "第二行是机读的句柄：{receipt}");

    wait_keyed(&gateway, "task-result:", Duration::from_secs(20)).await;
    let events = llm.events.lock().unwrap().clone();
    assert_eq!(events.len(), 1, "{events:#?}");
    assert!(events[0].starts_with("[后台任务 #"), "{}", events[0]);
    assert!(events[0].contains("做完了"), "{}", events[0]);

    gateway.stop().await;
}

/// worker 里不许再派 worker：命令行的报错写明为什么。
#[tokio::test]
async fn a_worker_cannot_start_another_worker_from_the_command_line() {
    let llm = WorkerLlm::new();
    let mut gateway = start(&llm).await;
    let session = open_session(&gateway).await;

    say(&gateway, &session, "dispatch", "派：SUB2 想再派一个").await;
    wait_keyed(&gateway, "task-result:", Duration::from_secs(20)).await;
    let seen = llm.seen.lock().unwrap().clone();
    assert!(
        seen.iter().any(|text| text.contains("不能再派任务")),
        "子任务里的命令该被拒并说明：{seen:#?}"
    );

    gateway.stop().await;
}

/// 不是当前 Run 的调用被拒（后台留下的进程、伪造的 `KOMO_RUN`）：什么都没派出。
#[tokio::test]
async fn a_command_from_a_run_that_is_not_current_is_refused_over_http() {
    let llm = WorkerLlm::new();
    let mut gateway = start(&llm).await;
    let session = open_session(&gateway).await;

    let (status, body) = gateway
        .post_json(
            "/v1/tasks",
            serde_json::json!({
                "caller": { "session": session, "run": "424242" },
                "request_key": "cli:424242:x",
                "title": "t",
                "prompt": "SUB x",
            }),
        )
        .await;
    assert_eq!(status, 403, "{body}");
    assert!(body.to_string().contains("Run 已结束"), "{body}");
    // `/v1/tasks` 列出所有会话（`docs/tasks.md` §3.1）：这里只有派它的那个普通会话，没有派出的任务。
    let (_, tasks) = gateway.get_json("/v1/tasks").await;
    let listed = tasks["tasks"].as_array().unwrap();
    assert!(
        listed.iter().all(|task| task["source"] == "conversation"),
        "没有任何派出的任务：{tasks}"
    );
    assert_eq!(listed.len(), 1, "{tasks}");

    gateway.stop().await;
}

/// 介入的答复只能由人给出：模型在 Run 的 shell 里跑 `komo intervention answer`，CLI 带上
/// `KOMO_SESSION` / `KOMO_RUN`，Gateway 拒绝并写明该怎么办（与 `item answer` 一样，`docs/lean.md` §7.6）。
#[tokio::test]
async fn an_intervention_answer_from_the_command_line_inside_a_run_is_refused() {
    let llm = WorkerLlm::new();
    let mut gateway = start(&llm).await;
    let session = open_session(&gateway).await;

    say(&gateway, &session, "answer", "答：424242").await;
    let seen = llm.seen.lock().unwrap().clone();
    assert!(
        seen.iter().any(|text| text.contains("只能由主人给出")),
        "Run 里答介入该被拒并说明：{seen:#?}"
    );

    gateway.stop().await;
}
