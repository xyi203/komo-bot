//! 纯无 HTTP 的应用层测试替身（零 `axum`、零 `TcpListener`、零 `komo-gateway`）。
//!
//! 只在 `#[cfg(any(test, feature = "test-support"))]` 下编译，供 `komo-app` 自身单测与
//! `komo-gateway::service::test_support` 复用。
//!
//! - 本文件：脚本化模型（[`FakeLlm`]）、测试工具注入口（[`Gate`]）、数据目录夹具；
//! - [`harness`]：一台不带 HTTP 的真 app（走 `boot` 同一条启动序列），测 app 行为的单测用；
//! - [`driver_stream`]：把 `LlmClient` 演成 `ModelStream` 的适配器、逐次请求的记录与只依赖
//!   `DurableCore` 的提交 / 取回答助手。

pub mod driver_stream;
pub mod harness;

use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use komo_kernel::durable::{
    AssistantMessage, Content, ContentBlock, Message, StopReason, ToolResultMessage,
};
use komo_kernel::protocol::config::{ConfigSnapshot, MemoryConfig, PathsConfig, StartOnly};
use komo_kernel::traits::{LlmClient, TurnDriver};
use komo_kernel::types::agent::{AgentConfig, AgentProfile};
use komo_kernel::types::ids::{RunId, Seq, SessionId, ToolCallId};
use komo_kernel::types::model::{CatalogModel, ModelCatalog, ModelConfig, TokenUsage};
use komo_kernel::types::turn::{
    LlmError, ProviderToolCall, ReplayMessage, Role, Round, RoundInput, ToolCallRequest,
    ToolResultForModel, TurnRequest,
};
use komo_llm::{ModelRequest, ModelStream, replay_system};

pub use crate::enable_auto_title;

/// 注入的模型是不是脚本替身。`Boot` 据此打开 `App` 的脚本化工具开关；判定靠具体类型（`TypeId`），
/// 所以 gateway 与 komo-app 的测试脚手架共用这一份，替身类型都在这个模块里。
pub fn scripted_stream(stream: &dyn ModelStream) -> bool {
    use std::any::TypeId;
    [
        TypeId::of::<FakeLlm>(),
        TypeId::of::<driver_stream::DriverStream>(),
        TypeId::of::<driver_stream::RecordingStream>(),
    ]
    .contains(&stream.type_id())
}

/// 测试夹具默认 bot 的固定 UUIDv7。
pub const DEFAULT_BOT_ID: &str = "019a0000-0000-7000-8000-000000000001";

/// 默认 `.env` 内容。
pub const DEFAULT_ENV: &str = "KOMO_LLM_API_KEY=test-key\n";

/// 一份能通过校验的最小 `config.toml`（带 `[model.job]` 与 `[memory] enabled = false`），`extra` 追加在后面。
pub fn config_toml(extra: &str) -> String {
    format!(
        r#"
default_bot = "{DEFAULT_BOT_ID}"

[model.main]
type = "completion"
api_backend = "responses"
base_url = "https://llm.example.com/v1"
model = "gpt-test"
api_key_env = "KOMO_LLM_API_KEY"

[model.job]
type = "completion"
api_backend = "responses"
base_url = "https://jobs.example.com/v1"
model = "job-model"
api_key_env = "KOMO_LLM_API_KEY"

[memory]
enabled = false
{extra}
"#
    )
}

/// 默认数据目录配置：没有额外的段。
pub fn home_config() -> String {
    config_toml("")
}

/// 写出一个数据目录。不写 `policy.toml`：它已经不再被读（§7，2026-10-11）。
pub fn write_home(home: &Path, config: &str, env: &str) {
    std::fs::create_dir_all(home).expect("数据目录");
    std::fs::write(home.join("config.toml"), config).expect("写 config.toml");
    std::fs::write(home.join(".env"), env).expect("写 .env");
    if config.contains("default_bot =") && !home.join("bots/assistant/bot.toml").exists() {
        write_bot(home, "assistant", DEFAULT_BOT_ID, "assistant", "main", "");
    }
    // 故意不建 `workspaces/`：它是数据目录骨架的一部分，该由启动路径自己建（§12）。
}

pub fn write_bot(home: &Path, dir: &str, id: &str, name: &str, model: &str, extra: &str) {
    let dir_path = home.join("bots").join(dir);
    std::fs::create_dir_all(&dir_path).expect("bot 目录");
    let text = format!("id = \"{id}\"\nname = \"{name}\"\nmodel = \"{model}\"\n{extra}");
    std::fs::write(dir_path.join("bot.toml"), text).expect("写 bot.toml");
}

