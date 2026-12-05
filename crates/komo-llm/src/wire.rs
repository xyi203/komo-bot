//! OpenAI **Responses API** 的线格式（§13.2）。
//!
//! 一个协议，一处线格式：请求是 `POST {base_url}/responses`，回复是一串带 `event:` 名
//! 字的 SSE 帧。这里只有这个协议自己的字段——新协议是新模块，不是这里的新分支。
//!
//! 请求体手写而不是 `Serialize` 一个结构，理由和之前一样：`reasoning` 在**未配置
//! effort 时必须整个字段不出现**（§13.3），而这件事和别的可选字段混在一起，迟早会被谁
//! 加一个默认值填上。

use komo_kernel::types::model::{Effort, ModelConfig, TokenUsage};
use komo_kernel::types::tool::ToolDefinition;
use serde::Deserialize;
use serde_json::{Map, Value, json};

/// `store: false` 下也要能回放 reasoning，就得让服务端把它加密后给我们。
pub const INCLUDE_ENCRYPTED_REASONING: &str = "reasoning.encrypted_content";

/// 一次请求体。
pub fn responses_request(
    config: &ModelConfig,
    instructions: &str,
    input: &[Value],
    tools: &[ToolDefinition],
    effort: Option<&Effort>,
    max_output_tokens: Option<u32>,
) -> Value {
    let mut body = Map::new();
    body.insert("model".into(), json!(config.model));
    body.insert("instructions".into(), json!(instructions));
    body.insert("input".into(), Value::Array(input.to_vec()));
    body.insert("stream".into(), json!(true));
    // **不依赖服务端保存**：回放靠 `input` 全量携带，所以也不用 `previous_response_id`。
    body.insert("store".into(), json!(false));
    // 于是 reasoning 项要连 `encrypted_content` 一起拿回来，下一轮才回放得了。
    body.insert("include".into(), json!([INCLUDE_ENCRYPTED_REASONING]));
    if !tools.is_empty() {
        body.insert(
            "tools".into(),
            Value::Array(tools.iter().map(tool_schema).collect()),
        );
        body.insert("tool_choice".into(), json!("auto"));
    }
    // §13.3：未配置 = **不发送这个字段**，由服务端采用默认行为。
    if let Some(effort) = effort {
        body.insert("reasoning".into(), json!({ "effort": effort.as_str() }));
    }
    if let Some(max_output_tokens) = max_output_tokens {
        body.insert("max_output_tokens".into(), json!(max_output_tokens));
    }
    Value::Object(body)
}

/// `prompt_cache_key` 的长度上限（OpenAI 拒收更长的）。
pub const PROMPT_CACHE_KEY_MAX: usize = 64;

/// 给请求体挂上 `prompt_cache_key`：同一个键的请求被路由到同一批缓存机器，前缀命中更稳。
///
/// 键用会话 id（照 pi 的 `openai-responses.ts` 与 `openai-codex-responses.ts`，两条路都发）。
/// 不带它时，实测同一会话里 GPT 系模型的 `cache_read` 常常落后一轮甚至归零：
/// `codex/gpt-6.1-sol` 命中 87%、`gpt-6-sol` 81%，同期 Claude 93.5%（2026-10-13/14）。
pub fn with_prompt_cache_key(body: &mut Value, key: &str) {
    if key.is_empty() {
        return;
    }
    let key: String = key.chars().take(PROMPT_CACHE_KEY_MAX).collect();
    if let Value::Object(map) = body {
        map.insert("prompt_cache_key".into(), json!(key));
    }
}

/// Responses 的函数工具是**扁的**：`name` / `description` / `parameters` 直接挂在
/// item 上，不像 Chat Completions 那样再包一层 `function`。
fn tool_schema(tool: &ToolDefinition) -> Value {
    json!({
        "type": "function",
        "name": tool.name,
        "description": tool.description,
        "parameters": tool.parameters,
    })
}

