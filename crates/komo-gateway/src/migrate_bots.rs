//! Gateway 启动期 bot UUID 迁移的 Phase 2：`durable.db`、`aux.db`、Hindsight 标签与启动日志
//! （`docs/lean.md` §9.8、§0）。

use std::collections::BTreeMap;

use komo_config::{BotMigrationState, clear_migration_state, save_migration_state};
use komo_kernel::durable::storage::{ConversationQuery, DocumentQuery, SessionQuery};
use komo_kernel::durable::{DocumentScope, ScanOrder, StorageWrite};
use komo_store::rewrite_bot_ids_in_aux_db;
use serde_json::json;

use crate::service::ServiceError;
use crate::service::durable::sessions::agent_doc;
use crate::service::state::GatewayState;

const RETIRED_AGENT_COST_KIND: &str = "komo.agent_cost";
const COMMIT_CHUNK: usize = 100;

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct MigrationReport {
    pub backup_dir: Option<std::path::PathBuf>,
    pub config_rewritten: bool,
    pub removed_cost_caps: bool,
    pub sessions_rewritten: usize,
    pub session_sources_rewritten: usize,
    pub agent_docs_rewritten: usize,
    pub retired_cost_docs: usize,
    pub automations_rewritten: usize,
    pub cron_firings_rewritten: usize,
    pub suggestions_rewritten: usize,
    pub hindsight_docs_rewritten: usize,
    pub hindsight_pending: usize,
}

/// Phase 2：在 `Db` / `DurableCore` 打开之后、`core.resume()` 与 `look_around::sync_jobs` 之前执行。
///
/// 即使上一次崩溃在 Phase 1 与 Phase 2 之间，这里也会按 `runtime/bot-migration.json` 幂等补完
/// 引用改写。
pub async fn finish(
    state: &GatewayState,
    prepared: Option<BotMigrationState>,
) -> Result<Option<MigrationReport>, ServiceError> {
    let mut report = MigrationReport::default();

    let Some(mut mig) = prepared else {
        // 没有新 bot 迁移，仍顺手清掉遗留的 `komo.agent_cost` 文档（不改别的任何状态）。
        let retired = retire_agent_cost_docs(&state.durable.storage).await?;
        if retired > 0 {
            tracing::info!(
                retired_cost_docs = retired,
                "已退役遗留的 komo.agent_cost 文档"
            );
            report.retired_cost_docs = retired;
            return Ok(Some(report));
        }
        return Ok(None);
    };

    report.backup_dir = mig.backup_dir.clone();
    report.config_rewritten = mig.config_rewritten;
    report.removed_cost_caps = mig.removed_cost_caps;

    let pending_db_mapping: BTreeMap<String, String> = mig
        .bots
        .iter()
        .filter(|entry| !entry.db_done && entry.old_id != entry.uuid)
        .map(|entry| (entry.old_id.clone(), entry.uuid.clone()))
        .collect();

    if !pending_db_mapping.is_empty() {
        rewrite_sessions(&state.durable.storage, &pending_db_mapping, &mut report).await?;
        rewrite_agent_docs(&state.durable.storage, &pending_db_mapping, &mut report).await?;
        let aux = rewrite_bot_ids_in_aux_db(&state.db, &pending_db_mapping)
            .await
            .map_err(|e| ServiceError::Store(format!("改写 aux.db bot 引用失败：{e}")))?;
        report.automations_rewritten = aux.automations;
        report.cron_firings_rewritten = aux.cron_firings;
        report.suggestions_rewritten = aux.suggestions;
    }

    report.retired_cost_docs = retire_agent_cost_docs(&state.durable.storage).await?;

    for entry in &mut mig.bots {
        entry.db_done = true;
    }

    let backend = state.memory_service.backend();
    for entry in &mut mig.bots {
        if entry.hindsight_done {
            continue;
        }
        if entry.old_id == entry.uuid {
            entry.hindsight_done = true;
            continue;
        }
        let Some(backend) = backend else {
            entry.hindsight_done = true;
            continue;
        };
        let old_tag = format!("scope:agent:{}", entry.old_id);
        let new_tag = format!("scope:agent:{}", entry.uuid);
        match backend.rewrite_tag(&old_tag, &new_tag).await {
            Ok(updated) => {
                report.hindsight_docs_rewritten += updated;
                entry.hindsight_done = true;
            }
            Err(error) => {
                report.hindsight_pending += 1;
                tracing::warn!(
                    old_id = %entry.old_id,
                    uuid = %entry.uuid,
                    %error,
                    "迁移 Hindsight scope:agent 标签失败，下次启动会继续重试"
                );
            }
        }
    }

    for entry in &mig.bots {
        tracing::info!(
            old_id = %entry.old_id,
            uuid = %entry.uuid,
            dir = %format!("bots/{}", entry.dir_name),
            moved_files = ?entry.moved_files,
            hindsight_done = entry.hindsight_done,
            "bot 迁移记录"
        );
    }
    tracing::info!(
        backup_dir = ?report.backup_dir,
        config_rewritten = report.config_rewritten,
        removed_cost_caps = report.removed_cost_caps,
        sessions = report.sessions_rewritten,
        session_sources = report.session_sources_rewritten,
        agent_docs = report.agent_docs_rewritten,
        retired_cost_docs = report.retired_cost_docs,
        automations = report.automations_rewritten,
        cron_firings = report.cron_firings_rewritten,
        suggestions = report.suggestions_rewritten,
        hindsight_docs = report.hindsight_docs_rewritten,
        hindsight_pending = report.hindsight_pending,
        "bot UUID 迁移完成"
    );

    if mig.is_complete() {
        clear_migration_state(&mig)?;
    } else {
        save_migration_state(&mig)?;
    }

    Ok(Some(report))
}