/// 一份手搭的快照（纯函数的测试用它，不落文件）。
pub fn sample_snapshot() -> ConfigSnapshot {
    let model = ModelConfig {
        provider: "responses".into(),
        base_url: "https://llm.example.com/v1".into(),
        model: "gpt-test".into(),
        api_key_env: "KOMO_LLM_API_KEY".into(),
        auth: None,
        effort: None,
        efforts: None,
        timeout_secs: 120,
        context_window: None,
        price: None,
    };
    ConfigSnapshot {
        execution: Default::default(),
        compaction: Default::default(),
        owner: Default::default(),
        start_only: StartOnly {
            data_dir: "/tmp/komo".into(),
            listen: "127.0.0.1:7777".into(),
            db_path: "/tmp/komo/state.db".into(),
            otlp_endpoint: None,
            web_dir: None,
            trusted_hosts: vec![],
            oidc: None,
            google: None,
            easytier: false,
            web_serve: true,
            push: Default::default(),
            telegram: None,
            hindsight: None,
        },
        model_catalog: ModelCatalog {
            entries: std::collections::BTreeMap::from([(
                "main".into(),
                CatalogModel::Completion {
                    name: "main".into(),
                    model_provider: None,
                    fallback: None,
                    config: model.clone(),
                },
            )]),
        },
        model: model.clone(),
        memory: MemoryConfig {
            extract_idle_secs: 600,
        },
        agent: AgentConfig {
            default_bot: "assistant".into(),
            agents: std::collections::BTreeMap::from([(
                "assistant".into(),
                AgentProfile {
                    model: "main".into(),
                    ..AgentProfile::new("assistant")
                },
            )]),
        },
        mcp: Default::default(),
        acp: Default::default(),
        paths: PathsConfig {
            sessions_dir: "/tmp/komo/sessions".into(),
            skill_dirs: vec![],
            runtime_dir: "/tmp/komo/runtime".into(),
            logs_dir: "/tmp/komo/logs".into(),
            workspaces_dir: "/tmp/komo/workspaces".into(),
        },
        credentials: Default::default(),
        loaded_at: "2026-09-16T08:00:00Z".parse::<jiff::Timestamp>().unwrap(),
        sources: vec![],
    }
}

// ---------------------------------------------------------------- 脚本化模型

pub fn text_round(n: u32, text: &str) -> Result<Round, LlmError> {
    Ok(Round {
        round: n,
        text: Some(text.to_string()),
        tool_calls: Vec::new(),
        provider_blocks: None,
        usage: TokenUsage::default(),
        truncated: false,
    })
}

pub fn call_round(
    n: u32,
    provider_id: &str,
    tool: &str,
    args: serde_json::Value,
) -> Result<Round, LlmError> {
    Ok(Round {
        round: n,
        text: None,
        tool_calls: vec![ProviderToolCall {
            provider_call_id: provider_id.to_string(),
            name: tool.to_string(),
            arguments: args,
        }],
        provider_blocks: None,
        usage: TokenUsage::default(),
        truncated: false,
    })
}

/// 一轮里**多个**调用（`provider_id` / 工具名 / 参数各一份）。
pub fn multi_call_round(
    n: u32,
    calls: &[(&str, &str, serde_json::Value)],
) -> Result<Round, LlmError> {
    Ok(Round {
        round: n,
        text: None,
        tool_calls: calls
            .iter()
            .map(|(provider_id, tool, args)| ProviderToolCall {
                provider_call_id: provider_id.to_string(),
                name: tool.to_string(),
                arguments: args.clone(),
            })
            .collect(),
        provider_blocks: None,
        usage: TokenUsage::default(),
        truncated: false,
    })
}

/// 脚本化的 `LlmClient` / `ModelStream`：每次 `begin_turn` 或新回合取一段脚本。
pub struct FakeLlm {
    scripts: Mutex<std::collections::VecDeque<Vec<Result<Round, LlmError>>>>,
    on_text: Mutex<std::collections::BTreeMap<String, Vec<Result<Round, LlmError>>>>,
    fallback: Mutex<Vec<Result<Round, LlmError>>>,
    turns: AtomicUsize,
    pub requests: Mutex<Vec<TurnRequest>>,
    pub inputs: Arc<Mutex<Vec<RoundInput>>>,
    running: Mutex<
        std::collections::BTreeMap<String, std::collections::VecDeque<Result<Round, LlmError>>>,
    >,
}

