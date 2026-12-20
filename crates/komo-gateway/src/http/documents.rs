//! bot 文档与共享文档的网页接口（`docs/memory-redesign.md` §10）：列清单、读一份（可读历史版）、修订列表、
//! 整份写、恢复某一版、`MEMORY.md` 的行操作，以及每个会话的记忆回执。网页上改的都算用户改的。
//!
//! `/v1/bots/{id}/…` 是这个 bot 的，`/v1/shared/…` 是共享记忆（「关于用户」）。路径里的文档名带 `/`
//! （`memory/x.md`），所以用通配段，`…/revisions`、`…/restore` 由这里拆。

use crate::secrets::looks_like_secret;
use axum::Json;
use axum::extract::{Path, Query, State};
use komo_kernel::protocol::http::{
    BotMemoryEdit, DocumentListResponse, DocumentPutRequest, DocumentRestoreRequest,
    DocumentRevisionView, DocumentRevisionsResponse, DocumentSummary, DocumentView, ErrorCode,
    MemoryChangesResponse,
};
use komo_kernel::types::bot_doc::{BotDoc, DocAuthor, DocChange, DocRevision};
use serde::Deserialize;

use super::Api;
use super::error::{ApiFailure, ApiResult};
use crate::bot_files::{BotFiles, DocError, LineOp, MEMORY, SOUL};
use crate::service::bots;
use crate::service::durable::background::tidy_up;

const REVISIONS_LIMIT: usize = 100;

fn bot_files(api: &Api, id: &str) -> ApiResult<BotFiles> {
    bots::profile_of(&api.state, id)?;
    Ok(api.state.bot_files(id))
}

fn failure(error: DocError) -> ApiFailure {
    match error {
        DocError::Empty => ApiFailure::invalid("内容是空的"),
        DocError::Conflict => ApiFailure::new(
            ErrorCode::Conflict,
            "它刚被改过（可能是 bot 自己改的）：看一下最新的再存",
        ),
        DocError::NotFound(..) | DocError::Ambiguous(..) => ApiFailure::new(
            ErrorCode::Conflict,
            "MEMORY.md 里已经没有这一行了（可能刚被 bot 自己改过）：刷新再改",
        ),
        DocError::Invalid(message) => ApiFailure::invalid(message),
        DocError::Io(message) => {
            ApiFailure::new(ErrorCode::Internal, format!("读写文档失败：{message}"))
        }
    }
}

fn owner(reason: impl Into<String>) -> DocChange {
    DocChange::new(DocAuthor::Owner, reason)
}

fn refuse_secret(text: &str) -> ApiResult<()> {
    if looks_like_secret(text) {
        return Err(ApiFailure::invalid("像是有密钥或令牌，不写：去掉后再存"));
    }
    Ok(())
}

fn view(files: &BotFiles, path: &str) -> DocumentView {
    let doc = files.document(path);
    DocumentView {
        path: path.to_owned(),
        content: doc.as_ref().map(|d| d.content.clone()).unwrap_or_default(),
        revision: doc.as_ref().map(|d| d.revision).unwrap_or(0),
        updated_at: doc.map(|d| d.updated_at.to_string()),
        limit: (path == MEMORY).then(|| files.memory_limit() as u32),
    }
}

fn summary(doc: &BotDoc) -> DocumentSummary {
    DocumentSummary {
        path: doc.key.path.clone(),
        revision: doc.revision,
        bytes: doc.content.len() as u32,
        updated_at: doc.updated_at.to_string(),
        title: doc
            .content
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .unwrap_or("")
            .chars()
            .take(80)
            .collect(),
    }
}

fn revision_view(revision: DocRevision) -> DocumentRevisionView {
    DocumentRevisionView {
        revision: revision.revision,
        author: revision.change.author.as_str().to_owned(),
        reason: revision.change.reason,
        bytes: revision.content.len() as u32,
        created_at: revision.created_at.to_string(),
        session: revision.change.session,
        run: revision.change.run,
    }
}

#[derive(Debug, Default, Deserialize)]
pub struct DocQuery {
    revision: Option<u32>,
}

