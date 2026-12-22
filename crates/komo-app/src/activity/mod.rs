//! 动态与用量只读聚合视图（`docs/crate.md` §3–§5、`docs/architecture-review.md` §六）：
//! 不拥有任何业务状态，不做写操作，也不重新定义业务归属。
//!
//! | 文件 | 做什么 |
//! |---|---|
//! | `overview` | 动态页聚合（`GET /v1/activity`）与 Worker 直查详情（`GET /v1/workers/{id}`） |
//! | `usage_report` | 用量聚合（`GET /v1/usage`）与 `UsageCache` |

pub(crate) mod overview;
pub mod usage_report;
#[cfg(test)]
mod usage_report_tests;

use std::sync::Arc;

use komo_kernel::protocol::http::{
    ActivityQuery, ActivityResponse, UsageReport, WorkerDetailResponse,
};

use crate::base::Base;
use crate::chat::Chats;
use crate::error::OperationResult;
use crate::item::Items;

/// 动态与用量的只读查询门面（`docs/crate.md` §4.2）。
pub struct Activity {
    pub(crate) base: Arc<Base>,
    pub(crate) chats: Arc<Chats>,
    pub(crate) items: Arc<Items>,
    /// `GET /v1/usage` 的读缓存：写了 entry 的 conversation 随提交作废。
    pub usage: Arc<usage_report::UsageCache>,
}

impl Activity {
    pub fn new(
        base: Arc<Base>,
        chats: Arc<Chats>,
        items: Arc<Items>,
        usage: Arc<usage_report::UsageCache>,
    ) -> Self {
        Self {
            base,
            chats,
            items,
            usage,
        }
    }

    /// `GET /v1/activity`：只读动态聚合视图。
    pub async fn overview(&self, query: ActivityQuery) -> OperationResult<ActivityResponse> {
        overview::overview(self, query).await
    }

    /// `GET /v1/workers/{id}`：按 session ID 或短号直查单个 dispatched worker。
    pub async fn worker_detail(&self, id: &str) -> OperationResult<WorkerDetailResponse> {
        overview::worker_detail(self, id).await
    }

    /// `GET /v1/usage`：最近 `days` 天（含今天，用户时区）的用量聚合；`bot` 是已解析的 bot id。
    pub async fn usage_report(&self, bot: Option<&str>, days: u32) -> Result<UsageReport, String> {
        usage_report::report(self, bot, days).await
    }
}
