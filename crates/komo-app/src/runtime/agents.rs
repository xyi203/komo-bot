//! `tools.agent`：把一件事交给这台机器上的另一个 agent（`docs/acp.md`）。
//!
//! 协议与进程在 `komo_tools::acp`，要不要问用户在 [`guard`]；这里把两头接起来，把结果说成给 Bot 看的话。
//! 它没有配置就不进能力面（`chat::agent_env::surface`）。

use std::sync::{Arc, Weak};

use async_trait::async_trait;
use komo_kernel::protocol::config::AcpAgentConfig;
use komo_kernel::protocol::http::AcpCheckResponse;
use komo_kernel::traits::{OutputWriter, Tool};
use komo_kernel::types::ids::OperationId;
use komo_kernel::types::plan::{ExecutionPlan, Operation, PlanVersions, RecoveryMode};
use komo_kernel::types::refs::ToolResultStatus;
use komo_kernel::types::tool::{
    ToolContext, ToolDefinition, ToolError, ToolExposure, ToolNamespace, ToolOutput,
};
use komo_tools::acp::{self, AcpError, Answer, Ended, Gate, Launch, Permission, Setup, Turn};
use komo_tools::tools::bash::base_environment;
use komo_tools::tools::process::ChildRegistration;
use komo_tools::tools::{normalized, parse_args, paths};
use serde::{Deserialize, Serialize};

use super::assemble::AppSlot;
use super::guard::{self, Asked};
use crate::App;
use crate::agent::AGENT_TOOL;
use crate::error::OperationError;

/// 计划里的服务名。带点号，和用户起的 MCP 服务器名撞不上。
pub(super) const SERVER: &str = "komo.acp";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    agent: String,
    prompt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    session: Option<String>,
}

pub struct AgentTool {
    slot: AppSlot,
    register: ChildRegistration,
}

impl AgentTool {
    pub fn on(slot: &AppSlot, register: ChildRegistration) -> Arc<dyn Tool> {
        Arc::new(Self {
            slot: Arc::clone(slot),
            register,
        })
    }

    fn app(&self) -> Option<Arc<App>> {
        self.slot.get().and_then(Weak::upgrade)
    }

    fn ready(&self) -> Result<Arc<App>, ToolError> {
        self.app().ok_or_else(|| ToolError::Failed {
            message: "Gateway 还没起好".into(),
        })
    }
}

/// 名字和各自擅长什么，写成一行。
fn listed(app: &App) -> String {
    let config = app.snapshot();
    let usable = config.acp.iter().filter(|(_, agent)| agent.enabled);
    let agents = usable.map(|(name, agent)| {
        let about = agent.description.as_deref().unwrap_or_default().trim();
        if about.is_empty() {
            name.clone()
        } else {
            format!("{name}（{about}）")
        }
    });
    agents.collect::<Vec<_>>().join("、")
}

pub(super) fn configured(app: &App, name: &str) -> Result<AcpAgentConfig, ToolError> {
    let config = app.snapshot();
    config
        .acp
        .get(name)
        .filter(|agent| agent.enabled)
        .cloned()
        .ok_or_else(|| ToolError::InvalidArguments {
            message: format!("没有叫 {name} 的 agent；有的是：{}", listed(app)),
        })
}

pub(super) fn launch(
    app: &App,
    name: &str,
    config: AcpAgentConfig,
    register: Option<ChildRegistration>,
) -> Result<Launch, ToolError> {
    let secrets = app.config.secrets();
    let mut env = base_environment();
    for key in config.env {
        let value = secrets.get(&key).ok_or_else(|| ToolError::Failed {
            message: format!("{name} 要的 {key} 还没有值，请用户先填上"),
        })?;
        env.insert(key, value.to_owned());
    }
    let found = acp::find(&config.command).map(|path| path.display().to_string());
    Ok(Launch {
        name: name.to_owned(),
        command: found.unwrap_or(config.command),
        args: config.args,
        env,
        register,
    })
}

