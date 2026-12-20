use axum::extract::{Path, Query, State};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use komo_kernel::protocol::http::{
    CommandReply, LookAroundSetRequest, SuggestionActReply, SuggestionAddRequest,
    SuggestionListQuery, SuggestionListResponse,
};

use super::sessions::flag;
use crate::http::Api;
use crate::http::error::ApiResult;

pub fn routes() -> Router<Api> {
    Router::new()
        .route("/v1/look-around", put(set))
        .route("/v1/suggestions", get(list).post(add))
        .route("/v1/suggestions/{id}/accept", post(accept))
        .route("/v1/suggestions/{id}/dismiss", post(dismiss))
}

async fn set(
    State(api): State<Api>,
    Json(request): Json<LookAroundSetRequest>,
) -> ApiResult<Json<CommandReply>> {
    Ok(Json(api.state.app.bots().set_look_around(request).await?))
}

async fn add(
    State(api): State<Api>,
    Json(request): Json<SuggestionAddRequest>,
) -> ApiResult<Json<CommandReply>> {
    Ok(Json(api.state.app.bots().add_suggestion(request).await?))
}

async fn list(
    State(api): State<Api>,
    uri: axum::http::Uri,
    Query(query): Query<SuggestionListQuery>,
) -> ApiResult<Json<SuggestionListResponse>> {
    let all = query.all || flag(uri.query().unwrap_or_default(), "all");
    Ok(Json(
        api.state
            .app
            .bots()
            .list_suggestions(query.agent.as_deref(), all)
            .await?,
    ))
}

async fn accept(
    State(api): State<Api>,
    Path(id): Path<String>,
) -> ApiResult<Json<SuggestionActReply>> {
    Ok(Json(api.state.app.bots().accept_suggestion(&id).await?))
}

async fn dismiss(
    State(api): State<Api>,
    Path(id): Path<String>,
) -> ApiResult<Json<SuggestionActReply>> {
    Ok(Json(api.state.app.bots().dismiss_suggestion(&id).await?))
}
