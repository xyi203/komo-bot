//! 先问再做（`docs/confirm.md`）：工具执行之前看这次调用要不要用户同意，执行之后把邮件草稿和「要登录」变成卡片。
//!
//! 拦在 `prepare`：返回错误就是没有执行，那句话交给模型；规则与放行在 `card`。

use std::path::{Path, PathBuf};

use komo_kernel::protocol::http::{ErrorCode, McpServerState, PermissionKind};
use komo_kernel::types::ContentHash;
use komo_kernel::types::plan::{ExecutionPlan, Operation};
use komo_kernel::types::refs::ToolResultStatus;
use komo_kernel::types::tool::{ToolContext, ToolError, ToolOutput};
use komo_tools::acp::{Permission, quote};
use komo_tools::tools::paths::real_path;
use komo_tools::tools::protect::Protected;
use serde_json::json;

use crate::App;
use crate::app::protected_paths;
use crate::card::shell::{self, Place, Risk};
use crate::card::{Ask, NewRule, Verdict, app_title, readonly, tool_rule, verb};
use crate::error::OperationError;

/// 别的 agent 来问，问出来的结果。
pub(super) enum Asked {
    Allow,
    /// 出了卡片等用户点。
    Waiting {
        title: String,
        detail: String,
        card: String,
    },
    /// 不能做，或者没能问成。
    Refused(String),
}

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
    if ctx.sandbox.is_read_only()
        && let Err(what) = only_looks(app, plan, ctx)
    {
        return Err(ToolError::Denied {
            reason: refusal(ctx, &what),
        });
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
    let title = need.title.clone();
    match ask(app, ctx, ctx.call.to_string(), need).await {
        Ok(Verdict::Pass) => Ok(()),
        Ok(Verdict::Waiting { card }) => Err(ToolError::Denied {
            reason: format!(
                "没有执行，要用户同意（{title}）。卡片 #{card} 已经给用户了，不用再问一遍，也不要换个写法绕过去。\
                 别的事能做的接着做，做完就结束这一轮；用户点了会叫醒你，同意了就把这一步一字不差地单独再做一次"
            ),
        }),
        Err(message) => Err(failed(format!("没有执行：{message}"))),
    }
}

async fn ask(app: &App, ctx: &ToolContext, call: String, need: Need) -> Result<Verdict, String> {
    let subject = ContentHash::of_json(&need.subject).map_err(|error| error.to_string())?;
    let ask = Ask {
        session: ctx.session.clone(),
        call,
        subject: subject.to_string(),
        title: need.title,
        detail: need.detail,
        place: need.place,
        rules: need.rules,
    };
    let verdict = app.cards().ask(ask).await;
    verdict.map_err(|OperationError(error)| error.message)
}

