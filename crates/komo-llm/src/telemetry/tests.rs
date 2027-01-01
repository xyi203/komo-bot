use komo_kernel::test_support::{ScriptedLlm, sample_model};
use komo_kernel::traits::LlmClient;
use komo_kernel::types::ids::{RunId, SessionId};
use komo_kernel::types::model::TokenUsage;
use komo_kernel::types::turn::{LlmError, RoundInput};
use tracing::Instrument;

use super::capture::Capture;
use super::*;

fn round(
    number: u32,
    text: Option<&str>,
    calls: Vec<komo_kernel::types::turn::ProviderToolCall>,
) -> komo_kernel::types::turn::Round {
    komo_kernel::types::turn::Round {
        round: number,
        text: text.map(str::to_string),
        tool_calls: calls,
        provider_blocks: None,
        usage: Default::default(),
        truncated: false,
    }
}

fn turn_request(session: &SessionId, run: &RunId) -> komo_kernel::types::turn::TurnRequest {
    komo_kernel::types::turn::TurnRequest {
        session: session.clone(),
        run: run.clone(),
        model: sample_model(),
        system_prompt: "你是 komo".into(),
        messages: vec![],
        tools: vec![],
        memories: vec![],
        covers: None,
        cache_session: None,
    }
}

/// 每一轮都报同一个错的 [`LlmClient`]——`ScriptedLlm` 只演得了成功的回合。
struct FailingLlm {
    error: LlmError,
}

impl FailingLlm {
    fn at_round(error: LlmError) -> Self {
        Self { error }
    }
}

#[async_trait::async_trait]
impl LlmClient for FailingLlm {
    async fn begin_turn(
        &self,
        _req: komo_kernel::types::turn::TurnRequest,
    ) -> Result<Box<dyn komo_kernel::traits::TurnDriver>, LlmError> {
        Ok(Box::new(FailingDriver {
            error: self.error.clone(),
        }))
    }
}

struct FailingDriver {
    error: LlmError,
}

#[async_trait::async_trait]
impl komo_kernel::traits::TurnDriver for FailingDriver {
    async fn next(
        &mut self,
        _input: RoundInput,
    ) -> Result<komo_kernel::types::turn::Round, LlmError> {
        Err(self.error.clone())
    }

    fn usage(&self) -> TokenUsage {
        Default::default()
    }
}

fn request() -> komo_kernel::types::turn::TurnRequest {
    turn_request(&SessionId::from_raw("s"), &RunId::from_raw("r"))
}

/// 同一个 round 下，失败的那次与重试的那次是两个兄弟 `chat` span：第一个带 `error.type`，
/// 第二个没有；尝试序号递增。
#[tokio::test]
async fn a_failed_then_retried_request_yields_two_sibling_chat_spans() {
    let capture = Capture::default();
    let _guard = capture.install();
    let model = sample_model();

    let parent = tracing::info_span!("komo.round", komo.round = 1u32);
    async {
        let failing = FailingLlm::at_round(LlmError::Timeout);
        let mut driver = failing.begin_turn(request()).await.unwrap();
        turn(&mut *driver, RoundInput::First, role::MAIN, &model, 1)
            .await
            .unwrap_err();

        let mut answered = round(1, Some("好"), vec![]);
        answered.usage = TokenUsage {
            input: Some(12),
            ..TokenUsage::default()
        };
        let ok = ScriptedLlm::once(vec![answered]);
        let mut driver = ok.begin_turn(request()).await.unwrap();
        turn(&mut *driver, RoundInput::First, role::MAIN, &model, 2)
            .await
            .unwrap();
    }
    .instrument(parent)
    .await;

    let round_span = &capture.spans("komo.round")[0];
    let chats = capture.children(round_span, "chat");
    assert_eq!(chats.len(), 2);
    assert_eq!(chats[0].fields["komo.llm.attempt"], "1");
    assert_eq!(chats[0].fields["error.type"], "timeout");
    assert_eq!(chats[1].fields["komo.llm.attempt"], "2");
    assert!(!chats[1].fields.contains_key("error.type"));
}

