//! `GET /v1/tasks`：任务清单（`docs/tasks.md` §3.3）。只读投影，把会话翻成面向人的任务行；
//! 哪些会话算任务、状态怎么读出来见 `service::durable::sessions::task_list`。
//!
//! 参数同会话列表：`?all` 带上已归档的；`limit` / `cursor` 分页，不带 `limit` 就是全部。
//! `?goal=<目标 id>` 只要带着这个目标的键的任务（分页规则不变）。
//!
//! `POST /v1/tasks/{id}/stop`：操作者停下一个任务（`DurableCore::stop_task`，`komo task stop`）。

use axum::extract::{Path, Query, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use komo_kernel::protocol::http::{
    CommandReply, TaskListQuery, TaskListResponse, TaskSummary, WorkerSendRequest,
    WorkerStartRequest, WorkerStatusQuery,
};
use komo_kernel::types::ids::MatterId;

use super::sessions::flag;
use crate::http::Api;
use crate::http::error::ApiResult;
use crate::service::durable::sessions::SessionError;
use crate::service::sessions;

pub fn routes() -> Router<Api> {
    Router::new()
        .route("/v1/tasks", get(list).post(start))
        .route("/v1/tasks/{id}", get(status))
        .route("/v1/tasks/{id}/inputs", post(send))
        .route("/v1/tasks/{id}/stop", post(stop))
}

/// 分页（同会话列表）加目标过滤；`all` 走 [`flag`]。
#[derive(serde::Deserialize)]
struct TaskPaging {
    limit: Option<u32>,
    cursor: Option<String>,
    goal: Option<MatterId>,
}

async fn list(
    State(api): State<Api>,
    uri: axum::http::Uri,
    Query(paging): Query<TaskPaging>,
) -> ApiResult<Json<TaskListResponse>> {
    let query = TaskListQuery {
        all: flag(uri.query().unwrap_or_default(), "all"),
        limit: paging.limit,
        cursor: paging.cursor,
        goal: paging.goal,
    };
    Ok(Json(sessions::list_tasks(&api.state, query).await?))
}

/// 停下一个任务：`id` 是任务行的会话 id 或短号（`k3x9qa` / `#k3x9qa`）。撤回排队的输入、停掉名下的
/// 监听、取消当前一轮，之后晚到的监听事件不再起轮次（[`DurableCore::stop_task`]）。幂等：已停的
/// 再停一次照样答 200。答停下之后的任务行。
///
/// [`DurableCore::stop_task`]: crate::service::durable::DurableCore::stop_task
async fn stop(State(api): State<Api>, Path(id): Path<String>) -> ApiResult<Json<TaskSummary>> {
    let core = api.state.core()?;
    let find = || async {
        let wanted = id.trim().trim_start_matches('#').to_ascii_lowercase();
        let tasks = core.task_page_for_goal(true, None, None, None).await?.tasks;
        Ok::<_, SessionError>(
            tasks
                .into_iter()
                .find(|task| task.session.as_str() == id || task.handle == wanted),
        )
    };
    let Some(task) = find().await? else {
        return Err(SessionError::NotFound(format!("任务 {id}")).into());
    };
    let session = core.session(task.session.as_str()).await?;
    core.stop_task(session.root_conversation).await?;
    let mut tasks: Vec<TaskSummary> = find().await?.into_iter().collect();
    sessions::fill_goal_titles(&api.state, &mut tasks).await?;
    tasks
        .pop()
        .map(Json)
        .ok_or_else(|| SessionError::NotFound(format!("任务 {id}")).into())
}

/// `POST /v1/tasks`：Run 里的命令行派一个 worker（`komo worker start`）。
async fn start(
    State(api): State<Api>,
    Json(request): Json<WorkerStartRequest>,
) -> ApiResult<Json<CommandReply>> {
    Ok(Json(
        super::orchestrate::worker_start(&api.state, request).await?,
    ))
}

/// `POST /v1/tasks/{id}/inputs`：给自己派出去的 worker 再说一句（`komo worker send`）。
async fn send(
    State(api): State<Api>,
    Path(id): Path<String>,
    Json(request): Json<WorkerSendRequest>,
) -> ApiResult<Json<CommandReply>> {
    Ok(Json(
        super::orchestrate::worker_send(&api.state, &id, request).await?,
    ))
}

/// `GET /v1/tasks/{id}`：一个 worker 此刻在做什么（`komo worker status`）；带 `session` 只认自己派出去的。
async fn status(
    State(api): State<Api>,
    Path(id): Path<String>,
    Query(query): Query<WorkerStatusQuery>,
) -> ApiResult<Json<CommandReply>> {
    Ok(Json(
        super::orchestrate::worker_status(&api.state, &id, query.session.as_ref()).await?,
    ))
}