/// 别的 agent 动手之前来问（`docs/acp.md` §3）：命令和删除照 Bot 自己的规则，改文件只挡 Komo 自己的状态，
/// 看不懂的都问用户。Bot 是只读的时候只让它看，别的一律回绝，不问用户。
pub(super) async fn agent_asks(
    app: &App,
    ctx: &ToolContext,
    agent: &str,
    request: Permission,
) -> Asked {
    if ctx.sandbox.is_read_only() {
        let looks = match (&request.command, request.kind.as_str()) {
            (Some(command), _) => readonly::check(command).is_ok(),
            (None, kind) => matches!(kind, "read" | "search" | "fetch" | "think"),
        };
        return if looks {
            Asked::Allow
        } else {
            Asked::Refused(format!(
                "没有做：{}。你把我设成了只读，我只能看和跑单纯的查看命令；要我做这一步，请在我的设置里把权限改成「自动」",
                request.command.as_deref().unwrap_or(&request.title)
            ))
        };
    }
    let need = match (&request.command, request.kind.as_str()) {
        (Some(command), _) => command_need(app, command, &request.cwd, ctx),
        (None, "read" | "search" | "fetch" | "think") => None,
        (None, "delete") if !request.paths.is_empty() => {
            let paths = request
                .paths
                .iter()
                .map(|path| quote(&path.to_string_lossy()));
            let command = format!("rm -- {}", paths.collect::<Vec<_>>().join(" "));
            command_need(app, &command, &request.cwd, ctx)
        }
        (None, "edit" | "move") if !request.paths.is_empty() => None,
        _ => Some(Need {
            title: "做一件 Komo 看不懂的事".into(),
            detail: request.title.clone(),
            place: Some(shown(&request.cwd)),
            rules: Vec::new(),
            subject: json!({ "title": request.title, "cwd": request.cwd }),
        }),
    };
    if matches!(request.kind.as_str(), "edit" | "move" | "delete") {
        let config = app.snapshot();
        let protected = Protected::new(protected_paths(&config, app.config.home()));
        for path in &request.paths {
            let real = real_path(path);
            if let Err(error) = real.and_then(|path| protected.check(&path)) {
                return Asked::Refused(format!("它要改的文件不能改：{error}"));
            }
        }
    }
    let Some(mut need) = need else {
        return Asked::Allow;
    };
    need.title = format!("{agent} 要{}", need.title);
    // Bot 自己的同一条命令另算：用户允许的是这个 agent 做。
    need.subject = json!({ "agent": agent, "subject": need.subject });
    let (title, detail) = (need.title.clone(), need.detail.clone());
    // 同一次调用里它可能来问好几回，一次允许只管一回。
    let call = format!("{}:{}", ctx.call, request.call);
    match ask(app, ctx, call, need).await {
        Ok(Verdict::Pass) => Asked::Allow,
        Ok(Verdict::Waiting { card }) => Asked::Waiting {
            title,
            detail,
            card: card.to_string(),
        },
        Err(message) => Asked::Refused(format!("{title}，没能问用户，没有做：{message}")),
    }
}

/// 只读的 Bot 能不能做这件事（`docs/confirm.md` §1.1）；不能就说是哪一处。
fn only_looks(app: &App, plan: &ExecutionPlan, ctx: &ToolContext) -> Result<(), String> {
    match &plan.operation {
        // 主动看看的命令名单更窄，在 `bash` 自己的 `prepare` 里已经比过。
        Operation::ShellCommand { command } if !ctx.look_around => readonly::check(command),
        Operation::McpCall {
            server,
            tool,
            read_only,
        } if is_app(app, server) && !read_only && !app.cards().only_reads(server, tool) => {
            Err(format!("{} 的 {tool}", app_title(server)))
        }
        _ => Ok(()),
    }
}

fn refusal(ctx: &ToolContext, what: &str) -> String {
    if ctx.look_around {
        return format!("没有执行：主动看看只读，不能用{what}。要做的事写成建议，等用户采纳");
    }
    format!(
        "没有执行：用户把你设成了只读，{what}不在能做的事里。只是想查看，就换成单纯的查看命令\
         （cat、rg、sed -n、git log、gh pr view 这类）；要改东西就别换写法绕过去，\
         告诉用户你现在是只读，要做的话请用户在你的设置里把权限改成「自动」"
    )
}

/// 不经过工具计划的动作（派写代码的任务、发邮件、登记预检）在只读时用它拒绝。
pub(super) fn refuse_read_only(ctx: &ToolContext, what: &str) -> Result<(), OperationError> {
    if ctx.sandbox.is_read_only() {
        return Err(OperationError::new(ErrorCode::Denied, refusal(ctx, what)));
    }
    Ok(())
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

/// 预检到点自己跑，不经过这里：登记时就看它能不能跑。
pub(super) fn check_precheck(
    app: &App,
    command: &str,
    ctx: &ToolContext,
) -> Result<(), OperationError> {
    if ctx.sandbox.is_read_only()
        && let Err(what) = readonly::check(command)
    {
        return Err(OperationError::new(ErrorCode::Denied, refusal(ctx, &what)));
    }
    if !risks(app, command, &ctx.cwd, ctx).is_empty() {
        return Err(OperationError::invalid(
            "precheck 到点自己跑，没人能点同意：只用来看条件，要用户同意的动作放到叫醒之后做",
        ));
    }
    Ok(())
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
            command_need(app, command, plan.cwd.as_ref().unwrap_or(&ctx.cwd), ctx)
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

/// 这条命令要不要先问。
fn command_need(app: &App, command: &str, cwd: &Path, ctx: &ToolContext) -> Option<Need> {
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
