//! `/v1/bots`（`docs/lean.md` §9.7、§9.8：主页 = bot）：bot 列表与状态、新建、设置。
//! 每个 bot 的文档（`SOUL.md`、`MEMORY.md`、主题）在 [`super::documents`]。
//! 删除是软删：`bots/<slug>` 改名成 `bots/.deleted-<slug>-<秒>`（`load_bots` 跳过点开头的目录），名下会话逻辑删除；
//! aux.db 里的文档、Hindsight 里的记忆原样留着。
//! 业务在 [`crate::service::bots`]；配置的改写写进 `{data}/bots/<slug>/bot.toml`，持同一把编辑锁并热重载。

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use komo_config::{
    BotPatch, bot_toml_path, create_bot_toml, edit_bot_toml_file, patch_bot_toml_text,
};
use komo_kernel::protocol::http::{
    BotActivity, BotCreateRequest, BotDetail, BotListResponse, BotRow, BotUpdateRequest,
};
use komo_kernel::types::model::Effort;

use super::Api;
use super::error::{ApiFailure, ApiResult};
use crate::service::bots;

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
        ..BotPatch::default()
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
        card: request.card,
        accept_bot_messages: request.accept_bot_messages,
        bot_messages_per_day: request.bot_messages_per_day,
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

/// `DELETE /v1/bots/{id}`：软删。默认 bot、名下还有在跑工作的 bot 回 409。
pub async fn delete(State(api): State<Api>, Path(id): Path<String>) -> ApiResult<StatusCode> {
    let sessions = bots::sessions_to_close(&api.state, &id).await?;
    let now = api.state.clock.now();
    super::config::run_bot_edit(&api, |_, snapshot| {
        if snapshot.agent.default_bot == id {
            return Err(komo_config::EditError::InUse("默认 bot 不能删".into()));
        }
        let current = snapshot
            .agent
            .get(&id)
            .ok_or_else(|| komo_config::EditError::NotFound(format!("bot `{id}`")))?;
        let dir = current.bot_dir(&snapshot.start_only.data_dir);
        let slug = dir.file_name().unwrap_or_default().to_string_lossy();
        let target = dir.with_file_name(format!(".deleted-{slug}-{}", now.as_second()));
        std::fs::rename(&dir, &target)
            .map_err(|e| komo_config::EditError::Invalid(format!("移走 bot 目录失败：{e}")))
    })
    .await?;
    let core = api.state.core()?;
    for session in sessions {
        core.delete_session(&session, false).await?;
    }
    Ok(StatusCode::NO_CONTENT)
}
