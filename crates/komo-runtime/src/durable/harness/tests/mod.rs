//! D4b 验收：脚本化的 `ModelStream` 与测试工具跑在 `MemoryStorage` 上，时间用 tokio 的暂停时钟；
//! `turso` 里是同一套脚手架跑在 Turso 文件库上（真时钟、真文件存储）。
//! 每条测试旁注明对应 pi-durable 的哪个测试，或设计 §5 恢复表的哪一行。

mod support;

mod automation;
mod codemode;
mod commands;
mod compaction;
mod confirm;
mod context_edit;
mod generation;
mod inbox;
mod items;
mod memory;
mod orchestration;
mod probe;
mod recovery;
mod tools;
mod turso;
