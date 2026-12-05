//! 一次性迁移：`aux.db` 里的内置记忆交给 Hindsight（`docs/lean.md` §5.7）。
//!
//! 迁生效的与候选的；已遗忘、被取代、归档的不迁（那是内置记忆自己的生命周期，不是事实了）。
//! 每条的幂等键是 `builtin:<id>@<revision>`：重跑只是覆盖，不会存两份，所以失败的几条可以直接再跑一遍。
//! 标签 `scope:<作用域>`、`origin:builtin`，`timestamp` 用创建时间；使用方式与条件、种类与来源写进 `context`，
//! 归属的目标写进元数据。**读 `aux.db`，不改它**：`memory_items` 表留 30 天再由 `komo doctor` 提示清理。

use komo_kernel::protocol::http::MemoryMigrateResponse;
use komo_kernel::traits::StoreError;
use komo_store::{Db, LegacyMemory, list_legacy_memories};

use super::backend::{Backend, Retain};

/// 值得迁的状态。
const MIGRATED_STATES: [&str; 2] = ["active", "candidate"];

pub(super) fn key_of(memory: &LegacyMemory) -> String {
    format!("builtin:{}@{}", memory.id, memory.revision)
}

fn context_of(memory: &LegacyMemory) -> String {
    let mut parts = vec![
        "komo 内置记忆迁移".to_owned(),
        format!("种类 {}", memory.kind),
        format!("来源 {}", memory.provenance),
        format!("状态 {}", memory.state),
    ];
    if memory.confirmation == "user_confirmed" {
        parts.push("操作者确认过".to_owned());
    }
    if let Some(application) = &memory.application {
        parts.push(format!("使用方式 {application}"));
    }
    if let Some(when) = &memory.applies_when {
        parts.push(format!("适用条件：{when}"));
    }
    parts.join("；")
}

pub(super) async fn run(
    db: &Db,
    backend: &dyn Backend,
    dry_run: bool,
) -> Result<MemoryMigrateResponse, StoreError> {
    let memories: Vec<LegacyMemory> = list_legacy_memories(db)
        .await?
        .into_iter()
        .filter(|memory| MIGRATED_STATES.contains(&memory.state.as_str()))
        .collect();
    let mut out = MemoryMigrateResponse {
        total: memories.len() as u64,
        ..MemoryMigrateResponse::default()
    };
    if dry_run {
        return Ok(out);
    }
    for memory in &memories {
        let mut metadata = vec![
            ("builtin_id".to_owned(), memory.id.clone()),
            ("builtin_revision".to_owned(), memory.revision.to_string()),
        ];
        if let Some(matter) = &memory.belongs_to {
            metadata.push(("belongs_to".to_owned(), matter.clone()));
        }
        let item = Retain {
            key: key_of(memory),
            text: &memory.content,
            scope: memory.scope.clone(),
            tags: vec!["origin:builtin".to_owned()],
            context: context_of(memory),
            at: memory.created_at,
            metadata,
        };
        match backend.retain(&item).await {
            Ok(()) => out.sent += 1,
            Err(error) => {
                out.failed += 1;
                out.first_error.get_or_insert_with(|| error.to_string());
            }
        }
    }
    Ok(out)
}
