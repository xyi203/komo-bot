//! 经 HTTP 才测得到的行为（依赖 `TestGateway` / `Gw` 的 HTTP 客户端）：状态码、JSON 形状、鉴权，
//! 以及 `lifecycle` / `run` / `runtime` 这几组端到端用例。
//!
//! 测 app 行为本身的用例（钩子、Item、对话列表、自动化、用量、会话搜索、feed、标题、空闲压缩）
//! 已迁回 `komo-app`，各放在被测模块旁（`*_tests.rs`），用 `komo_app::test_support::harness`
//! 不经 HTTP 起一台真 app；`komo-app` 不依赖 HTTP / `axum` / `komo-gateway`。
//! 这里的 `feed_http_tests` / `session_search_http_tests` / `usage_http_tests` 只留那些用例里
//! 属于 HTTP 层的断言（200 + JSON 形状、404 / 400 映射）。

mod feed_http_tests;
mod lifecycle_tests;
mod run_tests;
mod runtime_tests;
mod session_search_http_tests;
mod usage_http_tests;
