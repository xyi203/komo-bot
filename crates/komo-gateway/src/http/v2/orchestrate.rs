//! 编排命令的服务端：`komo worker start|send|status`、`komo monitor start`（`docs/lean.md` §2.2、§6.5）。
//!
//! 路由挂在 [`super::tasks`] 与 [`super::monitors`]，业务都在这里：把 `KOMO_SESSION` / `KOMO_RUN`
//! 解析成调用方，校验参数（与旧工具的 `prepare` 同一套规则），再交给 runtime 的 `Harness`
//! 做一次提交。被拒时的报错正文写明为什么和下一步（`docs/lean.md` §7.6）。

use komo_kernel::durable::SessionKind;
use komo_kernel::durable::legacy_ids::submission_of;
use komo_kernel::protocol::http::{
    CallerIdentity, CommandReply, ErrorCode, MonitorStartRequest, WorkerSendRequest,
    WorkerStartRequest,
};
use komo_kernel::types::delegate::{DelegateContract, SchemaMode};
use komo_kernel::types::ids::SessionId;
use komo_kernel::types::model::Effort;
use komo_kernel::types::monitor::clamp_minutes;
use komo_runtime::durable::harness::CliCaller;
use komo_runtime::durable::harness::orchestration::{Reply, monitor, task};

use crate::http::error::{ApiFailure, ApiResult};
use crate::service::durable::DurableCore;
use crate::service::state::GatewayState;

/// 调用方 Run 的身份，加上它所在的会话是什么种类。
struct Resolved {
    who: CliCaller,
    kind: SessionKind,
}

async fn resolve_caller(core: &DurableCore, identity: &CallerIdentity) -> ApiResult<Resolved> {
    let session = core.session(identity.session.as_str()).await?;
    let run = submission_of(&identity.run).ok_or_else(|| {
        ApiFailure::invalid(format!(
            "KOMO_RUN `{}` 不是一个 Run 身份：这个命令只能在 komo 起的那一轮的 shell 里跑",
            identity.run
        ))
    })?;
    Ok(Resolved {
        who: CliCaller {
            conversation: session.root_conversation,
            run,
        },
        kind: session.kind,
    })
}

/// runtime 给的拒绝变成 HTTP 失败；成功变成回话（第一行文字、第二行句柄）。
fn command_reply(reply: Reply) -> ApiResult<CommandReply> {
    if reply.is_error {
        return Err(ApiFailure::new(ErrorCode::Denied, reply.text));
    }
    let handle = komo_runtime::durable::harness::handle_of(&reply);
    Ok(CommandReply {
        text: reply.text,
        handle,
    })
}

fn contract_of(schema: Option<serde_json::Value>) -> ApiResult<Option<DelegateContract>> {
    match schema {
        None => Ok(None),
        Some(schema) if schema.is_object() => Ok(Some(DelegateContract {
            schema,
            mode: SchemaMode::Permissive,
        })),
        Some(_) => Err(ApiFailure::invalid("contract 要是一个 JSON Schema 对象")),
    }
}

/// `model` 认不认识、`effort` 在那个模型上立不立得住。只给 `effort` 时放过：选定的模型要到派出时
/// 才知道，由 `OrchestrationHooks::check_effort` 接着查。
fn check_model(state: &GatewayState, model: &str, effort: Option<&Effort>) -> ApiResult<()> {
    let config = state.snapshot();
    let Some(resolved) = config.model_catalog.completion(model) else {
        let aliases: Vec<String> = config
            .model_catalog
            .completions()
            .map(|(alias, _)| alias.to_string())
            .collect();
        return Err(ApiFailure::invalid(format!(
            "model `{model}` 不是可选的模型；可选值：{}",
            aliases.join("、")
        )));
    };
    if let Some(effort) = effort {
        let mut probe = resolved.clone();
        probe.effort = Some(effort.clone());
        state
            .caps
            .check(&probe)
            .map_err(|problem| ApiFailure::invalid(format!("effort 立不住：{problem}")))?;
    }
    Ok(())
}

