//! Durable 模式的 `AgentHooks`（`docs/storage-durable-d5.md` §6）：harness 每个决定点问一次，
//! 钩子按**当前**配置快照现解析——热重载之后下一轮就用新的（"names resolved at each use"）。
//!
//! | 文件 | 回答什么 |
//! |---|---|
//! | `tools` | 工具表：MCP 有超时地等连上，撤掉的工具放桩，任务会话去掉 `task` |
//! | `sections` | 系统段（key 与"已展示的段钉住"的规则见该文件） |
//! | `name_sync` | bot 改名之后告诉进行中的对话 |
//! | `services_sync` | 服务清单在会话中途变了时补的提示（系统段里的清单钉住不换） |
//! | `references_sync` | 用户给这个 bot 的参考资料有哪些，变了再列一次 |
//! | `recall` | 每个 Run 的目标块（记忆不再自动注入，`docs/lean.md` §5.5） |
//! | `compaction` | `[compaction]` 的旋钮、摘要提示与摘要用的模型 |
//!
//! conversation 是谁、用哪个模型、工作目录、预算（`resolve`），工具执行环境（`env`）与能力面（`surface`）
//! 不是钩子独有的，放在 `chat::agent_env`，这里只调它们。
//!
//! 钩子拿 `App` 的路径是 `AppSlot`（`assemble` 的断环）：槽没填之前被问到就干净地
//! 失败（调度此刻也还是暂停的，不会被问到）。

mod bot_files_sync;
mod compaction;
#[cfg(test)]
mod hooks_tests;
mod name_sync;
mod recall;
mod references_sync;
mod sections;
mod services_sync;
mod tools;

use komo_kernel::protocol::config::ConfigSnapshot;
use komo_runtime::durable::harness::system::replay_sections;
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use komo_kernel::durable::{ConversationId, Message};
use komo_kernel::types::ids::SessionId;
use komo_runtime::durable::EntryDraft;
use komo_runtime::durable::harness::{
    AgentHooks, AgentSetup, CompactionSetup, ContextRequest, HookError, ToolSet,
};
use komo_store::{FileToolOutputStore, SessionPaths};

use crate::App;
use crate::chat::agent_env::{self, Resolved, resolve};
use crate::runtime::assemble::AppSlot;
use crate::runtime::driver;

/// `AgentHooks` 的 Gateway 实现。
pub struct GatewayHooks {
    slot: AppSlot,
    catalog: Mutex<Option<tools::Catalog>>,
    /// 每个 Session 一个输出存储：`begin` 开出来的流要由同一个实例 `publish`，所以不能每次
    /// 解析工具表都新造一个（同 `RoutedOutputs`）。造它不碰磁盘，只算路径。
    outputs: Mutex<BTreeMap<SessionId, Arc<FileToolOutputStore>>>,
}

impl GatewayHooks {
    pub fn new(slot: AppSlot) -> Arc<Self> {
        Arc::new(GatewayHooks {
            slot,
            catalog: Mutex::default(),
            outputs: Mutex::new(BTreeMap::new()),
        })
    }

    fn state(&self) -> Result<Arc<App>, HookError> {
        app_of(&self.slot)
    }

    fn output_store(
        &self,
        sessions_dir: &std::path::Path,
        session: &SessionId,
    ) -> Arc<FileToolOutputStore> {
        let mut stores = self.outputs.lock().expect("输出存储表");
        Arc::clone(stores.entry(session.clone()).or_insert_with(|| {
            Arc::new(FileToolOutputStore::new(
                SessionPaths::new(sessions_dir, session),
                session.clone(),
            ))
        }))
    }

    async fn assemble(
        &self,
        conversation: ConversationId,
        context: &[Message],
        request: Option<ContextRequest<'_>>,
    ) -> Result<(AgentSetup, Vec<EntryDraft>, CompactionSetup), HookError> {
        let started = std::time::Instant::now();
        let state = self.state()?;
        let config = state.snapshot();
        let core = &state.durable;
        let resolved = resolve(&state.base, &*core.storage, conversation, &config).await?;
        let (model, fallback) = resolved.running_model(&state.chats().windows, &config)?;
        let compaction = compaction::build(
            &state.chats().windows,
            &config,
            &resolved,
            model.clone(),
            fallback.clone(),
        );
        core.lower_interjection(conversation);
        state.refresh_mcp().await;
        let tools = self.resolve_tools(&state, &resolved, &config).await?;
        let shown = replay_sections(context);
        sections::project(&state, &resolved);
        let entries = match request {
            Some(request) => {
                let driven = model.driver().is_some();
                additions(&state, &resolved, request, &shown, &tools, driven).await
            }
            None => Vec::new(),
        };
        // worker 的提示写出它的压缩阈值（自己的预算与主阈值的小者，见 `compaction::settings_for`）。
        let compact_at = compaction
            .enabled
            .then(|| compaction.settings.threshold(&model));
        let driven = model.driver().is_some();
        let sections = sections::build(&state, &resolved, shown, &tools, compact_at, driven);
        let tools = if driven {
            driver::toolset(&state, conversation, tools)
        } else {
            tools
        };
        tracing::debug!(
            %conversation,
            elapsed_us = started.elapsed().as_micros() as u64,
            messages = context.len(),
            sections = sections.len(),
            added = entries.len(),
            tools = tools.surface().names().len(),
            "生成上下文装配"
        );
        Ok((
            AgentSetup {
                sections,
                tools,
                model,
                fallback,
                budget: resolved.budget,
                cache_key: Some(resolved.cache_key),
                max_output_tokens: None,
            },
            entries,
            compaction,
        ))
    }