impl FakeLlm {
    pub fn new(scripts: Vec<Vec<Result<Round, LlmError>>>) -> Arc<FakeLlm> {
        Arc::new(FakeLlm {
            scripts: Mutex::new(scripts.into_iter().collect()),
            on_text: Mutex::new(std::collections::BTreeMap::new()),
            fallback: Mutex::new(vec![text_round(99, "（没有别的要做了）")]),
            turns: AtomicUsize::new(0),
            requests: Mutex::new(Vec::new()),
            inputs: Arc::new(Mutex::new(Vec::new())),
            running: Mutex::new(std::collections::BTreeMap::new()),
        })
    }

    pub fn always(rounds: Vec<Result<Round, LlmError>>) -> Arc<FakeLlm> {
        let llm = FakeLlm::new(vec![]);
        *llm.fallback.lock().expect("脚本模型") = rounds;
        llm
    }

    pub fn finisher(text: &str) -> Arc<FakeLlm> {
        FakeLlm::always(vec![text_round(1, text)])
    }

    /// 用户说出 `text` 之后演这一段；别的会话与后来的回合（派出去的任务、被叫醒的）不会抢走它。
    pub fn when(&self, text: &str, rounds: Vec<Result<Round, LlmError>>) {
        let mut on_text = self.on_text.lock().expect("脚本模型");
        on_text.insert(text.to_owned(), rounds);
    }

    /// [`FakeLlm::when`] 排的那一段演到哪：数用户那句话之后模型已经说了几次。连同最近一次工具结果返回。
    #[allow(clippy::type_complexity)]
    fn planned(
        &self,
        messages: &[Message],
    ) -> Option<(Result<Round, LlmError>, Vec<ToolResultForModel>)> {
        let on_text = self.on_text.lock().expect("脚本模型");
        let (at, rounds) = messages
            .iter()
            .enumerate()
            .rev()
            .find_map(|(at, message)| {
                let Message::User(user) = message else {
                    return None;
                };
                Some((at, on_text.get(&content_text(&user.content))?))
            })?;
        let since = &messages[at..];
        let said = since
            .iter()
            .filter(|message| matches!(message, Message::Assistant(_)));
        let last = since.iter().rev().find_map(|message| match message {
            Message::ToolResult(result) => Some(tool_result_of(result)),
            _ => None,
        });
        let round = rounds.get(said.count()).cloned()?;
        Some((round, last.into_iter().collect()))
    }

    pub fn turns(&self) -> usize {
        self.turns.load(Ordering::SeqCst)
    }

    pub fn models(&self) -> Vec<String> {
        self.requests
            .lock()
            .expect("脚本模型")
            .iter()
            .map(|request| request.model.model.clone())
            .collect()
    }
}

#[async_trait]
impl LlmClient for FakeLlm {
    async fn begin_turn(&self, req: TurnRequest) -> Result<Box<dyn TurnDriver>, LlmError> {
        self.turns.fetch_add(1, Ordering::SeqCst);
        self.requests.lock().expect("脚本模型").push(req);
        let rounds = {
            let mut scripts = self.scripts.lock().expect("脚本模型");
            match scripts.pop_front() {
                Some(rounds) => rounds,
                None => self.fallback.lock().expect("脚本模型").clone(),
            }
        };
        Ok(Box::new(FakeDriver {
            rounds: rounds.into_iter().collect(),
            usage: TokenUsage::default(),
            inputs: Arc::clone(&self.inputs),
        }))
    }
}