async fn rewrite_sessions(
    storage: &std::sync::Arc<dyn komo_kernel::durable::Storage>,
    mapping: &BTreeMap<String, String>,
    report: &mut MigrationReport,
) -> Result<(), ServiceError> {
    let query = SessionQuery {
        order: Some(ScanOrder::Ascending),
        ..SessionQuery::default()
    };
    let mut cursor = None;
    let mut writes = Vec::new();
    loop {
        let page = storage
            .scan_sessions(&query, 256, cursor.as_ref())
            .await
            .map_err(|e| ServiceError::Store(format!("扫描 durable.db sessions 失败：{e}")))?;
        for mut record in page.items {
            let mut changed = false;
            if let Some(old_agent) = record.agent.as_deref()
                && let Some(new_id) = mapping.get(old_agent)
                && old_agent != new_id
            {
                record.agent = Some(new_id.clone());
                report.sessions_rewritten += 1;
                changed = true;
            }
            if let Some(source) = record.source.as_deref()
                && let Some(old_agent) = source.strip_prefix("cron:look-around:")
                && let Some(new_id) = mapping.get(old_agent)
                && old_agent != new_id
            {
                record.source = Some(format!("cron:look-around:{new_id}"));
                report.session_sources_rewritten += 1;
                changed = true;
            }
            if changed {
                writes.push(StorageWrite::Session(record));
            }
        }
        match page.next {
            Some(next) => cursor = Some(next),
            None => break,
        }
    }
    commit_chunks(storage, writes).await
}

async fn rewrite_agent_docs(
    storage: &std::sync::Arc<dyn komo_kernel::durable::Storage>,
    mapping: &BTreeMap<String, String>,
    report: &mut MigrationReport,
) -> Result<(), ServiceError> {
    let query = ConversationQuery::default();
    let mut cursor = None;
    let mut writes = Vec::new();
    loop {
        let page = storage
            .scan_conversations(&query, 256, cursor.as_ref())
            .await
            .map_err(|e| ServiceError::Store(format!("扫描 durable.db conversations 失败：{e}")))?;
        for conv in page.items {
            let Some(mut doc) = storage
                .find_document(&agent_doc::address(conv.id))
                .await
                .map_err(|e| ServiceError::Store(format!("读取 komo.agent 失败：{e}")))?
            else {
                continue;
            };
            let Some(old_agent) = doc.value.get("agent").and_then(|v| v.as_str()) else {
                continue;
            };
            let Some(new_id) = mapping.get(old_agent) else {
                continue;
            };
            if old_agent == new_id {
                continue;
            }
            if let Some(obj) = doc.value.as_object_mut() {
                obj.insert("agent".to_owned(), json!(new_id));
                writes.push(StorageWrite::DocumentChange {
                    id: doc.id,
                    version: doc.version,
                    value: doc.value,
                });
                report.agent_docs_rewritten += 1;
            }
        }
        match page.next {
            Some(next) => cursor = Some(next),
            None => break,
        }
    }
    commit_chunks(storage, writes).await
}

async fn retire_agent_cost_docs(
    storage: &std::sync::Arc<dyn komo_kernel::durable::Storage>,
) -> Result<usize, ServiceError> {
    let query = DocumentQuery {
        scope: DocumentScope::Session,
        kind: Some(RETIRED_AGENT_COST_KIND.to_owned()),
    };
    let mut cursor = None;
    let mut writes = Vec::new();
    let mut retired = 0usize;
    loop {
        let page = storage
            .scan_documents(&query, 256, cursor.as_ref())
            .await
            .map_err(|e| ServiceError::Store(format!("扫描 komo.agent_cost 失败：{e}")))?;
        for doc in page.items {
            writes.push(StorageWrite::DocumentRetire { id: doc.id });
            retired += 1;
        }
        match page.next {
            Some(next) => cursor = Some(next),
            None => break,
        }
    }
    commit_chunks(storage, writes).await?;
    Ok(retired)
}

async fn commit_chunks(
    storage: &std::sync::Arc<dyn komo_kernel::durable::Storage>,
    writes: Vec<StorageWrite>,
) -> Result<(), ServiceError> {
    for chunk in writes.chunks(COMMIT_CHUNK) {
        storage
            .commit(chunk)
            .await
            .map_err(|e| ServiceError::Store(format!("提交迁移写入失败：{e}")))?;
    }
    Ok(())
}
