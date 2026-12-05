//! 内置记忆的只读取数（`docs/lean.md` §5.7）：迁移到 Hindsight 用。
//!
//! 内置记忆的存储、检索与整理已经下线，`memory_items` 表留在 `aux.db` 里不删（30 天后由 `komo doctor`
//! 提示清理）。这里只把行读成一份平的值，迁移按它交给 Hindsight；不写、不建索引、不升 revision。

use jiff::Timestamp;
use komo_kernel::traits::StoreError;
use komo_kernel::types::memory::MemoryScope;

use crate::db::{Db, decode, from_ts, map_toasty};
use crate::models::MemoryItemRow;

/// 一条内置记忆，按它在表里的样子读出来。种类、状态、来源这些枚举保持原来的字符串
/// （`preference` / `active` / `user_statement` …），迁移只是把它们写进 Hindsight 的 `context`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegacyMemory {
    pub id: String,
    pub revision: u32,
    pub content: String,
    pub kind: String,
    pub scope: MemoryScope,
    pub state: String,
    pub provenance: String,
    pub confirmation: String,
    pub application: Option<String>,
    pub applies_when: Option<String>,
    pub belongs_to: Option<String>,
    pub created_at: Timestamp,
}

/// 全部行，按创建先后。
pub async fn list_legacy_memories(db: &Db) -> Result<Vec<LegacyMemory>, StoreError> {
    let mut rows = db
        .read(|ex| Box::pin(async move { MemoryItemRow::all().exec(ex).await.map_err(map_toasty) }))
        .await?;
    rows.sort_by(|a, b| (a.created_at, &a.id).cmp(&(b.created_at, &b.id)));
    rows.into_iter()
        .map(|row| {
            Ok(LegacyMemory {
                scope: decode(&row.scope, "memory_items.scope")?,
                revision: u32::try_from(row.revision).unwrap_or(1),
                created_at: from_ts(row.created_at),
                id: row.id,
                content: row.content,
                kind: row.kind,
                state: row.state,
                provenance: row.provenance,
                confirmation: row.confirmation,
                application: row.application,
                applies_when: row.applies_when,
                belongs_to: row.belongs_to,
            })
        })
        .collect()
}

/// 往 `memory_items` 直接写一行，造迁移的输入（内置记忆的仓储已经下线，没有别的写入口）。只给测试用。
#[cfg(any(test, feature = "test-support"))]
pub async fn seed_legacy_memory(db: &Db, memory: &LegacyMemory) -> Result<(), StoreError> {
    use crate::db::{BoxFuture, encode, to_ts};

    let memory = memory.clone();
    let scope = encode(&memory.scope)?;
    db.with_write_retry(move |ex| {
        let (memory, scope) = (memory.clone(), scope.clone());
        Box::pin(async move {
            toasty::create!(MemoryItemRow {
                id: memory.id,
                revision: i64::from(memory.revision),
                content: memory.content,
                content_hash: "h",
                kind: memory.kind,
                scope_kind: "personal",
                scope,
                provenance: memory.provenance,
                confirmation: memory.confirmation,
                state: memory.state,
                observed_at: 0_i64,
                valid_until: 0_i64,
                created_at: to_ts(memory.created_at),
                updated_at: to_ts(memory.created_at),
                extraction: "{}",
                usage_count: 0_i64,
                last_used_at: 0_i64,
                supersedes: None as Option<String>,
                superseded_by: None as Option<String>,
                consolidated_at: None as Option<i64>,
                adopted_count: None as Option<i64>,
                last_adopted_at: None as Option<i64>,
                application: memory.application,
                applies_when: memory.applies_when,
                belongs_to: memory.belongs_to,
            })
            .exec(ex)
            .await
            .map_err(map_toasty)?;
            Ok(())
        }) as BoxFuture<'_, Result<(), StoreError>>
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn memory(id: &str, state: &str, scope: MemoryScope, created_secs: i64) -> LegacyMemory {
        LegacyMemory {
            id: id.into(),
            revision: 2,
            content: "客厅空调设 26 度".into(),
            kind: "preference".into(),
            scope,
            state: state.into(),
            provenance: "user_statement".into(),
            confirmation: "unconfirmed".into(),
            application: Some("convention".into()),
            applies_when: Some("开空调时".into()),
            belongs_to: None,
            created_at: Timestamp::from_second(created_secs).unwrap(),
        }
    }

    #[tokio::test]
    async fn legacy_rows_are_read_flat_in_creation_order() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::connect(dir.path().join("aux.db")).await.unwrap();
        let agent = MemoryScope::Agent {
            agent_id: "helper".into(),
        };
        seed_legacy_memory(&db, &memory("m-2", "candidate", agent.clone(), 2_000))
            .await
            .unwrap();
        seed_legacy_memory(&db, &memory("m-1", "active", MemoryScope::Personal, 1_000))
            .await
            .unwrap();

        let rows = list_legacy_memories(&db).await.unwrap();
        let ids: Vec<&str> = rows.iter().map(|row| row.id.as_str()).collect();
        assert_eq!(ids, ["m-1", "m-2"]);
        assert_eq!(rows[0].scope, MemoryScope::Personal);
        assert_eq!(rows[1].scope, agent);
        assert_eq!(rows[0].revision, 2);
        assert_eq!(rows[0].application.as_deref(), Some("convention"));
        assert_eq!(rows[0].applies_when.as_deref(), Some("开空调时"));
        assert_eq!(rows[0].created_at.as_second(), 1_000);
    }
}
