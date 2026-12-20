//! 从 `komo-app` 迁回 Gateway 的 HTTP 级测试（依赖 `TestGateway` / `GatewayBuilder` / `Gw`）。
//! 零测试丢失；`komo-app` 自身不依赖 HTTP / `axum` / `komo-gateway`。

mod background_idle_tests;
mod background_watch_tests;
mod chats_tests;
mod feed_tests;
mod hooks_tests;
mod item_items_tests;
mod item_ops_tests;
mod lifecycle_tests;
mod look_around_precheck_tests;
mod run_tests;
mod runtime_tests;
mod session_search_tests;
mod tidy_up_tests;
mod usage_report_tests;
