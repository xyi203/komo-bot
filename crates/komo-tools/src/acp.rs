//! ACP 客户端（`docs/acp.md`）：起一个说 Agent Client Protocol 的 agent（如 `agy acp`），在 stdio 上跟它说
//! 一轮话。
//!
//! 一轮一个进程，说完就退；接着上次的说靠 agent 自己存的会话（`session/resume` 或 `session/load`）。
//! agent 要动手时来问，由调用方的 [`Gate`] 当场答；要用户决定的不在这里等，停下这一轮，之后续上会话再来。

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use async_trait::async_trait;
use komo_kernel::traits::{ChildStarted, OutputWriter};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::mpsc;
use tokio::time::Instant;

use crate::recovery::ChildProcess;
use crate::tools::bash::base_environment;
use crate::tools::process::{ChildRegistration, ForgetOnDrop, reap};

const PROTOCOL_VERSION: u64 = 1;
/// 握手、开会话各自最多等这么久。
const SETUP_TIMEOUT: Duration = Duration::from_secs(60);
/// 发了 `session/cancel` 之后等它收尾的时间。
const CANCEL_GRACE: Duration = Duration::from_secs(5);
/// 出错时附上的 stderr 尾部。
const STDERR_TAIL: usize = 2048;
/// JSON-RPC：没有这个方法。
const METHOD_NOT_FOUND: i64 = -32601;
/// ACP：要先登录。
const AUTH_REQUIRED: i64 = -32000;

/// 怎么起这个 agent。
#[derive(Debug, Clone)]
pub struct Launch {
    pub name: String,
    pub command: String,
    pub args: Vec<String>,
    /// 完整的环境：Gateway 自己的环境不带过去。
    pub env: BTreeMap<String, String>,
    pub register: Option<ChildRegistration>,
}

/// 要说的一轮。
#[derive(Debug, Clone)]
pub struct Turn {
    pub cwd: PathBuf,
    /// 接着哪个会话说；`None` = 开新的。
    pub session: Option<String>,
    pub prompt: String,
    pub timeout: Duration,
    pub setup: Setup,
}

/// 这段会话要带上的东西；都不给就用 agent 自己的。
#[derive(Debug, Clone, Default)]
pub struct Setup {
    /// 接在它自己的系统提示后面。不支持的 agent 在开新会话时写在第一句话前面。
    pub system: Option<String>,
    /// 它自己的模型编号。
    pub model: Option<String>,
    pub server: Option<Server>,
}

/// 给它用的一台 MCP 服务器（HTTP）。
#[derive(Debug, Clone)]
pub struct Server {
    pub name: String,
    pub url: String,
    pub token: String,
}

/// agent 动手之前的一次询问。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Permission {
    pub call: String,
    /// ACP 的 `ToolKind`：`execute`、`edit`、`delete` ……没写是 `other`。
    pub kind: String,
    pub title: String,
    pub command: Option<String>,
    pub cwd: PathBuf,
    /// 要动的文件，绝对路径。
    pub paths: Vec<PathBuf>,
}

/// 对一次询问的答复。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    Allow,
    /// 不做，并停下这一轮；这句话交给调用方。
    Stop(String),
}

#[async_trait]
pub trait Gate: Send + Sync {
    async fn answer(&self, request: Permission) -> Answer;
}

/// 一轮怎么结束的。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ended {
    /// agent 自己说完了；里面是它报的 `stopReason`。
    Done(String),
    /// [`Gate`] 叫停的。
    Stopped(String),
    TimedOut,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    pub session: String,
    pub text: String,
    /// 它动手的每一步，它自己起的标题。
    pub steps: Vec<String>,
    pub ended: Ended,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AcpError {
    /// 话还没交给 agent，确定什么都没做。
    #[error("{0}")]
    NotStarted(String),
    /// 要接着说的会话它打不开了；同样什么都没做，可以开新的。
    #[error("{0}")]
    SessionLost(String),
    /// 话已经交出去了，说不清做到哪。
    #[error("{message}")]
    Interrupted { session: String, message: String },
}

