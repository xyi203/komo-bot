//! 对话（`docs/redesign.md` §0 P1 / P13 / P14 / P18）：新主页对话列的服务端。
//!
//! 一段"对话"就是一个会话：**主对话**是默认 Agent 的 `kind = main` 会话，**支线对话**是用户自己开的
//! `kind = normal` 会话（`POST /v1/sessions`，`source = web`）。存量的渠道 / 群会话
//! （`source` 以 `chat:` 开头）不是对话：不进列表，停住的运行也不往里投。
//!
//! - [`list`]：`GET /v1/chats` 的行（标题、最后一句话、时间、在等你、在跑）与排序；
//! - [`say`]：往对话里投一句话的原语（不起 Run，进下一轮上下文，同一个关联键只投一次）；
//! - [`react`]：给一条消息点表情，bot 下一轮读得到；
//! - [`attention`]：停住的运行（介入）在它所在的对话里开口，以及 `komo` 工具的 `intervention.*`。
//!
//! 这一层只读已有的会话、介入与 entry，不新增存储；唯一新写的是 `say` 落下的那条 entry 与会话行的
//! `last_message_at`。

pub mod attention;
pub mod bots;
#[cfg(test)]
mod chats_tests;
pub mod list;
mod react;
pub mod say;

use std::collections::HashMap;

use crate::item_manager::ItemFailure;
use komo_kernel::durable::{SessionKind, SessionLifecycle, SessionRecord};
use komo_kernel::protocol::http::ChatGoal;
use komo_kernel::traits::RepoError;
use komo_kernel::types::ids::ItemId;

use super::sessions::SessionError;
use crate::durable::DurableCore;

/// 来源是渠道 / 群（`chat:{peer}`）的存量会话：不是对话。
pub fn is_channel_session(record: &SessionRecord) -> bool {
    record
        .source
        .as_deref()
        .is_some_and(|source| source.starts_with("chat:"))
}

/// 用户开的支线对话的来源（`POST /v1/sessions`）。
pub const WEB_SOURCE: &str = "web";

/// 一个会话上出现的话该落在哪段对话。
#[derive(Debug, Clone, PartialEq)]
pub enum Route {
    /// 这个会话本身（或沿 `parent_session` 往上找到的那个）就是一段活着的对话。
    Chat(Box<SessionRecord>),
    /// 默认 Agent 的主对话。
    Main,
}

/// 定时触发的会话（`kind = cron`）是哪个定时跑出来的：建会话时写的来源 `cron:{job id}`
/// （`background::cron::new_session`）。不是定时会话、或来源写得不对是 `None`。
///
/// 注意这是 **job id，不是 Item id**：slim 之前定时就挂在目标上、job id 等于目标 id；现在定时是独立的
/// automation，关联的 Item 在 `job.item`，要用 [`DurableCore::cron_item`] 去读。
pub fn cron_job_of(session: &SessionRecord) -> Option<&str> {
    if session.kind != SessionKind::Cron {
        return None;
    }
    session
        .source
        .as_deref()?
        .strip_prefix("cron:")
        .filter(|id| !id.is_empty())
}

/// 一个任务会话往上最多找几层父会话（防环；正常只有一两层）。
const MAX_HOPS: usize = 8;

impl DurableCore {
    /// `record` 上的话落在哪段对话（P14）：
    ///
    /// - 主对话、支线对话：自己；
    /// - 任务会话：沿 `parent_session` 往上找到第一个非任务会话，再按它的种类定；
    /// - 定时触发的会话：[`cron_route`]；
    /// - 渠道 / 群的存量会话、已经不收输入的会话：主对话（它们不是列表里的对话）。
    pub async fn route_of(&self, record: &SessionRecord) -> Result<Route, SessionError> {
        let mut current = record.clone();
        for _ in 0..MAX_HOPS {
            let alive = current.lifecycle == SessionLifecycle::Active;
            match current.kind {
                SessionKind::Main | SessionKind::Normal => {
                    return Ok(if alive && !is_channel_session(&current) {
                        Route::Chat(Box::new(current))
                    } else {
                        Route::Main
                    });
                }
                SessionKind::Cron => return self.cron_route(&current).await,
                SessionKind::Task => {
                    let Some(parent) = current.parent_session.as_deref() else {
                        return Ok(Route::Main);
                    };
                    match self.storage.session(parent).await? {
                        Some(parent) => current = parent,
                        None => return Ok(Route::Main),
                    }
                }
            }
        }
        Ok(Route::Main)
    }

