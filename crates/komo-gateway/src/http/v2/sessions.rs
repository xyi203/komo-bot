//! Durable 模式的 `/v1/sessions`（`docs/storage-durable-d5.md` §4 W2a）：create / list / detail /
//! submit，加 `/v1/home-session`。`resume` 与 `boundary` 两条路由只有 TUI 调，2026-11-12 随 TUI 删除
//! （`DurableCore::boundary` 现在没有生产调用方）。
//!
//! delete / purge（W4a，`app::chat::sessions::lifecycle`）；`/v1/reconcile` 在 `interventions`；事件流是 W2b 的。
//!
//! 状态码映射在 `http::error`（`SessionError`）：`NotFound` 404、`Invalid` 400、`NotOpen` /
//! `Busy` / `Conflict` 409（`NotOpen` 说清是哪种状态）、请求键冲突 409、`Internal` 500。

use axum::extract::{Path, Query, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use komo_kernel::durable::context_edit::ContextListing;
use komo_kernel::durable::legacy_ids;
use komo_kernel::protocol::http::{
    ArchiveSessionRequest, ChatListResponse, ContextEditRequest, ContextEditResponse,
    CreateSessionRequest, DeleteSessionRequest, PurgeBlocked, PurgeSessionRequest,
    PurgeSessionResponse, QueuedInputs, SessionDetail, SessionLifecycleResponse, SessionListQuery,
    SessionListResponse, SessionModel, SessionSearchQuery, SessionSearchResponse, SessionSummary,
    SetSessionModelRequest, SubmitRunRequest, SubmitRunResponse, WorkingMemory, WorkingRequest,
};
use komo_kernel::types::ids::{RunId, Seq, SessionId};
use komo_kernel::types::model::Effort;
use komo_kernel::types::model::ModelConfig;
use komo_kernel::types::status::{RunState, SessionState};
use komo_runtime::durable::harness::WhenBusy;

use crate::http::Api;
use crate::http::error::{ApiFailure, ApiResult};
use crate::http::idempotency::body_hash;
use komo_app::chat::agent_env;
use komo_app::chat::sessions::NewSession;
use komo_app::chat::sessions::agent_doc;
use komo_app::chat::sessions::lifecycle;
use komo_app::chat::submit::shell;
use komo_app::chat::submit::{Accepted, InputRequest, ModelOverride};
use komo_app::durable::DurableCore;

pub fn routes() -> Router<Api> {
    Router::new()
        .route("/v1/home-session", get(home))
        .route("/v1/chats", get(chats))
        .route("/v1/sessions", get(list).post(create))
        .route("/v1/session-search", get(search))
        .route("/v1/sessions/{id}", get(detail))
        .route("/v1/sessions/{id}/runs", post(submit))
        .route(
            "/v1/sessions/{id}/model",
            get(session_model).put(set_session_model),
        )
        .route("/v1/sessions/{id}/context", get(context))
        .route("/v1/sessions/{id}/queue", get(queue))
        .route(
            "/v1/sessions/{id}/context/working",
            get(working).post(update_working),
        )
        .route("/v1/sessions/{id}/context/edits", post(context_edit))
        .route("/v1/sessions/{id}/delete", post(delete))
        .route("/v1/sessions/{id}/purge", post(purge))
        .route("/v1/sessions/{id}/restore", post(restore))
        .route("/v1/sessions/{id}/archive", post(archive))
        .route("/v1/sessions/{id}/remove", post(remove))
}

/// query 里那个开关开着吗。`?all`、`?all=1`、`?all=true`、`?all=yes` 都算开（
/// §13.1 写的是 `?all=1`，而 `serde_urlencoded` 的 bool 只认 `true` / `false`）。
pub(super) fn flag(query: &str, name: &str) -> bool {
    query.split('&').any(|pair| {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        key == name
            && matches!(
                value.to_ascii_lowercase().as_str(),
                "" | "1" | "true" | "yes"
            )
    })
}

/// `all` 接受旧的布尔查询写法，分页字段单独解码。
#[derive(serde::Deserialize)]
struct ListPaging {
    limit: Option<u32>,
    cursor: Option<String>,
}

/// `GET /v1/sessions`：默认只列 `active` 与 `closing`；`?all=1` 带上 `deleted`；`purged` 不列。
///
/// 分页只做加法：**不带 `limit` 就是全部**（与分页之前逐字节相同，老客户端不被截断，`cursor` 被忽略）；
/// 带 `limit` 按页给，还有下一页时回 `next_cursor`。概览（live / inbox / 末条 entry）只读当页的。
async fn list(
    State(api): State<Api>,
    uri: axum::http::Uri,
    Query(paging): Query<ListPaging>,
) -> ApiResult<Json<SessionListResponse>> {
    let query = SessionListQuery {
        all: flag(uri.query().unwrap_or_default(), "all"),
        limit: paging.limit,
        cursor: paging.cursor,
    };
    Ok(Json(api.state.app.chats().list_sessions(query).await?))
}

/// `GET /v1/session-search?q=…&limit=…`：跨会话找回（`komo session search`，roadmap-muse S3）。
/// 只读；可见性与次序见 `service::durable::search`。空关键词 400。
async fn search(
    State(api): State<Api>,
    Query(query): Query<SessionSearchQuery>,
) -> ApiResult<Json<SessionSearchResponse>> {
    Ok(Json(api.state.app.chats().search_sessions(query).await?))
}

/// `POST /v1/sessions`：建会话（sessions 行 + 根 conversation + `komo.agent`，一次提交），落在 `bot`
/// 名下（没给是默认 Agent；给了找不到 404）。请求键和正文哈希随会话持久化。
async fn create(
    State(api): State<Api>,
    Json(request): Json<CreateSessionRequest>,
) -> ApiResult<Json<SessionSummary>> {
    let hash = body_hash(&request);
    let core = api.state.core()?;
    // 支线对话：用户自己开的普通会话（`kind = normal`），来源 `web`；消息直通，不经任何分发。
    let agent = match request.bot.as_deref() {
        Some(wanted) => bot_id(&api, wanted)?,
        None => api.state.snapshot().agent.default_bot.clone(),
    };
    let mut spec = NewSession::new(agent).source(komo_app::chat::chats::WEB_SOURCE);
    if let Some(title) = &request.title {
        spec = spec.title(title);
    }
    if let Some(workdir) = &request.workdir {
        spec = spec.workdir(workdir);
    }
    let key = request
        .request_key
        .as_ref()
        .map(|key| key.as_str().to_owned());
    let (record, _) = core
        .create_session_idempotent(spec, key, hash.to_string())
        .await?;
    let snapshot = api.state.snapshot();
    Ok(Json(
        core.session_summary_with(&record, Some(&snapshot)).await?,
    ))
}

/// `GET /v1/chats`：新主页的对话列（`docs/redesign.md` §2.1）。主对话没有就建，同 `/v1/home-session`。
#[derive(Debug, Default, serde::Deserialize)]
pub(crate) struct ChatsQuery {
    /// `true` = 已归档的支线（逻辑删除了、可恢复的），见 `DurableCore::archived_chats`。
    #[serde(default)]
    archived: bool,
    /// 只要这个 bot 的对话（UUID 或名字）：它的主对话打头，再是它名下的支线。
    #[serde(default)]
    bot: Option<String>,
}

/// 按 UUID 或名字找 bot（同 `komo --bot`），回它的 UUID；找不到 404，写得有歧义 400。
pub(crate) fn bot_id(api: &Api, wanted: &str) -> Result<String, ApiFailure> {
    let snapshot = api.state.snapshot();
    snapshot
        .agent
        .resolve_ref(wanted.trim())
        .map(|profile| profile.id.clone())
        .map_err(|err| match err {
            komo_kernel::types::agent::ResolveBotError::NotFound { .. } => {
                ApiFailure::not_found(err.to_string())
            }
            _ => ApiFailure::invalid(err.to_string()),
        })
}

async fn chats(
    State(api): State<Api>,
    Query(query): Query<ChatsQuery>,
) -> ApiResult<Json<ChatListResponse>> {
    let core = api.state.core()?;
    let bot = match query.bot.as_deref().filter(|bot| !bot.trim().is_empty()) {
        Some(wanted) => Some(bot_id(&api, wanted)?),
        None => None,
    };
    Ok(Json(match (query.archived, bot) {
        (true, bot) => core.archived_chats_of(bot.as_deref()).await?,
        (false, Some(bot)) => {
            core.bot_chats(&api.state.chats().state.faults, &bot)
                .await?
        }
        (false, None) => core.chats(&api.state.chats().state.faults).await?,
    }))
}

/// `GET /v1/home-session`：默认 Agent 的主会话（没有就建）。
async fn home(State(api): State<Api>) -> ApiResult<Json<SessionSummary>> {
    let core = api.state.core()?;
    let agent = api.state.snapshot().agent.default_bot.clone();
    let (record, _) = core.main_session(&agent).await?;
    let snapshot = api.state.snapshot();
    Ok(Json(
        core.session_summary_with(&record, Some(&snapshot)).await?,
    ))
}

/// `GET /v1/sessions/{id}`
///
/// `unfinished` 是没结束的 run（逐条带 `state` 与 `wait`）。`pending`（待处理的 Intervention）
/// W4a 接上：新存储里它是 faulted 的任务，现在先空着。
async fn detail(State(api): State<Api>, Path(id): Path<String>) -> ApiResult<Json<SessionDetail>> {
    let core = api.state.core()?;
    let record = core.session(&id).await?;
    let snapshot = api.state.snapshot();
    let summary = core.session_summary_with(&record, Some(&snapshot)).await?;
    let unfinished = core.unfinished_runs(&id).await?;
    Ok(Json(SessionDetail {
        summary,
        unfinished,
        pending: core
            .pending_of(&api.state.chats().state.faults, &id)
            .await?,
    }))
}

/// 本次提交的模型 / effort 覆盖，按**当前**配置解出 provider 与模型名（`model.change` 展示用）。
///
/// **不支持的 effort 在请求前拒绝**（§13.3）。只给 effort 时按这个会话此刻会用的模型校验
/// （当前分支的 sticky 模型，没有就是 Agent 的默认），不是全局主模型。
async fn model_override(
    api: &Api,
    core: &DurableCore,
    session: &str,
    model: Option<&str>,
    effort: Option<&Effort>,
) -> Result<Option<ModelOverride>, ApiFailure> {
    if model.is_none() && effort.is_none() {
        return Ok(None);
    }
    let mut config = match model {
        Some(alias) => api.state.completion_model(alias)?,
        None => {
            let record = core.session(session).await?;
            let snapshot = api.state.snapshot();
            agent_env::resolve(
                &api.state.app.base,
                &*core.storage,
                record.current_branch,
                &snapshot,
            )
            .await
            .map_err(|error| ApiFailure::invalid(error.to_string()))?
            .model(&api.state.chats().windows, &snapshot)
            .map_err(|error| ApiFailure::invalid(error.to_string()))?
        }
    };
    if let Some(effort) = effort {
        config.effort = Some(effort.clone());
    }
    if let Err(problem) = api.state.caps.check(&config) {
        return Err(ApiFailure::invalid(problem.to_string()));
    }
    Ok(Some(ModelOverride {
        alias: model.map(str::to_owned),
        provider: Some(config.provider.clone()),
        model_id: Some(config.model.clone()),
        effort: effort.map(|effort| effort.as_str().to_owned()),
    }))
}

/// 这个会话下一轮用的模型（当前分支）；`edit` 有就按改完之后算（`PUT` 先这样校验再写）。
async fn next_model(
    api: &Api,
    core: &DurableCore,
    id: &str,
    edit: Option<&SetSessionModelRequest>,
) -> Result<(SessionModel, ModelConfig), ApiFailure> {
    let record = core.session(id).await?;
    let snapshot = api.state.snapshot();
    let mut resolved = agent_env::resolve(
        &api.state.app.base,
        &*core.storage,
        record.current_branch,
        &snapshot,
    )
    .await
    .map_err(|error| ApiFailure::invalid(error.to_string()))?;
    let pending = resolved.own_doc
        && resolved
            .doc
            .as_ref()
            .and_then(|doc| doc.before.as_ref())
            .zip(resolved.run_first)
            .is_some_and(|(before, run)| before.run == run.get());
    if let Some(edit) = edit {
        let mut doc = agent_doc::base(
            &*core.storage,
            record.current_branch,
            record.agent.as_deref().unwrap_or_default(),
        )
        .await
        .map_err(komo_app::chat::sessions::SessionError::from)?;
        doc.set_pick(edit.model.as_deref(), edit.effort.as_deref(), None);
        resolved.doc = Some(doc);
        resolved.own_doc = true;
    }
    resolved.run_first = None;
    let config = resolved
        .model(&api.state.chats().windows, &snapshot)
        .map_err(|error| ApiFailure::invalid(error.to_string()))?;
    let custom = resolved.own_doc
        && resolved
            .doc
            .as_ref()
            .is_some_and(|doc| doc.model.is_some() || doc.effort.is_some());
    Ok((
        SessionModel {
            model: resolved.next_alias(&snapshot),
            effort: config
                .effort
                .as_ref()
                .map(|effort| effort.as_str().to_owned()),
            custom,
            pending,
        },
        config,
    ))
}

/// `GET /v1/sessions/{id}/model`：这个会话下一轮用的模型与 effort（网页输入框的模型胶囊）。
async fn session_model(
    State(api): State<Api>,
    Path(id): Path<String>,
) -> ApiResult<Json<SessionModel>> {
    let core = api.state.core()?;
    Ok(Json(next_model(&api, core, &id, None).await?.0))
}

/// `PUT /v1/sessions/{id}/model`：改这个会话用的模型 / effort（不发消息，下一轮起生效）。不认识的
/// alias、这个模型不支持的 effort 400；会话不收输入（归档、删除）409。
async fn set_session_model(
    State(api): State<Api>,
    Path(id): Path<String>,
    Json(request): Json<SetSessionModelRequest>,
) -> ApiResult<Json<SessionModel>> {
    let core = api.state.core()?;
    if let Some(state) = core.input_refusal(&id).await? {
        return Err(ApiFailure::session_not_open(state));
    }
    let (next, config) = next_model(&api, core, &id, Some(&request)).await?;
    if let Err(problem) = api.state.caps.check(&config) {
        return Err(ApiFailure::invalid(problem.to_string()));
    }
    let display = ModelOverride {
        alias: Some(next.model.clone()),
        provider: Some(config.provider.clone()),
        model_id: Some(config.model.clone()),
        effort: next.effort.clone(),
    };
    core.set_model(&id, request.model, request.effort, display)
        .await?;
    Ok(Json(next_model(&api, core, &id, None).await?.0))
}

/// 提交回执：旧协议的形状（`seq` = 受理那一帧 `RunAccepted` 的 `Seq`）。
async fn receipt(core: &DurableCore, accepted: Accepted) -> ApiResult<Json<SubmitRunResponse>> {
    let state = core.submission_state(accepted.submission).await?;
    Ok(Json(SubmitRunResponse {
        run: accepted.run,
        session: SessionId::from_raw(accepted.session),
        seq: legacy_ids::seq(accepted.submission, 0),
        state,
        deduplicated: accepted.deduplicated,
        detached: false,
    }))
}

/// `POST /v1/sessions/{id}/runs`：提交新输入。
///
/// 已逻辑删除的会话拒绝新输入（409，说清是 `closing` / `deleted` / `purged` 哪一种）。`shell` =
/// TUI 的 `!`：不经模型直跑（决定 9）。`interject` = TUI 的 Enter：忙时 `WhenBusy::Steer`，
/// 没轮上就照常排队，回执与普通提交一样。同一请求键重发返回原 run，内容不同 409。
async fn submit(
    State(api): State<Api>,
    Path(id): Path<String>,
    Json(request): Json<SubmitRunRequest>,
) -> ApiResult<Json<SubmitRunResponse>> {
    let core = api.state.core()?;
    if let Some(state) = core.input_refusal(&id).await? {
        return Err(ApiFailure::session_not_open(state));
    }
    if request.shell {
        let receipt_of = shell::submit_shell(
            api.state.chats(),
            &id,
            Some(request.request_key.as_str().to_owned()),
            &request.text,
        )
        .await?;
        return match receipt_of {
            shell::ShellReceipt::Landed(accepted) => receipt(core, accepted).await,
            // 转后台：还没有 submission，`run` 是这条命令的临时身份。
            shell::ShellReceipt::Detached { call, deduplicated } => Ok(Json(SubmitRunResponse {
                run: RunId::from_raw(call),
                session: SessionId::from_raw(id),
                seq: Seq::ZERO,
                state: RunState::Running,
                deduplicated,
                detached: true,
            })),
        };
    }
    let model = model_override(
        &api,
        core,
        &id,
        request.model.as_deref(),
        request.effort.as_ref(),
    )
    .await?;
    let mut input = InputRequest::new(request.text).request_id(request.request_key.as_str());
    if request.interject {
        // 插话：忙时并进当前 run，并举旗让前台正跑着的长 `bash` 提前转后台（W2c）。
        input = input.when_busy(WhenBusy::Steer).interject(true);
    }
    if let Some(model) = model {
        input = input.model(model);
    }
    // W3a：先挂看客再提交（标题、聊天来源的内部输入回复都靠它）。
    komo_app::chat::watch::ensure(api.state.chats(), &id);
    let accepted = core.submit_input(&id, input).await?;
    receipt(core, accepted).await
}

/// `GET /v1/sessions/{id}/context`：这个会话当前上下文里的可见条目（`komo context show`，`docs/lean.md`
/// §4.7）：编号、种类、token 数、一行摘要、是否受保护。只读。
async fn context(
    State(api): State<Api>,
    Path(id): Path<String>,
) -> ApiResult<Json<ContextListing>> {
    let core = api.state.core()?;
    Ok(Json(core.context_listing(&id).await?))
}

/// `GET /v1/sessions/{id}/queue`：还在排队的用户输入的原话（[`QueuedInputs`]）。
async fn queue(State(api): State<Api>, Path(id): Path<String>) -> ApiResult<Json<QueuedInputs>> {
    let core = api.state.core()?;
    Ok(Json(core.queued_inputs(&id).await?))
}

/// `POST /v1/sessions/{id}/context/edits`（`komo context drop` / `replace`）：登记一条编辑，下一圈
/// `prepare` 采用。先对着当前上下文校验，不合法 400（报错写明原因与改法）。
async fn context_edit(
    State(api): State<Api>,
    Path(id): Path<String>,
    Json(request): Json<ContextEditRequest>,
) -> ApiResult<Json<ContextEditResponse>> {
    if let Some(caller) = &request.caller
        && caller.session.as_str() != id
    {
        return Err(ApiFailure::invalid(format!(
            "KOMO_SESSION `{}` 和要改的会话 `{id}` 不是同一个：komo context 只改自己所在会话的上下文",
            caller.session
        )));
    }
    let hash = body_hash(&request);
    if let Some(previous) = api
        .idempotency
        .lookup_operation::<ContextEditResponse>(request.request_key.as_ref(), &hash)?
    {
        return Ok(Json(previous));
    }
    let core = api.state.core()?;
    let response = core
        .register_context_edit(&id, request.edit.clone())
        .await?;
    api.idempotency
        .remember(request.request_key.as_ref(), &hash, &response);
    Ok(Json(response))
}

/// `POST /v1/sessions/{id}/delete`（§8.10）：`closing` → 撤回排队输入（含内部输入）→（`now`）abort →
/// `deleted`。已经 `deleted` / `purged` 的再删是幂等的。
async fn delete(
    State(api): State<Api>,
    Path(id): Path<String>,
    body: Option<Json<DeleteSessionRequest>>,
) -> ApiResult<Json<SessionLifecycleResponse>> {
    let request = body.map(|Json(request)| request).unwrap_or_default();
    let hash = body_hash(&request);
    if let Some(previous) = api
        .idempotency
        .lookup_operation::<SessionLifecycleResponse>(request.request_key.as_ref(), &hash)?
    {
        return Ok(Json(previous));
    }
    let core = api.state.core()?;
    let outcome = core.delete_session(&id, request.now).await?;
    let notices = core.worktree_notices(&id).await?;
    let response = SessionLifecycleResponse {
        session: SessionId::from_raw(id),
        state: komo_app::chat::sessions::state_of(outcome.lifecycle),
        changed_at: komo_app::chat::sessions::time_of(outcome.changed_at),
        cancelled: outcome.cancelled,
        notices,
    };
    api.idempotency
        .remember(request.request_key.as_ref(), &hash, &response);
    Ok(Json(response))
}

/// `POST /v1/sessions/{id}/restore`：把归档（逻辑删除）了的会话恢复成活着的。已经活着的原样返回；
/// 已永久删除的 409。
async fn restore(
    State(api): State<Api>,
    Path(id): Path<String>,
) -> ApiResult<Json<SessionLifecycleResponse>> {
    let record = api.state.core()?.restore_session(&id).await?;
    Ok(Json(SessionLifecycleResponse {
        session: SessionId::from_raw(id),
        state: komo_app::chat::sessions::state_of(record.lifecycle),
        changed_at: komo_app::chat::sessions::time_of(record.changed_at),
        cancelled: Vec::new(),
        notices: Vec::new(),
    }))
}

/// `POST /v1/sessions/{id}/archive`：归档（逻辑删除，能恢复）。主对话 400；还在跑的不带 `stop` 409，
/// 带了就先停下再归档。已经归档的幂等。
async fn archive(
    State(api): State<Api>,
    Path(id): Path<String>,
    body: Option<Json<ArchiveSessionRequest>>,
) -> ApiResult<Json<SessionLifecycleResponse>> {
    let request = body.map(|Json(request)| request).unwrap_or_default();
    let core = api.state.core()?;
    let outcome = core.archive_session(&id, request.stop).await?;
    lifecycle_response(core, id, outcome).await
}

/// `POST /v1/sessions/{id}/remove`：删除（立刻停下的逻辑删除，内容不动；不再出现在「已归档」里，
/// `?all` 的清单仍列，`restore` 拿得回来）。主对话 400。幂等。
async fn remove(
    State(api): State<Api>,
    Path(id): Path<String>,
) -> ApiResult<Json<SessionLifecycleResponse>> {
    let core = api.state.core()?;
    let outcome = core.remove_session(&id).await?;
    lifecycle_response(core, id, outcome).await
}

async fn lifecycle_response(
    core: &DurableCore,
    id: String,
    outcome: lifecycle::Deleted,
) -> ApiResult<Json<SessionLifecycleResponse>> {
    let notices = core.worktree_notices(&id).await?;
    Ok(Json(SessionLifecycleResponse {
        session: SessionId::from_raw(id),
        state: komo_app::chat::sessions::state_of(outcome.lifecycle),
        changed_at: komo_app::chat::sessions::time_of(outcome.changed_at),
        cancelled: outcome.cancelled,
        notices,
    }))
}

/// `POST /v1/sessions/{id}/purge`（§8.10 第 3 条）：要求已 `deleted`；有没做完的工作（或记忆证据、
/// 未送出的投递、cron 触发）就 409 并列出；否则一次提交 `PurgeConversations` + 墓碑，之后删目录。幂等。
async fn purge(
    State(api): State<Api>,
    Path(id): Path<String>,
    body: Option<Json<PurgeSessionRequest>>,
) -> ApiResult<Json<PurgeSessionResponse>> {
    let request = body.map(|Json(request)| request).unwrap_or_default();
    let hash = body_hash(&request);
    if let Some(previous) = api
        .idempotency
        .lookup_operation::<PurgeSessionResponse>(request.request_key.as_ref(), &hash)?
    {
        return Ok(Json(previous));
    }
    let session = SessionId::from_raw(id.clone());
    match api.state.chats().purge_session(&id).await? {
        Ok(purged) => {
            let response = PurgeSessionResponse {
                session,
                state: SessionState::Purged,
                removed_bytes: purged.removed_bytes,
            };
            api.idempotency
                .remember(request.request_key.as_ref(), &hash, &response);
            Ok(Json(response))
        }
        Err(blockers) => Err(ApiFailure::purge_blocked(PurgeBlocked {
            session,
            blockers,
        })),
    }
}

async fn working(
    State(api): State<Api>,
    Path(id): Path<String>,
) -> ApiResult<Json<Option<WorkingMemory>>> {
    Ok(Json(api.state.core()?.working(&id).await?))
}

async fn update_working(
    State(api): State<Api>,
    Path(id): Path<String>,
    Json(request): Json<WorkingRequest>,
) -> ApiResult<Json<()>> {
    if request.caller.session.as_str() != id {
        return Err(ApiFailure::invalid("只能更新当前会话的工作记忆"));
    }
    api.state.core()?.update_working(request).await?;
    Ok(Json(()))
}