async fn list_docs(files: &BotFiles) -> ApiResult<Json<DocumentListResponse>> {
    Ok(Json(DocumentListResponse {
        documents: files.documents().iter().map(summary).collect(),
    }))
}

async fn get_doc(
    files: &BotFiles,
    path: &str,
    query: DocQuery,
) -> ApiResult<Json<serde_json::Value>> {
    let value = if let Some(path) = path.strip_suffix("/revisions") {
        let revisions = files
            .repo()
            .revisions(&files.key(path), REVISIONS_LIMIT)
            .await
            .map_err(|error| failure(error.into()))?;
        serde_json::to_value(DocumentRevisionsResponse {
            revisions: revisions.into_iter().map(revision_view).collect(),
        })
    } else if let Some(revision) = query.revision {
        let found = files
            .repo()
            .revision(&files.key(path), revision)
            .await
            .map_err(|error| failure(error.into()))?
            .ok_or_else(|| ApiFailure::not_found(format!("{path} 第 {revision} 版")))?;
        serde_json::to_value(DocumentView {
            path: path.to_owned(),
            content: found.content,
            revision: found.revision,
            updated_at: Some(found.created_at.to_string()),
            limit: None,
        })
    } else {
        serde_json::to_value(view(files, path))
    };
    value
        .map(Json)
        .map_err(|error| ApiFailure::new(ErrorCode::Internal, error.to_string()))
}

async fn put_doc(
    api: &Api,
    files: &BotFiles,
    path: &str,
    request: DocumentPutRequest,
) -> ApiResult<Json<DocumentView>> {
    refuse_secret(&request.text)?;
    files
        .write_document(
            path,
            &request.text,
            request.expected,
            owner(format!("用户改 {path}")),
            api.state.clock.now(),
        )
        .await
        .map_err(failure)?;
    Ok(Json(view(files, path.trim_start_matches('/'))))
}

async fn restore_doc(
    api: &Api,
    files: &BotFiles,
    path: &str,
    request: DocumentRestoreRequest,
) -> ApiResult<Json<DocumentView>> {
    let Some(path) = path.strip_suffix("/restore") else {
        return Err(ApiFailure::not_found(path));
    };
    files
        .restore(
            path,
            request.revision,
            request.expected,
            owner(format!("恢复第 {} 版", request.revision)),
            api.state.clock.now(),
        )
        .await
        .map_err(failure)?;
    Ok(Json(view(files, path)))
}

async fn edit_lines(
    api: &Api,
    files: &BotFiles,
    edit: BotMemoryEdit,
) -> ApiResult<Json<DocumentView>> {
    let date = tidy_up::today(&api.state);
    let now = api.state.clock.now();
    let done = match edit {
        BotMemoryEdit::Add { text } => {
            refuse_secret(&text)?;
            files
                .apply_lines(&[LineOp::Add(text)], date, owner("用户记一行"), now)
                .await
        }
        BotMemoryEdit::Forget { line } => {
            files
                .apply_lines(&[LineOp::Forget(line)], date, owner("用户忘掉一行"), now)
                .await
        }
        BotMemoryEdit::Replace { line, text } => {
            refuse_secret(&text)?;
            files
                .apply_lines(
                    &[LineOp::Replace {
                        old: line,
                        new: text,
                    }],
                    date,
                    owner("用户换一行"),
                    now,
                )
                .await
        }
        BotMemoryEdit::Revert {
            remove,
            restore,
            expected,
        } => files
            .revert_line(
                remove.as_deref(),
                restore.as_deref(),
                expected,
                owner("撤销"),
                now,
            )
            .await
            .map(|()| Vec::new()),
    };
    done.map_err(failure)?;
    Ok(Json(view(files, MEMORY)))
}

/// `GET /v1/bots/{id}/documents`
pub async fn bot_list(
    State(api): State<Api>,
    Path(id): Path<String>,
) -> ApiResult<Json<DocumentListResponse>> {
    list_docs(&bot_files(&api, &id)?).await
}