/// 在 Gateway 的 PATH 和 `~/.local/bin` 里找这个命令；Gateway 当系统服务跑时 PATH 里常没有后者，
/// 而这些 agent 的安装脚本都装在那里。
pub fn find(command: &str) -> Option<PathBuf> {
    let env = base_environment();
    let home = env
        .get("HOME")
        .map(|home| Path::new(home).join(".local/bin"));
    let path = env.get("PATH").map(String::as_str).unwrap_or_default();
    find_in(command, std::env::split_paths(path).chain(home))
}

fn find_in(command: &str, dirs: impl Iterator<Item = PathBuf>) -> Option<PathBuf> {
    let runs = |path: &PathBuf| {
        std::fs::metadata(path)
            .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
    };
    if command.contains('/') {
        return Some(PathBuf::from(command)).filter(runs);
    }
    dirs.map(|dir| dir.join(command)).find(runs)
}

/// 起 agent、说一轮、收掉它。它说的话边到边写进 stdout，会话编号和它在做什么写进 stderr。
pub async fn run_turn(
    launch: &Launch,
    turn: &Turn,
    gate: &dyn Gate,
    sink: &mut dyn OutputWriter,
) -> Result<Outcome, AcpError> {
    let deadline = Instant::now() + turn.timeout;
    let (mut agent, started) = Agent::start(launch, &turn.cwd)?;
    sink.child_started(started);
    let result = agent.talk(turn, gate, sink, deadline).await;
    let result = match result {
        Ok(outcome) => Ok(outcome),
        Err(error) => Err(agent.explain(error).await),
    };
    agent.stop().await;
    result
}

/// 起一次、开个空会话就收掉：看它会不会说 ACP、登录了没有。返回它报的模型编号。
pub async fn check(launch: &Launch, cwd: &Path) -> Result<Vec<String>, AcpError> {
    let (mut agent, _) = Agent::start(launch, cwd)?;
    let deadline = Instant::now() + SETUP_TIMEOUT;
    let opened = match agent.greet(deadline).await {
        Ok(can) => {
            agent
                .open(&can, cwd, None, &Setup::default(), deadline)
                .await
        }
        Err(failure) => Err(failure),
    };
    let result = match opened {
        Ok((_, opened)) => Ok(models(&opened).0),
        Err(failure) => Err(agent.explain((None, failure)).await),
    };
    agent.stop().await;
    result
}

/// 一次请求没成。
enum Failure {
    /// 旧会话接不上。
    Lost(String),
    /// agent 回了错误。
    Refused {
        code: i64,
        message: String,
    },
    /// 进程没了或者管道断了。
    Gone,
    TimedOut,
    /// 输出写不进去。
    Sink(String),
}

struct Agent {
    name: String,
    /// 收掉之后是 `None`。
    child: Option<(Child, ForgetOnDrop)>,
    pgid: u32,
    stdin: ChildStdin,
    incoming: mpsc::Receiver<Value>,
    stderr: tokio::task::JoinHandle<Vec<u8>>,
    next_id: u64,
}

/// 正在说的这一轮收到的东西。
struct Heard<'a> {
    gate: &'a dyn Gate,
    sink: &'a mut dyn OutputWriter,
    session: &'a str,
    cwd: &'a Path,
    text: String,
    steps: Vec<String>,
    /// 上一段话之后它动过手，下一段另起一段。
    paragraph: bool,
    stopped: Option<String>,
}

