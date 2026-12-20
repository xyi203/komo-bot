//! Bot 子系统（`docs/crate.md` §3–§5）：bot 列表与设置、文档与投影（`SOUL.md` / `MEMORY.md` / 主题）、
//! bot 间消息、开局模板与开场白、主动看看及其预检与建议、每日整理（Tidy-up）、用户时区与启动期 UUID 迁移。
//!
//! 对外提供 [`Bots`] 门面（[`App::bots`]）；内部子模块收窄为 `pub(crate)`。

pub(crate) mod bot_files;
pub(crate) mod bot_messages;
pub(crate) mod bots;
pub(crate) mod documents;
pub(crate) mod look_around;
pub(crate) mod look_around_precheck;
pub(crate) mod migrate;
pub(crate) mod owner_time;
pub(crate) mod starter;
pub(crate) mod tidy_up;

use std::sync::Arc;

use komo_kernel::protocol::http::{
    BotActivity, BotCreateRequest, BotDetail, BotGreeting, BotListResponse, BotMemoryEdit, BotRow,
    BotTemplateListResponse, BotUpdateRequest, CommandReply, DocumentListResponse,
    DocumentPutRequest, DocumentRestoreRequest, DocumentView, LookAroundSetRequest,
    SuggestionActReply, SuggestionAddRequest, SuggestionListResponse, TaskListResponse,
};

use crate::app::App;
use crate::service::error::OperationResult;

pub use documents::DocTarget;

/// Bot 子系统的操作门面。
#[derive(Clone)]
pub struct Bots {
    app: Arc<App>,
}

impl Bots {
    pub fn new(app: Arc<App>) -> Self {
        Self { app }
    }

    pub async fn list(&self) -> OperationResult<BotListResponse> {
        bots::list(&self.app).await
    }

    pub async fn detail(&self, id: &str) -> OperationResult<BotDetail> {
        bots::detail(&self.app, id).await
    }

    pub async fn create(&self, request: BotCreateRequest) -> OperationResult<BotRow> {
        bots::create(&self.app, request).await
    }

    pub async fn update(&self, id: &str, request: BotUpdateRequest) -> OperationResult<BotDetail> {
        bots::update(&self.app, id, request).await
    }

    pub async fn delete(&self, id: &str) -> OperationResult<()> {
        bots::delete(&self.app, id).await
    }

    pub async fn activity(&self, id: &str) -> OperationResult<BotActivity> {
        bots::activity(&self.app, id).await
    }

    pub async fn archived_workers(&self, id: &str) -> OperationResult<TaskListResponse> {
        bots::archived_workers(&self.app, id).await
    }

    pub fn templates(&self) -> BotTemplateListResponse {
        BotTemplateListResponse {
            templates: starter::templates(),
        }
    }

    pub async fn greeting(&self, id: &str) -> OperationResult<BotGreeting> {
        let profile = bots::profile_of(&self.app, id)?;
        Ok(starter::greeting(&self.app, &profile.id).await)
    }

    pub fn list_docs(&self, target: DocTarget<'_>) -> OperationResult<DocumentListResponse> {
        documents::list_docs(&self.app, target)
    }

    pub async fn get_doc(
        &self,
        target: DocTarget<'_>,
        path: &str,
        revision: Option<u32>,
    ) -> OperationResult<serde_json::Value> {
        documents::get_doc(&self.app, target, path, revision).await
    }

    pub async fn put_doc(
        &self,
        target: DocTarget<'_>,
        path: &str,
        request: DocumentPutRequest,
    ) -> OperationResult<DocumentView> {
        documents::put_doc(&self.app, target, path, request).await
    }

    pub async fn restore_doc(
        &self,
        target: DocTarget<'_>,
        path: &str,
        request: DocumentRestoreRequest,
    ) -> OperationResult<DocumentView> {
        documents::restore_doc(&self.app, target, path, request).await
    }

    pub async fn edit_memory(
        &self,
        target: DocTarget<'_>,
        edit: BotMemoryEdit,
    ) -> OperationResult<DocumentView> {
        documents::edit_memory(&self.app, target, edit).await
    }

    pub async fn set_look_around(
        &self,
        request: LookAroundSetRequest,
    ) -> OperationResult<CommandReply> {
        look_around::set(&self.app, request).await
    }

    pub async fn list_suggestions(
        &self,
        agent: Option<&str>,
        all: bool,
    ) -> OperationResult<SuggestionListResponse> {
        look_around::list_suggestions(&self.app, agent, all).await
    }

    pub async fn add_suggestion(
        &self,
        request: SuggestionAddRequest,
    ) -> OperationResult<CommandReply> {
        look_around::add_suggestion(&self.app, request).await
    }

    pub async fn accept_suggestion(&self, id: &str) -> OperationResult<SuggestionActReply> {
        look_around::accept_suggestion(&self.app, id).await
    }

    pub async fn dismiss_suggestion(&self, id: &str) -> OperationResult<SuggestionActReply> {
        look_around::dismiss_suggestion(&self.app, id).await
    }
}

impl App {
    /// Bot 子系统的门面（`docs/crate.md` §4.2）。
    pub fn bots(self: &Arc<Self>) -> Bots {
        Bots::new(Arc::clone(self))
    }
}
