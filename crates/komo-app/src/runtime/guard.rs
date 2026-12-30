//! 先问再做（`docs/confirm.md`）：工具执行之前看这次调用要不要用户同意，执行之后把邮件草稿和「要登录」变成卡片。
//!
//! 拦在 `prepare`：返回错误就是没有执行，那句话交给模型；规则与放行在 `card`。

use std::path::{Path, PathBuf};

use komo_kernel::protocol::http::{McpServerState, PermissionKind};
use komo_kernel::types::ContentHash;
use komo_kernel::types::plan::{ExecutionPlan, Operation};
use komo_kernel::types::refs::ToolResultStatus;
use komo_kernel::types::tool::{ToolContext, ToolError, ToolOutput};
use serde_json::json;

use crate::App;
use crate::card::shell::{self, Place, Risk};
use crate::card::{Ask, NewRule, Verdict, app_title, tool_rule, verb};
use crate::error::OperationError;

struct Need {
    title: String,
    detail: String,
    place: Option<String>,
    rules: Vec<NewRule>,
    subject: serde_json::Value,
}

/// 不能直接做就出卡片，返回给模型的那句话是错误。
pub(super) async fn before(
    app: &App,
    plan: &ExecutionPlan,
    ctx: &ToolContext,
    outward: bool,
) -> Result<(), ToolError> {
    // 用户自己敲的 `!` 命令没有输入 Run。
    if ctx.input_run.is_none() {
        return Ok(());
    }
    let failed = |message: String| ToolError::Failed { message };
    let always = match &plan.operation {
        Operation::McpCall { server, tool, .. } if is_app(app, server) => {
            let asked = app.cards().always_asks(server, tool).await;
            asked.map_err(|OperationError(error)| failed(error.message))?
        }
        _ => false,
    };
    let Some(need) = need(app, plan, ctx, outward, always) else {
        return Ok(());
    };
    let subject = ContentHash::of_json(&need.subject).map_err(|error| failed(error.to_string()))?;
    let title = need.title.clone();
    let ask = Ask {
        session: ctx.session.clone(),
        call: ctx.call.to_string(),
        subject: subject.to_string(),
        title: need.title,
        detail: need.detail,
        place: need.place,
        rules: need.rules,
    };
    match app.cards().ask(ask).await {
        Ok(Verdict::Pass) => Ok(()),
        Ok(Verdict::Waiting { card }) => Err(ToolError::Denied {
            reason: format!(
                "没有执行，要用户同意（{title}）。卡片 #{card} 已经给用户了，不用再问一遍，也不要换个写法绕过去。\
                 别的事能做的接着做，做完就结束这一轮；用户点了会叫醒你，同意了就把这一步一字不差地单独再做一次"
            ),
        }),
        Err(OperationError(error)) => Err(failed(format!("没有执行：{}", error.message))),
    }
}

fn risks(app: &App, command: &str, cwd: &Path, ctx: &ToolContext) -> Vec<Risk> {
    let mut roots: Vec<PathBuf> = ctx
        .roots
        .iter()
        .filter(|root| root.writable)
        .map(|root| root.path.clone())
        .collect();
    roots.push(ctx.cwd.clone());
    let listen = &app.snapshot().start_only.listen;
    let place = Place {
        cwd,
        roots,
        home: std::env::home_dir(),
        gateway_port: listen
            .rsplit_once(':')
            .and_then(|(_, port)| port.parse().ok()),
    };
    shell::risks(command, &place)
}

/// 这条命令里有没有要先问的。
pub(super) fn asks(app: &App, command: &str, ctx: &ToolContext) -> bool {
    !risks(app, command, &ctx.cwd, ctx).is_empty()
}

