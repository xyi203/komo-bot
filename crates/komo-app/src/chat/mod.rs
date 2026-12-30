//! 对话子系统（`docs/crate.md` §3–§5）：会话、树与分叉、提交受理、`!` 命令、
//! 提交订阅到事件帧的投影（`feed`）、介入与对话列表（`chats`）。
//!
//! 对外提供 [`Chats`]（`App::chats()`）；内部子模块收窄为 `pub(crate)`。对话层自己的内存状态
//! （faulted 索引、`!` 命令表、feed 最近事件、会话搜索缓存）在 [`ChatState`]，由 `App::assemble` 造、放在
//! `Chats::state`，不再挂在 `DurableCore` 上。本层只依赖 [`Base`]，不认识 `App`。

pub mod agent_env;
pub mod chats;
pub mod feed;
pub(crate) mod interventions;
pub(crate) mod session_ops;
pub mod sessions;
mod state;
pub mod submit;
pub mod watch;
#[cfg(test)]
mod watch_tests;

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, RwLock};

use komo_kernel::protocol::http::{
    InterventionAnswerResponse, InterventionListQuery, InterventionSummary, InterventionVerdict,
    SessionListQuery, SessionListResponse, SessionSearchQuery, SessionSearchResponse,
};
use komo_kernel::traits::GatewayError;
use komo_kernel::types::ids::RunId;
use komo_tools::executor::ToolExecutor;

use crate::agent::skills::SkillRegistry;
use crate::base::Base;
use crate::error::OperationResult;

pub use sessions::SessionError;
pub use state::ChatState;

/// 对话子系统：门面方法 + 本层的内存状态与执行环境（技能注册表、工具目录、上下文窗口缓存、看客表）。
pub struct Chats {
    pub(crate) base: Arc<Base>,
    /// 对话层的内存状态（faulted 索引、`!` 命令表、feed 最近事件、会话搜索缓存）。
    pub state: Arc<ChatState>,
    /// §5.6 那份**活的** skill 注册表。
    ///
    /// 存的是注册表而不是渲染好的那一段文本：文本按用途现渲染（系统提示一处、`skill://`
    /// 的挂载点一处），**事实只有这一份**。注册表每次查询重扫目录（§5.6），所以"人改了
    /// SKILL.md"不必重启。
    pub skills: Arc<RwLock<SkillRegistry>>,
    /// provider 报的上下文窗口（配置没写 `context_window` 的模型）。
    pub windows: agent_env::windows::WindowCache,
    /// 工具目录本身：MCP 工具的挂上 / 撤下与工具名清单都经它。
    pub tool_executor: Arc<ToolExecutor>,
    /// 首轮跑完后用记忆模型起会话标题。注入模型后端的测试里关着。
    pub(crate) auto_title: bool,
    /// 正在被人看着的 Run。
    ///
    /// **一个 Run 只有一个看的人**：Cron 的看客与交互的看客都登记在这里。
    watching: Mutex<BTreeSet<RunId>>,
}

impl Chats {
    pub fn new(
        base: Arc<Base>,
        state: Arc<ChatState>,
        skills: Arc<RwLock<SkillRegistry>>,
        tool_executor: Arc<ToolExecutor>,
        auto_title: bool,
    ) -> Self {
        Self {
            base,
            state,
            skills,
            windows: agent_env::windows::WindowCache::default(),
            tool_executor,
            auto_title,
            watching: Mutex::new(BTreeSet::new()),
        }
    }

    /// 开始盯这个 Run。答 `false` = 已经有人在看了，别再起一个。
    pub fn start_watching(&self, run: &RunId) -> bool {
        self.watching.lock().expect("看客表").insert(run.clone())
    }

    pub fn stop_watching(&self, run: &RunId) {
        self.watching.lock().expect("看客表").remove(run);
    }

    /// 会话列表（含分页与概览）。
    pub async fn list_sessions(
        &self,
        query: SessionListQuery,
    ) -> OperationResult<SessionListResponse> {
        session_ops::list(self, query).await
    }

    /// 会话标题和正文的跨会话搜索。
    pub async fn search_sessions(
        &self,
        query: SessionSearchQuery,
    ) -> OperationResult<SessionSearchResponse> {
        session_ops::search(self, query).await
    }

    /// 一次对话的原文，一页（[`DurableCore::read_session`]）。
    pub async fn read_session(
        &self,
        id: &str,
        query: Option<&str>,
        from: Option<usize>,
    ) -> OperationResult<String> {
        let agents = &self.base.snapshot().agent;
        let core = self.base.core()?;
        Ok(core
            .read_session(&self.state.search, id, query, from, agents)
            .await?)
    }

    /// 待处理清单（§7.5）：faulted 的任务。
    pub async fn interventions(
        &self,
        query: &InterventionListQuery,
    ) -> Result<Vec<InterventionSummary>, GatewayError> {
        self.base
            .durable
            .interventions(&self.state.faults, query)
            .await
            .map_err(|error| GatewayError::Internal(error.to_string()))
    }

    /// 答复一条 Intervention（§7.5）。**结论与种类不符**是一句明确的失败
    /// （[`GatewayError::InvalidRequest`]，HTTP 那一层映射成 422），**已经答过**则回原结论、
    /// 不报错（§11.3）。
    pub async fn answer_intervention(
        &self,
        handle: &str,
        verdict: InterventionVerdict,
    ) -> Result<InterventionAnswerResponse, GatewayError> {
        self.base
            .durable
            .answer_intervention(&self.state.faults, handle, verdict)
            .await
    }

    /// 永久清除一个已 `deleted` 的会话。
    pub async fn purge_session(
        self: &Arc<Self>,
        id: &str,
    ) -> Result<
        Result<sessions::lifecycle::Purged, Vec<komo_kernel::protocol::http::PurgeBlocker>>,
        SessionError,
    > {
        sessions::lifecycle::purge(self, id).await
    }
}
