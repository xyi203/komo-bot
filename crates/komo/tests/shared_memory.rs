//! 共享记忆（「关于用户」，`docs/memory-redesign.md` §5.2）的写权限：模型在 Run 的 shell 里跑**真的
//! `komo memory add --shared`**（bash 工具注入 `KOMO_SESSION` / `KOMO_RUN`）。用户发起的一轮能写；
//! 任务交回唤醒的一轮（不是用户发起的）也能写，不要用户审批，同一轮里写 bot 自己的 `MEMORY.md` 照常。
//!
//! 真数据目录、真 `service::start`、真子进程；模型是按输入分流的脚本。

use std::sync::{Arc, Mutex};
use std::time::Duration;

use komo_gateway::service::test_support::driver_stream::{
    DriverStream, open_session, say, wait_keyed,
};
use komo_gateway::service::test_support::harness::{
    GatewayBuilder, TestGateway, call_round, text_round,
};
use komo_kernel::traits::{LlmClient, TurnDriver};
use komo_kernel::types::model::TokenUsage;
use komo_kernel::types::turn::{LlmError, Round, RoundInput, TurnRequest};

/// 按这一段最后一条用户输入分流：
///
/// - `共享：<一句>` → 调 `bash` 跑 `komo memory add --shared`；
/// - `派：<任务>` → 调 `bash` 跑 `komo worker start`（任务以 `SUB` 开头）；
/// - `SUB…` → worker 先等测试放行（`release`），再交回：保证交回是派发那一轮结束后**单独唤醒**的一轮，
///   不会作为插话并进用户发起的那一轮；
/// - `[后台任务…` → 唤醒的这一轮里先写共享记忆、再写自己的 `MEMORY.md`；
/// - 其他 → 原样回一句。
///
/// 每次工具调用的结果记进 `seen`。
struct MemoryLlm {
    seen: Arc<Mutex<Vec<String>>>,
    release: Arc<tokio::sync::Notify>,
}

fn last_user_text(req: &TurnRequest) -> String {
    req.messages
        .iter()
        .rev()
        .find(|message| message.role == komo_kernel::types::turn::Role::User)
        .and_then(|message| message.text.clone())
        .unwrap_or_default()
}

fn bash(command: String) -> Script {
    Script::Call(serde_json::json!({ "command": command }))
}

#[async_trait::async_trait]
impl LlmClient for MemoryLlm {
    async fn begin_turn(&self, req: TurnRequest) -> Result<Box<dyn TurnDriver>, LlmError> {
        let exe = env!("CARGO_BIN_EXE_komo");
        let input = last_user_text(&req);
        let script = if input.starts_with("[后台任务") {
            bash(format!(
                "{exe} memory add --shared '住在杭州'; {exe} memory add '周三晚上打羽毛球'"
            ))
        } else if input.starts_with("SUB") {
            self.release.notified().await;
            Script::Reply("做完了\n状态：完成".into())
        } else if let Some(line) = input.strip_prefix("共享：") {
            bash(format!("{exe} memory add --shared '{line}'"))
        } else if let Some(task) = input.strip_prefix("派：") {
            bash(format!(
                "{exe} worker start --title 子任务 <<'EOF'\n{task}\nEOF"
            ))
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
    Call(serde_json::Value),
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
            (Script::Call(args), RoundInput::First) => {
                call_round(1, "pc-bash", "bash", args.clone())
            }
            (Script::Call(_), RoundInput::ToolResults { results, .. }) => {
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

async fn start() -> (TestGateway, Arc<MemoryLlm>) {
    let llm = Arc::new(MemoryLlm {
        seen: Arc::default(),
        release: Arc::default(),
    });
    let config = komo_gateway::service::test_support::harness::config_toml("");
    let gateway = GatewayBuilder::new(&config)
        .llm(Arc::clone(&llm) as Arc<dyn LlmClient>)
        .stream(DriverStream::new(Arc::clone(&llm) as Arc<dyn LlmClient>))
        .start()
        .await;
    (gateway, llm)
}

async fn shared_memory(gateway: &TestGateway) -> String {
    let (status, body) = gateway.get_json("/v1/shared/documents/MEMORY.md").await;
    assert_eq!(status, 200, "{body}");
    body["content"].as_str().unwrap_or_default().to_owned()
}

/// 用户发起的一轮：`komo memory add --shared` 写进共享记忆，修订记着是 bot 在哪个会话写的。
#[tokio::test]
async fn a_run_the_owner_started_can_write_shared_memory() {
    let (mut gateway, llm) = start().await;
    let session = open_session(&gateway).await;

    say(&gateway, &session, "shared", "共享：叫我 Yi").await;
    let seen = llm.seen.lock().unwrap().clone();
    assert!(
        seen.iter()
            .any(|text| text.contains("已记进 共享 MEMORY.md")),
        "{seen:#?}"
    );
    assert!(
        shared_memory(&gateway).await.contains("叫我 Yi"),
        "共享记忆里该有这一句"
    );
    let (_, history) = gateway
        .get_json("/v1/shared/documents/MEMORY.md/revisions")
        .await;
    let latest = &history["revisions"][0];
    assert_eq!(latest["author"], "model", "{history}");
    assert_eq!(latest["session"], session.as_str(), "{history}");

    gateway.stop().await;
}

/// 任务交回唤醒的一轮不是用户发起的：照样能写共享记忆，不要用户审批；同一轮写自己的 `MEMORY.md` 照常。
#[tokio::test]
async fn a_run_woken_by_a_task_result_can_write_shared_memory() {
    let (mut gateway, llm) = start().await;
    let session = open_session(&gateway).await;

    say(&gateway, &session, "dispatch", "派：SUB 查一下").await;
    // 派发那一轮已经结束，这时才放 worker 交回
    llm.release.notify_one();
    wait_keyed(&gateway, "task-result:", Duration::from_secs(20)).await;

    let seen = llm.seen.lock().unwrap().clone();
    let woken = seen
        .iter()
        .find(|text| text.contains("住在杭州"))
        .unwrap_or_else(|| panic!("唤醒的一轮没跑写记忆的命令：{seen:#?}"));
    assert!(
        woken.contains("已记进 共享 MEMORY.md"),
        "共享记忆照常写：{woken}"
    );
    assert!(
        woken.contains("已记进 MEMORY.md"),
        "自己的记忆照常写：{woken}"
    );
    assert!(
        shared_memory(&gateway).await.contains("住在杭州"),
        "唤醒的一轮写的那句该进共享记忆"
    );

    gateway.stop().await;
}
