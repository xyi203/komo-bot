//! "改完配置立刻重载"的接缝。
//!
//! 重载要重建 LLM、MCP、skills、主动看看的作业（`crate::reload`），而这些都在装配层；改配置的业务
//! （`bot`、`automation`）在它的下面，不能反过来依赖它。它们持有这个 trait，装配层用 `App::reloader` 接上。

use async_trait::async_trait;
use komo_kernel::protocol::http::ConfigReloadResponse;

use crate::error::OperationResult;

#[async_trait]
pub trait ConfigReload: Send + Sync {
    /// 重新解析、校验并装上配置；校验不过时旧配置原样保留，错误交回调用方。
    async fn reload(&self) -> OperationResult<ConfigReloadResponse>;
}
