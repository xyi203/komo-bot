//! 会话和任务的共享查询。

use futures_util::{StreamExt, TryStreamExt};
use komo_kernel::protocol::http::{
    SessionListQuery, SessionListResponse, SessionSearchQuery, SessionSearchResponse,
};

use super::sessions::{SessionError, SessionPageCursor};
use crate::app::App;
use crate::service::error::OperationResult;

pub(crate) use crate::app::worker::fill_goal_titles;

/// 会话列表并发读概览的上限。
const SUMMARY_READS: usize = 2;

/// 会话列表一页的上限：再大就按它给。
const MAX_PAGE: u32 = 500;

/// 概览只读当页，按列表次序返回。
pub(crate) async fn list(
    app: &App,
    query: SessionListQuery,
) -> OperationResult<SessionListResponse> {
    let core = app.core()?;
    let (records, next_cursor) = match query.limit {
        None => (core.list_sessions(query.all).await?, None),
        Some(0) => return Err(SessionError::Invalid("limit 至少是 1".into()).into()),
        Some(limit) => {
            let after = query
                .cursor
                .as_deref()
                .map(SessionPageCursor::decode)
                .transpose()?;
            let page = core
                .list_sessions_page(query.all, limit.min(MAX_PAGE) as usize, after.as_ref())
                .await?;
            (page.records, page.next.map(|next| next.encode()))
        }
    };
    // 看不见的后台会话（定时运行、主动看看、watchdog）不进列表：在运行记录里看（`/v1/run-records`）。
    let records: Vec<_> = records
        .into_iter()
        .filter(|record| !record.hidden)
        .collect();
    // 每条概览是几次点查（live / inbox / 末条 entry）：有界并发、保持次序。上限取读连接池
    // （`TursoStorage` 4 条）的一半，与 feed 补读同一个口径，给提交线留出空连接。
    let snapshot = app.snapshot();
    let sessions = futures_util::stream::iter(records)
        .map(|record| {
            let core = core.clone();
            let snapshot = snapshot.clone();
            async move { core.session_summary_with(&record, Some(&snapshot)).await }
        })
        .buffered(SUMMARY_READS)
        .try_collect()
        .await?;
    Ok(SessionListResponse {
        sessions,
        next_cursor,
    })
}

/// 会话标题和正文的跨会话搜索。
pub(crate) async fn search(
    app: &App,
    query: SessionSearchQuery,
) -> OperationResult<SessionSearchResponse> {
    let core = app.core()?;
    let config = app.snapshot();
    let hits = core
        .search_sessions(
            &query.q,
            query.limit.map(|limit| limit as usize),
            &config.agent,
        )
        .await?;
    Ok(SessionSearchResponse { hits })
}
