//! `/v1/bots`（`docs/lean.md` §9.7、§9.8：主页 = bot）：bot 列表与状态、新建、设置，以及每个 bot 的 `SOUL.md`、`MEMORY.md`。
//! 业务在 [`crate::service::bots`]；配置的改写写进 `{data}/bots/<slug>/bot.toml`，持同一把编辑锁并热重载。

use axum::Json;
use axum::extract::{Path, State};
use komo_config::{
    BotPatch, bot_toml_path, create_bot_toml, edit_bot_toml_file, patch_bot_toml_text,
};
use komo_items::looks_like_secret;
use komo_kernel::protocol::http::{
    BotActivity, BotCreateRequest, BotDetail, BotFilesResponse, BotListResponse, BotMemoryEdit,
    BotRow, BotSoulRequest, BotUpdateRequest, ErrorCode,
};
use komo_kernel::types::model::Effort;

use super::Api;
use super::error::{ApiFailure, ApiResult};
use komo_kernel::types::bot_doc::{DocAuthor, DocChange};

use crate::bot_files::{BotFiles, DocError};
use crate::service::bots;
use crate::service::durable::background::tidy_up;

fn check_model(api: &Api, model: Option<&str>) -> ApiResult<Option<String>> {
    let Some(alias) = model.map(str::trim).filter(|alias| !alias.is_empty()) else {
        return Ok(None);
    };
    api.state.completion_model(alias)?;
    Ok(Some(alias.to_owned()))
}

fn check_effort(api: &Api, model_alias: &str, effort: Option<&str>) -> ApiResult<()> {
    let Some(raw) = effort.map(str::trim).filter(|v| !v.is_empty()) else {
        return Ok(());
    };
    let mut model = api.state.completion_model(model_alias)?;
    model.effort = Some(Effort::new(raw));
    api.state
        .caps
        .check(&model)
        .map_err(|problem| ApiFailure::invalid(problem.to_string()))
}

/// `GET /v1/bots`
pub async fn list(State(api): State<Api>) -> ApiResult<Json<BotListResponse>> {
    Ok(Json(bots::list(&api.state).await?))
}

/// `POST /v1/bots`：只填名字即可（省略 model 时继承 default_bot 的 model），建 `bots/<slug>/bot.toml` 并分配 uuid。
pub async fn create(
    State(api): State<Api>,
    Json(request): Json<BotCreateRequest>,
) -> ApiResult<Json<BotRow>> {
    let model = match check_model(&api, request.model.as_deref())? {
        Some(alias) => alias,
        None => {
            let snapshot = api.state.snapshot();
            let candidate = snapshot.agent.default_profile().model.clone();
            if snapshot.model_catalog.completion(&candidate).is_some() {
                candidate
            } else {
                snapshot
                    .model_catalog
                    .completions()
                    .next()
                    .map(|(alias, _)| alias.to_owned())
                    .ok_or_else(|| ApiFailure::invalid("请先至少配置一个可用模型"))?
            }
        }
    };
    check_effort(&api, &model, request.effort.as_deref())?;
    let patch = BotPatch {
        name: Some(request.name),
        avatar: request.avatar,
        model: Some(model.clone()),
        effort: request.effort,
        sandbox: request.sandbox,
    };
    let now = api.state.clock.now();
    let created = super::config::run_bot_edit(&api, |data_dir, _| {
        let bots_dir = std::path::Path::new(data_dir).join("bots");
        create_bot_toml(&bots_dir, now, &patch, &model)
    })
    .await?;
    Ok(Json(bots::one(&api.state, &created.id).await?))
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

/// `PUT /v1/bots/{id}`：改名字、头像、用途、模型、effort、沙箱档位。改名不改 uuid 也不改目录。
pub async fn update(
    State(api): State<Api>,
    Path(id): Path<String>,
    Json(request): Json<BotUpdateRequest>,
) -> ApiResult<Json<BotDetail>> {
    let profile = bots::profile_of(&api.state, &id)?;
    if let Some(model) = request.model.as_deref() {
        if model.trim().is_empty() {
            return Err(ApiFailure::invalid("bot 的模型不能为空"));
        }
        check_model(&api, Some(model))?;
    }
    let effective_model = request
        .model
        .as_deref()
        .map(str::trim)
        .filter(|m| !m.is_empty())
        .unwrap_or(&profile.model);
    check_effort(&api, effective_model, request.effort.as_deref())?;

    let patch = BotPatch {
        name: request.name,
        avatar: request.avatar,
        model: request.model,
        effort: request.effort,
        sandbox: request.sandbox,
    };
    super::config::run_bot_edit(&api, |_, snapshot| {
        let current = snapshot
            .agent
            .get(&id)
            .ok_or_else(|| komo_config::EditError::NotFound(format!("bot `{id}`")))?;
        let path = bot_toml_path(&snapshot.start_only.data_dir, current);
        edit_bot_toml_file(&path, |text| patch_bot_toml_text(text, &patch))
    })
    .await?;
    Ok(Json(bots::detail(&api.state, &id).await?))
}

fn files_of(api: &Api, id: &str) -> ApiResult<BotFiles> {
    bots::profile_of(&api.state, id)?;
    Ok(api.state.bot_files(id))
}

fn read_both(files: &BotFiles) -> ApiResult<Json<BotFilesResponse>> {
    Ok(Json(BotFilesResponse {
        soul: files.read_soul(),
        memory: files.read_memory(),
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
    files
        .write_soul(
            &request.text,
            None,
            DocChange::new(DocAuthor::Owner, "主人改身份说明"),
            api.state.clock.now(),
        )
        .await
        .map_err(|error| memory_failure(error, &files))?;
    read_both(&files)
}

fn memory_failure(error: DocError, files: &BotFiles) -> ApiFailure {
    match error {
        DocError::Empty => ApiFailure::invalid("这一行是空的"),
        DocError::Conflict => ApiFailure::new(ErrorCode::Conflict, error.to_string()),
        DocError::NotFound(_) => ApiFailure::new(
            ErrorCode::Conflict,
            format!(
                "MEMORY.md 里已经没有这一行了（可能刚被 bot 自己改过）：刷新再改。文件在 {}",
                files.memory_path().display()
            ),
        ),
        DocError::Invalid(message) => ApiFailure::invalid(message),
        DocError::Io(message) => ApiFailure::new(
            ErrorCode::Internal,
            format!("读写 bot 的文档失败：{message}"),
        ),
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
    let now = api.state.clock.now();
    let owner = |reason: &str| DocChange::new(DocAuthor::Owner, reason);
    let done = match &edit {
        BotMemoryEdit::Add { text } => {
            refuse_secret(text)?;
            files
                .add_memory_line(text, date, owner("主人记一行"), now)
                .await
                .map(|_| ())
        }
        BotMemoryEdit::Forget { line } => files
            .forget(line, date, owner("主人忘掉一行"), now)
            .await
            .map(|_| ()),
        BotMemoryEdit::Replace { line, text } => {
            refuse_secret(text)?;
            files
                .replace_memory_line(line, text, date, owner("主人换一行"), now)
                .await
                .map(|_| ())
        }
    };
    done.map_err(|error| memory_failure(error, &files))?;
    read_both(&files)
}
