//! 「模型」那一头：不请求任何接口，只按记录决定下一步。

use std::sync::Arc;

use async_trait::async_trait;
use komo_kernel::durable::{AssistantMessage, ContentBlock, StopReason};
use komo_kernel::types::turn::LlmError;
use komo_llm::{ModelRequest, ModelStream};
use serde_json::json;

use super::{TURN_TOOL, transcript};

/// 外部 agent 驱动的请求在这里答，别的交给 `inner`。
pub struct DrivenStream {
    inner: Arc<dyn ModelStream>,
}

impl DrivenStream {
    pub fn over(inner: Arc<dyn ModelStream>) -> Arc<dyn ModelStream> {
        Arc::new(Self { inner })
    }
}

#[async_trait]
impl ModelStream for DrivenStream {
    async fn stream(
        &self,
        request: &ModelRequest<'_>,
        progress: &mut (dyn for<'m> FnMut(&'m AssistantMessage) + Send),
    ) -> Result<AssistantMessage, LlmError> {
        let Some(agent) = request.model.driver() else {
            return self.inner.stream(request, progress).await;
        };
        let said = transcript::unspoken(request.messages, agent);
        let mut content: Vec<ContentBlock> = said.map(ContentBlock::text).into_iter().collect();
        let more = content.is_empty() || transcript::has_input(request.messages);
        if more {
            // 编号在整个对话里不能重复；这条回复只提交一次，重启前没提交就重新来。
            content.push(ContentBlock::tool_call(
                format!("turn-{}", uuid::Uuid::now_v7().simple()),
                TURN_TOOL,
                json!({ "agent": agent, "model": request.model.model }),
            ));
        }
        // 用它自己的默认模型时不知道是哪个，写 agent 的名字。
        let model = Some(request.model.model.as_str()).filter(|model| !model.is_empty());
        let mut extra = serde_json::Map::new();
        extra.insert("api".into(), json!(request.model.provider));
        extra.insert("provider".into(), json!(agent));
        extra.insert("model".into(), json!(model.unwrap_or(agent)));
        Ok(AssistantMessage {
            content,
            stop_reason: if more {
                StopReason::ToolUse
            } else {
                StopReason::Stop
            },
            timestamp: jiff::Timestamp::now().as_millisecond(),
            extra,
        })
    }
}
