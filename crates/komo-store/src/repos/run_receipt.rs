//! 每轮回执（`models::run_receipt`）的读写。没有 kernel trait：只有 gateway 用。

use jiff::Timestamp;
use komo_kernel::traits::{RepoError, StoreError};
use komo_kernel::types::ids::uuid_v7_at;

use crate::db::{BoxFuture, Db, map_toasty, to_ts};
use crate::models::RunReceiptRow;

/// 要记的一行回执。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewRunReceipt {
    pub request_key: String,
    pub session: String,
    pub run: String,
    pub kind: String,
    pub target: String,
    pub title: String,
    pub detail: String,
}

/// 读出来的一行。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredRunReceipt {
    pub run: String,
    pub kind: String,
    pub target: String,
    pub title: String,
    pub detail: String,
    /// unix 纳秒。
    pub created_at: i64,
}

#[derive(Debug, Clone)]
pub struct TursoRunReceiptRepo {
    db: Db,
}

impl TursoRunReceiptRepo {
    pub fn new(db: Db) -> Self {
        Self { db }
    }

    /// 记一行；同一个请求键已经记过就什么都不做。
    pub async fn add(&self, receipt: NewRunReceipt, now: Timestamp) -> Result<(), RepoError> {
        self.db
            .with_write_retry(move |ex| {
                let receipt = receipt.clone();
                Box::pin(async move {
                    // 走 `run_receipts_request_key` 索引。
                    let seen = RunReceiptRow::filter(
                        RunReceiptRow::fields()
                            .request_key()
                            .eq(receipt.request_key.clone()),
                    )
                    .first()
                    .exec(&mut *ex)
                    .await
                    .map_err(map_toasty)?;
                    if seen.is_some() {
                        return Ok(());
                    }
                    toasty::create!(RunReceiptRow {
                        id: uuid_v7_at(now).to_string(),
                        request_key: receipt.request_key,
                        session_id: receipt.session,
                        run_id: receipt.run,
                        kind: receipt.kind,
                        target: receipt.target,
                        title: receipt.title,
                        detail: receipt.detail,
                        created_at: to_ts(now),
                    })
                    .exec(ex)
                    .await
                    .map_err(map_toasty)?;
                    Ok(())
                }) as BoxFuture<'_, Result<(), StoreError>>
            })
            .await
            .map_err(RepoError::from)
    }

    /// 一个会话的回执，按时间先后。
    pub async fn of_session(&self, session: &str) -> Result<Vec<StoredRunReceipt>, RepoError> {
        let session = session.to_owned();
        self.db
            .read(move |ex| {
                let session = session.clone();
                Box::pin(async move {
                    // 走 `run_receipts_session` 索引。
                    let mut rows =
                        RunReceiptRow::filter(RunReceiptRow::fields().session_id().eq(session))
                            .exec(&mut *ex)
                            .await
                            .map_err(map_toasty)?;
                    // 同一刻记的按 id（UUIDv7）排，先后固定。
                    rows.sort_by(|a, b| (a.created_at, &a.id).cmp(&(b.created_at, &b.id)));
                    Ok(rows
                        .into_iter()
                        .map(|row| StoredRunReceipt {
                            run: row.run_id,
                            kind: row.kind,
                            target: row.target,
                            title: row.title,
                            detail: row.detail,
                            created_at: row.created_at,
                        })
                        .collect())
                }) as BoxFuture<'_, Result<Vec<StoredRunReceipt>, StoreError>>
            })
            .await
            .map_err(RepoError::from)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn receipt(key: &str, session: &str) -> NewRunReceipt {
        NewRunReceipt {
            request_key: key.into(),
            session: session.into(),
            run: "run-1".into(),
            kind: "automation".into(),
            target: "a1".into(),
            title: "开热水器".into(),
            detail: "0 18 * * *".into(),
        }
    }

    #[tokio::test]
    async fn the_same_request_key_is_recorded_once_and_reads_are_per_session() {
        let db = Db::open_memory().await.unwrap();
        let repo = TursoRunReceiptRepo::new(db);
        let now = Timestamp::from_second(1_700_000_000).unwrap();
        repo.add(receipt("k1", "s1"), now).await.unwrap();
        repo.add(receipt("k1", "s1"), now).await.unwrap();
        repo.add(receipt("k2", "s2"), now).await.unwrap();
        // 去重只看请求键，不看会话。
        repo.add(receipt("k1", "s2"), now).await.unwrap();
        let rows = repo.of_session("s1").await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].title, "开热水器");
        assert_eq!(repo.of_session("s2").await.unwrap().len(), 1);
    }
}
