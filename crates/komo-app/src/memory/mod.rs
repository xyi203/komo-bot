//! 记忆（`docs/lean.md` §5）：Hindsight 是唯一的后端。
//!
//! | 文件 | 做什么 |
//! |---|---|
//! | `backend` | 后端接缝：召回、交一段话、列清单 |
//! | `hindsight` | Hindsight 的 HTTP 适配 |
//! | `retain` | 后台泵：会话空闲后把窗口正文交给后端 |
//! | `ops` | `recall` / `retain` / 清单 / 迁移的入口，HTTP 与 CLI 共用 |
//! | `docs` | `komo memory add / replace / forget / read / write / apply`、`komo soul edit`：bot 与共享的文档（不经 Hindsight），按调用会话定权限 |
//! | `receipts` | 每轮的记忆回执：一个会话里每条 Run 改了哪些文档、哪几行 |
//! | `migrate` | 内置记忆 → Hindsight 的一次性迁移 |
//! | `scopes` | 召回放行哪些记忆作用域（钩子召回与网页检索共用） |
//! | `tick` | Durable 下的事件/工作队列接缝与后台领取那一拍 |
//!
//! 没配 `[memory.hindsight]` 时记忆功能关闭：`komo memory *` 报「没配记忆服务」，泵不领工作。
//! 后端连不上只让这几个命令报错，**不拦 Run**；泵失败不推进游标，下一拍重试。

pub(crate) mod backend;
pub mod docs;
pub(crate) mod hindsight;
pub(crate) mod migrate;
pub mod ops;
pub mod receipts;
pub(crate) mod retain;
pub(crate) mod scopes;
pub(crate) mod tick;

use std::sync::Arc;

use crate::automation::Automations;
use crate::base::Base;

pub use backend::{Backend, BackendError, Fact, Page, Retain, Scopes};
pub use retain::Retainer;

/// 记忆子系统（`App::memories()`）：`ops` / `docs` / `receipts` / `tick` 这些入口要的下层子系统与后端。
///
/// `automations` 只为取每日整理的"今天"与时刻（`automation::tidy_up`）。
pub struct Memories {
    pub(crate) base: Arc<Base>,
    pub(crate) automations: Arc<Automations>,
    pub service: Arc<MemoryService>,
}

impl Memories {
    pub fn new(
        base: Arc<Base>,
        automations: Arc<Automations>,
        service: Arc<MemoryService>,
    ) -> Self {
        Self {
            base,
            automations,
            service,
        }
    }
}

/// 装好的记忆：后端（可能没配）与 retain 泵。
pub struct MemoryService {
    backend: Option<Arc<dyn Backend>>,
    retainer: Retainer,
}

impl MemoryService {
    pub fn new(backend: Option<Arc<dyn Backend>>, retainer: Retainer) -> Self {
        MemoryService { backend, retainer }
    }

    pub fn backend(&self) -> Option<&dyn Backend> {
        self.backend.as_deref()
    }

    pub fn retainer(&self) -> &Retainer {
        &self.retainer
    }
}

impl std::fmt::Debug for MemoryService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MemoryService")
            .field("configured", &self.backend.is_some())
            .finish_non_exhaustive()
    }
}
