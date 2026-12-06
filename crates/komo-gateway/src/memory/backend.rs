//! 记忆后端的接缝：Hindsight 是唯一的实现（`docs/lean.md` §5），trait 只为测试能换一个替身。
//!
//! 只有三件事：**召回**一句话、**交**一段话让它记下、**列**它存着的条目给记忆页翻看。确认、分类、遗忘、
//! 整理这些管理操作不在这里——删除与编辑交给 Hindsight 自己的控制台。

use async_trait::async_trait;
use jiff::Timestamp;
use komo_kernel::types::memory::MemoryScope;

/// 召回时放行哪些作用域。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Scopes {
    /// 操作者：不按作用域筛，什么都查得到。
    All,
    /// 一个会话：只查这些。空表 = 只查 `scope:personal`（共享记忆的会话没写 `memory_scope` 时就是这样，
    /// `agent:*` 本来就不该被别人看到）。
    Only(Vec<MemoryScope>),
}

/// 后端交回的一条事实。
#[derive(Debug, Clone, PartialEq)]
pub struct Fact {
    /// 后端自己的 id。
    pub id: String,
    pub text: String,
    /// 写入时打的作用域标签；没有或读不出来按 Personal。
    pub scope: MemoryScope,
    /// 召回才有：最终分数。
    pub score: Option<f64>,
    /// Hindsight 的分类：`world` / `experience` / `observation`。
    pub kind: Option<String>,
    /// 它记下的事发生的时刻；服务没给或读不出来是 `None`，不编。
    pub at: Option<Timestamp>,
}

/// 清单的一页。
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Page {
    pub items: Vec<Fact>,
    /// 符合条件的总数（不只这一页）。
    pub total: u64,
}

/// 交给后端记下的一段话。
#[derive(Debug, Clone)]
pub struct Retain<'a> {
    /// 幂等键（`document_id`）：同一个键再交是覆盖，不是再存一份。
    pub key: String,
    pub text: &'a str,
    /// 打 `scope:<作用域>` 标签用。
    pub scope: MemoryScope,
    /// 除作用域之外的标签（迁移打 `origin:builtin`）。
    pub tags: Vec<String>,
    /// Hindsight 的 `context` 字段：这段话是怎么来的。
    pub context: String,
    /// 这段话发生的时刻（Hindsight 的 `timestamp`）。
    pub at: Timestamp,
    /// 随带的元数据，原样存。
    pub metadata: Vec<(String, String)>,
}

/// 后端的失败。只进日志与调用方的报错，不拦 Run。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct BackendError(pub String);

#[async_trait]
pub trait Backend: Send + Sync {
    /// 短名（`hindsight`），进日志。
    fn name(&self) -> &str;

    /// 召回至多 `limit` 条。
    async fn recall(
        &self,
        text: &str,
        scopes: &Scopes,
        limit: u32,
    ) -> Result<Vec<Fact>, BackendError>;

    async fn retain(&self, item: &Retain<'_>) -> Result<(), BackendError>;

    /// 它现在存着的有效条目，一页；`query` 非空时按正文筛。不分作用域：看的是操作者。
    async fn list(&self, query: &str, limit: u32, offset: u32) -> Result<Page, BackendError>;

    /// 迁移用：把已有条目里的 `old_tag` 换成 `new_tag`；返回改写了多少个文档。
    async fn rewrite_tag(&self, _old_tag: &str, _new_tag: &str) -> Result<usize, BackendError> {
        Ok(0)
    }
}
