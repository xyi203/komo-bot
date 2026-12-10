//! `SOUL.md` / `MEMORY.md` / 共享记忆的变更检测与同步（[`AgentHooks::context_entries`]）。
//!
//! - 不改写已展示的 `komo.system` 前缀，前缀照旧到下一次换 head 才换；
//! - 在每轮开始前把文档（库为准，`docs/memory-redesign.md` §4）与上一轮结束时记下的快照比，
//!   顺手把被直接改过的投影文件校回去；
//! - 外部改了（网页 bot 设置或手工编辑等）时，本轮追加一条 `komoOrigin = "host"` 的提示消息，
//!   带上新全文；
//! - bot 自己在本轮工具调用里改的内容，在工具回合之后的下一圈 `prepare` 并进
//!   `komo.bot-files.sync` 快照（`model: None`），下一轮不再重复提示。

use std::collections::HashMap;

use komo_agent::context::{
    SECTION_MEMORY_FILE, SECTION_SHARED_MEMORY, SECTION_SOUL, file_section_body, first_run_block,
    is_soul_empty_or_template, soul_fill_in_block, soul_needs_how_i_work,
};
use komo_kernel::durable::{
    Content, EntryId, EntryRecord, HOST_ORIGIN_KEY, Message, SessionKind, SubmissionId, UserMessage,
};
use komo_kernel::types::digest::ContentHash;
use komo_runtime::durable::EntryDraft;
use komo_runtime::durable::harness::ContextRequest;
use komo_runtime::durable::harness::entries::{SETTLED, TOOL_RESULT};
use komo_runtime::durable::harness::system::replay_sections;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::setup::Resolved;
use crate::service::durable::background::watch;
use crate::service::state::GatewayState;

pub(crate) const BOT_FILES_SYNC_ENTRY_KIND: &str = "komo.bot-files.sync";
pub(crate) const FIRST_RUN_ENTRY_KIND: &str = "komo.first-run";
/// 补写 SOUL 的提示（SOUL 很短、没有 `## How I work`）：每个 bot 只带一次。
pub(crate) const SOUL_FILL_IN_ENTRY_KIND: &str = "komo.soul-fill-in";

/// 补写提示带过的记录，放在 bot 目录（同 `.tidy-up.json`）：有这个文件就不再带。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SoulFillInState {
    /// 带提示的那段对话（conversation id）。
    conversation: String,
    submission: SubmissionId,
    at_ms: i64,
    soul_hash: String,
}

pub(crate) fn soul_fill_in_path(dir: &std::path::Path) -> std::path::PathBuf {
    dir.join("memory").join(".soul-fill-in.json")
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FirstRunData {
    submission: SubmissionId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SyncData {
    submission: SubmissionId,
    soul_hash: String,
    memory_hash: String,
    /// 共享记忆的哈希；升级前的记录没有（空串），那时以已展示的段为准。
    #[serde(default)]
    shared_hash: String,
}

fn hash_trimmed(text: &str) -> String {
    ContentHash::of_str(text.trim()).to_string()
}

fn section_hash(shown: &[(String, String)], key: &str) -> String {
    let body = shown
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, text)| file_section_body(text))
        .unwrap_or("");
    hash_trimmed(body)
}

fn update_notice(
    soul_changed: bool,
    soul: &str,
    memory_changed: bool,
    memory: &str,
    shared_changed: bool,
    shared: &str,
) -> Option<String> {
    let mut parts = Vec::new();
    if shared_changed {
        if shared.is_empty() {
            parts.push("[关于用户（共享记忆）在本对话之外被清空]".to_owned());
        } else {
            parts.push(format!(
                "[关于用户（共享记忆）在本对话之外被修改，当前内容如下]\n{shared}"
            ));
        }
    }
    if soul_changed {
        if soul.is_empty() {
            parts.push("[SOUL.md 已清空，之前的身份说明不再适用]".to_owned());
        } else {
            parts.push(format!("[SOUL.md 已更新，以下内容替换之前的]\n{soul}"));
        }
    }
    if memory_changed {
        if memory.is_empty() {
            parts.push("[MEMORY.md 在本对话之外被清空]".to_owned());
        } else {
            parts.push(format!(
                "[MEMORY.md 在本对话之外被修改，当前内容如下]\n{memory}"
            ));
        }
    }
    (!parts.is_empty()).then(|| parts.join("\n\n"))
}