/// `always`：用户把这个应用工具设成了每次先问。
fn need(
    app: &App,
    plan: &ExecutionPlan,
    ctx: &ToolContext,
    outward: bool,
    always: bool,
) -> Option<Need> {
    match &plan.operation {
        Operation::ShellCommand { command } => {
            let cwd = plan.cwd.as_ref().unwrap_or(&ctx.cwd);
            let risks = risks(app, command, cwd, ctx);
            if risks.is_empty() {
                return None;
            }
            let mut titles: Vec<&str> = Vec::new();
            for risk in &risks {
                if !titles.contains(&risk.title.as_str()) {
                    titles.push(&risk.title);
                }
            }
            let title = titles.join("、");
            let rules: Option<Vec<NewRule>> = risks
                .iter()
                .map(|risk| {
                    risk.rule.as_ref().map(|rule| NewRule {
                        kind: PermissionKind::Command,
                        key: rule.key.clone(),
                        label: rule.label.clone(),
                    })
                })
                .collect();
            Some(Need {
                title,
                detail: command.trim().to_owned(),
                place: Some(shown(cwd)),
                rules: rules.unwrap_or_default(),
                subject: json!({ "command": command.trim(), "cwd": cwd }),
            })
        }
        Operation::McpCall {
            server,
            tool,
            read_only,
        } if is_app(app, server) => {
            let verb = verb(tool);
            let risky = !read_only && (verb.is_some() || outward);
            if !risky && !always {
                return None;
            }
            let name = app_title(server);
            let title = match verb {
                Some(verb) => format!("在 {name} 里{verb}"),
                None if risky => format!("在 {name} 里做一件收不回的事"),
                None => format!("用 {name} 的 {tool}"),
            };
            let args = serde_json::to_string_pretty(&plan.args).unwrap_or_default();
            Some(Need {
                title,
                detail: format!("{tool}\n{args}"),
                place: None,
                rules: if always {
                    Vec::new()
                } else {
                    vec![tool_rule(server, tool)]
                },
                subject: json!({ "server": server, "tool": tool, "args": plan.args }),
            })
        }
        _ => None,
    }
}

/// 给人看的目录：家目录写成 `~`。
fn shown(dir: &Path) -> String {
    match std::env::home_dir().and_then(|home| Some(dir.strip_prefix(home).ok()?.to_owned())) {
        Some(rest) => Path::new("~").join(rest).display().to_string(),
        None => dir.display().to_string(),
    }
}

/// Bot 自己的四个工具也是 `McpCall`，它们不是应用。
fn is_app(app: &App, server: &str) -> bool {
    app.mcp.views().iter().any(|view| view.name == server)
}

/// 执行之后：写了草稿就出邮件卡片，应用要登录就出连接卡片，都在结果里补一句给模型。
pub(super) async fn after(
    app: &App,
    operation: &Operation,
    ctx: &ToolContext,
    result: Result<ToolOutput, ToolError>,
) -> Result<ToolOutput, ToolError> {
    let Operation::McpCall { server, tool, .. } = operation else {
        return result;
    };
    if ctx.input_run.is_none() || !is_app(app, server) {
        return result;
    }
    match result {
        Ok(mut output) if output.status == ToolResultStatus::Completed => {
            if let Some(draft) = komo_tools::mail::draft_id(tool, &output.result)
                && app.mcp.mailbox(server).is_some()
            {
                let note = match app.cards().drafted(&ctx.session, server, draft).await {
                    Ok(note) => note,
                    Err(OperationError(error)) => format!(
                        "[komo] 草稿写好了，但没能给用户出卡片（{}）。告诉用户草稿在邮箱里，请用户自己发",
                        error.message
                    ),
                };
                let preview = output.preview.get_or_insert_default();
                preview.push_str("\n\n");
                preview.push_str(&note);
            }
            Ok(output)
        }
        Err(ToolError::Failed { message }) => Err(ToolError::Failed {
            message: connect_note(app, server, ctx, message).await,
        }),
        other => other,
    }
}

/// 这个应用要登录的话出一张连接卡片，把那句话换成给模型的下一步。
pub(super) async fn connect_note(
    app: &App,
    server: &str,
    ctx: &ToolContext,
    message: String,
) -> String {
    let needs_login = app
        .mcp
        .views()
        .iter()
        .any(|view| view.name == server && view.state == McpServerState::NeedsAuth);
    if !needs_login || ctx.input_run.is_none() {
        return message;
    }
    match app.cards().connect(&ctx.session, server).await {
        Ok(note) => format!("没有执行，{} 要重新连接。{note}", app_title(server)),
        Err(OperationError(error)) => format!("{message}（{}）", error.message),
    }
}

#[cfg(test)]
#[path = "guard_tests.rs"]
mod flow;
