//! 会话和任务的共享查询。

use futures_util::{StreamExt, TryStreamExt};
use komo_kernel::protocol::http::{
    SessionListQuery, SessionListResponse, SessionSearchQuery, SessionSearchResponse, TaskSummary,
};

use super::sessions::{SessionError, SessionPageCursor};
use crate::chat::Chats;
use crate::error::OperationResult;

/// 会话列表并发读概览的上限。
const SUMMARY_READS: usize = 2;

/// 会话列表一页的上限：再大就按它给。
const MAX_PAGE: u32 = 500;

/// 概览只读当页，按列表次序返回。
pub(crate) async fn list(
    chats: &Chats,
    query: SessionListQuery,
) -> OperationResult<SessionListResponse> {
    let core = chats.base.core()?;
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
    let snapshot = chats.base.snapshot();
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
    chats: &Chats,
    query: SessionSearchQuery,
) -> OperationResult<SessionSearchResponse> {
    let core = chats.base.core()?;
    let config = chats.base.snapshot();
    let hits = core
        .search_sessions(
            &chats.state.search,
            &query.q,
            query.limit.map(|limit| limit as usize),
            &config.agent,
        )
        .await?;
    Ok(SessionSearchResponse { hits })
}

/// 行里的目标只有 id；标题从目标清单补（含已结案的）。目标已不存在的保持只有 id。
pub(crate) async fn fill_goal_titles(
    chats: &Chats,
    tasks: &mut [TaskSummary],
) -> Result<(), SessionError> {
    if tasks.iter().all(|task| task.goals.is_empty()) {
        return Ok(());
    }
    let titles: std::collections::HashMap<String, String> = chats
        .base
        .items
        .list(true)
        .await
        .map_err(|error| SessionError::Internal(format!("读不了目标清单：{error}")))?
        .into_iter()
        .map(|item| (item.id.as_str().to_owned(), item.title))
        .collect();
    for goal in tasks.iter_mut().flat_map(|task| task.goals.iter_mut()) {
        goal.title = titles.get(goal.id.as_str()).cloned();
    }
    Ok(())
}