impl Agent {
    fn start(launch: &Launch, cwd: &Path) -> Result<(Self, ChildStarted), AcpError> {
        let mut child = Command::new(&launch.command)
            .args(&launch.args)
            .current_dir(cwd)
            .env_clear()
            .envs(&launch.env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .kill_on_drop(true)
            .spawn()
            .map_err(|error| {
                AcpError::NotStarted(format!(
                    "{} 起不来（{}：{error}）。没装就先装上；装了但 Komo 找不到，启动命令就写绝对路径",
                    launch.name, launch.command
                ))
            })?;
        let pgid = child
            .id()
            .ok_or_else(|| AcpError::NotStarted(format!("{} 一起来就退出了", launch.name)))?;
        let started_at = jiff::Timestamp::now();
        if let Some(registration) = &launch.register
            && let Err(error) = registration.registry.record(
                &registration.executor,
                ChildProcess {
                    pid: pgid,
                    pgid: Some(pgid),
                    started_at: Some(started_at),
                    what: format!("ACP {}", launch.name),
                },
            )
        {
            tracing::warn!(pid = pgid, %error, "子进程登记写不进去");
        }
        let started = ChildStarted {
            pid: pgid,
            pgid,
            started_at_ms: started_at.as_millisecond(),
        };
        let stdin = child.stdin.take().expect("stdin 是 piped");
        let stdout = child.stdout.take().expect("stdout 是 piped");
        let stderr = child.stderr.take().expect("stderr 是 piped");
        let (tx, incoming) = mpsc::channel(64);
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).split(b'\n');
            while let Ok(Some(line)) = lines.next_segment().await {
                // 有的 agent 会往 stdout 打日志，不是 JSON 的行跳过。
                let Ok(message) = serde_json::from_slice(&line) else {
                    continue;
                };
                if tx.send(message).await.is_err() {
                    break;
                }
            }
        });
        let stderr = tokio::spawn(tail(stderr));
        let forget = ForgetOnDrop {
            registration: launch.register.clone(),
            pid: pgid,
        };
        let agent = Self {
            name: launch.name.clone(),
            child: Some((child, forget)),
            pgid,
            stdin,
            incoming,
            stderr,
            next_id: 0,
        };
        Ok((agent, started))
    }

    /// 握手，返回它会什么。
    async fn greet(&mut self, deadline: Instant) -> Result<Value, Failure> {
        let ready = self
            .request(
                "initialize",
                json!({
                    "protocolVersion": PROTOCOL_VERSION,
                    // 文件和命令都由 agent 自己来，这边不代劳。
                    "clientCapabilities": {
                        "fs": { "readTextFile": false, "writeTextFile": false },
                        "terminal": false,
                    },
                    "clientInfo": { "name": "komo", "version": env!("CARGO_PKG_VERSION") },
                }),
                deadline.min(Instant::now() + SETUP_TIMEOUT),
                None,
            )
            .await?;
        if ready["protocolVersion"] != PROTOCOL_VERSION {
            return Err(Failure::Refused {
                code: 0,
                message: format!(
                    "它说的 ACP 版本是 {}，这边只会 {PROTOCOL_VERSION}",
                    ready["protocolVersion"]
                ),
            });
        }
        Ok(ready["agentCapabilities"].clone())
    }

    async fn talk(
        &mut self,
        turn: &Turn,
        gate: &dyn Gate,
        sink: &mut dyn OutputWriter,
        deadline: Instant,
    ) -> Result<Outcome, (Option<String>, Failure)> {
        let setup = |failure| (None, failure);
        let can = self.greet(deadline).await.map_err(setup)?;
        let (session, opened) = self
            .open(
                &can,
                &turn.cwd,
                turn.session.as_ref(),
                &turn.setup,
                deadline,
            )
            .await
            .map_err(setup)?;
        if let Some(model) = &turn.setup.model {
            self.choose(&session, model, &opened, deadline)
                .await
                .map_err(setup)?;
        }
        sink.write_stderr(format!("[{} 会话 {session}]\n", self.name).as_bytes())
            .await
            .map_err(|error| setup(Failure::Sink(error.to_string())))?;

        let mut heard = Heard {
            gate,
            sink,
            session: &session,
            cwd: &turn.cwd,
            text: String::new(),
            steps: Vec::new(),
            paragraph: false,
            stopped: None,
        };
        let text = match &turn.setup.system {
            Some(system) if turn.session.is_none() && !appends_system(&can) => {
                format!("{system}\n\n---\n\n{}", turn.prompt)
            }
            _ => turn.prompt.clone(),
        };
        let prompt = json!({
            "sessionId": session,
            "prompt": [{ "type": "text", "text": text }],
        });
        let answer = self
            .request("session/prompt", prompt, deadline, Some(&mut heard))
            .await;
        let (text, steps, stopped) = (heard.text, heard.steps, heard.stopped);
        let ended = match (stopped, answer) {
            // 叫停之后它怎么收的尾都一样。
            (Some(reason), _) => Ended::Stopped(reason),
            (None, Ok(result)) => {
                Ended::Done(result["stopReason"].as_str().unwrap_or("end_turn").into())
            }
            (None, Err(Failure::TimedOut)) => {
                self.cancel(&session).await;
                Ended::TimedOut
            }
            (None, Err(failure)) => return Err((Some(session), failure)),
        };
        Ok(Outcome {
            session,
            text,
            steps,
            ended,
        })
    }

    /// 开新会话，或者接上旧的。返回会话编号和它的答复（里面有能用的模型）。
    async fn open(
        &mut self,
        can: &Value,
        cwd: &Path,
        session: Option<&String>,
        setup: &Setup,
        deadline: Instant,
    ) -> Result<(String, Value), Failure> {
        let deadline = deadline.min(Instant::now() + SETUP_TIMEOUT);
        let mut params = json!({ "cwd": cwd, "mcpServers": [] });
        let mut meta = json!({});
        if let Some(server) = &setup.server
            && can["mcpCapabilities"]["http"] == true
        {
            params["mcpServers"] = json!([{
                "type": "http",
                "name": server.name,
                "url": server.url,
                "headers": [{
                    "name": "Authorization",
                    "value": format!("Bearer {}", server.token),
                }],
            }]);
            // agy 默认等用到了才去列工具，那样它不知道有哪些。
            meta["eagerMcpServers"] = json!([server.name]);
        }
        if let Some(system) = &setup.system {
            meta["systemPrompt"] = json!({ "append": system });
        }
        if appends_system(can) && meta != json!({}) {
            params["_meta"] = json!({ "antigravity": meta });
        }
        let Some(session) = session else {
            let opened = self.request("session/new", params, deadline, None).await?;
            let session =
                opened["sessionId"]
                    .as_str()
                    .map(str::to_owned)
                    .ok_or(Failure::Refused {
                        code: 0,
                        message: "开了会话却没给编号".into(),
                    })?;
            return Ok((session, opened));
        };
        let method = if can["sessionCapabilities"]["resume"].is_object() {
            "session/resume"
        } else if can["loadSession"] == true {
            "session/load"
        } else {
            return Err(Failure::Lost(
                "它不支持接着以前的会话说，去掉 session 开一个新的".into(),
            ));
        };
        params["sessionId"] = json!(session);
        match self.request(method, params, deadline, None).await {
            Ok(opened) => Ok((session.clone(), opened)),
            Err(Failure::Refused { code, message }) if code != AUTH_REQUIRED => {
                Err(Failure::Lost(message))
            }
            Err(failure) => Err(failure),
        }
    }

    /// 换成指定的模型；已经是它就不动。
    async fn choose(
        &mut self,
        session: &str,
        model: &str,
        opened: &Value,
        deadline: Instant,
    ) -> Result<(), Failure> {
        let (known, current) = models(opened);
        if current.as_deref() == Some(model) {
            return Ok(());
        }
        if !known.iter().any(|known| known == model) {
            return Err(Failure::Refused {
                code: 0,
                message: format!("没有 {model} 这个模型"),
            });
        }
        let (method, params) = if opened["models"].is_object() {
            (
                "session/set_model",
                json!({ "sessionId": session, "modelId": model }),
            )
        } else {
            (
                "session/set_config_option",
                json!({ "sessionId": session, "configId": "model", "value": model }),
            )
        };
        let deadline = deadline.min(Instant::now() + SETUP_TIMEOUT);
        self.request(method, params, deadline, None).await?;
        Ok(())
    }

    /// 发一个请求，等到它的答复。等的时候 agent 发来的通知和询问交给 `heard`；没有 `heard` 就是还没
    /// 开口（`session/load` 会把旧对话重放一遍），都不理。
    async fn request(
        &mut self,
        method: &str,
        params: Value,
        deadline: Instant,
        mut heard: Option<&mut Heard<'_>>,
    ) -> Result<Value, Failure> {
        self.next_id += 1;
        let id = self.next_id;
        self.send(json!({ "id": id, "method": method, "params": params }))
            .await?;
        let mut deadline = deadline;
        loop {
            let message = tokio::time::timeout_at(deadline, self.incoming.recv())
                .await
                .map_err(|_| Failure::TimedOut)?
                .ok_or(Failure::Gone)?;
            let Some(asked) = message["method"].as_str() else {
                if message["id"] != id {
                    continue;
                }
                if let Some(error) = message.get("error") {
                    return Err(Failure::Refused {
                        code: error["code"].as_i64().unwrap_or_default(),
                        message: error["message"].as_str().unwrap_or("没说原因").into(),
                    });
                }
                return Ok(message["result"].clone());
            };
            let request = message.get("id").filter(|id| !id.is_null()).cloned();
            match (asked, request, heard.as_deref_mut()) {
                ("session/update", None, Some(heard)) => {
                    heard.update(&message["params"]).await?;
                }
                ("session/request_permission", Some(request), Some(heard)) => {
                    let first = heard.stopped.is_none();
                    let outcome = match heard.permission(&message["params"]).await {
                        Some(option) => json!({ "outcome": "selected", "optionId": option }),
                        None => {
                            // 先叫停再答复：反过来的话它可能抢在叫停之前换个办法接着做。
                            if first {
                                self.notify_cancel(heard.session).await?;
                                deadline = deadline.min(Instant::now() + CANCEL_GRACE);
                            }
                            json!({ "outcome": "cancelled" })
                        }
                    };
                    self.send(json!({ "id": request, "result": { "outcome": outcome } }))
                        .await?;
                }
                (_, Some(request), _) => {
                    let error = json!({
                        "code": METHOD_NOT_FOUND,
                        "message": format!("komo does not support {asked}"),
                    });
                    self.send(json!({ "id": request, "error": error })).await?;
                }
                (_, None, _) => {}
            }
        }
    }

    async fn notify_cancel(&mut self, session: &str) -> Result<(), Failure> {
        self.send(json!({ "method": "session/cancel", "params": { "sessionId": session } }))
            .await
    }

    /// 到点了：叫它停，给它一点时间把会话存好。
    async fn cancel(&mut self, session: &str) {
        if self.notify_cancel(session).await.is_err() {
            return;
        }
        let id = self.next_id;
        let settled = async {
            while let Some(message) = self.incoming.recv().await {
                if message["id"] == id && message.get("method").is_none() {
                    return;
                }
            }
        };
        let _ = tokio::time::timeout(CANCEL_GRACE, settled).await;
    }

    async fn send(&mut self, mut message: Value) -> Result<(), Failure> {
        message["jsonrpc"] = json!("2.0");
        let mut line = message.to_string();
        line.push('\n');
        let written = async {
            self.stdin.write_all(line.as_bytes()).await?;
            self.stdin.flush().await
        };
        written.await.map_err(|_: std::io::Error| Failure::Gone)
    }

    /// 把没成的那一步说成一句给模型看的话。`session` 有值就是话已经交出去了。
    async fn explain(&mut self, (session, failure): (Option<String>, Failure)) -> AcpError {
        let name = &self.name;
        let message = match failure {
            Failure::Refused {
                code: AUTH_REQUIRED,
                message,
            } => format!(
                "{name} 还没登录（{message}）。登录要用户自己来：在跑 Komo 的机器上用它自己的命令"
            ),
            Failure::Lost(message) => {
                return AcpError::SessionLost(format!("{name} 接不上这个会话：{message}"));
            }
            Failure::Refused { message, .. } => format!("{name} 不接受：{message}"),
            Failure::TimedOut => format!("{name} 一直没有回应"),
            Failure::Sink(message) => format!("{name} 的输出存不下来：{message}"),
            Failure::Gone => {
                let tail = tokio::time::timeout(Duration::from_secs(1), &mut self.stderr)
                    .await
                    .ok()
                    .and_then(Result::ok)
                    .unwrap_or_default();
                let tail = String::from_utf8_lossy(&tail);
                match tail.trim() {
                    "" => format!("{name} 中途退出了"),
                    tail => format!("{name} 中途退出了：{tail}"),
                }
            }
        };
        match session {
            None => AcpError::NotStarted(message),
            Some(session) => AcpError::Interrupted { session, message },
        }
    }

    async fn stop(mut self) {
        if let Some((mut child, _forget)) = self.child.take() {
            reap(&mut child, self.pgid).await;
        }
    }
}

