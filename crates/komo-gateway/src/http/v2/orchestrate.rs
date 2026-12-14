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
use crate::service::{item_ops, items};
use komo_kernel::protocol::http::ItemActionRequest;
use komo_kernel::types::ids::ItemId;
use komo_kernel::types::item::ItemState;
use komo_kernel::types::item::ItemTrigger;
use komo_kernel::types::item::{Item, ItemKind, ItemVerb};
use komo_kernel::types::monitor::MonitorDelivery;

/// 调用方 Run 的身份，加上它所在的会话是什么种类。
pub(super) struct Resolved {
    pub(super) who: CliCaller,
    pub(super) kind: SessionKind,
}

pub(super) async fn resolve_caller(
    core: &DurableCore,
    identity: &CallerIdentity,
) -> ApiResult<Resolved> {
    let session = core.session(identity.session.as_str()).await?;
    let run = submission_of(&identity.run).ok_or_else(|| {
        ApiFailure::invalid(format!(
            "KOMO_RUN `{}` 不是一个 Run 身份：这个命令只能在 komo 起的那一轮的 shell 里跑",
            identity.run
        ))
    })?;
    Ok(Resolved {
        who: CliCaller {
            // 会话此刻跑在哪个分支上，Run 的 `komo.live` 就在那个 conversation 里。
            conversation: session.current_branch,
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

/// 回执里写明实际用的模型与 effort：`--model` / `--effort` 按次指定；不给就是发起派工的这个 Agent 自己的
/// 模型与 effort（配置里的，不另设 worker 默认）；`--fork` 沿用派它的会话此刻的。解析的规则与 worker 真正
/// 起跑时 `hooks::setup` 用的是同一套（`resolve` / `profile_model` / `catalog_model`）。
async fn model_note(
    state: &GatewayState,
    core: &DurableCore,
    conversation: komo_kernel::durable::ConversationId,
    model: Option<&str>,
    effort: Option<&Effort>,
    fork: bool,
) -> Option<String> {
    use crate::service::durable::hooks::{catalog_model, profile_model, resolve};
    let config = state.snapshot();
    let parent = resolve(state, &*core.storage, conversation, &config)
        .await
        .ok()?;
    let mut chosen = match (fork, model) {
        (true, _) => parent.model(state, &config).ok()?,
        (false, Some(alias)) => catalog_model(&config, alias).ok()?,
        (false, None) => profile_model(state, &config, &parent.profile),
    };
    if let Some(effort) = effort {
        chosen.effort = Some(effort.clone());
    }
    let name = crate::service::durable::background::cron::alias_of(&config, &chosen)
        .unwrap_or_else(|| chosen.model.clone());
    let effort = chosen
        .effort
        .as_ref()
        .map_or_else(|| "默认".to_owned(), ToString::to_string);
    Some(format!("（模型 {name}，effort {effort}）"))
}

/// `--item` 要是一个未结案的 Item（`docs/lean.md` §7.6）。
async fn open_item(state: &GatewayState, raw: &str) -> ApiResult<Item> {
    let id = ItemId::from_raw(raw.trim());
    let item = state
        .items
        .get(&id)
        .await
        .map_err(crate::service::item_ops::failure)?;
    if item.kind != ItemKind::Goal || item.state.is_closed() {
        return Err(ApiFailure::new(
            ErrorCode::Conflict,
            format!(
                "--item {id} 现在是 {}，不再追踪：先 komo item reopen {id}，或者去掉 --item",
                item.state
            ),
        ));
    }
    Ok(item)
}

/// `--worktree`：在 worker 的工作目录（得是 git 仓库）旁建一个独立工作区，分支 `komo/<名>`。
/// 名字取请求键的摘要，重发同一条命令得到同一个目录（已经建好就沿用，不再 `git worktree add`）。
/// worker 会话删除时不自动清理：目录与分支留给用户处理（`docs/lean.md` §7.5）。
async fn create_worktree(
    state: &GatewayState,
    core: &DurableCore,
    conversation: komo_kernel::durable::ConversationId,
    key: &str,
) -> ApiResult<(std::path::PathBuf, String)> {
    use crate::service::durable::hooks::resolve;
    let config = state.snapshot();
    let workspace = resolve(state, &*core.storage, conversation, &config)
        .await
        .map_err(|error| ApiFailure::invalid(error.to_string()))?
        .workspace;
    let git = |args: Vec<String>| {
        let workspace = workspace.clone();
        async move {
            tokio::process::Command::new("git")
                .arg("-C")
                .arg(&workspace)
                .args(args)
                .output()
                .await
        }
    };
    let not_git = || {
        ApiFailure::invalid(format!(
            "--worktree 要求 worker 的工作目录是 git 仓库：{} 不是。去掉 --worktree，或者先在那里 git init",
            workspace.display()
        ))
    };
    let top = git(vec!["rev-parse".into(), "--show-toplevel".into()])
        .await
        .map_err(|error| ApiFailure::invalid(format!("跑不了 git：{error}")))?;
    if !top.status.success() {
        return Err(not_git());
    }
    let digest = komo_kernel::types::digest::ContentHash::of_str(key).to_string();
    let hex: String = digest
        .rsplit(':')
        .next()
        .unwrap_or_default()
        .chars()
        .take(8)
        .collect();
    let name = format!("w-{hex}");
    let path = config.start_only.data_dir.join("worktrees").join(&name);
    let branch = format!("komo/{name}");
    if !path.exists() {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| {
                ApiFailure::invalid(format!("建不了 {}：{error}", parent.display()))
            })?;
        }
        let added = git(vec![
            "worktree".into(),
            "add".into(),
            "-b".into(),
            branch.clone(),
            path.to_string_lossy().into_owned(),
        ])
        .await
        .map_err(|error| ApiFailure::invalid(format!("跑不了 git：{error}")))?;
        if !added.status.success() {
            return Err(ApiFailure::invalid(format!(
                "git worktree add 失败：{}",
                String::from_utf8_lossy(&added.stderr).trim()
            )));
        }
    }
    Ok((path, branch))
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
    let item = match request
        .item
        .as_deref()
        .filter(|item| !item.trim().is_empty())
    {
        Some(raw) => Some(open_item(state, raw).await?.id.to_string()),
        None => None,
    };
    let worktree = if request.worktree {
        Some(
            create_worktree(
                state,
                core,
                caller.who.conversation,
                request.request_key.as_str(),
            )
            .await?,
        )
    } else {
        None
    };
    let note = model_note(
        state,
        core,
        caller.who.conversation,
        model.as_deref(),
        request.effort.as_ref(),
        request.fork,
    )
    .await;
    let reply = core
        .harness
        .worker_start(
            &core.engine,
            &caller.who,
            task::Request {
                prompt: request.prompt,
                title: Some(title.clone()),
                task_id: None,
                model,
                effort: request.effort,
                contract,
                fork: request.fork,
                item,
                workdir: worktree
                    .as_ref()
                    .map(|(path, _)| path.to_string_lossy().into_owned()),
                keep_secs: request.keep_secs,
            },
            request.request_key.as_str().to_owned(),
        )
        .await
        .map_err(crate::service::durable::SessionError::from)?;
    let mut reply = command_reply(reply)?;
    if let Some(note) = note {
        reply.text.push_str(&note);
    }
    if let Some((path, branch)) = worktree {
        reply
            .text
            .push_str(&format!("（独立工作区 {}，分支 {branch}）", path.display()));
    }
    // 这一轮回复下面出一行「派出 worker：…」，交回后原地变交回卡（`docs/redesign-product.md` §4.2）。
    if let Some(handle) = &reply.handle {
        crate::service::background_runs::remember(
            state,
            Some(&request.caller),
            request.request_key.as_str(),
            komo_kernel::protocol::background::RunReceiptKind::Worker,
            handle,
            &title,
            "",
        )
        .await;
    }
    Ok(reply)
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
    let item = match request
        .item
        .as_deref()
        .filter(|item| !item.trim().is_empty())
    {
        Some(raw) => Some(open_item(state, raw).await?.id.to_string()),
        None => None,
    };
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
                item,
                workdir: None,
                keep_secs: None,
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
        Some(session) => Some(core.session(session.as_str()).await?.current_branch),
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
    let cwd = request
        .cwd
        .as_deref()
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from("."));
    if request.on_exit && request.delivery.is_some() {
        return Err(ApiFailure::invalid("on_exit 与 delivery 不能同时指定"));
    }
    let delivery = request
        .delivery
        .unwrap_or(if request.on_exit || request.wait_for.is_some() {
            MonitorDelivery::Exit
        } else {
            MonitorDelivery::Events
        });
    if request.item.is_some() && !items::wakes_on_exit(delivery) {
        return Err(ApiFailure::invalid("正常结束时不会唤醒的监听不能关联事项"));
    }
    let item = match request.item.as_deref() {
        Some(raw) => {
            let who = item_ops::caller(
                state,
                &Some(request.caller.session.clone()),
                &Some(request.caller.run.clone()),
            )
            .await?;
            Some((open_item(state, raw).await?, who))
        }
        None if request.wait_for.is_some() || request.expected_revision.is_some() => {
            return Err(ApiFailure::invalid("等待需要指定事项"));
        }
        None => None,
    };
    let wait_for = request
        .wait_for
        .as_deref()
        .map(komo_items::ItemManager::validate_waiting_for)
        .transpose()
        .map_err(item_ops::failure)?;
    let stale = item.as_ref().is_some_and(|(item, _)| {
        request
            .expected_revision
            .is_some_and(|revision| revision != item.revision)
            || (wait_for.is_some() && !matches!(item.state, ItemState::Active | ItemState::Waiting))
    });
    let (reply, fresh) = core
        .harness
        .monitor_start_checked(
            &core.engine,
            &caller.who,
            (!stale).then_some(monitor::Request {
                command: request.command,
                title,
                cwd,
                timeout_minutes: clamp_minutes(request.timeout_minutes),
                resume_after_restart: request.resume_after_restart,
                delivery,
            }),
            request.request_key.as_str().to_owned(),
        )
        .await
        .map_err(crate::service::durable::SessionError::from)?;
    if stale && reply.is_error {
        return Err(ApiFailure::new(ErrorCode::Conflict, reply.text));
    }
    let id = reply.result.get("id").and_then(serde_json::Value::as_u64);
    let mut reply = command_reply(reply)?;
    let (Some((item, who)), Some(id), Some(handle)) = (item, id, reply.handle.clone()) else {
        return Ok(reply);
    };
    let trigger = ItemTrigger::Monitor {
        session: request.caller.session,
        monitor: handle.clone(),
    };
    if !fresh {
        let current = state.items.get(&item.id).await.map_err(item_ops::failure)?;
        if !current.triggers.contains(&trigger) {
            return Err(ApiFailure::new(
                ErrorCode::Conflict,
                format!("监听 #{handle} 已登记但未关联 {}，未重复启动", item.id),
            ));
        }
        return Ok(reply);
    }
    let linked = async {
        let mut action = ItemActionRequest {
            expected_revision: Some(item.revision),
            ..ItemActionRequest::default()
        };
        if wait_for.is_some()
            && monitor::list(&*core.storage)
                .await
                .map_err(crate::service::durable::SessionError::from)?
                .iter()
                .any(|record| record.id == id && record.is_live())
        {
            action.waiting_for = wait_for;
            state
                .items
                .apply_with_wake(&item.id, ItemVerb::Wait, &action, &who, Some(trigger))
                .await
                .map_err(item_ops::failure)?;
            reply.text.push_str(&format!("（{} 已转等待）", item.id));
        } else {
            action.trigger = Some(trigger);
            state
                .items
                .apply(&item.id, ItemVerb::Link, &action, &who)
                .await
                .map_err(item_ops::failure)?;
            if wait_for.is_some() {
                reply.text = format!("监听 #{handle} 已结束，已关联 {}，无需转等待。", item.id);
            }
        }
        Ok::<_, ApiFailure>(())
    }
    .await;
    if let Err(error) = linked {
        core.stop_monitor(id, "关联事项失败").await?;
        return Err(error);
    }
    Ok(reply)
}