/// 起一次、开个空会话，看它能不能用、有哪些模型。设置页加完、打开时试一下。
pub async fn check(app: &App, name: &str) -> AcpCheckResponse {
    let config = app.snapshot();
    // 没打开的也能试，所以不走 [`configured`]。
    let Some(agent) = config.acp.get(name).cloned() else {
        return AcpCheckResponse::default();
    };
    let found = match launch(app, name, agent, None) {
        Ok(launch) => acp::check(&launch, &config.paths.workspaces_dir)
            .await
            .map_err(|error| error.to_string()),
        Err(error) => Err(error.to_string()),
    };
    match found {
        Ok(models) => AcpCheckResponse {
            problem: None,
            models,
        },
        Err(problem) => AcpCheckResponse {
            problem: Some(problem),
            models: Vec::new(),
        },
    }
}

/// 它动手之前来问，按 Komo 自己的规则答。
struct Rules<'a> {
    app: &'a App,
    ctx: &'a ToolContext,
    agent: &'a str,
}

#[async_trait]
impl Gate for Rules<'_> {
    async fn answer(&self, request: Permission) -> Answer {
        match guard::agent_asks(self.app, self.ctx, self.agent, request).await {
            Asked::Allow => Answer::Allow,
            Asked::Waiting {
                title,
                detail,
                card,
            } => Answer::Stop(format!(
                "{title}，还没做：{detail}\n卡片 #{card} 已经给用户了，不用再问一遍，也不要替它做或让它换个写法。\
                 别的事能做的接着做，做完就结束这一轮；用户点了会叫醒你，同意了就带上 session 告诉它\
                 「用户同意了，把刚才那一步一字不差地再做一次，然后接着做完」"
            )),
            Asked::Refused(why) => Answer::Stop(why),
        }
    }
}

