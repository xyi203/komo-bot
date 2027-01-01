//! agent 这一轮里能用的 Komo 工具：它连 `POST /mcp/agent`（MCP，HTTP），凭一张只在这一轮有效的凭证。
//!
//! 开放的是 Bot 平时能用的那几样里它自己没有的：`memory`、`item`、`task`、`context` 和接入的应用。读写文件、
//! 跑命令它有自己的工具。每次调用照样过 [`crate::runtime::guard`]，该出卡片的出卡片。

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use async_trait::async_trait;
use komo_kernel::traits::{OutputWriter, StoreError, Tool};
use komo_kernel::types::coerce::coerce_arguments;
use komo_kernel::types::ids::ToolCallId;
use komo_kernel::types::refs::AttemptRef;
use komo_kernel::types::tool::{ToolContext, ToolOutput};
use komo_runtime::durable::harness::ToolSet;
use komo_tools::acp::{Permission, Server};
use serde_json::{Value, json};

use crate::agent::BOT_TOOLS;

/// 它在 agent 那边的名字。
const SERVER: &str = "komo";
/// Gateway 上的路径。
pub const PATH: &str = "/mcp/agent";
/// 一次工具调用最多等这么久；agent 自己等不了更久。
const CALL_LIMIT: Duration = Duration::from_secs(120);
/// 一次结果最多交回这么多字节。
const TEXT_LIMIT: usize = 48 * 1024;
const PROTOCOL: &str = "2025-06-18";

/// 开着的凭证：`App::desk`。只在内存里，重启就全作废。
#[derive(Default)]
pub struct Desk {
    /// Gateway 监听的地址，起好了才有。
    addr: OnceLock<SocketAddr>,
    seats: Mutex<HashMap<String, Arc<Seat>>>,
}

/// 一轮的工具和身份。
pub(super) struct Seat {
    tools: ToolSet,
    ctx: ToolContext,
    calls: AtomicU64,
}

impl Seat {
    pub(super) fn new(tools: ToolSet, ctx: ToolContext) -> Self {
        Self {
            tools,
            ctx,
            calls: AtomicU64::new(0),
        }
    }
}

/// 凭证跟着它走，丢掉就作废。
pub(super) struct Pass<'a> {
    desk: &'a Desk,
    seat: Arc<Seat>,
    token: String,
}

impl Pass<'_> {
    /// 交给 agent 的地址和凭证；Gateway 还没开始监听（不带 HTTP 的测试）就没有。
    pub(super) fn server(&self) -> Option<Server> {
        let addr = self.desk.addr.get()?;
        Some(Server {
            name: SERVER.into(),
            url: format!("http://{addr}{PATH}"),
            token: self.token.clone(),
        })
    }

    /// 它来问能不能用的是不是这里开放的工具：agent 把它们叫 `mcp_komo_memory` 这样的名字，要整个对上。
    pub(super) fn is_ours(&self, request: &Permission) -> bool {
        if request.command.is_some()
            || !request.paths.is_empty()
            || matches!(
                request.kind.as_str(),
                "execute" | "edit" | "delete" | "move"
            )
        {
            return false;
        }
        let mut words = request.title.split_whitespace();
        words.any(|word| {
            let name = (word.strip_prefix("mcp__komo__")).or(word.strip_prefix("mcp_komo_"));
            name.is_some_and(|name| self.seat.tool(name).is_some())
        })
    }
}

impl Drop for Pass<'_> {
    fn drop(&mut self) {
        self.desk.seats().remove(&self.token);
    }
}

impl Desk {
    /// 监听之后告诉它地址。监听所有网卡时 agent 走本机回环。
    pub fn listening(&self, mut addr: SocketAddr) {
        if addr.ip().is_unspecified() {
            let loopback = match addr {
                SocketAddr::V4(_) => std::net::Ipv4Addr::LOCALHOST.into(),
                SocketAddr::V6(_) => std::net::Ipv6Addr::LOCALHOST.into(),
            };
            addr.set_ip(loopback);
        }
        let _ = self.addr.set(addr);
    }

    fn seats(&self) -> std::sync::MutexGuard<'_, HashMap<String, Arc<Seat>>> {
        self.seats.lock().expect("agent 凭证表")
    }

    pub(super) fn open(&self, seat: Seat) -> Pass<'_> {
        let token = format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );
        let seat = Arc::new(seat);
        self.seats().insert(token.clone(), Arc::clone(&seat));
        Pass {
            desk: self,
            seat,
            token,
        }
    }

    /// 答一条 MCP 消息。`Err` = 凭证不对；`Ok(None)` = 通知，不用答。
    pub async fn answer(&self, token: &str, message: &Value) -> Result<Option<Value>, Unknown> {
        let seat = self.seats().get(token).cloned().ok_or(Unknown)?;
        let Some(id) = message.get("id").filter(|id| !id.is_null()) else {
            return Ok(None);
        };
        let params = &message["params"];
        let result = match message["method"].as_str().unwrap_or_default() {
            "initialize" => Ok(json!({
                "protocolVersion": params["protocolVersion"].as_str().unwrap_or(PROTOCOL),
                "capabilities": { "tools": {} },
                "serverInfo": { "name": SERVER, "version": env!("CARGO_PKG_VERSION") },
            })),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({ "tools": seat.list() })),
            "tools/call" => seat.call(params).await,
            other => Err((-32601, format!("没有 {other}"))),
        };
        Ok(Some(match result {
            Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
            Err((code, message)) => json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": code, "message": message },
            }),
        }))
    }
}

