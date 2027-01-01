//! Gateway：HTTP/SSE 接口、进程锁与发现文件（docs/komo_bot.md §13.1、§13.4）。

pub mod auth;
pub mod discovery;
mod easytier;
pub mod http;
pub mod inbox;
pub mod lock;
pub mod oidc;
pub mod push;
mod render;
pub mod service;
pub mod sse;
pub mod telegram;
pub mod telemetry;
pub mod web;

/// bin 要的：数据目录、生成配置、启动前读 OTLP 端点。
pub use komo_app::config;

pub use lock::{DiscoveryFile, GatewayDiscovery, InstanceLock};
pub use service::{Running, ServiceError, ServiceOptions, run, start};
pub use telemetry::TelemetryStatus;
