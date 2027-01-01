//! Bot 子系统（`docs/crate.md` §3–§5）：bot 列表与设置、文档的读写入口（`SOUL.md` / `MEMORY.md` / 主题）、
//! bot 间消息、开局模板与开场白、主动看看的设置，以及启动期 UUID 迁移。
//!
//! 文档与投影本身（`bot_files`）、用户时区（`owner_time`）是更下层的叶子；主动看看的业务与每日整理
//! 是内置自动化，在 `automation`。这里只留要改 bot 配置的那一小块（`look_around::set`）。
//!
//! 对外提供 [`Bots`]（`App::bots()`）；内部子模块收窄为 `pub(crate)`。

pub mod bot_messages;
pub(crate) mod bots;
pub(crate) mod documents;
pub(crate) mod look_around;
pub mod migrate;
pub(crate) mod own;
pub(crate) mod starter;

use std::sync::Arc;

use komo_kernel::protocol::http::{
    BotActivity, BotCreateRequest, BotDetail, BotGreeting, BotListResponse, BotMemoryEdit, BotRow,
    BotTemplateListResponse, BotUpdateRequest, CommandReply, DocumentListResponse,
    DocumentPutRequest, DocumentRestoreRequest, DocumentView, LookAroundSetRequest,
    SuggestionActReply, SuggestionAddRequest, SuggestionListResponse, TaskListResponse,
};

use crate::automation::Automations;
use crate::base::Base;
use crate::card::Cards;
use crate::chat::Chats;
use crate::error::OperationResult;
use crate::memory::Memories;

pub use documents::DocTarget;

/// Bot 子系统的操作门面。
pub struct Bots {
    pub(crate) base: Arc<Base>,
    pub(crate) chats: Arc<Chats>,
    pub(crate) automations: Arc<Automations>,
    pub(crate) memories: Arc<Memories>,
    pub(crate) cards: Arc<Cards>,
}

impl Bots {
    pub fn new(
        base: Arc<Base>,
        chats: Arc<Chats>,
        automations: Arc<Automations>,
        memories: Arc<Memories>,
        cards: Arc<Cards>,
    ) -> Self {
        Self {
            base,
            chats,
            automations,
            memories,
            cards,
        }
    }

    pub async fn list(&self) -> OperationResult<BotListResponse> {
        bots::list(self).await
    }

    pub async fn detail(&self, id: &str) -> OperationResult<BotDetail> {
        bots::detail(self, id).await
    }

    pub async fn create(&self, request: BotCreateRequest) -> OperationResult<BotRow> {
        bots::create(self, request).await
    }

    pub async fn update(&self, id: &str, request: BotUpdateRequest) -> OperationResult<BotDetail> {
        bots::update(self, id, request).await
    }

    pub async fn delete(&self, id: &str) -> OperationResult<()> {
        bots::delete(self, id).await
    }

    pub async fn activity(&self, id: &str) -> OperationResult<BotActivity> {
        bots::activity(self, id).await
    }

    pub async fn archived_workers(&self, id: &str) -> OperationResult<TaskListResponse> {
        bots::archived_workers(self, id).await
    }

    pub fn templates(&self) -> BotTemplateListResponse {
        BotTemplateListResponse {
            templates: starter::templates(),
        }
    }

    pub async fn greeting(&self, id: &str) -> OperationResult<BotGreeting> {
        let profile = bots::profile_of(self, id)?;
        Ok(starter::greeting(self, &profile.id).await)
    }

    pub fn list_docs(&self, target: DocTarget<'_>) -> OperationResult<DocumentListResponse> {
        documents::list_docs(self, target)
    }

    pub async fn get_doc(
        &self,
        target: DocTarget<'_>,
        path: &str,
        revision: Option<u32>,
    ) -> OperationResult<serde_json::Value> {
        documents::get_doc(self, target, path, revision).await
    }

    pub async fn put_doc(
        &self,
        target: DocTarget<'_>,
        path: &str,
        request: DocumentPutRequest,
    ) -> OperationResult<DocumentView> {
        documents::put_doc(self, target, path, request).await
    }

    pub async fn restore_doc(
        &self,
        target: DocTarget<'_>,
        path: &str,
        request: DocumentRestoreRequest,
    ) -> OperationResult<DocumentView> {
        documents::restore_doc(self, target, path, request).await
    }

    pub async fn edit_memory(
        &self,
        target: DocTarget<'_>,
        edit: BotMemoryEdit,
    ) -> OperationResult<DocumentView> {
        documents::edit_memory(self, target, edit).await
    }

    pub async fn set_look_around(
        &self,
        request: LookAroundSetRequest,
    ) -> OperationResult<CommandReply> {
        look_around::set(self, request).await
    }

    pub async fn list_suggestions(
        &self,
        agent: Option<&str>,
        all: bool,
    ) -> OperationResult<SuggestionListResponse> {
        crate::automation::look_around::list_suggestions(&self.automations, agent, all).await
    }

    pub async fn add_suggestion(
        &self,
        request: SuggestionAddRequest,
    ) -> OperationResult<CommandReply> {
        crate::automation::look_around::add_suggestion(&self.automations, request).await
    }

    pub async fn accept_suggestion(&self, id: &str) -> OperationResult<SuggestionActReply> {
        crate::automation::look_around::accept_suggestion(&self.automations, id).await
    }

    pub async fn dismiss_suggestion(&self, id: &str) -> OperationResult<SuggestionActReply> {
        crate::automation::look_around::dismiss_suggestion(&self.automations, id).await
    }
}
