//! 迁到 Durable 的集成测试（`tests/{monitor,detach,agents}`）共用的几个助手：直接调
//! `DurableCore::submit_input`（不经 HTTP，v2 路由是 W2a 的），取回答、按请求键前缀找内部输入。
//!
//! 实现都在 `komo_app::test_support::driver_stream`（只依赖 `DurableCore`，komo-app 自己的单测也用）；
//! 这里只把 `&TestGateway` 换成它的 core 再调过去。两个模型替身在这里转导：`komo` 的集成测试
//! 只依赖 komo-gateway，看不到 komo-app。

use std::sync::Arc;

use komo_app::chat::submit::Accepted;
use komo_app::durable::DurableCore;
use komo_app::test_support::driver_stream as app;
pub use komo_app::test_support::driver_stream::{DriverStream, RecordingStream};
use komo_kernel::durable::SubmissionRecord;
use komo_kernel::types::ids::RunId;

use super::harness::TestGateway;

pub fn core(gateway: &TestGateway) -> Arc<DurableCore> {
    Arc::clone(gateway.state().core().expect("Durable 模式"))
}

/// 开一个默认 Agent（`assistant`）的普通会话，返回 Session ID。
pub async fn open_session(gateway: &TestGateway) -> String {
    app::open_session(&core(gateway)).await
}

/// 提交一条输入（请求键 `key`）。
pub async fn submit(gateway: &TestGateway, session: &str, key: &str, text: &str) -> Accepted {
    app::submit(&core(gateway), session, key, text).await
}

/// 一条已结算的输入 submission 的回答文字；没被回答（被撤、失败……）就 panic。
pub async fn answer_of(gateway: &TestGateway, record: &SubmissionRecord) -> String {
    app::answer_of(&core(gateway), record).await
}

/// 等这条 run 的输入结算，返回模型的最终回复；输入没被回答（被撤、失败……）就 panic。
pub async fn reply_of(gateway: &TestGateway, run: &RunId) -> String {
    app::reply_of(&core(gateway), run).await
}

/// 提交一条输入、等它收尾、返回回复。
pub async fn say(gateway: &TestGateway, session: &str, key: &str, text: &str) -> String {
    app::say(&core(gateway), session, key, text).await
}

/// 请求键以 `prefix` 开头的全部 submission（任何 conversation，按 ID 序）。
pub async fn submissions_keyed(gateway: &TestGateway, prefix: &str) -> Vec<SubmissionRecord> {
    app::submissions_keyed(&core(gateway), prefix).await
}

/// 等到有一条请求键以 `prefix` 开头、已经结算的 submission（最多 `within`），返回它。
pub async fn wait_keyed(
    gateway: &TestGateway,
    prefix: &str,
    within: std::time::Duration,
) -> SubmissionRecord {
    app::wait_keyed(&core(gateway), prefix, within).await
}