#[async_trait]
impl ModelStream for FakeLlm {
    async fn stream(
        &self,
        request: &ModelRequest<'_>,
        _progress: &mut (dyn for<'m> FnMut(&'m AssistantMessage) + Send),
    ) -> Result<AssistantMessage, LlmError> {
        if let Some((round, results)) = self.planned(request.messages) {
            let mut inputs = self.inputs.lock().expect("脚本模型");
            inputs.push(RoundInput::ToolResults {
                results,
                revised: Vec::new(),
            });
            return Ok(assistant_of(request.model, &round?));
        }
        let key = stream_key(request);
        let continuing = matches!(
            request
                .messages
                .iter()
                .rev()
                .find(|message| !message.is_system() && !is_host_note(message)),
            Some(Message::ToolResult(_))
        ) && self.running.lock().expect("脚本模型").contains_key(&key);

        let round = if continuing {
            let results = trailing_tool_results(request.messages);
            self.inputs
                .lock()
                .expect("脚本模型")
                .push(RoundInput::ToolResults {
                    results,
                    revised: Vec::new(),
                });
            self.running
                .lock()
                .expect("脚本模型")
                .get_mut(&key)
                .and_then(std::collections::VecDeque::pop_front)
        } else {
            self.turns.fetch_add(1, Ordering::SeqCst);
            self.requests
                .lock()
                .expect("脚本模型")
                .push(turn_request(request));
            self.inputs
                .lock()
                .expect("脚本模型")
                .push(RoundInput::First);
            let rounds = {
                let mut scripts = self.scripts.lock().expect("脚本模型");
                match scripts.pop_front() {
                    Some(rounds) => rounds,
                    None => self.fallback.lock().expect("脚本模型").clone(),
                }
            };
            let mut rounds: std::collections::VecDeque<_> = rounds.into_iter().collect();
            let first = rounds.pop_front();
            self.running.lock().expect("脚本模型").insert(key, rounds);
            first
        };
        let round = round.unwrap_or_else(|| text_round(99, "（脚本演完了，收尾）"))?;
        Ok(assistant_of(request.model, &round))
    }
}

/// 一个回合的身份：缓存键 + 最后一条非宿主用户消息的位置与正文。续轮请求与开头那一条请求同键。
pub fn stream_key(request: &ModelRequest<'_>) -> String {
    let (index, text) = request
        .messages
        .iter()
        .enumerate()
        .rev()
        .find_map(|(index, message)| match message {
            Message::User(user) if user.host_origin() != Some("host") => {
                Some((index, content_text(&user.content)))
            }
            _ => None,
        })
        .unwrap_or((0, String::new()));
    format!("{}|{index}|{text}", request.options.cache_key.unwrap_or(""))
}

pub fn is_host_note(message: &Message) -> bool {
    matches!(message, Message::User(user) if user.host_origin() == Some("host"))
}