impl Drop for Agent {
    /// 调用被取消时执行中的 future 直接被丢掉，走不到 [`Agent::stop`]；它起的命令也要一起收掉。
    fn drop(&mut self) {
        if let Some((mut child, forget)) = self.child.take()
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            let pgid = self.pgid;
            runtime.spawn(async move {
                reap(&mut child, pgid).await;
                drop(forget);
            });
        }
    }
}

impl Heard<'_> {
    async fn update(&mut self, params: &Value) -> Result<(), Failure> {
        if params["sessionId"] != self.session {
            return Ok(());
        }
        let update = &params["update"];
        let written = match update["sessionUpdate"].as_str() {
            Some("agent_message_chunk") => {
                let Some(chunk) = update["content"]["text"].as_str() else {
                    return Ok(());
                };
                let gap = if self.paragraph && !self.text.is_empty() {
                    "\n\n"
                } else {
                    ""
                };
                self.paragraph = false;
                let chunk = format!("{gap}{chunk}");
                self.text.push_str(&chunk);
                self.sink.write_stdout(chunk.as_bytes()).await
            }
            Some("tool_call") => {
                // 正在看的人看到的是两路按先后混在一起的，步骤要自己占一行。
                let start = if self.paragraph || self.text.is_empty() {
                    ""
                } else {
                    "\n"
                };
                self.paragraph = true;
                let title = update["title"].as_str().unwrap_or("（没写在做什么）");
                self.steps.push(title.to_owned());
                self.sink
                    .write_stderr(format!("{start}· {title}\n").as_bytes())
                    .await
            }
            _ => Ok(()),
        };
        written.map_err(|error| Failure::Sink(error.to_string()))
    }

    /// 允许就给出要选的那一项；`None` = 停下。
    async fn permission(&mut self, params: &Value) -> Option<Value> {
        if self.stopped.is_some() {
            return None;
        }
        // 只选「这一次」：「以后都允许」会记进 agent 自己的设置，绕过 komo 的规则。
        let once = params["options"].as_array().and_then(|options| {
            options
                .iter()
                .find(|option| option["kind"] == "allow_once")
                .map(|option| option["optionId"].clone())
        });
        let answer = match &once {
            Some(_) => self.gate.answer(asked(&params["toolCall"], self.cwd)).await,
            None => Answer::Stop("它来问权限，却没有给「只允许这一次」的选项".into()),
        };
        match answer {
            Answer::Allow => once,
            Answer::Stop(reason) => {
                self.stopped = Some(reason);
                None
            }
        }
    }
}