pub(super) async fn entries(
    state: &GatewayState,
    resolved: &Resolved,
    request: &ContextRequest<'_>,
) -> Vec<EntryDraft> {
    if resolved.is_fork() {
        return Vec::new();
    }
    let Some(run) = request.run else {
        return Vec::new();
    };

    let files = state.bot_files(&resolved.agent_id);
    let fixed = files.project();
    if fixed > 0 {
        tracing::info!(agent = %resolved.agent_id, fixed, "投影文件被直接改过，已按库里的写回");
    }

    let soul_raw = if resolved.is_task() {
        String::new()
    } else {
        files.read_soul()
    };
    let memory_raw = files.read_memory();
    let shared_files = state.shared_files();
    shared_files.project();
    let shared_raw = shared_files.read_memory();
    let soul = soul_raw.trim();
    let memory = memory_raw.trim();
    let shared = shared_raw.trim();
    let soul_hash = hash_trimmed(soul);
    let memory_hash = hash_trimmed(memory);
    let shared_hash = hash_trimmed(shared);

    let shown = replay_sections(&request.view.messages);

    let start_entry = match state.core() {
        Ok(core) => watch::input_entry(core, run).await,
        Err(_) => None,
    };

    let records: HashMap<EntryId, &EntryRecord> = request
        .entries
        .iter()
        .map(|entry| (entry.id, entry))
        .collect();

    let mut out = Vec::new();
    let mut saw_first_run = false;
    let mut saw_settled = false;
    let mut last_sync: Option<SyncData> = None;
    let mut after_tool_round = false;
    let mut hit_settled = false;
    for id in request.view.entries.iter().rev() {
        let Some(record) = records.get(id) else {
            continue;
        };
        if record.kind == FIRST_RUN_ENTRY_KIND {
            saw_first_run = true;
        }
        if record.kind == SETTLED {
            saw_settled = true;
        }
        if last_sync.is_none()
            && record.kind == BOT_FILES_SYNC_ENTRY_KIND
            && let Some(data) = record
                .data
                .as_ref()
                .and_then(|d| serde_json::from_value::<SyncData>(d.clone()).ok())
        {
            last_sync = Some(data);
        }
        match start_entry {
            Some(start) => {
                if *id > start && record.kind == TOOL_RESULT {
                    after_tool_round = true;
                }
            }
            None if !hit_settled => {
                if record.kind == SETTLED {
                    hit_settled = true;
                } else if record.kind == TOOL_RESULT {
                    after_tool_round = true;
                }
            }
            None => {}
        }
    }

    // 新建 bot 的主会话（SOUL.md 为空或只有模板，且尚未处理完用户第一条消息）：注入首次运行规则。
    // 只在当前轮尚未注入且此前未结算过任何轮次时放一次；下一轮不再带，也不改写系统前缀。
    if resolved.kind == Some(SessionKind::Main)
        && !resolved.is_task()
        && !resolved.is_look_around()
        && resolved.is_conversation()
        && !saw_first_run
        && !saw_settled
        && is_soul_empty_or_template(&soul_raw)
    {
        let mut extra = serde_json::Map::new();
        extra.insert(HOST_ORIGIN_KEY.into(), Value::from("host"));
        out.push(
            EntryDraft::new(FIRST_RUN_ENTRY_KIND)
                .with_data(
                    serde_json::to_value(FirstRunData { submission: run })
                        .expect("FirstRunData 可序列化"),
                )
                .with_model(vec![Message::User(UserMessage {
                    content: Content::Text(first_run_block(files.dir())),
                    timestamp: request.now,
                    extra,
                })]),
        );
    }

    // 首次运行之外：SOUL 有用途但很短、没有 `## How I work`（模板改过一点的 bot，首次运行不再触发），
    // 用户发起的主会话轮次开头带一次补写提示。带过就记进 bot 目录，之后所有会话都不再带。
    if resolved.kind == Some(SessionKind::Main)
        && !resolved.is_task()
        && !resolved.is_look_around()
        && resolved.is_conversation()
        && !saw_first_run
        && !after_tool_round
        && soul_needs_how_i_work(&soul_raw)
        && !soul_fill_in_path(files.dir()).exists()
        && let Ok(core) = state.core()
        && core
            .run_started_by_operator(&komo_kernel::durable::legacy_ids::run_id(run))
            .await
    {
        let record = SoulFillInState {
            conversation: request.conversation.to_string(),
            submission: run,
            at_ms: request.now,
            soul_hash: soul_hash.clone(),
        };
        let text = serde_json::to_string_pretty(&record).expect("SoulFillInState 可序列化");
        match crate::bot_files::atomic_write(&soul_fill_in_path(files.dir()), &text) {
            Ok(()) => {
                let mut extra = serde_json::Map::new();
                extra.insert(HOST_ORIGIN_KEY.into(), Value::from("host"));
                out.push(
                    EntryDraft::new(SOUL_FILL_IN_ENTRY_KIND)
                        .with_data(serde_json::to_value(&record).expect("SoulFillInState 可序列化"))
                        .with_model(vec![Message::User(UserMessage {
                            content: Content::Text(soul_fill_in_block(files.dir())),
                            timestamp: request.now,
                            extra,
                        })]),
                );
            }
            // 记不下来就不带：宁可不提示，也不每轮都提示
            Err(error) => {
                tracing::warn!(%error, agent = %resolved.agent_id, "补写 SOUL 的提示状态没写下来，这次不带")
            }
        }
    }

    if shown.is_empty() {
        // 全新 head：`sections::build` 刚把当前文件内容放进 `komo.system`，无需另发文件变更记录。
        return out;
    }

    let (prev_soul_hash, prev_memory_hash, prev_submission) = match &last_sync {
        Some(prev) => (
            prev.soul_hash.as_str(),
            prev.memory_hash.as_str(),
            Some(prev.submission),
        ),
        None => (
            // `komo.system` 已经展示了基线，之前没有同步记录时用它当上一份快照。
            // 注意 worker 不带 SOUL，这里用空串。
            "", "", None,
        ),
    };
    let (base_soul, base_memory);
    let (prev_soul_hash, prev_memory_hash) = if last_sync.is_some() {
        (prev_soul_hash, prev_memory_hash)
    } else {
        base_soul = if resolved.is_task() {
            hash_trimmed("")
        } else {
            section_hash(&shown, SECTION_SOUL)
        };
        base_memory = section_hash(&shown, SECTION_MEMORY_FILE);
        (base_soul.as_str(), base_memory.as_str())
    };

    let base_shared;
    let prev_shared_hash = match &last_sync {
        Some(prev) if !prev.shared_hash.is_empty() => prev.shared_hash.as_str(),
        _ => {
            base_shared = section_hash(&shown, SECTION_SHARED_MEMORY);
            base_shared.as_str()
        }
    };

    let soul_changed = !resolved.is_task() && prev_soul_hash != soul_hash;
    let memory_changed = prev_memory_hash != memory_hash;
    let shared_changed = prev_shared_hash != shared_hash;

    if !soul_changed && !memory_changed && !shared_changed {
        return out;
    }

    let data = SyncData {
        submission: run,
        soul_hash,
        memory_hash,
        shared_hash,
    };
    let mut draft = EntryDraft::new(BOT_FILES_SYNC_ENTRY_KIND)
        .with_data(serde_json::to_value(&data).expect("SyncData 可序列化"));

    // 工具回合之后仍在同一个 Run 里：bot 自己刚改的，并进快照，不重复发变更提示。
    // 同一个 Run 的第一轮之前（或新 Run 开始时）发生的变动视为外部修改，带新全文进提示。
    if !after_tool_round && prev_submission != Some(run) {
        if let Some(notice) = update_notice(
            soul_changed,
            soul,
            memory_changed,
            memory,
            shared_changed,
            shared,
        ) {
            let mut extra = serde_json::Map::new();
            extra.insert(HOST_ORIGIN_KEY.into(), Value::from("host"));
            draft.model = Some(vec![Message::User(UserMessage {
                content: Content::Text(notice),
                timestamp: request.now,
                extra,
            })]);
        }
    }

    out.push(draft);
    out
}