// ---------------------------------------------------------------- input items

/// 用户消息。
pub fn user_message(text: &str) -> Value {
    json!({
        "type": "message",
        "role": "user",
        "content": [{ "type": "input_text", "text": text }],
    })
}

/// assistant 文本消息（只在没有原始 output items 可回放时才自己拼）。
pub fn assistant_message(text: &str) -> Value {
    json!({
        "type": "message",
        "role": "assistant",
        "content": [{ "type": "output_text", "text": text }],
    })
}

/// 一次函数调用（回放时用）。
pub fn function_call(call_id: &str, name: &str, arguments: &str) -> Value {
    json!({
        "type": "function_call",
        "call_id": call_id,
        "name": name,
        "arguments": arguments,
    })
}

/// 一次函数调用的结果。按 `call_id` 配对，紧跟在那一轮的 output items 之后。
pub fn function_call_output(call_id: &str, output: &str) -> Value {
    json!({
        "type": "function_call_output",
        "call_id": call_id,
        "output": output,
    })
}

/// 带图片的函数调用结果：`output` 是一串内容项，正文在前，图片按 data URL 接在后面。
/// `images` 是 `(mime, base64)`。
pub fn function_call_output_with_images(
    call_id: &str,
    output: &str,
    images: impl Iterator<Item = (String, String)>,
) -> Value {
    let mut parts = vec![json!({ "type": "input_text", "text": output })];
    parts.extend(images.map(|(mime, data)| {
        json!({
            "type": "input_image",
            "image_url": format!("data:{mime};base64,{data}"),
        })
    }));
    json!({
        "type": "function_call_output",
        "call_id": call_id,
        "output": parts,
    })
}

// ---------------------------------------------------------------- SSE 事件

/// 事件名。终止帧是 [`RESPONSE_COMPLETED`]——**没收到它就是没收齐**。
pub const RESPONSE_CREATED: &str = "response.created";
pub const OUTPUT_ITEM_ADDED: &str = "response.output_item.added";
pub const OUTPUT_ITEM_DONE: &str = "response.output_item.done";
pub const OUTPUT_TEXT_DELTA: &str = "response.output_text.delta";
pub const OUTPUT_TEXT_DONE: &str = "response.output_text.done";
pub const FUNCTION_ARGS_DELTA: &str = "response.function_call_arguments.delta";
pub const FUNCTION_ARGS_DONE: &str = "response.function_call_arguments.done";
pub const REASONING_SUMMARY_DELTA: &str = "response.reasoning_summary_text.delta";
pub const RESPONSE_COMPLETED: &str = "response.completed";
pub const RESPONSE_FAILED: &str = "response.failed";
pub const RESPONSE_INCOMPLETE: &str = "response.incomplete";
pub const ERROR: &str = "error";

/// 一帧的负载。字段全是可选：各家给的子集不同，缺哪个都不该让整轮失败。
#[derive(Debug, Default, Deserialize)]
pub struct EventPayload {
    /// 帧自己也带 `type`，与 `event:` 行同名；`event:` 行缺了就用它。
    #[serde(default, rename = "type")]
    pub kind: Option<String>,
    #[serde(default)]
    pub output_index: Option<usize>,
    /// `output_item.added` / `output_item.done` 的那个 item。
    #[serde(default)]
    pub item: Option<Value>,
    /// 文本 / 参数 / 摘要的增量。
    #[serde(default)]
    pub delta: Option<String>,
    /// `output_text.done` 的全文。
    #[serde(default)]
    pub text: Option<String>,
    /// `function_call_arguments.done` 的完整参数串。
    #[serde(default)]
    pub arguments: Option<String>,
    /// `response.created` / `completed` / `failed` / `incomplete` 里的那个 response。
    #[serde(default)]
    pub response: Option<ResponseBody>,
    /// 顶层 `error` 事件。
    #[serde(default)]
    pub code: Option<String>,
    #[serde(default)]
    pub message: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct ResponseBody {
    #[serde(default)]
    pub id: Option<String>,
    /// 服务商实际用的模型（可能与请求的别名不同）。
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    /// 本轮全部 output items——**这是回放要原样带回去的那一份**。
    #[serde(default)]
    pub output: Option<Vec<Value>>,
    #[serde(default)]
    pub usage: Option<Usage>,
    #[serde(default)]
    pub error: Option<ErrorDetail>,
    #[serde(default)]
    pub incomplete_details: Option<IncompleteDetails>,
    /// 服务端改了哪些输入（GPT-6.2 起会报被扔掉的 reasoning 项）。原样留 JSON：老服务端和
    /// 代理不给这个字段，Codex 也会给格式不对的条目，见 [`reasoning_removals`]。
    #[serde(default)]
    pub input_transformations: Option<Value>,
}

/// 服务端扔掉的一条回放 reasoning。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReasoningRemoval {
    pub id: Option<String>,
    pub reason: String,
}