/// 没有这张凭证，或者那一轮已经结束。
#[derive(Debug, PartialEq, Eq)]
pub struct Unknown;

impl Seat {
    fn tool(&self, name: &str) -> Option<&Arc<dyn Tool>> {
        let open = BOT_TOOLS.contains(&name) || name.starts_with("mcp__");
        open.then(|| self.tools.get(name)).flatten()
    }

    fn list(&self) -> Vec<Value> {
        let names = self.tools.surface().names().iter();
        let tools = names.filter_map(|name| Some((name, self.tool(name)?)));
        let listed = tools.map(|(name, tool)| {
            let definition = tool.definition();
            json!({
                "name": name,
                "description": definition.description,
                "inputSchema": definition.parameters,
            })
        });
        listed.collect()
    }

    async fn call(&self, params: &Value) -> Result<Value, (i32, String)> {
        let name = params["name"].as_str().unwrap_or_default();
        let Some(tool) = self.tool(name) else {
            return Err((-32602, format!("没有 {name} 这个工具")));
        };
        let schema = tool.definition().parameters;
        let args = match &params["arguments"] {
            Value::Null => json!({}),
            args => args.clone(),
        };
        let mut ctx = self.ctx.clone();
        let nth = self.calls.fetch_add(1, Ordering::Relaxed);
        ctx.call = ToolCallId::from_raw(format!("{}:{nth}", self.ctx.call));
        ctx.call_timeout = CALL_LIMIT;
        ctx.detach_after = None;
        let mut sink = Collected::new(&ctx);
        let run = async {
            let plan = tool.prepare(coerce_arguments(args, &schema), &ctx).await?;
            tool.execute(plan, &ctx, &mut sink).await
        };
        let ran = tokio::time::timeout(CALL_LIMIT, run).await;
        let (text, failed) = match ran {
            Ok(Ok(output)) => {
                let failed = output.status != komo_kernel::types::refs::ToolResultStatus::Completed;
                (text_of(output, &sink.stdout), failed)
            }
            Ok(Err(error)) => (error.to_string(), true),
            Err(_) => (
                format!(
                    "{name} 等了 {} 秒还没完，不知道做没做成，先核对再决定要不要重来",
                    CALL_LIMIT.as_secs()
                ),
                true,
            ),
        };
        Ok(json!({
            "content": [{ "type": "text", "text": cut(text) }],
            "isError": failed,
        }))
    }
}

/// 与脚本里拿到的同一份：`result.text`，没有就是它写出来的全部，再没有才是预览。邮件草稿这类由
/// Komo 补在预览末尾的话（`[komo] …`）都带上。
fn text_of(output: ToolOutput, stdout: &[u8]) -> String {
    let preview = output.preview.unwrap_or_default();
    let text = match output.result.get("text").and_then(Value::as_str) {
        Some(text) => text.to_owned(),
        None if !stdout.is_empty() => String::from_utf8_lossy(stdout).into_owned(),
        None => return preview,
    };
    match preview.rfind("\n\n[komo] ") {
        Some(note) if !text.contains(&preview[note..]) => text + &preview[note..],
        _ => text,
    }
}

fn cut(mut text: String) -> String {
    if text.len() > TEXT_LIMIT {
        let mut end = TEXT_LIMIT;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
        text.push_str("\n…（太长，后面的略去；换个更窄的查法）");
    }
    text
}

struct Collected {
    attempt: AttemptRef,
    stdout: Vec<u8>,
    written: u64,
}

impl Collected {
    fn new(ctx: &ToolContext) -> Self {
        Self {
            attempt: AttemptRef {
                session: ctx.session.clone(),
                run: ctx.run.clone(),
                call: ctx.call.clone(),
                attempt: ctx.attempt.clone(),
            },
            stdout: Vec::new(),
            written: 0,
        }
    }
}

#[async_trait]
impl OutputWriter for Collected {
    async fn write_stdout(&mut self, chunk: &[u8]) -> Result<(), StoreError> {
        self.stdout.extend_from_slice(chunk);
        self.written += chunk.len() as u64;
        Ok(())
    }

    async fn write_stderr(&mut self, chunk: &[u8]) -> Result<(), StoreError> {
        self.written += chunk.len() as u64;
        Ok(())
    }

    fn attempt(&self) -> &AttemptRef {
        &self.attempt
    }

    fn bytes_written(&self) -> u64 {
        self.written
    }
}
