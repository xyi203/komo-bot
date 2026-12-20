//! `GET /v1/usage`：用量聚合（bot 面板「用量」标签），业务在 `app::activity::usage_report`。

use axum::extract::{Query, State};
use axum::routing::get;
use axum::{Json, Router};
use komo_kernel::protocol::http::{UsageQuery, UsageReport};

use crate::http::Api;
use crate::http::error::{ApiFailure, ApiResult};

pub fn routes() -> Router<Api> {
    Router::new().route("/v1/usage", get(report))
}

async fn report(
    State(api): State<Api>,
    Query(query): Query<UsageQuery>,
) -> ApiResult<Json<UsageReport>> {
    let bot = match query
        .bot
        .as_deref()
        .map(str::trim)
        .filter(|b| !b.is_empty())
    {
        Some(wanted) => Some(
            api.state
                .snapshot()
                .agent
                .resolve_ref(wanted)
                .map_err(|err| match err {
                    komo_kernel::types::agent::ResolveBotError::NotFound { .. } => {
                        ApiFailure::not_found(err.to_string())
                    }
                    _ => ApiFailure::invalid(err.to_string()),
                })?
                .id
                .clone(),
        ),
        None => None,
    };
    let report = api
        .state
        .app
        .activity()
        .usage_report(bot.as_deref(), query.days.unwrap_or(7))
        .await
        .map_err(|error| {
            ApiFailure::new(komo_kernel::protocol::http::ErrorCode::Internal, error)
        })?;
    Ok(Json(report))
}
