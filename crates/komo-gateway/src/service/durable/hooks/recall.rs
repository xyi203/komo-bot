//! 目标块（`docs/lean.md` §5.5）：[`AgentHooks::context_entries`] 的 Gateway 实现。
//!
//! 记忆不再每轮自动注入——模型觉得以前聊过、或用户提到过往时自己 `komo memory recall`——所以这里不召回
//! 记忆，也不再改写旧块（原来的 `komo.memory.revoke` 随之删掉：事项变了不动旧块，下一个 Run 的块自然是
//! 新的）。留下的只有最前面那组事项：每个 Run 首条输入之后追加一条带 `komoOrigin = memory` 的 user 消息，
//! 列进行中 / 等待的事项（标题 · 状态 · 下一步，`docs/goals.md` §5），已经在本段展示过的 `id@revision` 不再列。
//! 一条不剩也落一条**没有 `model`** 的记录：不进上下文，只让之后知道这个 Run 处理过了。
//!
//! 以 Run 首个输入的 submission 认「这个 Run」，当前视图里已有它的记录就不再追加（重启、退避重发、后续
//! 轮次、插话都复用）。**cron 触发的 Run 不带**（首个输入是 `cron.input`，含 `komo cron run` 手动触发）：
//! 巡检 prompt 自带要做的事。`memory = private / off` 的会话不带事项（事项属于操作者本人，`docs/goals.md`
//! §2）。fork 任务什么都不做：它的上下文接着父的，首请求要与父的上一次逐字节同前缀。
//!
//! 实体 kind 与 `data` 的形状沿用 `komo.memory.recall` / [`RecallData`]：升级前的会话里的召回块照旧读得出。
//!
//! [`AgentHooks::context_entries`]: komo_runtime::durable::harness::AgentHooks::context_entries

use std::collections::HashMap;
use std::sync::Arc;

use komo_agent::context::matters::{render_matters, shown_matters};
use komo_kernel::durable::recall::{MEMORY_ORIGIN, MEMORY_RECALL_ENTRY_KIND, RecallData};
use komo_kernel::durable::{
    Content, ContentBlock, EntryId, EntryRecord, HOST_ORIGIN_KEY, Message, UserMessage,
};
use komo_kernel::types::agent::MemoryMode;
use komo_kernel::types::matter::MatterUse;
use komo_runtime::durable::EntryDraft;
use komo_runtime::durable::harness::ContextRequest;
use serde_json::Value;

use super::setup::Resolved;
use crate::service::durable::background::cron::CRON_INPUT;
use crate::service::durable::background::watch;
use crate::service::state::GatewayState;

/// 目标块的 token 预算（按字符估，`render_matters`）。
const MATTER_TOKENS: u32 = 600;

pub(super) async fn entries(
    state: &Arc<GatewayState>,
    resolved: &Resolved,
    request: ContextRequest<'_>,
) -> Vec<EntryDraft> {
    if resolved.is_fork() || resolved.profile.memory != MemoryMode::Shared {
        return Vec::new();
    }
    let Some(run) = request.run else {
        return Vec::new();
    };
    let records: HashMap<EntryId, &EntryRecord> = request
        .entries
        .iter()
        .map(|entry| (entry.id, entry))
        .collect();
    if recalled(&records, &request, run) || cron_run(state, &records, run).await {
        return Vec::new();
    }

    let shown = shown_matter_uses(&records, &request);
    let open: Vec<_> = state
        .matters
        .list(None, false)
        .await
        .unwrap_or_else(|error| {
            // 读不出来不拦这一轮：少一块目标不该让 Run 失败。
            tracing::warn!(%error, "事项这一次没读成，本轮不带目标块");
            Vec::new()
        })
        .into_iter()
        .filter(|matter| matter.is_injectable() && !shown.contains(&matter.as_use()))
        .collect();
    let injection = render_matters(&open, matters_today(state), MATTER_TOKENS);

    let data = RecallData {
        submission: run,
        uses: Vec::new(),
        matters: injection.matter_uses,
        recall: injection.diagnostics,
        at: request.now,
        external: Vec::new(),
    };
    let mut draft = EntryDraft::new(MEMORY_RECALL_ENTRY_KIND)
        .with_data(serde_json::to_value(&data).expect("RecallData 可序列化"));
    if let Some(text) = injection.text.filter(|text| !text.is_empty()) {
        let mut extra = serde_json::Map::new();
        extra.insert(HOST_ORIGIN_KEY.into(), Value::from(MEMORY_ORIGIN));
        draft.model = Some(vec![Message::User(UserMessage {
            content: Content::Text(text),
            timestamp: request.now,
            extra,
        })]);
    }
    vec![draft]
}

/// 视图里的目标块此刻还展示着的事项版本（改写过的块少几行，`omit` 过的不在）。
fn shown_matter_uses(
    records: &HashMap<EntryId, &EntryRecord>,
    request: &ContextRequest<'_>,
) -> Vec<MatterUse> {
    let view = request.view;
    view.entries
        .iter()
        .zip(&view.contributions)
        .filter_map(|(id, contribution)| {
            let data = RecallData::of(records.get(id)?)?;
            let Some(Message::User(message)) = contribution.first() else {
                return None;
            };
            Some(shown_matters(
                &content_text(&message.content),
                &data.matters,
            ))
        })
        .flatten()
        .collect()
}

/// 这个 Run 在当前视图里已经有记录（有没有正文都算）。
fn recalled(
    records: &HashMap<EntryId, &EntryRecord>,
    request: &ContextRequest<'_>,
    run: komo_kernel::durable::SubmissionId,
) -> bool {
    request.view.entries.iter().any(|id| {
        records
            .get(id)
            .and_then(|entry| RecallData::of(entry))
            .is_some_and(|data| data.submission == run)
    })
}

/// 这个 Run 是 cron 触发的：首个输入放置成了 `cron.input`。读不出来按不是（照常带）。
async fn cron_run(
    state: &GatewayState,
    records: &HashMap<EntryId, &EntryRecord>,
    run: komo_kernel::durable::SubmissionId,
) -> bool {
    let Ok(core) = state.core() else {
        return false;
    };
    let Some(entry) = watch::input_entry(core, run).await else {
        return false;
    };
    match records.get(&entry) {
        Some(record) => record.kind == CRON_INPUT,
        None => matches!(
            core.storage.entry(entry).await,
            Ok(Some(stored)) if stored.entry.kind == CRON_INPUT
        ),
    }
}

fn matters_today(state: &GatewayState) -> komo_kernel::types::matter::Date {
    state
        .clock
        .now()
        .to_zoned_datetime(jiff::tz::TimeZone::system())
        .date()
}

fn content_text(content: &Content) -> String {
    match content {
        Content::Text(text) => text.clone(),
        Content::Blocks(blocks) => blocks
            .iter()
            .filter_map(|block| match block {
                ContentBlock::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n"),
    }
}