fn content_text(content: &Content) -> String {
    match content {
        Content::Text(text) => text.clone(),
        Content::Blocks(blocks) => blocks
            .iter()
            .filter_map(|block| match block {
                ContentBlock::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n"),
    }
}

fn tool_result_of(result: &ToolResultMessage) -> ToolResultForModel {
    ToolResultForModel {
        provider_call_id: result.tool_call_id.clone(),
        call_id: ToolCallId::from_raw(result.tool_call_id.clone()),
        content: result
            .content
            .iter()
            .filter_map(|block| match block {
                ContentBlock::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n"),
        is_error: result.is_error,
        images: Vec::new(),
    }
}

/// 消息序列末尾那一串连续的工具结果（一轮的全部结果）。
pub fn trailing_tool_results(messages: &[Message]) -> Vec<ToolResultForModel> {
    let mut results: Vec<_> = messages
        .iter()
        .rev()
        .skip_while(|message| is_host_note(message))
        .take_while(|message| matches!(message, Message::ToolResult(_)))
        .filter_map(|message| match message {
            Message::ToolResult(result) => Some(tool_result_of(result)),
            _ => None,
        })
        .collect();
    results.reverse();
    results
}

/// 把请求投成旧 `TurnRequest` 的形状。
pub fn turn_request(request: &ModelRequest<'_>) -> TurnRequest {
    let system = replay_system(request.messages);
    let mut messages: Vec<ReplayMessage> = Vec::new();
    let mut index = 0;
    let body: Vec<&Message> = request
        .messages
        .iter()
        .filter(|message| !message.is_system() && !is_host_note(message))
        .collect();
    while let Some(message) = body.get(index) {
        let seq = Seq(index as u64);
        match message {
            Message::User(user) => messages.push(ReplayMessage {
                role: Role::User,
                seq,
                text: Some(content_text(&user.content)),
                tool_calls: Vec::new(),
                tool_results: Vec::new(),
                provider_blocks: None,
            }),
            Message::Assistant(assistant) => {
                let text: String = assistant
                    .content
                    .iter()
                    .filter_map(|block| match block {
                        ContentBlock::Text { text, .. } => Some(text.as_str()),
                        _ => None,
                    })
                    .collect();
                messages.push(ReplayMessage {
                    role: Role::Assistant,
                    seq,
                    text: (!text.is_empty()).then_some(text),
                    tool_calls: assistant
                        .content
                        .iter()
                        .filter_map(|block| match block {
                            ContentBlock::ToolCall {
                                id,
                                name,
                                arguments,
                                ..
                            } => Some(ToolCallRequest {
                                call_id: ToolCallId::from_raw(id.clone()),
                                provider_call_id: id.clone(),
                                name: name.clone(),
                                arguments: arguments.clone(),
                                arguments_ref: None,
                            }),
                            _ => None,
                        })
                        .collect(),
                    tool_results: Vec::new(),
                    provider_blocks: None,
                });
            }
            Message::ToolResult(_) => {
                let mut results = Vec::new();
                while let Some(Message::ToolResult(result)) = body.get(index) {
                    results.push(tool_result_of(result));
                    index += 1;
                }
                messages.push(ReplayMessage {
                    role: Role::Tool,
                    seq,
                    text: None,
                    tool_calls: Vec::new(),
                    tool_results: results,
                    provider_blocks: None,
                });
                continue;
            }
            Message::System(_) => {}
        }
        index += 1;
    }
    TurnRequest {
        session: SessionId::from_raw(request.options.cache_key.unwrap_or("")),
        run: RunId::from_raw(""),
        model: request.model.clone(),
        system_prompt: system.prompt,
        messages,
        tools: system.tools,
        memories: Vec::new(),
        covers: None,
        cache_session: None,
    }
}

/// 脚本里的一轮 → 一条 assistant 消息。
pub fn assistant_of(
    model: &komo_kernel::types::model::ModelConfig,
    round: &Round,
) -> AssistantMessage {
    let mut content = Vec::new();
    if let Some(text) = round.text.as_deref().filter(|text| !text.is_empty()) {
        content.push(ContentBlock::text(text));
    }
    if !round.truncated {
        for call in &round.tool_calls {
            content.push(ContentBlock::tool_call(
                call.provider_call_id.clone(),
                call.name.clone(),
                call.arguments.clone(),
            ));
        }
    }
    let stop_reason = if round.truncated {
        StopReason::Length
    } else if !round.tool_calls.is_empty() {
        StopReason::ToolUse
    } else {
        StopReason::Stop
    };
    let mut extra = serde_json::Map::new();
    extra.insert("api".into(), serde_json::json!("openai-responses"));
    extra.insert("provider".into(), serde_json::json!(model.provider));
    extra.insert("model".into(), serde_json::json!(model.model));
    extra.insert("usage".into(), komo_llm::usage_json(&round.usage));
    if let Some(blocks) = &round.provider_blocks {
        extra.insert(komo_llm::PROVIDER_BLOCKS.into(), blocks.clone());
    }
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as i64);
    AssistantMessage {
        content,
        stop_reason,
        timestamp,
        extra,
    }
}

struct FakeDriver {
    rounds: std::collections::VecDeque<Result<Round, LlmError>>,
    usage: TokenUsage,
    inputs: Arc<Mutex<Vec<RoundInput>>>,
}

#[async_trait]
impl TurnDriver for FakeDriver {
    async fn next(&mut self, input: RoundInput) -> Result<Round, LlmError> {
        self.inputs.lock().expect("脚本模型").push(input);
        match self.rounds.pop_front() {
            Some(round) => round,
            None => text_round(99, "（脚本演完了，收尾）"),
        }
    }

    fn usage(&self) -> TokenUsage {
        self.usage
    }
}

// ---------------------------------------------------------------- 测试工具注入口

type ToolTable = std::sync::Mutex<
    Vec<(
        std::path::PathBuf,
        Vec<std::sync::Arc<dyn komo_kernel::traits::Tool>>,
    )>,
>;

fn tool_table() -> &'static ToolTable {
    static TABLE: std::sync::OnceLock<ToolTable> = std::sync::OnceLock::new();
    TABLE.get_or_init(|| std::sync::Mutex::new(Vec::new()))
}

/// 下一次在 `home` 起实例时，多挂这几个工具。同一个 `home` 再装一次覆盖前一次。
pub fn install_test_tools(
    home: &std::path::Path,
    tools: Vec<std::sync::Arc<dyn komo_kernel::traits::Tool>>,
) {
    let mut table = tool_table().lock().expect("测试工具表");
    table.retain(|(path, _)| path != home);
    table.push((home.to_path_buf(), tools));
}

/// 装配时的那一次查表。没装过就是空的。
pub fn test_tools(home: &std::path::Path) -> Vec<std::sync::Arc<dyn komo_kernel::traits::Tool>> {
    tool_table()
        .lock()
        .expect("测试工具表")
        .iter()
        .find(|(path, _)| path == home)
        .map(|(_, tools)| tools.clone())
        .unwrap_or_default()
}

fn test_plan(
    name: &str,
    args: serde_json::Value,
    ctx: &komo_kernel::types::tool::ToolContext,
) -> komo_kernel::types::plan::ExecutionPlan {
    use komo_kernel::types::plan::{ExecutionPlan, Operation, PlanVersions, RecoveryMode};
    ExecutionPlan {
        operation_id: komo_kernel::types::ids::OperationId::from_raw(format!(
            "op-{name}-{}",
            ctx.call
        )),
        source: ctx.source.clone(),
        tool: name.into(),
        operation: Operation::McpCall {
            server: "test".into(),
            tool: name.into(),
            read_only: false,
        },
        run: Some(ctx.run.clone()),
        tool_call: Some(ctx.call.clone()),
        args,
        cwd: Some(ctx.cwd.clone()),
        targets: vec![],
        versions: PlanVersions::default(),
        recovery: RecoveryMode::NoSafeRecovery,
    }
}

fn test_definition(name: &str, description: &str) -> komo_kernel::types::tool::ToolDefinition {
    komo_kernel::types::tool::ToolDefinition {
        name: name.into(),
        description: description.into(),
        parameters: serde_json::json!({ "type": "object" }),
    }
}

/// 一道门：`gate` 调用进去就等，直到 [`Gate::release`]。放行之后一直开着。
pub struct Gate {
    open: tokio::sync::watch::Sender<bool>,
    entered: tokio::sync::watch::Sender<usize>,
}

impl Gate {
    pub fn new() -> std::sync::Arc<Gate> {
        std::sync::Arc::new(Gate {
            open: tokio::sync::watch::Sender::new(false),
            entered: tokio::sync::watch::Sender::new(0),
        })
    }

    pub fn tool(self: &std::sync::Arc<Self>) -> std::sync::Arc<dyn komo_kernel::traits::Tool> {
        std::sync::Arc::new(GateTool(std::sync::Arc::clone(self)))
    }

    pub fn release(&self) {
        self.open.send_replace(true);
    }

    pub fn entered(&self) -> usize {
        *self.entered.borrow()
    }

    pub async fn wait_entered(&self, n: usize) {
        let mut entered = self.entered.subscribe();
        tokio::time::timeout(
            std::time::Duration::from_secs(20),
            entered.wait_for(|count| *count >= n),
        )
        .await
        .unwrap_or_else(|_| panic!("等了 20 秒也没有第 {n} 次进门"))
        .expect("门还在");
    }
}

struct GateTool(std::sync::Arc<Gate>);

#[async_trait::async_trait]
impl komo_kernel::traits::Tool for GateTool {
    fn definition(&self) -> komo_kernel::types::tool::ToolDefinition {
        test_definition("gate", "测试用：等测试放行再返回")
    }

    async fn prepare(
        &self,
        args: serde_json::Value,
        ctx: &komo_kernel::types::tool::ToolContext,
    ) -> Result<komo_kernel::types::plan::ExecutionPlan, komo_kernel::types::tool::ToolError> {
        Ok(test_plan("gate", args, ctx))
    }

    async fn execute(
        &self,
        _plan: komo_kernel::types::plan::ExecutionPlan,
        ctx: &komo_kernel::types::tool::ToolContext,
        _sink: &mut dyn komo_kernel::traits::OutputWriter,
    ) -> Result<komo_kernel::types::tool::ToolOutput, komo_kernel::types::tool::ToolError> {
        self.0.entered.send_modify(|count| *count += 1);
        let mut open = self.0.open.subscribe();
        loop {
            if ctx.cancel.is_cancelled() {
                return Err(komo_kernel::types::tool::ToolError::Cancelled);
            }
            let tick = std::time::Duration::from_millis(20);
            if tokio::time::timeout(tick, open.wait_for(|open| *open))
                .await
                .is_ok()
            {
                break;
            }
        }
        Ok(komo_kernel::types::tool::ToolOutput {
            status: komo_kernel::types::refs::ToolResultStatus::Completed,
            result: serde_json::json!({ "gate": "open" }),
            exit_code: Some(0),
            artifacts: vec![],
            images: vec![],
            preview: Some("门开了".into()),
        })
    }
}