    /// 解析 conversation 并组好工具表（`setup` 与 `tools` 共用）。
    async fn resolve_tools(
        &self,
        state: &Arc<App>,
        resolved: &Resolved,
        config: &ConfigSnapshot,
    ) -> Result<ToolSet, HookError> {
        let outputs = self.output_store(&config.paths.sessions_dir, &resolved.session);
        tools::build(state, config, resolved, outputs, &self.catalog).await
    }
}

/// 这段对话此刻是不是由外部 agent 驱动（`docs/acp.md` §6）。
fn is_driven(state: &App, resolved: &Resolved, config: &ConfigSnapshot) -> bool {
    let running = resolved.running_model(&state.chats().windows, config);
    running.is_ok_and(|(model, _)| model.driver().is_some())
}

async fn additions(
    state: &Arc<App>,
    resolved: &Resolved,
    request: ContextRequest<'_>,
    shown: &[(String, String)],
    tools: &ToolSet,
    driven: bool,
) -> Vec<EntryDraft> {
    if resolved.is_fork() {
        return Vec::new();
    }
    let records: HashMap<_, _> = request
        .entries
        .iter()
        .map(|entry| (entry.id, entry))
        .collect();
    let mut drafts = bot_files_sync::entries(
        state,
        resolved,
        &request,
        &records,
        shown,
        tools.for_call("bash", true).is_some(),
    )
    .await;
    // 外部 agent 每一轮都重新列工具，不用告诉它服务变了。
    if !driven {
        drafts.extend(services_sync::entries(
            state, resolved, &request, shown, tools,
        ));
    }
    drafts.extend(name_sync::entry(state, resolved, &request, shown));
    drafts.extend(references_sync::entries(state, resolved, &request));
    drafts.extend(recall::entries(state, resolved, request, &records).await);
    drafts
}

/// 从槽里取 `App`；还没接上或已经释放就失败。
pub(crate) fn app_of(slot: &AppSlot) -> Result<Arc<App>, HookError> {
    slot.get()
        .and_then(std::sync::Weak::upgrade)
        .ok_or_else(|| {
            HookError::Failed("Gateway 还没有就绪（或已经停了），Agent 钩子没法解析".into())
        })
}

#[async_trait]
impl AgentHooks for GatewayHooks {
    async fn request_images(
        &self,
        conversation: ConversationId,
    ) -> Result<Option<Arc<dyn komo_llm::ImageResolver>>, HookError> {
        let state = self.state()?;
        let config = state.snapshot();
        let resolved = resolve(&state.base, &*state.durable.storage, conversation, &config).await?;
        let outputs = self.output_store(&config.paths.sessions_dir, &resolved.session);
        let mut env = agent_env::env::build(
            state.chats(),
            &config,
            &resolved,
            outputs,
            Default::default(),
        );
        agent_env::env::inherit(state.chats(), &resolved, &mut env).await?;
        Ok(env.images)
    }

    async fn prepare(
        &self,
        request: ContextRequest<'_>,
    ) -> Result<(AgentSetup, Vec<EntryDraft>, CompactionSetup), HookError> {
        self.assemble(request.conversation, &request.view.messages, Some(request))
            .await
    }

    async fn setup(
        &self,
        conversation: ConversationId,
        context: &[Message],
    ) -> Result<AgentSetup, HookError> {
        Ok(self.assemble(conversation, context, None).await?.0)
    }

    async fn context_entries(
        &self,
        request: ContextRequest<'_>,
    ) -> Result<Vec<EntryDraft>, HookError> {
        let state = self.state()?;
        let config = state.snapshot();
        let resolved = resolve(
            &state.base,
            &*state.durable.storage,
            request.conversation,
            &config,
        )
        .await?;
        let shown = replay_sections(&request.view.messages);
        sections::project(&state, &resolved);
        let tools = self.resolve_tools(&state, &resolved, &config).await?;
        let driven = is_driven(&state, &resolved, &config);
        Ok(additions(&state, &resolved, request, &shown, &tools, driven).await)
    }

    /// 只要工具表：不召回记忆、不渲染系统段（默认实现会走完整的 `setup`）。
    async fn tools(&self, conversation: ConversationId) -> Result<ToolSet, HookError> {
        let state = self.state()?;
        let config = state.snapshot();
        let core = state.core().map_err(|e| HookError::Failed(e.to_string()))?;
        let resolved = resolve(&state.base, &*core.storage, conversation, &config).await?;
        let mut set = self.resolve_tools(&state, &resolved, &config).await?;
        if is_driven(&state, &resolved, &config) {
            set = driver::toolset(&state, conversation, set);
        }
        #[cfg(any(test, feature = "test-support"))]
        if state.scripted_tools() {
            return Ok(set.scripted());
        }
        Ok(set)
    }

    async fn compaction(&self, conversation: ConversationId) -> Result<CompactionSetup, HookError> {
        let state = self.state()?;
        let config = state.snapshot();
        let core = state.core().map_err(|e| HookError::Failed(e.to_string()))?;
        let resolved = resolve(&state.base, &*core.storage, conversation, &config).await?;
        let (model, fallback) = resolved.running_model(&state.chats().windows, &config)?;
        Ok(compaction::build(
            &state.chats().windows,
            &config,
            &resolved,
            model,
            fallback,
        ))
    }
}