#[async_trait]
impl Tool for AgentTool {
    fn definition(&self) -> ToolDefinition {
        let agents = self.app().map(|app| listed(&app)).unwrap_or_default();
        ToolDefinition {
            name: AGENT_TOOL.into(),
            description: format!(
                "把一件事交给这台机器上的另一个 agent，等它做完，交回它说的话。能用的：{agents}。\n\
                 它看不到这里的对话：prompt 要写全目标、相关路径和怎样算完成。\n\
                 接着上次的说就带上结果里的 result.session，cwd 也要一样。\n\
                 它常要跑几分钟，到点随脚本转后台，跑完叫醒你。\n\
                 它要做收不回的事时会停下，由用户在卡片上点；status 是 failed 时照 text 里写的下一步做。\n\
                 它改了什么自己去核对，别只信它的总结。"
            ),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "agent": { "type": "string", "description": "哪个 agent" },
                    "prompt": { "type": "string", "description": "要它做的事" },
                    "cwd": { "type": "string", "description": "它的工作目录，省略就是你的工作目录" },
                    "session": { "type": "string", "description": "接着哪个会话说，来自上次的 result.session" }
                },
                "required": ["agent", "prompt"],
                "additionalProperties": false
            }),
        }
    }

    fn exposure(&self) -> ToolExposure {
        ToolExposure::Codemode
    }

    /// 系统提示的服务清单按组列：有这一组，Bot 才知道有别的 agent 可用。
    fn namespace(&self) -> Option<ToolNamespace> {
        let app = self.app()?;
        Some(ToolNamespace {
            name: AGENT_TOOL.into(),
            server: AGENT_TOOL.into(),
            description: Some(format!("把活交给别的 agent：{}", listed(&app))),
            instructions: None,
        })
    }

    async fn prepare(
        &self,
        args: serde_json::Value,
        ctx: &ToolContext,
    ) -> Result<ExecutionPlan, ToolError> {
        let args: Args = parse_args(args, AGENT_TOOL)?;
        let invalid = |message: String| ToolError::InvalidArguments { message };
        let app = self.ready()?;
        guard::refuse_read_only(ctx, "把活交给别的 agent").map_err(|OperationError(error)| {
            ToolError::Denied {
                reason: error.message,
            }
        })?;
        configured(&app, &args.agent)?;
        if args.prompt.trim().is_empty() {
            return Err(invalid("prompt 不能是空的".into()));
        }
        let cwd = match &args.cwd {
            Some(dir) => paths::resolve(dir, &ctx.cwd)?,
            None => ctx.cwd.clone(),
        };
        if !cwd.is_dir() {
            return Err(invalid(format!("工作目录不存在：{}", cwd.display())));
        }
        // 沙箱任务的代码副本里，连 `.git/config` 都是任务写的，在沙箱外跑 git 会执行它（`docs/sandbox.md` §3）。
        let config = app.snapshot();
        if config.execution.task_sandbox
            && komo_tools::jail::root_of(&config.start_only.data_dir, &cwd).is_some()
        {
            return Err(ToolError::Denied {
                reason: "这是沙箱任务的代码副本，别的 agent 不在沙箱里跑，不能进去；让它在原仓库的分支上看"
                    .into(),
            });
        }
        Ok(ExecutionPlan {
            operation_id: OperationId::new_at(jiff::Timestamp::now()),
            source: ctx.source.clone(),
            tool: AGENT_TOOL.into(),
            operation: Operation::McpCall {
                server: SERVER.into(),
                tool: args.agent.clone(),
                read_only: false,
            },
            run: Some(ctx.run.clone()),
            tool_call: Some(ctx.call.clone()),
            args: normalized(&args)?,
            cwd: Some(cwd),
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
        let args: Args = parse_args(plan.args, AGENT_TOOL)?;
        let app = self.ready()?;
        let name = args.agent.as_str();
        let config = configured(&app, name)?;
        let launch = launch(&app, name, config, Some(self.register.clone()))?;
        let turn = Turn {
            cwd: plan.cwd.unwrap_or_else(|| ctx.cwd.clone()),
            session: args.session,
            prompt: args.prompt,
            timeout: ctx.call_timeout,
            setup: Setup::default(),
        };
        let rules = Rules {
            app: &app,
            ctx,
            agent: name,
        };
        let outcome =
            acp::run_turn(&launch, &turn, &rules, sink)
                .await
                .map_err(|error| match error {
                    AcpError::NotStarted(message) | AcpError::SessionLost(message) => {
                        ToolError::Failed { message }
                    }
                    AcpError::Interrupted { session, message } => ToolError::Uncertain {
                        message: format!(
                            "{message}。它可能已经做了一部分，先核对再决定；会话是 {session}"
                        ),
                    },
                })?;

        let session = &outcome.session;
        let (stop, note) = match &outcome.ended {
            Ended::Done(reason) if reason == "end_turn" => {
                (reason.as_str(), format!("[{name} 会话 {session}]"))
            }
            Ended::Done(reason) => (
                reason.as_str(),
                format!("[{name} 没说完就停了：{reason}。会话 {session}]"),
            ),
            Ended::Stopped(reason) => (
                "stopped",
                format!("[{name} 停下了，会话 {session}] {reason}"),
            ),
            Ended::TimedOut => (
                "timed_out",
                format!(
                    "[{name} 跑满 {} 秒，已经停下，会话 {session}] 先看它做到哪了，再带上 session 让它接着做",
                    turn.timeout.as_secs()
                ),
            ),
        };
        let gap = if outcome.text.is_empty() { "" } else { "\n\n" };
        sink.write_stdout(format!("{gap}{note}").as_bytes())
            .await
            .map_err(|error| ToolError::Failed {
                message: error.to_string(),
            })?;
        Ok(ToolOutput {
            status: if stop == "end_turn" {
                ToolResultStatus::Completed
            } else {
                ToolResultStatus::Failed
            },
            result: serde_json::json!({ "agent": name, "session": session, "stop": stop }),
            exit_code: None,
            artifacts: vec![],
            images: vec![],
            preview: Some(format!("{}{gap}{note}", outcome.text)),
        })
    }
}

#[cfg(test)]
#[path = "agents_tests.rs"]
mod tests;
