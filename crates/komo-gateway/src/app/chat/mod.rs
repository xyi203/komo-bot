//! 对话子系统（`docs/crate.md` §3–§5）：会话、树与分叉、提交受理、`!` 命令、
//! 提交订阅到事件帧的投影（`feed`）、介入与对话列表（`chats`）。
//!
//! 对外提供 [`Chats`] 门面（[`App::chats`]）；内部子模块收窄为 `pub(crate)`。

pub(crate) mod chats;
pub(crate) mod feed;
pub(crate) mod intervention_ops;
pub(crate) mod interventions;
pub(crate) mod session_ops;
pub(crate) mod sessions;
pub(crate) mod submit;

use std::sync::Arc;

use komo_kernel::protocol::http::{
    InterventionAnswerResponse, InterventionListQuery, InterventionSummary, InterventionVerdict,
    SessionListQuery, SessionListResponse, SessionSearchQuery, SessionSearchResponse,
};
use komo_kernel::traits::GatewayError;

use crate::app::App;
use crate::service::error::OperationResult;

pub use sessions::SessionError;

/// 对话子系统的操作门面。
pub struct Chats<'a> {
    app: &'a App,
}

impl<'a> Chats<'a> {
    pub fn new(app: &'a App) -> Self {
        Self { app }
    }

    /// 会话列表（含分页与概览）。
    pub async fn list_sessions(
        &self,
        query: SessionListQuery,
    ) -> OperationResult<SessionListResponse> {
        session_ops::list(self.app, query).await
    }

    /// 会话标题和正文的跨会话搜索。
    pub async fn search_sessions(
        &self,
        query: SessionSearchQuery,
    ) -> OperationResult<SessionSearchResponse> {
        session_ops::search(self.app, query).await
    }

    /// 待处理介入清单（faulted 任务）。
    pub async fn interventions(
        &self,
        query: &InterventionListQuery,
    ) -> Result<Vec<InterventionSummary>, GatewayError> {
        self.app.interventions(query).await
    }

    /// 答复一条介入。
    pub async fn answer_intervention(
        &self,
        handle: &str,
        verdict: InterventionVerdict,
    ) -> Result<InterventionAnswerResponse, GatewayError> {
        self.app.answer_intervention(handle, verdict).await
    }

    /// 一次 reconcile（检查 blob 引用、推进 closing、清理已 purged 目录）。
    pub async fn reconcile(
        app: &Arc<App>,
    ) -> Result<sessions::lifecycle::ReconcileReport, SessionError> {
        sessions::lifecycle::reconcile(app).await
    }

    /// 永久清除一个已 `deleted` 的会话。
    pub async fn purge_session(
        app: &Arc<App>,
        id: &str,
    ) -> Result<
        Result<sessions::lifecycle::Purged, Vec<komo_kernel::protocol::http::PurgeBlocker>>,
        SessionError,
    > {
        sessions::lifecycle::purge(app, id).await
    }
}

impl App {
    /// 对话子系统的门面（`docs/crate.md` §4.2）。
    pub fn chats(&self) -> Chats<'_> {
        Chats::new(self)
    }
}
