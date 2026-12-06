//! `/v1/bots`（`docs/lean.md` §9.7：主页 = bot）：bot 列表与状态、新建、设置，以及每个 bot 的 `SOUL.md`、`MEMORY.md`。
//! 业务在 [`crate::service::bots`]；配置的改写走 `komo_config::add_agent` / `set_agent_fields`，和别的配置改动一样
//! 先校验、再写盘、再热重载。
//!
//! `MEMORY.md` 不整份覆盖：删与换走 `komo memory forget` 的语义（原行进 `memory/archive.md`），否则下次装配提示时
//! 被删的行会被"放回"（`BotFiles::restore_missing`）。

use axum::Json;
use axum::extract::{Path, State};
use komo_config::AgentPatch;
use komo_items::looks_like_secret;
use komo_kernel::protocol::http::{
    BotActivity, BotCreateRequest, BotDetail, BotFilesResponse, BotListResponse, BotMemoryEdit,
    BotRow, BotSoulRequest, BotUpdateRequest, ErrorCode,
};

use super::Api;
use super::error::{ApiFailure, ApiResult};
use crate::bot_files::{BotFiles, ForgetError, bot_dir};
use crate::service::bots;
use crate::service::durable::background::tidy_up;

/// 给了模型 alias 就得是配置里有的补全模型（空串 = 回到主模型，不查）。
fn check_model(api: &Api, model: Option<&str>) -> ApiResult<()> {
    match model.map(str::trim).filter(|alias| !alias.is_empty()) {
        Some(alias) => api
            .state
            .completion_model(alias)
            .map(|_| ())
            .map_err(Into::into),
        None => Ok(()),
    }
}

/// `GET /v1/bots`
pub async fn list(State(api): State<Api>) -> ApiResult<Json<BotListResponse>> {
    Ok(Json(bots::list(&api.state).await?))
}

/// `POST /v1/bots`：写一段 `[agents.<名字>]`，热重载后回新 bot 的一行（主会话已建好）。
pub async fn create(
    State(api): State<Api>,
    Json(request): Json<BotCreateRequest>,
) -> ApiResult<Json<BotRow>> {
    let name = request.name.trim().to_owned();
    check_model(&api, request.model.as_deref())?;
    let patch = AgentPatch {
        instructions: request.purpose,
        model: request.model,
        sandbox: request.sandbox,
    };
    super::config::write_config(&api, None, |config, _| {
        komo_config::add_agent(config, &name, &patch).map(|next| (Some(next), None))
    })
    .await?;
    Ok(Json(bots::one(&api.state, &name).await?))
}

/// `GET /v1/bots/{id}/activity`：活动面板里归这个 bot 的几块。
pub async fn activity(
    State(api): State<Api>,
    Path(id): Path<String>,
) -> ApiResult<Json<BotActivity>> {
    Ok(Json(bots::activity(&api.state, &id).await?))
}

/// `GET /v1/bots/{id}`
pub async fn detail(State(api): State<Api>, Path(id): Path<String>) -> ApiResult<Json<BotDetail>> {
    Ok(Json(bots::detail(&api.state, &id).await?))
}

/// `PUT /v1/bots/{id}`：改用途、模型、沙箱档位。
pub async fn update(
    State(api): State<Api>,
    Path(id): Path<String>,
    Json(request): Json<BotUpdateRequest>,
) -> ApiResult<Json<BotDetail>> {
    bots::profile_of(&api.state, &id)?;
    check_model(&api, request.model.as_deref())?;
    let patch = AgentPatch {
        instructions: request.purpose,
        model: request.model,
        sandbox: request.sandbox,
    };
    super::config::write_config(&api, None, |config, _| {
        komo_config::set_agent_fields(config, &id, &patch).map(|next| (Some(next), None))
    })
    .await?;
    Ok(Json(bots::detail(&api.state, &id).await?))
}

fn files_of(api: &Api, id: &str) -> ApiResult<BotFiles> {
    bots::profile_of(&api.state, id)?;
    Ok(BotFiles::new(bot_dir(
        &api.state.snapshot().start_only.data_dir,
        id,
    )))
}

fn io_failure(error: std::io::Error) -> ApiFailure {
    ApiFailure::new(ErrorCode::Internal, format!("读写 bot 的文件失败：{error}"))
}

fn read_both(files: &BotFiles) -> ApiResult<Json<BotFilesResponse>> {
    Ok(Json(BotFilesResponse {
        soul: files.read_soul().map_err(io_failure)?,
        memory: files.read_memory().map_err(io_failure)?,
    }))
}

/// `GET /v1/bots/{id}/files`
pub async fn files(
    State(api): State<Api>,
    Path(id): Path<String>,
) -> ApiResult<Json<BotFilesResponse>> {
    read_both(&files_of(&api, &id)?)
}

/// `PUT /v1/bots/{id}/soul`：整份换掉 `SOUL.md`。
pub async fn put_soul(
    State(api): State<Api>,
    Path(id): Path<String>,
    Json(request): Json<BotSoulRequest>,
) -> ApiResult<Json<BotFilesResponse>> {
    let files = files_of(&api, &id)?;
    if looks_like_secret(&request.text) {
        return Err(ApiFailure::invalid(
            "SOUL.md 里像是有密钥或令牌，不写：去掉后再存",
        ));
    }
    files.write_soul(&request.text).map_err(io_failure)?;
    read_both(&files)
}

fn memory_failure(error: ForgetError, files: &BotFiles) -> ApiFailure {
    match error {
        ForgetError::Empty => ApiFailure::invalid("这一行是空的"),
        ForgetError::NotFound(_) => ApiFailure::new(
            ErrorCode::Conflict,
            format!(
                "MEMORY.md 里已经没有这一行了（可能刚被 bot 自己改过）：刷新再改。文件在 {}",
                files.memory_path().display()
            ),
        ),
        ForgetError::Io(message) => ApiFailure::invalid(message),
    }
}

/// `POST /v1/bots/{id}/memory`：加一行、忘掉一行、换一行。疑似密钥的行不写（同 Tidy-up 的规则）。
pub async fn edit_memory(
    State(api): State<Api>,
    Path(id): Path<String>,
    Json(edit): Json<BotMemoryEdit>,
) -> ApiResult<Json<BotFilesResponse>> {
    let files = files_of(&api, &id)?;
    let date = tidy_up::today(&api.state);
    let refuse_secret = |text: &str| {
        if looks_like_secret(text) {
            Err(ApiFailure::invalid(
                "这一行像是有密钥或令牌，不记：去掉后再写",
            ))
        } else {
            Ok(())
        }
    };
    let done = match &edit {
        BotMemoryEdit::Add { text } => {
            refuse_secret(text)?;
            files.add_memory_line(text)
        }
        BotMemoryEdit::Forget { line } => files.forget(line, date).map(|_| ()),
        BotMemoryEdit::Replace { line, text } => {
            refuse_secret(text)?;
            files.replace_memory_line(line, text, date)
        }
    };
    done.map_err(|error| memory_failure(error, &files))?;
    read_both(&files)
}
