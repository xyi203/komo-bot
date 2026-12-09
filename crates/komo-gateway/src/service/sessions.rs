//! 会话和任务的共享查询。

use futures_util::{StreamExt, TryStreamExt};
use komo_kernel::protocol::http::{
    SessionListQuery, SessionListResponse, SessionSearchQuery, SessionSearchResponse,
    TaskListQuery, TaskListResponse, TaskSummary,
};
use komo_kernel::types::item::ItemKind;

use super::durable::sessions::{SessionError, SessionPageCursor};
use super::error::OperationResult;
use super::state::GatewayState;

/// 会话列表并发读概览的上限。
const SUMMARY_READS: usize = 2;

/// 会话列表一页的上限：再大就按它给。
const MAX_PAGE: u32 = 500;

/// 概览只读当页，按列表次序返回。
pub(crate) async fn list(
    state: &GatewayState,
    query: SessionListQuery,
) -> OperationResult<SessionListResponse> {
    let core = state.core()?;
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
    let snapshot = state.snapshot();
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
    state: &GatewayState,
    query: SessionSearchQuery,
) -> OperationResult<SessionSearchResponse> {
    let core = state.core()?;
    let config = state.snapshot();
    let hits = core
        .search_sessions(
            &query.q,
            query.limit.map(|limit| limit as usize),
            &config.agent,
        )
        .await?;
    Ok(SessionSearchResponse { hits })
}

/// 列出任务并补上关联目标的标题。
pub(crate) async fn list_tasks(
    state: &GatewayState,
    query: TaskListQuery,
) -> OperationResult<TaskListResponse> {
    let core = state.core()?;
    let limit = match query.limit {
        Some(0) => return Err(SessionError::Invalid("limit 至少是 1".into()).into()),
        limit => limit.map(|limit| limit.min(MAX_PAGE) as usize),
    };
    let after = query
        .cursor
        .as_deref()
        .filter(|_| limit.is_some())
        .map(SessionPageCursor::decode)
        .transpose()?;
    if query
        .goal
        .as_ref()
        .is_some_and(|goal| goal.as_str().is_empty())
    {
        return Err(SessionError::Invalid("goal 不能是空的".into()).into());
    }
    let page = core
        .task_page_for_goal(query.all, query.goal.as_ref(), limit, after.as_ref())
        .await?;
    let mut tasks = page.tasks;
    fill_goal_titles(state, &mut tasks).await?;
    Ok(TaskListResponse {
        tasks,
        next_cursor: page.next.map(|next| next.encode()),
    })
}

/// 行里的目标只有 id；标题从目标清单补（含已结案的）。目标已不存在的保持只有 id。
pub(crate) async fn fill_goal_titles(
    state: &GatewayState,
    tasks: &mut [TaskSummary],
) -> Result<(), SessionError> {
    if tasks.iter().all(|task| task.goals.is_empty()) {
        return Ok(());
    }
    let titles: std::collections::HashMap<String, String> = state
        .items
        .list(Some(ItemKind::Goal), true)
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
