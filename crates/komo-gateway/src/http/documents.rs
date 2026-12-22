//! bot 文档与共享文档的网页接口（`docs/memory-redesign.md` §10）。
//! 业务在 [`komo_app::bot::documents`]；这里只做协议转换。

use axum::Json;
use axum::extract::{Path, Query, State};
use komo_kernel::protocol::http::{
    BotMemoryEdit, DocumentListResponse, DocumentPutRequest, DocumentRestoreRequest, DocumentView,
    MemoryChangesResponse,
};
use serde::Deserialize;

use super::Api;
use super::error::ApiResult;
use komo_app::bot::DocTarget;

#[derive(Debug, Default, Deserialize)]
pub struct DocQuery {
    revision: Option<u32>,
}

/// `GET /v1/bots/{id}/documents`
pub async fn bot_list(
    State(api): State<Api>,
    Path(id): Path<String>,
) -> ApiResult<Json<DocumentListResponse>> {
    Ok(Json(api.state.app.bots().list_docs(DocTarget::Bot(&id))?))
}

/// `GET /v1/bots/{id}/documents/{path}`（`?revision=` 读历史版）与 `…/{path}/revisions`。
pub async fn bot_get(
    State(api): State<Api>,
    Path((id, path)): Path<(String, String)>,
    Query(query): Query<DocQuery>,
) -> ApiResult<Json<serde_json::Value>> {
    Ok(Json(
        api.state
            .app
            .bots()
            .get_doc(DocTarget::Bot(&id), &path, query.revision)
            .await?,
    ))
}

/// `PUT /v1/bots/{id}/documents/{path}`。
pub async fn bot_put(
    State(api): State<Api>,
    Path((id, path)): Path<(String, String)>,
    Json(request): Json<DocumentPutRequest>,
) -> ApiResult<Json<DocumentView>> {
    Ok(Json(
        api.state
            .app
            .bots()
            .put_doc(DocTarget::Bot(&id), &path, request)
            .await?,
    ))
}

/// `POST /v1/bots/{id}/documents/{path}/restore`
pub async fn bot_restore(
    State(api): State<Api>,
    Path((id, path)): Path<(String, String)>,
    Json(request): Json<DocumentRestoreRequest>,
) -> ApiResult<Json<DocumentView>> {
    Ok(Json(
        api.state
            .app
            .bots()
            .restore_doc(DocTarget::Bot(&id), &path, request)
            .await?,
    ))
}

/// `POST /v1/bots/{id}/memory`：加一行、忘掉一行、换一行、撤销一条。
pub async fn bot_memory(
    State(api): State<Api>,
    Path(id): Path<String>,
    Json(edit): Json<BotMemoryEdit>,
) -> ApiResult<Json<DocumentView>> {
    Ok(Json(
        api.state
            .app
            .bots()
            .edit_memory(DocTarget::Bot(&id), edit)
            .await?,
    ))
}

/// `GET /v1/shared/documents`
pub async fn shared_list(State(api): State<Api>) -> ApiResult<Json<DocumentListResponse>> {
    Ok(Json(api.state.app.bots().list_docs(DocTarget::Shared)?))
}

/// `GET /v1/shared/documents/{path}`
pub async fn shared_get(
    State(api): State<Api>,
    Path(path): Path<String>,
    Query(query): Query<DocQuery>,
) -> ApiResult<Json<serde_json::Value>> {
    Ok(Json(
        api.state
            .app
            .bots()
            .get_doc(DocTarget::Shared, &path, query.revision)
            .await?,
    ))
}

/// `PUT /v1/shared/documents/{path}`
pub async fn shared_put(
    State(api): State<Api>,
    Path(path): Path<String>,
    Json(request): Json<DocumentPutRequest>,
) -> ApiResult<Json<DocumentView>> {
    Ok(Json(
        api.state
            .app
            .bots()
            .put_doc(DocTarget::Shared, &path, request)
            .await?,
    ))
}

/// `POST /v1/shared/documents/{path}/restore`
pub async fn shared_restore(
    State(api): State<Api>,
    Path(path): Path<String>,
    Json(request): Json<DocumentRestoreRequest>,
) -> ApiResult<Json<DocumentView>> {
    Ok(Json(
        api.state
            .app
            .bots()
            .restore_doc(DocTarget::Shared, &path, request)
            .await?,
    ))
}

/// `POST /v1/shared/memory`
pub async fn shared_memory(
    State(api): State<Api>,
    Json(edit): Json<BotMemoryEdit>,
) -> ApiResult<Json<DocumentView>> {
    Ok(Json(
        api.state
            .app
            .bots()
            .edit_memory(DocTarget::Shared, edit)
            .await?,
    ))
}

#[derive(Debug, Default, Deserialize)]
pub struct MemoryChangesQuery {
    /// 逗号分开的 Run id：只要这几轮的回执。不给就是整个会话的。
    #[serde(default)]
    runs: Option<String>,
}

/// `GET /v1/sessions/{id}/memory-changes[?runs=a,b]`
pub async fn session_changes(
    State(api): State<Api>,
    Path(id): Path<String>,
    Query(query): Query<MemoryChangesQuery>,
) -> ApiResult<Json<MemoryChangesResponse>> {
    let runs: Option<Vec<&str>> = query.runs.as_deref().map(|runs| {
        runs.split(',')
            .map(str::trim)
            .filter(|run| !run.is_empty())
            .collect()
    });
    Ok(Json(
        komo_app::memory::receipts::session_changes(api.state.memories(), &id, runs.as_deref())
            .await?,
    ))
}