/// `input_transformations` 里被扔掉的 reasoning 项（pi 1.6.0 `appendReasoningRemovals`）。
///
/// GPT-6.2 起，前面的输入改过（`prefix_mismatch`，衰减与压缩都会）之后回放的 reasoning 会被
/// 整段扔掉，来自别的组织 / 用户 / 模型的也会。`turn_boundary` 不算：GPT-5.6 之前的模型只用
/// 本回合的 reasoning，每次请求都把更早回合的全报一遍，那是它们的常态。同一项在之后每次回放
/// 都会再报一次。
pub fn reasoning_removals(transformations: Option<&Value>) -> Vec<ReasoningRemoval> {
    let Some(Value::Array(items)) = transformations else {
        return Vec::new();
    };
    items
        .iter()
        .filter(|item| {
            item.get("type").and_then(Value::as_str) == Some("reasoning")
                && item.get("action").and_then(Value::as_str) == Some("removed")
        })
        .filter_map(|item| {
            let reason = item
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            (reason != "turn_boundary").then(|| ReasoningRemoval {
                id: item.get("id").and_then(Value::as_str).map(str::to_string),
                reason: reason.to_string(),
            })
        })
        .collect()
}

#[derive(Debug, Default, Deserialize)]
pub struct IncompleteDetails {
    #[serde(default)]
    pub reason: Option<String>,
}

/// §6：「provider 说这次回复被截断了」。
pub const REASON_MAX_OUTPUT_TOKENS: &str = "max_output_tokens";

#[derive(Debug, Default, Clone, Copy, Deserialize)]
pub struct Usage {
    /// 整个提示，已经含 `input_tokens_details.cached_tokens`。
    #[serde(default)]
    pub input_tokens: Option<u64>,
    #[serde(default)]
    pub input_tokens_details: Option<InputTokenDetails>,
    #[serde(default)]
    pub output_tokens: Option<u64>,
    #[serde(default)]
    pub output_tokens_details: Option<OutputTokenDetails>,
}

#[derive(Debug, Default, Clone, Copy, Deserialize)]
pub struct InputTokenDetails {
    #[serde(default)]
    pub cached_tokens: Option<u64>,
}

#[derive(Debug, Default, Clone, Copy, Deserialize)]
pub struct OutputTokenDetails {
    #[serde(default)]
    pub reasoning_tokens: Option<u64>,
}

impl Usage {
    pub fn to_kernel(self) -> TokenUsage {
        TokenUsage {
            input: self.input_tokens,
            output: self.output_tokens,
            reasoning: self
                .output_tokens_details
                .and_then(|details| details.reasoning_tokens),
            cache_read: self
                .input_tokens_details
                .and_then(|details| details.cached_tokens),
            // OpenAI 的缓存是自动的，不单独计写入。
            cache_write: None,
        }
    }
}