/// 会不会把给的一段接在自己的系统提示后面（目前只认 agy 的写法）。
fn appends_system(can: &Value) -> bool {
    can["_meta"]["antigravity"]["systemPrompt"]["append"] == true
}

/// 开会话的答复里能用的模型编号和当前的那个：老写法是 `models`，新写法是一个叫 `model` 的配置项。
fn models(opened: &Value) -> (Vec<String>, Option<String>) {
    let text = |value: &Value| value.as_str().map(str::to_owned);
    let list = |items: &Value, key: &str| -> Vec<String> {
        let items = items.as_array().into_iter().flatten();
        items.filter_map(|item| text(&item[key])).collect()
    };
    if opened["models"].is_object() {
        let models = &opened["models"];
        return (
            list(&models["availableModels"], "modelId"),
            text(&models["currentModelId"]),
        );
    }
    let mut options = opened["configOptions"].as_array().into_iter().flatten();
    let Some(option) = options.find(|option| option["id"] == "model") else {
        return (Vec::new(), None);
    };
    // 选项可能分组，组里才是能选的值。
    let mut known = list(&option["options"], "value");
    for group in option["options"].as_array().into_iter().flatten() {
        known.extend(list(&group["options"], "value"));
    }
    (known, text(&option["currentValue"]))
}

