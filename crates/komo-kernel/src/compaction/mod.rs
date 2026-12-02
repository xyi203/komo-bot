//! 在线上下文压缩的纯逻辑（移植自 SoL-Pi 的 Online Context Compact）。
//!
//! 只在上下文贴着窗口时把早先的上下文收成摘要（2026-10-16 起；之前还以 `update_plan`
//! 的计划步骤完成为边界，那个工具已经退役）。这里只有不碰 I/O 的部分：
//!
//! - [`economics`]：压或不压的决策；
//! - [`state`]：从事件日志折出一条 Run 的在线状态；
//! - [`cut`]：token 粗估。
//!
//! 切点与估价（entry 级）在 `durable::compaction`，摘要提示在 `komo-agent`，摘要请求由 runtime
//! 的 harness 发出。大结果换短视图（衰减，§8.3）同样是改写提示前缀，走同一个决策点、同一本缓存账。

pub mod cut;
pub mod economics;
pub mod state;

pub use cut::{IMAGE_TOKENS, estimate_tokens};
pub use economics::{
    CompactionDebt, CompactionDecision, CompactionEconomics, CompactionInput, CompactionReason,
    RequestHorizon, decide, effective_window, estimate_remaining_requests,
};
pub use state::{OnlineFold, OnlineState, online_state};

/// `[compaction] cache_ttl_secs` 的默认值。Anthropic `ephemeral` 默认 5 分钟、OpenAI 自动前缀
/// 缓存同量级；代理写 1 小时缓存时（如 magpie）要在配置里改成 3600，否则会在缓存还热时改写。
pub const PROMPT_CACHE_TTL: std::time::Duration = std::time::Duration::from_secs(300);