/// 非 2xx 时服务端给的错误正文。
#[derive(Debug, Deserialize)]
pub struct ErrorBody {
    pub error: ErrorDetail,
}

#[derive(Debug, Default, Clone, Deserialize)]
pub struct ErrorDetail {
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub code: Option<String>,
    #[serde(default, rename = "type")]
    pub kind: Option<String>,
}

impl ErrorDetail {
    /// 压成一行。`code` 与 `type` 都是服务端给的定位信息，有哪个用哪个。
    pub fn to_line(&self) -> String {
        match (&self.code, &self.kind) {
            (Some(code), _) => format!("{}（code={code}）", self.message),
            (None, Some(kind)) => format!("{}（type={kind}）", self.message),
            (None, None) => self.message.clone(),
        }
    }
}

/// 把服务端的错误正文压成一行。
pub fn error_message(status: u16, body: &str) -> String {
    match serde_json::from_str::<ErrorBody>(body) {
        Ok(parsed) => parsed.error.to_line(),
        Err(_) => {
            let trimmed = body.trim();
            if trimmed.is_empty() {
                format!("HTTP {status}")
            } else {
                trimmed.chars().take(400).collect()
            }
        }
    }
}

/// 一个 item 是不是函数调用；是就给出 `call_id` 与 `name`。
pub fn function_call_of(item: &Value) -> Option<(String, String)> {
    if item.get("type").and_then(Value::as_str) != Some("function_call") {
        return None;
    }
    let call_id = item.get("call_id").and_then(Value::as_str)?.to_string();
    let name = item
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    Some((call_id, name))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(effort: Option<&str>) -> ModelConfig {
        ModelConfig {
            provider: "openai_responses".into(),
            base_url: "https://x/v1".into(),
            model: "m".into(),
            api_key_env: "K".into(),
            auth: None,
            effort: effort.map(Effort::new),
            efforts: None,
            timeout_secs: 30,
            context_window: None,
            price: None,
        }
    }

    #[test]
    fn the_prompt_cache_key_is_the_session_id_clamped_to_the_limit() {
        let mut body = responses_request(&config(None), "sys", &[], &[], None, None);
        assert!(body.get("prompt_cache_key").is_none());
        with_prompt_cache_key(&mut body, "01a1395b-c001-71bf-8c9d-a2d9429dcb37");
        assert_eq!(
            body["prompt_cache_key"],
            json!("01a1395b-c001-71bf-8c9d-a2d9429dcb37")
        );

        let mut body = responses_request(&config(None), "sys", &[], &[], None, None);
        with_prompt_cache_key(&mut body, &"会".repeat(80));
        assert_eq!(
            body["prompt_cache_key"].as_str().unwrap().chars().count(),
            PROMPT_CACHE_KEY_MAX
        );
    }

    #[test]
    fn an_unset_effort_leaves_the_reasoning_field_out_entirely() {
        let body = responses_request(&config(None), "sys", &[], &[], None, None);
        assert!(
            body.get("reasoning").is_none(),
            "未配置就不该出现这个键：{body}"
        );
    }

    #[test]
    fn an_explicit_effort_is_sent_as_reasoning_effort() {
        let effort = Effort::new("high");
        let body = responses_request(&config(Some("high")), "sys", &[], &[], Some(&effort), None);
        assert_eq!(body["reasoning"], json!({ "effort": "high" }));
    }

    #[test]
    fn every_request_asks_for_encrypted_reasoning_and_keeps_nothing_on_the_server() {
        let body = responses_request(&config(None), "sys", &[], &[], None, None);
        assert_eq!(body["store"], json!(false));
        assert_eq!(body["include"], json!(["reasoning.encrypted_content"]));
        assert_eq!(body["instructions"], json!("sys"));
        assert!(body.get("previous_response_id").is_none());
    }

    #[test]
    fn tools_are_flat_and_omitted_when_there_are_none() {
        let body = responses_request(&config(None), "sys", &[], &[], None, None);
        assert!(body.get("tools").is_none());
        assert!(body.get("tool_choice").is_none());

        let tool = ToolDefinition {
            name: "read".into(),
            description: "读文件".into(),
            parameters: json!({ "type": "object" }),
            doc: None,
        };
        let body = responses_request(&config(None), "sys", &[], &[tool], None, None);
        assert_eq!(body["tools"][0]["type"], json!("function"));
        assert_eq!(
            body["tools"][0]["name"],
            json!("read"),
            "名字在 item 上，不再包一层 function"
        );
        assert_eq!(body["tool_choice"], json!("auto"));
    }

    /// `doc` 是 `tool://<名>/doc` 才读的长说明，不进任何一家 provider 的请求体。
    #[test]
    fn a_tools_long_doc_never_reaches_the_responses_request() {
        let tool = ToolDefinition {
            name: "monitor".into(),
            description: "短说明".into(),
            parameters: json!({ "type": "object" }),
            doc: Some("只在 tool://monitor/doc 里的长文档".into()),
        };
        let body = responses_request(&config(None), "sys", &[], &[tool], None, None);
        assert_eq!(
            body["tools"][0],
            json!({
                "type": "function",
                "name": "monitor",
                "description": "短说明",
                "parameters": { "type": "object" },
            })
        );
        assert!(!body.to_string().contains("长文档"), "{body}");
    }

    #[test]
    fn max_output_tokens_is_optional() {
        let body = responses_request(&config(None), "sys", &[], &[], None, Some(2048));
        assert_eq!(body["max_output_tokens"], json!(2048));
        assert!(
            responses_request(&config(None), "sys", &[], &[], None, None)
                .get("max_output_tokens")
                .is_none()
        );
    }

    #[test]
    fn usage_maps_reasoning_tokens_and_keeps_unknown_unknown() {
        let usage: Usage = serde_json::from_value(json!({
            "input_tokens": 10,
            "output_tokens": 3,
            "output_tokens_details": { "reasoning_tokens": 7 }
        }))
        .unwrap();
        assert_eq!(usage.to_kernel().reasoning, Some(7));
        assert!(Usage::default().to_kernel().is_unknown());
    }

    #[test]
    fn cached_tokens_become_cache_read_and_input_stays_the_total() {
        let usage = serde_json::from_value::<Usage>(json!({
            "input_tokens": 1200,
            "input_tokens_details": { "cached_tokens": 1024 },
            "output_tokens": 3
        }))
        .unwrap()
        .to_kernel();
        assert_eq!(usage.input, Some(1200), "OpenAI 的 input_tokens 已经含缓存");
        assert_eq!(usage.cache_read, Some(1024));
        assert_eq!(usage.cache_write, None);

        let usage = serde_json::from_value::<Usage>(json!({
            "input_tokens": 10,
            "output_tokens": 3
        }))
        .unwrap()
        .to_kernel();
        assert_eq!(usage.input, Some(10));
        assert_eq!(usage.cache_read, None, "没报就是未知");
    }

    #[test]
    fn a_server_error_body_becomes_one_line() {
        let text = r#"{"error":{"message":"unsupported reasoning.effort","code":"invalid_request_error"}}"#;
        let line = error_message(400, text);
        assert!(line.contains("unsupported reasoning.effort"), "{line}");
        assert!(line.contains("invalid_request_error"), "{line}");
        assert_eq!(error_message(500, ""), "HTTP 500");
    }

    #[test]
    fn a_function_call_item_gives_up_its_call_id_and_name() {
        let item = json!({
            "type": "function_call",
            "call_id": "fc_1",
            "name": "read",
            "arguments": "{}"
        });
        assert_eq!(
            function_call_of(&item),
            Some(("fc_1".to_string(), "read".to_string()))
        );
        assert_eq!(function_call_of(&json!({ "type": "reasoning" })), None);
    }
}
