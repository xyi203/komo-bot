//! 工具 `agent_turn`：起 agent、把这一轮的话说给它、收回它的回答。

use std::path::Path;
use std::sync::{Arc, Weak};
use std::time::Duration;

use async_trait::async_trait;
use komo_kernel::durable::{ConversationId, Message};
use komo_kernel::traits::{OutputWriter, Tool};
use komo_kernel::types::ids::OperationId;
use komo_kernel::types::plan::{ExecutionPlan, Operation, PlanVersions, RecoveryMode};
use komo_kernel::types::refs::ToolResultStatus;
use komo_kernel::types::tool::{ToolContext, ToolDefinition, ToolError, ToolOutput};
use komo_runtime::durable::harness::ToolSet;
use komo_tools::acp::{self, AcpError, Answer, Ended, Gate, Permission, Setup, Turn};
use komo_tools::recovery::ChildRegistry;
use komo_tools::tools::process::ChildRegistration;
use komo_tools::tools::{normalized, parse_args};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::desk::{Pass, Seat};
use super::{INTERRUPTED, NOT_STARTED, TURN_TOOL, transcript};
use crate::App;
use crate::runtime::agents::{SERVER, configured, launch};
use crate::runtime::changes::Recording;
use crate::runtime::guard::{self, Asked};

/// 它一轮最多跑这么久。没人等着超时，用户随时能停，这里只防它卡死。
const TURN_LIMIT: Duration = Duration::from_secs(2 * 60 * 60);

/// 一步不合规矩整轮就停，所以先告诉它。
const READ_ONLY: &str = "用户把你设成了只读：只能看，不能改文件，命令只能用单纯的查看命令（cat、rg、sed -n、git log 这类），\
    脚本和解释器也不行。越过这条这一轮会被叫停。要改东西时别动手，告诉用户你现在是只读，\
    要做的话请用户在你的设置里把权限改成「自动」。";

#[derive(Serialize, Deserialize)]
struct Args {
    agent: String,
    /// 空 = 它自己的默认模型。
    model: String,
}

/// 计划里的参数：连同要说的话一起先落库，再开口。
#[derive(Serialize, Deserialize)]
struct Work {
    agent: String,
    model: String,
    system: String,
    session: Option<String>,
    prompt: String,
    opening: String,
}

struct TurnTool {
    app: Weak<App>,
    conversation: ConversationId,
    /// 这个 Bot 平时的工具，其中 Komo 自己的和应用的那些给 agent 用。
    tools: ToolSet,
}

/// 把 Bot 平时的工具表换成「只有 agent 的一整轮」。
pub(crate) fn toolset(app: &Arc<App>, conversation: ConversationId, tools: ToolSet) -> ToolSet {
    let mut env = tools.env.clone();
    env.call_timeout = TURN_LIMIT;
    let tool = Arc::new(TurnTool {
        app: Arc::downgrade(app),
        conversation,
        tools,
    });
    ToolSet::driven(Recording::wrap(tool, app), env)
}

impl TurnTool {
    fn app(&self) -> Result<Arc<App>, ToolError> {
        self.app
            .upgrade()
            .ok_or_else(|| failed("Gateway 正在停".into()))
    }
}

/// 它的进程也登记，Gateway 没收尾就死了的话下次起来时收掉。
fn registration(app: &App) -> ChildRegistration {
    let runtime = &app.snapshot().paths.runtime_dir;
    ChildRegistration {
        registry: Arc::new(ChildRegistry::new(runtime.join("children"))),
        executor: app.executor.clone(),
    }
}

fn failed(message: String) -> ToolError {
    ToolError::Failed { message }
}

