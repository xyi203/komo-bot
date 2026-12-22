//! 记忆切到 Hindsight 之后的端到端验收（`docs/lean.md` §5、§10 阶段 5），走真 Gateway（真数据目录、真
//! durable.db / aux.db、真 HTTP），模型与 Hindsight 都是替身。
//!
//! 同一个 `ScriptedLlm` 实例既当聊天（经 `DriverStream` 演成 `ModelStream`），也当标题等其余 `LlmClient`
//! 用途；等一轮结束用 `TestGateway::wait_run`；retain 泵的进度读 conversation 级 document
//! `komo.memory_cursor`（`progress`）。
//!
//! | 文件 | 验什么 |
//! |---|---|
//! | `hindsight` | recall / retain / migrate 三个入口、作用域由会话决定、泵的交付与幂等键 |
//! | `matters` | 目标与领域经 HTTP 往返（拆出 `komo-items` 之后原样全绿） |
//! | `startup` | Hindsight 不回话时 Gateway 照样就绪 |

mod activity;
mod harness;

mod hindsight;
mod items;
mod startup;

use std::sync::Arc;

use komo_kernel::test_support::ScriptedLlm;
use komo_kernel::traits::LlmClient;
use komo_kernel::types::ids::{RunId, SessionId};
use komo_kernel::types::turn::Round;
use komo_runtime::durable::memory::{RunCursor, read_cursor_doc};

use komo_app::test_support::driver_stream::DriverStream;
use komo_gateway::service::test_support::driver_stream::core;

use harness::*;

/// 一段只说话、不调工具的模型回复。
pub fn text_round(round: u32, text: &str) -> Round {
    Round {
        round,
        text: Some(text.into()),
        tool_calls: vec![],
        provider_blocks: None,
        usage: Default::default(),
        truncated: false,
    }
}

/// 一台 Durable builder（配置里的记忆是 [`memory_config`]）。
pub fn gateway(config: &str) -> GatewayBuilder {
    GatewayBuilder::new(config)
}

pub trait Scripted {
    /// 一个 `ScriptedLlm` 同时当聊天模型（`ModelStream`）与其余 `LlmClient` 用途。
    fn scripted(self, llm: ScriptedLlm) -> Self;
}

impl Scripted for GatewayBuilder {
    fn scripted(self, llm: ScriptedLlm) -> Self {
        let llm = Arc::new(llm);
        self.llm(Arc::clone(&llm) as Arc<dyn LlmClient>)
            .stream(DriverStream::new(llm as Arc<dyn LlmClient>))
    }
}

/// 等这条 run 的输入结算。
pub async fn wait_for_terminal(gateway: &TestGateway, run: &RunId) {
    gateway.wait_run(run).await;
}

/// 断言用：会话与 Run 的那一对（走 HTTP v2）。
pub async fn a_run(gateway: &TestGateway, key: &str, text: &str) -> (SessionId, RunId) {
    let (status, body) = gateway
        .post_json("/v1/sessions", serde_json::json!({}))
        .await;
    assert_eq!(status, 200, "{body}");
    let session: SessionId = serde_json::from_value(body["session"].clone()).expect("会话 id");
    let run = run_in(gateway, &session, key, text).await;
    (session, run)
}

/// 往已有会话再提交一条输入。
pub async fn run_in(gateway: &TestGateway, session: &SessionId, key: &str, text: &str) -> RunId {
    let (status, body) = gateway
        .post_json(
            &format!("/v1/sessions/{session}/runs"),
            serde_json::json!({"request_key": key, "text": text}),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    serde_json::from_value(body["run"].clone()).expect("run id")
}

/// 一条 run 的记忆处理进度（没有记录 = pending、游标 0）。
pub async fn progress(gateway: &TestGateway, run: &RunId) -> RunCursor {
    let core = core(gateway);
    let id = komo_kernel::durable::legacy_ids::submission_of(run).expect("十进制 RunId");
    let submission = core
        .storage
        .submission(id)
        .await
        .expect("读得出")
        .expect("有 submission");
    read_cursor_doc(&*core.storage, submission.conversation)
        .await
        .runs
        .get(run.as_str())
        .copied()
        .unwrap_or(RunCursor {
            work: komo_kernel::types::memory::MemoryWork::Pending,
            cursor: 0,
        })
}