/// 从 `toolCall` 里读出它要做什么。命令在 `rawInput` 里，各家的键名不一样。
fn asked(call: &Value, cwd: &Path) -> Permission {
    let input = &call["rawInput"];
    let text = |keys: &[&str]| {
        keys.iter()
            .find_map(|key| input[*key].as_str())
            .map(str::to_owned)
    };
    let kind = call["kind"].as_str().unwrap_or("other");
    let title = call["title"].as_str().unwrap_or_default();
    let command = text(&["CommandLine", "command", "cmd"])
        .or_else(|| input["command"].as_array().map(|words| join(words)))
        .or_else(|| (kind == "execute").then(|| title.to_owned()));
    let here = text(&["Cwd", "cwd"]).map_or_else(|| cwd.to_owned(), |dir| cwd.join(dir));
    let located = call["locations"].as_array().into_iter().flatten();
    let changed = call["content"].as_array().into_iter().flatten();
    let mut paths: Vec<PathBuf> = located
        .chain(changed.filter(|content| content["type"] == "diff"))
        .filter_map(|item| item["path"].as_str())
        .map(|path| here.join(path))
        .collect();
    paths.sort();
    paths.dedup();
    Permission {
        call: call["toolCallId"].as_str().unwrap_or_default().into(),
        kind: kind.into(),
        title: title.into(),
        command,
        cwd: here,
        paths,
    }
}

