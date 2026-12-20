//! 动态与用量只读聚合视图（`docs/crate.md` §3–§5、`docs/architecture-review.md` §六）：
//! 不拥有任何业务状态，不做写操作，也不重新定义业务归属。
//!
//! | 文件 | 做什么 |
//! |---|---|
//! | `overview` | 动态页聚合（`GET /v1/activity`）与 Worker 直查详情（`GET /v1/workers/{id}`） |
//! | `usage_report` | 用量聚合（`GET /v1/usage`）与 `UsageCache` |
//! | `read_cache` | 按 conversation 的不可变读缓存（供 `usage_report` 与 `sessions::search` 共用） |

pub(crate) mod overview;
pub(crate) mod read_cache;
pub(crate) mod usage_report;

use komo_kernel::protocol::http::{
    ActivityQuery, ActivityResponse, UsageReport, WorkerDetailResponse,
};

use crate::app::App;
use crate::service::error::OperationResult;

/// 动态与用量的只读查询门面（`docs/crate.md` §4.2）。
pub(crate) struct Activity<'a> {
    app: &'a App,
}

impl<'a> Activity<'a> {
    pub(crate) fn new(app: &'a App) -> Self {
        Self { app }
    }

    /// `GET /v1/activity`：只读动态聚合视图。
    pub(crate) async fn overview(&self, query: ActivityQuery) -> OperationResult<ActivityResponse> {
        overview::overview(self.app, query).await
    }

    /// `GET /v1/workers/{id}`：按 session ID 或短号直查单个 dispatched worker。
    pub(crate) async fn worker_detail(&self, id: &str) -> OperationResult<WorkerDetailResponse> {
        overview::worker_detail(self.app, id).await
    }

    /// `GET /v1/usage`：最近 `days` 天（含今天，用户时区）的用量聚合；`bot` 是已解析的 bot id。
    pub(crate) async fn usage_report(
        &self,
        bot: Option<&str>,
        days: u32,
    ) -> Result<UsageReport, String> {
        usage_report::report(self.app, bot, days).await
    }
}

impl App {
    /// 动态与用量只读聚合视图的门面（`docs/crate.md` §4.2）。
    pub(crate) fn activity(&self) -> Activity<'_> {
        Activity::new(self)
    }
}