/// `GET /v1/bots/{id}/documents/{path}`（`?revision=` 读历史版）与 `…/{path}/revisions`。
pub async fn bot_get(
    State(api): State<Api>,
    Path((id, path)): Path<(String, String)>,
    Query(query): Query<DocQuery>,
) -> ApiResult<Json<serde_json::Value>> {
    get_doc(&bot_files(&api, &id)?, &path, query).await
}

/// `PUT /v1/bots/{id}/documents/{path}`。改的是 `SOUL.md` 时，在这个 bot 的主会话里放一行「改了身份说明」回执
/// （带对比与撤销，`docs/memory-redesign.md` §7）。
pub async fn bot_put(
    State(api): State<Api>,
    Path((id, path)): Path<(String, String)>,
    Json(request): Json<DocumentPutRequest>,
) -> ApiResult<Json<DocumentView>> {
    let files = bot_files(&api, &id)?;
    let soul = path.trim_start_matches('/') == SOUL;
    let from = files.revision(SOUL);
    let view = put_doc(&api, &files, &path, request).await?;
    if soul && view.revision != from {
        crate::app::memory::receipts::say_soul_changed(
            &api.state,
            files.bot(),
            crate::app::memory::receipts::SoulEditVia::Web,
            from,
            view.revision,
        )
        .await;
    }
    Ok(view)
}

/// `POST /v1/bots/{id}/documents/{path}/restore`
pub async fn bot_restore(
    State(api): State<Api>,
    Path((id, path)): Path<(String, String)>,
    Json(request): Json<DocumentRestoreRequest>,
) -> ApiResult<Json<DocumentView>> {
    let files = bot_files(&api, &id)?;
    restore_doc(&api, &files, &path, request).await
}

/// `POST /v1/bots/{id}/memory`：加一行、忘掉一行、换一行、撤销一条。疑似密钥的行不写。
pub async fn bot_memory(
    State(api): State<Api>,
    Path(id): Path<String>,
    Json(edit): Json<BotMemoryEdit>,
) -> ApiResult<Json<DocumentView>> {
    let files = bot_files(&api, &id)?;
    edit_lines(&api, &files, edit).await
}

/// `GET /v1/shared/documents`
pub async fn shared_list(State(api): State<Api>) -> ApiResult<Json<DocumentListResponse>> {
    list_docs(&api.state.shared_files()).await
}

/// `GET /v1/shared/documents/{path}`
pub async fn shared_get(
    State(api): State<Api>,
    Path(path): Path<String>,
    Query(query): Query<DocQuery>,
) -> ApiResult<Json<serde_json::Value>> {
    get_doc(&api.state.shared_files(), &path, query).await
}

/// `PUT /v1/shared/documents/{path}`
pub async fn shared_put(
    State(api): State<Api>,
    Path(path): Path<String>,
    Json(request): Json<DocumentPutRequest>,
) -> ApiResult<Json<DocumentView>> {
    let files = api.state.shared_files();
    put_doc(&api, &files, &path, request).await
}

/// `POST /v1/shared/documents/{path}/restore`
pub async fn shared_restore(
    State(api): State<Api>,
    Path(path): Path<String>,
    Json(request): Json<DocumentRestoreRequest>,
) -> ApiResult<Json<DocumentView>> {
    let files = api.state.shared_files();
    restore_doc(&api, &files, &path, request).await
}

/// `POST /v1/shared/memory`
pub async fn shared_memory(
    State(api): State<Api>,
    Json(edit): Json<BotMemoryEdit>,
) -> ApiResult<Json<DocumentView>> {
    let files = api.state.shared_files();
    edit_lines(&api, &files, edit).await
}

#[derive(Debug, Default, Deserialize)]
pub struct MemoryChangesQuery {
    /// 逗号分开的 Run id：只要这几轮的回执。不给就是整个会话的。
    #[serde(default)]
    runs: Option<String>,
}

/// `GET /v1/sessions/{id}/memory-changes[?runs=a,b]`：这个会话每一轮的记忆回执；给了 `runs` 只回这几轮的。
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
        crate::app::memory::receipts::session_changes(&api.state, &id, runs.as_deref()).await?,
    ))
}