pub(super) async fn worker_start(
    state: &GatewayState,
    request: WorkerStartRequest,
) -> ApiResult<CommandReply> {
    let core = state.core()?;
    let caller = resolve_caller(core, &request.caller).await?;
    // Cron 触发的 Run 没有对端也没有看客：交回 Cron 会话的那条结果，回复投不到任何人。
    if caller.kind == SessionKind::Cron {
        return Err(ApiFailure::new(
            ErrorCode::Denied,
            "Cron 任务本来就在后台跑，不能再派 worker：自己把这件事做完",
        ));
    }
    if request.prompt.trim().is_empty() {
        return Err(ApiFailure::invalid(
            "prompt 不能是空的：worker 只看得见它，从 stdin 写进来（`komo worker start --title T <<'EOF' …`）",
        ));
    }
    let title = request.title.trim().to_owned();
    if title.is_empty() {
        return Err(ApiFailure::invalid(
            "新派 worker 要给 --title：它是 worker 在回执与结果里的名字",
        ));
    }
    if request.fork && (request.model.is_some() || request.effort.is_some()) {
        return Err(ApiFailure::invalid(
            "fork 沿用你的模型与档位（换了就复用不了你的提示缓存）：去掉 --model / --effort，或者不用 --fork",
        ));
    }
    let model = request
        .model
        .as_deref()
        .map(str::trim)
        .map(str::to_owned)
        .filter(|model| !model.is_empty());
    if let Some(model) = &model {
        check_model(state, model, request.effort.as_ref())?;
    }
    let contract = contract_of(request.contract)?;
    let reply = core
        .harness
        .worker_start(
            &core.engine,
            &caller.who,
            task::Request {
                prompt: request.prompt,
                title: Some(title),
                task_id: None,
                model,
                effort: request.effort,
                contract,
                fork: request.fork,
            },
            request.request_key.as_str().to_owned(),
        )
        .await
        .map_err(crate::service::durable::SessionError::from)?;
    command_reply(reply)
}

pub(super) async fn worker_send(
    state: &GatewayState,
    handle: &str,
    request: WorkerSendRequest,
) -> ApiResult<CommandReply> {
    let core = state.core()?;
    let caller = resolve_caller(core, &request.caller).await?;
    if request.prompt.trim().is_empty() {
        return Err(ApiFailure::invalid(
            "prompt 不能是空的：从 stdin 写要告诉 worker 的话；只想看进度用 `komo worker status`",
        ));
    }
    let model = request
        .model
        .as_deref()
        .map(str::trim)
        .map(str::to_owned)
        .filter(|model| !model.is_empty());
    if let Some(model) = &model {
        check_model(state, model, request.effort.as_ref())?;
    }
    let contract = contract_of(request.contract)?;
    let reply = core
        .harness
        .worker_send(
            &core.engine,
            &caller.who,
            handle.trim().trim_start_matches('#'),
            task::Request {
                prompt: request.prompt,
                title: None,
                task_id: Some(handle.trim().trim_start_matches('#').to_owned()),
                model,
                effort: request.effort,
                contract,
                fork: false,
            },
            request.request_key.as_str().to_owned(),
        )
        .await
        .map_err(crate::service::durable::SessionError::from)?;
    command_reply(reply)
}

pub(super) async fn worker_status(
    state: &GatewayState,
    handle: &str,
    session: Option<&SessionId>,
) -> ApiResult<CommandReply> {
    let core = state.core()?;
    let parent = match session {
        Some(session) => Some(core.session(session.as_str()).await?.root_conversation),
        None => None,
    };
    let reply = core
        .harness
        .worker_status(&core.engine, parent, handle.trim().trim_start_matches('#'))
        .await
        .map_err(crate::service::durable::SessionError::from)?;
    command_reply(reply)
}

pub(super) async fn monitor_start(
    state: &GatewayState,
    request: MonitorStartRequest,
) -> ApiResult<CommandReply> {
    let core = state.core()?;
    let caller = resolve_caller(core, &request.caller).await?;
    if request.command.trim().is_empty() {
        return Err(ApiFailure::invalid(
            "监听要有一个跑着的脚本：写在 `--` 后面，例如 komo monitor start --title T -- 'tail -f log | grep --line-buffered ERROR'",
        ));
    }
    let title = request.title.trim().to_owned();
    if title.is_empty() {
        return Err(ApiFailure::invalid(
            "监听要给 --title：它是监听在每条事件里的名字",
        ));
    }
    if request.on_exit {
        // `--on-exit` 的进程那一半（只在退出时唤醒一次）属于阶段 3 的 monitor 核心；在它合入之前
        // 不假装接上，免得监听悄悄变成每批 stdout 都唤醒。
        return Err(ApiFailure::new(
            ErrorCode::Denied,
            "--on-exit 还没有接上：先用不带它的 komo monitor start（每批输出会唤醒你）",
        ));
    }
    let cwd = request
        .cwd
        .as_deref()
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from("."));
    let reply = core
        .harness
        .monitor_start(
            &core.engine,
            &caller.who,
            monitor::Request {
                command: request.command,
                title,
                cwd,
                timeout_minutes: clamp_minutes(request.timeout_minutes),
                resume_after_restart: request.resume_after_restart,
            },
            request.request_key.as_str().to_owned(),
        )
        .await
        .map_err(crate::service::durable::SessionError::from)?;
    command_reply(reply)
}
