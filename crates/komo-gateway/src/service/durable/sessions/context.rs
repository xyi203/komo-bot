//! 模型自管上下文的入口（`docs/lean.md` §4.7）：看一个会话当前的上下文，登记 `drop` / `replace`。
//!
//! 只**登记**：编辑在这个会话下一圈 `prepare` 里才转成 entry（`komo_runtime::…::context_edit`），
//! 所以这里不碰 entry、不等 Run。登记前先对着当前上下文查一遍，不合法当场 400，报错写明为什么与怎么改
//! （采用时还会再查，上下文在这之间可能变了）。目标是会话当前分支（`current_branch`）。

use komo_kernel::durable::context_edit::{ContextListing, EditOp, EditRequest, list, plan_edit};
use komo_kernel::durable::{ConversationId, SessionLifecycle, legacy_ids};
use komo_kernel::protocol::http::{
    ContextEditResponse, WorkingMemory, WorkingRequest, WorkingUpdate,
};
use komo_runtime::durable::{
    DurableError,
    harness::{context_edit, live, working},
};

use super::{DurableCore, SessionError};

impl DurableCore {
    async fn context_conversation(&self, session: &str) -> Result<ConversationId, SessionError> {
        Ok(self.session(session).await?.current_branch)
    }

    /// 当前上下文里的可见条目（`komo context show`）。
    pub async fn context_listing(&self, session: &str) -> Result<ContextListing, SessionError> {
        let conversation = self.context_conversation(session).await?;
        let view = self.engine.context(conversation, None).await?;
        Ok(list(&view))
    }

    /// 登记一条编辑（`komo context drop` / `replace`）：先对着当前上下文校验，合法才登记。
    pub async fn register_context_edit(
        &self,
        session: &str,
        request: EditRequest,
    ) -> Result<ContextEditResponse, SessionError> {
        let conversation = self.context_conversation(session).await?;
        let view = self.engine.context(conversation, None).await?;
        let planned = plan_edit(&view, &request, self.clock.now().as_millisecond())
            .map_err(|error| SessionError::Invalid(error.to_string()))?;
        let what = match request.op {
            EditOp::Drop => "删除",
            EditOp::Replace { .. } => "替换",
        };
        let (from, to) = (request.from, request.to);
        let id = self
            .engine
            .commit(move |tx| {
                Box::pin(async move { context_edit::register_in(tx, conversation, request).await })
            })
            .await?;
        Ok(ContextEditResponse {
            id,
            saved_tokens: planned.saved_tokens,
            message: format!(
                "已登记：{what} #{from}-#{to}，下一轮生效，约省 {} token。",
                planned.saved_tokens
            ),
        })
    }

    pub async fn working(&self, session: &str) -> Result<Option<WorkingMemory>, SessionError> {
        let conversation = self.context_conversation(session).await?;
        let record = self
            .storage
            .find_document(&working::address(conversation))
            .await?;
        Ok(record
            .map(|r| working::Snapshot::decode(r.value))
            .transpose()?
            .and_then(|s| s.memory))
    }

    pub async fn update_working(&self, request: WorkingRequest) -> Result<(), SessionError> {
        let memory = match request.update {
            WorkingUpdate::Write { memory } => Some(memory),
            WorkingUpdate::Clear => None,
        };
        self.engine
            .commit(move |tx| {
                Box::pin(async move {
                    let session = tx
                        .session(request.caller.session.as_str())
                        .await?
                        .filter(|s| s.lifecycle == SessionLifecycle::Active)
                        .ok_or_else(|| DurableError::rejected("会话已关闭或不存在"))?;
                    let conversation = session.current_branch;
                    let live = live::load(tx, conversation).await?;
                    if live
                        .run
                        .as_ref()
                        .and_then(|r| r.inputs.first())
                        .copied()
                        .map(legacy_ids::run_id)
                        != Some(request.caller.run)
                    {
                        return Err(DurableError::rejected("只能在当前 Run 中更新工作记忆"));
                    }
                    working::save(tx, conversation, memory).await
                })
            })
            .await?;
        Ok(())
    }
}