    /// 定时触发的会话的结果与提问投到哪（P16、P22）：它的目标绑定了一段**活着的**支线就是那段支线，
    /// 否则（没绑定、支线已归档 / 删除、目标读不到）这个定时所属 bot 的主对话。
    pub async fn cron_route(&self, cron_session: &SessionRecord) -> Result<Route, SessionError> {
        if let Some(goal) = self.cron_item(cron_session).await
            && let Some(chat) = self.bound_chat(&goal).await?
        {
            return Ok(Route::Chat(Box::new(chat)));
        }
        let (Some(base), Some(agent)) = (self.base(), cron_session.agent.as_deref()) else {
            return Ok(Route::Main);
        };
        let config = base.snapshot();
        // `Route::Main` 是默认 bot 的主对话；已经删掉的 bot 也落到那里。
        if agent == config.agent.default_bot || config.agent.get(agent).is_none() {
            return Ok(Route::Main);
        }
        Ok(Route::Chat(Box::new(self.main_session(agent).await?.0)))
    }

    /// 定时触发的会话关联的 Item（`cron:{job id}` → 那个定时的 `item`）。这也是「定时触发的运行带着 Item
    /// 的键」的那个键：任务清单按它认出这条运行（`sessions::task_list`），结果按它投到 Item 绑定的支线。
    /// 不是定时会话、定时已经删了、没关联 Item、没装配 Gateway 都是 `None`。
    pub async fn cron_item(&self, session: &SessionRecord) -> Option<String> {
        let job = cron_job_of(session)?;
        let base = self.base()?;
        let job = base
            .cron
            .get(&komo_kernel::types::ids::CronJobId::from_raw(job))
            .await
            .ok()
            .flatten()?;
        job.item.map(|item| item.to_string())
    }

    /// 目标绑定的支线对话的会话行；没绑定、或那段会话已不是活着的支线（归档 / 删除 / 清除）是 `None`
    /// ——**读取时视为未绑定**，不去改目标上记的 id（重新绑定时会被新的覆盖）。
    pub async fn bound_chat(&self, goal: &str) -> Result<Option<SessionRecord>, SessionError> {
        let Some(base) = self.base() else {
            return Ok(None);
        };
        let session = match base.items.chat_of(&ItemId::from_raw(goal)).await {
            Ok(Some(session)) => session,
            Ok(None) | Err(ItemFailure::Repo(RepoError::NotFound { .. })) => return Ok(None),
            Err(error) => return Err(SessionError::Internal(error.to_string())),
        };
        let Some(record) = self.storage.session(&session).await? else {
            return Ok(None);
        };
        let alive = record.lifecycle == SessionLifecycle::Active
            && record.kind == SessionKind::Normal
            && !is_channel_session(&record);
        Ok(alive.then_some(record))
    }

    /// 绑了目标的支线：会话 id → 目标（`GET /v1/chats` 给每段支线画小旗用）。目标读不到的跳过。
    pub(super) async fn bound_goals(&self) -> Result<HashMap<String, ChatGoal>, SessionError> {
        let Some(base) = self.base() else {
            return Ok(HashMap::new());
        };
        let pairs = base
            .items
            .chats()
            .await
            .map_err(|error| SessionError::Internal(error.to_string()))?;
        let mut out = HashMap::new();
        for (id, session) in pairs {
            if let Ok(item) = base.items.get(&id).await {
                out.insert(
                    session,
                    ChatGoal {
                        id,
                        title: item.title,
                    },
                );
            }
        }
        Ok(out)
    }

    /// 默认 bot 的 UUID（配置里的 `default_bot`）；Gateway 还没接上（只有测试里的裸核心）是 `None`。
    pub(super) fn default_agent(&self) -> Option<String> {
        self.base()
            .map(|base| base.snapshot().agent.default_bot.clone())
    }

    /// 把 [`Route`] 解成要落话的那段对话的会话行（主对话没有就建，同 `/v1/home-session`）。
    pub async fn resolve_route(&self, route: Route) -> Result<SessionRecord, SessionError> {
        match route {
            Route::Chat(record) => Ok(*record),
            Route::Main => {
                let agent = self.default_agent().ok_or_else(|| {
                    SessionError::Internal("Gateway 还没就绪，找不到主对话".into())
                })?;
                Ok(self.main_session(&agent).await?.0)
            }
        }
    }
}
