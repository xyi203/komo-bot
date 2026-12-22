//! bot 文档与共享文档的读写、修订、恢复与行编辑（`docs/memory-redesign.md` §10）。
//! 网页上改的都算用户改的；改 bot 的 `SOUL.md` 时在其主会话放一行回执。

use komo_kernel::protocol::http::{
    BotMemoryEdit, DocumentListResponse, DocumentPutRequest, DocumentRestoreRequest,
    DocumentRevisionView, DocumentRevisionsResponse, DocumentSummary, DocumentView, ErrorCode,
};
use komo_kernel::types::bot_doc::{BotDoc, DocAuthor, DocChange, DocRevision};

use super::Bots;
use super::bots;
use crate::automation::tidy_up;
use crate::bot_files::{BotFiles, DocError, LineOp, MEMORY, SOUL};
use crate::error::{OperationError, OperationResult};
use crate::secrets::looks_like_secret;

const REVISIONS_LIMIT: usize = 100;

/// 文档归属：某个 bot，还是共享记忆（「关于用户」）。
#[derive(Debug, Clone, Copy)]
pub enum DocTarget<'a> {
    Bot(&'a str),
    Shared,
}

fn resolve_files(bots: &Bots, target: DocTarget<'_>) -> OperationResult<BotFiles> {
    match target {
        DocTarget::Bot(id) => {
            bots::profile_of(bots, id)?;
            Ok(bots.base.bot_files(id))
        }
        DocTarget::Shared => Ok(bots.base.shared_files()),
    }
}

fn failure(error: DocError) -> OperationError {
    match error {
        DocError::Empty => OperationError::invalid("内容是空的"),
        DocError::Conflict => OperationError::new(
            ErrorCode::Conflict,
            "它刚被改过（可能是 bot 自己改的）：看一下最新的再存",
        ),
        DocError::NotFound(..) | DocError::Ambiguous(..) => OperationError::new(
            ErrorCode::Conflict,
            "MEMORY.md 里已经没有这一行了（可能刚被 bot 自己改过）：刷新再改",
        ),
        DocError::Invalid(message) => OperationError::invalid(message),
        DocError::Io(message) => {
            OperationError::new(ErrorCode::Internal, format!("读写文档失败：{message}"))
        }
    }
}

fn owner(reason: impl Into<String>) -> DocChange {
    DocChange::new(DocAuthor::Owner, reason)
}

fn refuse_secret(text: &str) -> OperationResult<()> {
    if looks_like_secret(text) {
        return Err(OperationError::invalid(
            "像是有密钥或令牌，不写：去掉后再存",
        ));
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

pub(crate) fn list_docs(
    bots: &Bots,
    target: DocTarget<'_>,
) -> OperationResult<DocumentListResponse> {
    let files = resolve_files(bots, target)?;
    Ok(DocumentListResponse {
        documents: files.documents().iter().map(summary).collect(),
    })
}

pub(crate) async fn get_doc(
    bots: &Bots,
    target: DocTarget<'_>,
    path: &str,
    revision: Option<u32>,
) -> OperationResult<serde_json::Value> {
    let files = resolve_files(bots, target)?;
    let value = if let Some(path) = path.strip_suffix("/revisions") {
        let revisions = files
            .repo()
            .revisions(&files.key(path), REVISIONS_LIMIT)
            .await
            .map_err(|error| failure(error.into()))?;
        serde_json::to_value(DocumentRevisionsResponse {
            revisions: revisions.into_iter().map(revision_view).collect(),
        })
    } else if let Some(revision) = revision {
        let found = files
            .repo()
            .revision(&files.key(path), revision)
            .await
            .map_err(|error| failure(error.into()))?
            .ok_or_else(|| OperationError::not_found(format!("{path} 第 {revision} 版")))?;
        serde_json::to_value(DocumentView {
            path: path.to_owned(),
            content: found.content,
            revision: found.revision,
            updated_at: Some(found.created_at.to_string()),
            limit: None,
        })
    } else {
        serde_json::to_value(view(&files, path))
    };
    value.map_err(|error| OperationError::new(ErrorCode::Internal, error.to_string()))
}

pub(crate) async fn put_doc(
    bots: &Bots,
    target: DocTarget<'_>,
    path: &str,
    request: DocumentPutRequest,
) -> OperationResult<DocumentView> {
    let files = resolve_files(bots, target)?;
    let is_bot_soul = matches!(target, DocTarget::Bot(_)) && path.trim_start_matches('/') == SOUL;
    let from = if is_bot_soul { files.revision(SOUL) } else { 0 };
    refuse_secret(&request.text)?;
    files
        .write_document(
            path,
            &request.text,
            request.expected,
            owner(format!("用户改 {path}")),
            bots.base.clock.now(),
        )
        .await
        .map_err(failure)?;
    let result = view(&files, path.trim_start_matches('/'));
    if is_bot_soul && result.revision != from {
        crate::memory::receipts::say_soul_changed(
            &bots.memories,
            files.bot(),
            crate::memory::receipts::SoulEditVia::Web,
            from,
            result.revision,
        )
        .await;
    }
    Ok(result)
}

pub(crate) async fn restore_doc(
    bots: &Bots,
    target: DocTarget<'_>,
    path: &str,
    request: DocumentRestoreRequest,
) -> OperationResult<DocumentView> {
    let files = resolve_files(bots, target)?;
    let Some(path) = path.strip_suffix("/restore") else {
        return Err(OperationError::not_found(path));
    };
    files
        .restore(
            path,
            request.revision,
            request.expected,
            owner(format!("恢复第 {} 版", request.revision)),
            bots.base.clock.now(),
        )
        .await
        .map_err(failure)?;
    Ok(view(&files, path))
}

pub(crate) async fn edit_memory(
    bots: &Bots,
    target: DocTarget<'_>,
    edit: BotMemoryEdit,
) -> OperationResult<DocumentView> {
    let files = resolve_files(bots, target)?;
    let date = tidy_up::today(&bots.automations);
    let now = bots.base.clock.now();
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
    Ok(view(&files, MEMORY))
}