/// 参数数组写成一条 shell 命令。
fn join(words: &[Value]) -> String {
    let words = words.iter().filter_map(Value::as_str).map(quote);
    words.collect::<Vec<_>>().join(" ")
}

/// 按 shell 单词加引号。
pub fn quote(word: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "_-./=:@%+,".contains(c);
    if !word.is_empty() && word.chars().all(plain) {
        word.to_owned()
    } else {
        format!("'{}'", word.replace('\'', "'\\''"))
    }
}

/// 命令和参数写成一行，[`words`] 拆得回来。
pub fn line(command: &str, args: &[impl AsRef<str>]) -> String {
    let args = args.iter().map(|arg| quote(arg.as_ref()));
    let words = std::iter::once(quote(command)).chain(args);
    words.collect::<Vec<_>>().join(" ")
}

/// 一行命令拆成单词：认引号和反斜杠，不展开变量，不认管道。
pub fn words(line: &str) -> Result<Vec<String>, String> {
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let mut quoted = None;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match (quoted, c) {
            (Some(open), c) if c == open => quoted = None,
            (None, '\'' | '"') => {
                quoted = Some(c);
                word.get_or_insert_default();
            }
            (None | Some('"'), '\\') => {
                let next = chars.next().ok_or("命令最后多了一个反斜杠")?;
                word.get_or_insert_default().push(next);
            }
            (None, c) if c.is_whitespace() => words.extend(word.take()),
            (_, c) => word.get_or_insert_default().push(c),
        }
    }
    if quoted.is_some() {
        return Err("命令里的引号没有成对".into());
    }
    words.extend(word);
    Ok(words)
}

async fn tail(mut stderr: tokio::process::ChildStderr) -> Vec<u8> {
    let mut kept = Vec::new();
    let mut chunk = [0u8; 4096];
    while let Ok(read @ 1..) = stderr.read(&mut chunk).await {
        kept.extend_from_slice(&chunk[..read]);
        let over = kept.len().saturating_sub(STDERR_TAIL);
        kept.drain(..over);
    }
    kept
}

/// 测试用的假 agent（Python）。
#[cfg(any(test, feature = "test-support"))]
pub const FAKE_AGENT: &str = include_str!("acp/fake_agent.py");

#[cfg(test)]
mod tests;