/// 服务商只报了输入：span 与指标里只有输入，其余各类 token 不出现——不是 0。
#[tokio::test]
async fn token_kinds_the_provider_did_not_report_are_absent_not_zero() {
    let capture = Capture::default();
    let _guard = capture.install();

    let mut answered = round(1, Some("好"), vec![]);
    answered.usage = TokenUsage {
        input: Some(12),
        ..TokenUsage::default()
    };
    let llm = ScriptedLlm::once(vec![answered]);
    let mut driver = llm.begin_turn(request()).await.unwrap();
    turn(
        &mut *driver,
        RoundInput::First,
        role::TITLE,
        &sample_model(),
        1,
    )
    .await
    .unwrap();

    let chat = &capture.spans("chat")[0];
    assert_eq!(chat.fields["komo.llm.role"], "title");
    assert_eq!(chat.fields["gen_ai.usage.input_tokens"], "12");
    for absent in [
        "gen_ai.usage.output_tokens",
        "komo.usage.cache_read_tokens",
        "komo.usage.cache_write_tokens",
        "komo.usage.reasoning_tokens",
    ] {
        assert!(!chat.fields.contains_key(absent), "{absent} 不该出现");
    }
    let tokens = capture.metrics("histogram.gen_ai.client.token.usage");
    assert_eq!(tokens.len(), 1);
    assert_eq!(tokens[0].fields["gen_ai.token.type"], "input");
    assert_eq!(tokens[0].fields["komo.llm.role"], "title");
}

/// 先回一帧空的、再回一帧有字的，然后给出结果的后端。
struct Scripted(Result<u64, LlmError>);

#[async_trait::async_trait]
impl ModelStream for Scripted {
    async fn stream(
        &self,
        _request: &ModelRequest<'_>,
        progress: &mut (dyn for<'m> FnMut(&'m AssistantMessage) + Send),
    ) -> Result<AssistantMessage, LlmError> {
        let message = |content: Vec<komo_kernel::durable::ContentBlock>| AssistantMessage {
            content,
            stop_reason: komo_kernel::durable::StopReason::Stop,
            timestamp: 0,
            extra: Default::default(),
        };
        let input = self.0.clone()?;
        progress(&message(vec![]));
        let mut answer = message(vec![komo_kernel::durable::ContentBlock::text("好")]);
        progress(&answer);
        progress(&answer);
        answer
            .extra
            .insert("usage".into(), serde_json::json!({"input": input}));
        Ok(answer)
    }
}

/// 包了一层的后端：首字只记一次（空的开头帧不算），用量与用途带上；失败按类别记，没有首字。
#[tokio::test]
async fn a_measured_stream_records_first_chunk_usage_and_failures() {
    let capture = Capture::default();
    let _guard = capture.install();
    let model = sample_model();

    Measured(Arc::new(Scripted(Ok(12))))
        .stream(&ModelRequest::new(&model, &[]), &mut |_| {})
        .await
        .unwrap();
    let compaction =
        ModelRequest::new(&model, &[]).with_options(crate::model_stream::RequestOptions {
            role: Some(role::COMPACTION),
            ..Default::default()
        });
    Measured(Arc::new(Scripted(Err(LlmError::Timeout))))
        .stream(&compaction, &mut |_| {})
        .await
        .unwrap_err();

    let first = capture.metrics("histogram.komo.llm.first_chunk.duration");
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].fields["komo.llm.role"], "main");
    let tokens = capture.metrics("histogram.gen_ai.client.token.usage");
    assert_eq!(tokens.len(), 1);
    let calls = capture.metrics("histogram.gen_ai.client.operation.duration");
    assert_eq!(calls.len(), 2);
    assert!(!calls[0].fields.contains_key("error.type"));
    assert_eq!(calls[1].fields["error.type"], "timeout");
    assert_eq!(calls[1].fields["komo.llm.role"], "compaction");
    assert_eq!(capture.spans("chat").len(), 2);
}
