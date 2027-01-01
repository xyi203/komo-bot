//! 工具层：内置工具、工具目录、codemode 的 djs worker、MCP 客户端与子进程登记
//! （docs/komo_bot.md §13.4）。不碰 store，也不认识 durable 的引擎——工具任务由 runtime 的
//! harness 驱动。

pub mod acp;
pub mod cancel;
pub mod codemode;
pub mod executor;
pub mod images;
pub mod jail;
pub mod limits;
pub mod mail;
pub mod mcp;
pub mod mcp_auth;
pub mod mcp_issue;
mod mcp_oauth_http;
pub mod outlook;
pub mod recovery;
pub mod spawn;
pub mod tools;
pub mod vault;
