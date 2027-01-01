//! `/v1/bots/{id}/skills`、`/v1/bots/{id}/references`：用户单独给一个 bot 的技能与参考资料。

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, State};
use komo_kernel::protocol::http::{BotReferencesResponse, BotSkillPutRequest, BotSkillsResponse};

use super::Api;
use super::error::ApiResult;

pub async fn skills(
    State(api): State<Api>,
    Path(id): Path<String>,
) -> ApiResult<Json<BotSkillsResponse>> {
    Ok(Json(api.state.app.bots().skills(&id)?))
}

pub async fn put_skill(
    State(api): State<Api>,
    Path((id, name)): Path<(String, String)>,
    Json(request): Json<BotSkillPutRequest>,
) -> ApiResult<Json<BotSkillsResponse>> {
    Ok(Json(api.state.app.bots().put_skill(&id, &name, &request)?))
}

pub async fn delete_skill(
    State(api): State<Api>,
    Path((id, name)): Path<(String, String)>,
) -> ApiResult<Json<BotSkillsResponse>> {
    Ok(Json(api.state.app.bots().delete_skill(&id, &name)?))
}

pub async fn references(
    State(api): State<Api>,
    Path(id): Path<String>,
) -> ApiResult<Json<BotReferencesResponse>> {
    Ok(Json(api.state.app.bots().references(&id)?))
}

/// 请求体就是文件的字节，同名的换成新的。
pub async fn put_reference(
    State(api): State<Api>,
    Path((id, name)): Path<(String, String)>,
    body: Bytes,
) -> ApiResult<Json<BotReferencesResponse>> {
    Ok(Json(api.state.app.bots().put_reference(&id, &name, &body)?))
}

pub async fn delete_reference(
    State(api): State<Api>,
    Path((id, name)): Path<(String, String)>,
) -> ApiResult<Json<BotReferencesResponse>> {
    Ok(Json(api.state.app.bots().delete_reference(&id, &name)?))
}