#[async_trait]
impl Tool for TurnTool {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: TURN_TOOL.into(),
            description: "由外部 agent 做完这一轮".into(),
            parameters: json!({
                "type": "object",
                "properties": { "agent": { "type": "string" }, "model": { "type": "string" } },
                "required": ["agent", "model"],
            }),
        }
    }

    async fn prepare(
        &self,
        args: serde_json::Value,
        ctx: &ToolContext,
    ) -> Result<ExecutionPlan, ToolError> {
        let args: Args = parse_args(args, TURN_TOOL)?;
        let app = self.app()?;
        configured(&app, &args.agent)?;
        let core = app.core().map_err(|error| failed(error.to_string()))?;
        let view = core.engine.context(self.conversation, None).await;
        let view = view.map_err(|error| failed(error.to_string()))?;
        // 发起这一轮的那条回复不算之前的记录。
        let started = view.messages.iter().rposition(|message| {
            matches!(message, Message::Assistant(said)
                if said.tool_calls().any(|(_, name)| name == TURN_TOOL))
        });
        let messages = &view.messages[..started.unwrap_or(view.messages.len())];
        let brief = transcript::brief(
            messages,
            &args.agent,
            &ctx.cwd,
            ctx.mounts.session_root.as_deref(),
        );
        let work = Work {
            agent: args.agent.clone(),
            model: args.model,
            system: komo_llm::replay_system(messages).prompt,
            session: brief.session,
            prompt: brief.prompt,
            opening: brief.opening,
        };
        Ok(ExecutionPlan {
            operation_id: OperationId::new_at(jiff::Timestamp::now()),
            source: ctx.source.clone(),
            tool: TURN_TOOL.into(),
            operation: Operation::McpCall {
                server: SERVER.into(),
                tool: args.agent,
                read_only: false,
            },
            run: Some(ctx.run.clone()),
            tool_call: Some(ctx.call.clone()),
            args: normalized(&work)?,
            cwd: Some(ctx.cwd.clone()),
            targets: vec![],
            versions: PlanVersions::default(),
            recovery: RecoveryMode::NoSafeRecovery,
        })
    }

    async fn execute(
        &self,
        plan: ExecutionPlan,
        ctx: &ToolContext,
        sink: &mut dyn OutputWriter,
    ) -> Result<ToolOutput, ToolError> {
        let work: Work = parse_args(plan.args, TURN_TOOL)?;
        let app = self.app()?;
        let name = work.agent.as_str();
        let config = configured(&app, name)?;
        let launch = launch(&app, name, config, Some(registration(&app)))?;
        let cwd = plan.cwd.unwrap_or_else(|| ctx.cwd.clone());
        // 这一轮结束，凭证就作废。
        let pass = app.desk.open(Seat::new(self.tools.clone(), ctx.clone()));
        let mut system = work.system;
        if ctx.sandbox.is_read_only() {
            system = format!("{system}\n{READ_ONLY}");
        }
        let setup = Setup {
            system: Some(system).filter(|system| !system.is_empty()),
            model: Some(work.model).filter(|model| !model.is_empty()),
            server: pass.server(),
        };
        let rules = Rules {
            app: &app,
            ctx,
            agent: name,
            pass: &pass,
        };
        let turn = |session: Option<String>, prompt: String| Turn {
            cwd: cwd.clone(),
            session,
            prompt,
            timeout: ctx.call_timeout,
            setup: setup.clone(),
        };
        let first = turn(work.session.clone(), work.prompt);
        let mut ended = acp::run_turn(&launch, &first, &rules, sink).await;
        if let Err(AcpError::SessionLost(why)) = &ended {
            let note = format!("[{why}；带上之前的对话重新开一个]\n");
            let written = sink.write_stderr(note.as_bytes()).await;
            written.map_err(|error| failed(error.to_string()))?;
            ended = acp::run_turn(&launch, &turn(None, work.opening), &rules, sink).await;
        }
        drop(pass);
        Ok(report(name, &cwd, work.session, ended))
    }
}

/// 结果有两份：`text` 说给用户，由 [`super::stream`] 原样说出来；步骤留在工具结果里。
fn report(
    name: &str,
    cwd: &Path,
    before: Option<String>,
    ended: Result<acp::Outcome, AcpError>,
) -> ToolOutput {
    let (session, mut text, steps, stop, note) = match ended {
        Ok(outcome) => {
            let (stop, note) = match outcome.ended {
                Ended::Done(reason) if reason == "end_turn" => (reason, None),
                Ended::Done(reason) => {
                    let note = format!("（{name} 没说完就停了：{reason}）");
                    (reason, Some(note))
                }
                Ended::Stopped(reason) => ("stopped".into(), Some(reason)),
                Ended::TimedOut => (
                    "timed_out".into(),
                    Some(format!(
                        "（{name} 跑得太久，先停下了。要它接着做，说一声「继续」就行）"
                    )),
                ),
            };
            (
                Some(outcome.session),
                outcome.text,
                outcome.steps,
                stop,
                note,
            )
        }
        Err(AcpError::Interrupted { session, message }) => (
            Some(session),
            String::new(),
            Vec::new(),
            INTERRUPTED.into(),
            Some(format!(
                "{message}。它可能已经做了一部分；要它接着做，说一声「继续」就行。"
            )),
        ),
        Err(AcpError::NotStarted(message) | AcpError::SessionLost(message)) => (
            before,
            String::new(),
            Vec::new(),
            NOT_STARTED.into(),
            Some(format!("{message}。这一轮什么都没做。")),
        ),
    };
    if let Some(note) = note {
        let gap = if text.is_empty() { "" } else { "\n\n" };
        text = format!("{text}{gap}{note}");
    }
    if text.trim().is_empty() {
        text = format!("（{name} 做完了，没有说话）");
    }
    let mut preview = match &session {
        Some(session) => format!("[{name} 会话 {session}]"),
        None => format!("[{name}]"),
    };
    for step in &steps {
        preview.push_str("\n· ");
        preview.push_str(step);
    }
    ToolOutput {
        status: if stop == "end_turn" || stop == "stopped" {
            ToolResultStatus::Completed
        } else {
            ToolResultStatus::Failed
        },
        result: json!({
            "agent": name,
            "session": session,
            "cwd": cwd,
            "stop": stop,
            "text": text,
        }),
        exit_code: None,
        artifacts: vec![],
        images: vec![],
        preview: Some(preview),
    }
}

/// 它动手之前来问，按 Komo 自己的规则答；要用户点的停下这一轮。
struct Rules<'a> {
    app: &'a App,
    ctx: &'a ToolContext,
    agent: &'a str,
    pass: &'a Pass<'a>,
}

#[async_trait]
impl Gate for Rules<'_> {
    async fn answer(&self, request: Permission) -> Answer {
        // Komo 自己的工具进来之后还要按规则再过一遍，这里不重复问。
        if self.pass.is_ours(&request) {
            return Answer::Allow;
        }
        match guard::agent_asks(self.app, self.ctx, self.agent, request).await {
            Asked::Allow => Answer::Allow,
            Asked::Waiting { title, .. } => {
                Answer::Stop(format!("{title}，要你先点一下卡片。点了同意我就接着做。"))
            }
            Asked::Refused(why) => Answer::Stop(why),
        }
    }
}
