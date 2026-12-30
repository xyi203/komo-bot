//! 共享记忆（「关于用户」，`docs/memory-redesign.md` §5.2）的写权限：`tools.memory` 写 `shared_facts`。用户发起的
//! 一轮能写；任务交回唤醒的一轮（不是用户发起的）也能写，不要用户审批，同一轮里写 bot 自己的 `MEMORY.md` 照常。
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
/// - `共享：<一句>` → `tools.memory` 往共享记忆里加一行；
/// - `派：<任务>` → `tools.task` 派出去（任务以 `SUB` 开头）；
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

fn remember(line: &str, shared: bool) -> (&'static str, serde_json::Value) {
    let args = serde_json::json!({ "action": "edit", "ops": [{ "add": line }], "shared": shared });
    ("memory", args)
}

#[async_trait::async_trait]
impl LlmClient for MemoryLlm {
    async fn begin_turn(&self, req: TurnRequest) -> Result<Box<dyn TurnDriver>, LlmError> {
        let input = last_user_text(&req);
        let script = if input.starts_with("[后台任务") {
            Script::Calls(vec![
                remember("住在杭州", true),
                remember("周三晚上打羽毛球", false),
            ])
        } else if input.starts_with("SUB") {
            self.release.notified().await;
            Script::Reply("做完了\n状态：完成".into())
        } else if let Some(line) = input.strip_prefix("共享：") {
            Script::Calls(vec![remember(line, true)])
        } else if let Some(task) = input.strip_prefix("派：") {
            let args = serde_json::json!({ "action": "start", "title": "子任务", "prompt": task });
            Script::Calls(vec![("task", args)])
        } else {
            Script::Reply(input)
        };
        Ok(Box::new(ScriptDriver {
            script,
            step: 0,
            seen: Arc::clone(&self.seen),
        }))
    }
}

enum Script {
    Reply(String),
    /// 一轮调一个，依次调完。
    Calls(Vec<(&'static str, serde_json::Value)>),
}

struct ScriptDriver {
    script: Script,
    step: usize,
    seen: Arc<Mutex<Vec<String>>>,
}

#[async_trait::async_trait]
impl TurnDriver for ScriptDriver {
    async fn next(&mut self, input: RoundInput) -> Result<Round, LlmError> {
        if let RoundInput::ToolResults { results, .. } = input {
            let text = results.first().map(|result| result.content.clone());
            self.seen.lock().unwrap().push(text.unwrap_or_default());
            self.step += 1;
        }
        let round = self.step as u32 + 1;
        match &self.script {
            Script::Reply(text) => text_round(round, text),
            Script::Calls(calls) => match calls.get(self.step) {
                Some((tool, args)) => call_round(round, &format!("pc-{round}"), tool, args.clone()),
                None => text_round(round, "好"),
            },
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

/// 用户发起的一轮写进共享记忆，修订记着是 bot 在哪个会话写的。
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

    let seen = llm.seen.lock().unwrap().join("\n");
    assert!(
        seen.contains("已记进 共享 MEMORY.md"),
        "共享记忆照常写：{seen}"
    );
    assert!(
        seen.contains("已记进 MEMORY.md"),
        "自己的记忆照常写：{seen}"
    );
    assert!(
        shared_memory(&gateway).await.contains("住在杭州"),
        "唤醒的一轮写的那句该进共享记忆"
    );

    gateway.stop().await;
}
