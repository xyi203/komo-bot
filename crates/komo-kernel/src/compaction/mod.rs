//! 在线上下文压缩的纯逻辑（移植自 SoL-Pi 的 Online Context Compact）。
//!
//! 只在上下文贴着窗口、或 provider 报超长时把早先的上下文收成摘要（`docs/lean.md` §4.6）。
//! 这里只有不碰 I/O 的部分：
//!
//! - [`trigger`]：两个触发与决策记录；
//! - [`state`]：从事件日志折出一条 Run 的在线状态；
//! - [`cut`]：token 粗估。
//!
//! 切点与估价（entry 级）在 `durable::compaction`，摘要提示在 `komo-agent`，摘要请求由 runtime
//! 的 harness 发出。大结果换短视图（衰减，§8.3）同样是改写提示前缀，并入窗口保护：先衰减，不够再压。

pub mod cut;
pub mod state;
pub mod trigger;

pub use cut::{IMAGE_TOKENS, estimate_tokens};
pub use state::{OnlineFold, OnlineState, online_state};
pub use trigger::{
    CompactionDebt, CompactionDecision, CompactionReason, DEFAULT_WINDOW_RATIO, RequestHorizon,
    Trigger, threshold,
};
