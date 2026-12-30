//! 登录状态仓储（`docs/redesign.md` §2.9）：网页会话 cookie，落在 `aux.db` 的
//! `auth_sessions`。
//!
//! 只认**令牌的哈希**：Gateway 签发时算一次 SHA-256 交进来，之后每次请求拿 cookie 重算
//! 再查。表里没有明文，库文件被读走也换不出登录状态。列表与吊销用 `id`（UUIDv7，与令牌无关）。
//!
//! 过期是读时判的：[`TursoAuthRepo::find`] 对过期的行答 `None`，不顺手删（读不抢写锁）；清理走
//! [`TursoAuthRepo::purge_expired`]。

use jiff::Timestamp;
use komo_kernel::traits::StoreError;
use komo_kernel::types::ids::uuid_v7_at;

use crate::db::{BoxFuture, Db, from_ts, from_ts_opt, map_toasty, to_ts, to_ts_opt};
use crate::models::AuthSessionRow;

/// 只剩浏览器会话这一种；旧库里的 `device` 行（已去掉的设备令牌）读不出来，也就登录不了。
const WEB: &str = "web";

/// 一条登录状态（不含令牌，也不含哈希）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthSessionRecord {
    pub id: String,
    pub subject: String,
    pub email: Option<String>,
    pub label: String,
    pub created_at: Timestamp,
    pub last_used_at: Timestamp,
    /// `None` = 不过期。
    pub expires_at: Option<Timestamp>,
}

/// 新建一条要的东西。
#[derive(Debug, Clone)]
pub struct NewAuthSession {
    /// 令牌的 SHA-256 十六进制。
    pub token_hash: String,
    pub subject: String,
    pub email: Option<String>,
    pub label: String,
    pub now: Timestamp,
    pub expires_at: Option<Timestamp>,
}

/// Turso 上的登录状态仓储。
#[derive(Debug, Clone)]
pub struct TursoAuthRepo {
    db: Db,
}

impl TursoAuthRepo {
    pub fn new(db: Db) -> Self {
        Self { db }
    }

    pub async fn create(&self, new: NewAuthSession) -> Result<AuthSessionRecord, StoreError> {
        let id = uuid_v7_at(new.now).to_string();
        self.db
            .with_write_retry(move |ex| {
                let new = new.clone();
                let id = id.clone();
                Box::pin(async move {
                    toasty::create!(AuthSessionRow {
                        id: id.clone(),
                        kind: WEB,
                        token_hash: new.token_hash.clone(),
                        subject: new.subject.clone(),
                        email: new.email.clone(),
                        label: new.label.clone(),
                        created_at: to_ts(new.now),
                        last_used_at: to_ts(new.now),
                        expires_at: to_ts_opt(new.expires_at),
                    })
                    .exec(ex)
                    .await
                    .map_err(map_toasty)?;
                    Ok(AuthSessionRecord {
                        id,
                        subject: new.subject,
                        email: new.email,
                        label: new.label,
                        created_at: new.now,
                        last_used_at: new.now,
                        expires_at: new.expires_at,
                    })
                }) as BoxFuture<'_, Result<AuthSessionRecord, StoreError>>
            })
            .await
    }

    /// 按令牌哈希找一条没过期的。
    pub async fn find(
        &self,
        token_hash: &str,
        now: Timestamp,
    ) -> Result<Option<AuthSessionRecord>, StoreError> {
        let token_hash = token_hash.to_string();
        self.db
            .read(move |ex| {
                let token_hash = token_hash.clone();
                Box::pin(async move {
                    let rows = AuthSessionRow::filter(
                        AuthSessionRow::fields()
                            .token_hash()
                            .eq(token_hash.as_str()),
                    )
                    .exec(ex)
                    .await
                    .map_err(map_toasty)?;
                    Ok(rows
                        .iter()
                        .filter_map(record_of)
                        .find(|record| !expired(record, now)))
                }) as BoxFuture<'_, Result<Option<AuthSessionRecord>, StoreError>>
            })
            .await
    }

    /// 记一次使用，顺带（给了的话）把过期时间往后推。已经被吊销的 id 什么都不做。
    pub async fn touch(
        &self,
        id: &str,
        now: Timestamp,
        expires_at: Option<Timestamp>,
    ) -> Result<(), StoreError> {
        let id = id.to_string();
        self.db
            .with_write_retry(move |ex| {
                let id = id.clone();
                Box::pin(async move {
                    let Some(mut row) = AuthSessionRow::filter_by_id(&id)
                        .first()
                        .exec(ex)
                        .await
                        .map_err(map_toasty)?
                    else {
                        return Ok(());
                    };
                    let expires = expires_at.map(to_ts).unwrap_or(row.expires_at);
                    row.update()
                        .last_used_at(to_ts(now))
                        .expires_at(expires)
                        .exec(ex)
                        .await
                        .map_err(map_toasty)?;
                    Ok(())
                }) as BoxFuture<'_, Result<(), StoreError>>
            })
            .await
    }

    /// 没过期的全部，最近用过的在前。
    pub async fn list(&self, now: Timestamp) -> Result<Vec<AuthSessionRecord>, StoreError> {
        self.db
            .read(move |ex| {
                Box::pin(async move {
                    let rows = AuthSessionRow::all().exec(ex).await.map_err(map_toasty)?;
                    let mut out: Vec<AuthSessionRecord> = rows
                        .iter()
                        .filter_map(record_of)
                        .filter(|record| !expired(record, now))
                        .collect();
                    out.sort_by(|a, b| {
                        b.last_used_at
                            .cmp(&a.last_used_at)
                            .then_with(|| b.id.cmp(&a.id))
                    });
                    Ok(out)
                }) as BoxFuture<'_, Result<Vec<AuthSessionRecord>, StoreError>>
            })
            .await
    }

    /// 吊销一条；有这条才答 `true`。
    pub async fn revoke(&self, id: &str) -> Result<bool, StoreError> {
        let id = id.to_string();
        self.db
            .with_write_retry(move |ex| {
                let id = id.clone();
                Box::pin(async move {
                    let Some(row) = AuthSessionRow::filter_by_id(&id)
                        .first()
                        .exec(ex)
                        .await
                        .map_err(map_toasty)?
                    else {
                        return Ok(false);
                    };
                    row.delete().exec(ex).await.map_err(map_toasty)?;
                    Ok(true)
                }) as BoxFuture<'_, Result<bool, StoreError>>
            })
            .await
    }

    /// 吊销令牌哈希对应的那条（退出登录用）。
    pub async fn revoke_by_hash(&self, token_hash: &str) -> Result<bool, StoreError> {
        let token_hash = token_hash.to_string();
        self.db
            .with_write_retry(move |ex| {
                let token_hash = token_hash.clone();
                Box::pin(async move {
                    let rows = AuthSessionRow::filter(
                        AuthSessionRow::fields()
                            .token_hash()
                            .eq(token_hash.as_str()),
                    )
                    .exec(ex)
                    .await
                    .map_err(map_toasty)?;
                    let mut any = false;
                    for row in rows {
                        if row.kind == WEB {
                            row.delete().exec(ex).await.map_err(map_toasty)?;
                            any = true;
                        }
                    }
                    Ok(any)
                }) as BoxFuture<'_, Result<bool, StoreError>>
            })
            .await
    }

    /// 删掉已过期的，返回删了几条。
    pub async fn purge_expired(&self, now: Timestamp) -> Result<usize, StoreError> {
        self.db
            .with_write_retry(move |ex| {
                Box::pin(async move {
                    let rows = AuthSessionRow::all().exec(ex).await.map_err(map_toasty)?;
                    let mut removed = 0usize;
                    for row in rows {
                        let stale = from_ts_opt(row.expires_at).is_some_and(|at| at <= now);
                        if stale {
                            row.delete().exec(ex).await.map_err(map_toasty)?;
                            removed += 1;
                        }
                    }
                    Ok(removed)
                }) as BoxFuture<'_, Result<usize, StoreError>>
            })
            .await
    }
}

fn expired(record: &AuthSessionRecord, now: Timestamp) -> bool {
    record.expires_at.is_some_and(|at| at <= now)
}

fn record_of(row: &AuthSessionRow) -> Option<AuthSessionRecord> {
    (row.kind == WEB).then(|| AuthSessionRecord {
        id: row.id.clone(),
        subject: row.subject.clone(),
        email: row.email.clone(),
        label: row.label.clone(),
        created_at: from_ts(row.created_at),
        last_used_at: from_ts(row.last_used_at),
        expires_at: from_ts_opt(row.expires_at),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::SignedDuration;

    const T0: Timestamp = jiff::Timestamp::constant(1793520000, 0) /* 2026-11-01T08:00:00Z */;

    fn days(n: i64) -> SignedDuration {
        SignedDuration::from_hours(24 * n)
    }

    fn new(hash: &str, expires: Option<Timestamp>) -> NewAuthSession {
        NewAuthSession {
            token_hash: hash.into(),
            subject: "u-1".into(),
            email: None,
            label: "x".into(),
            now: T0,
            expires_at: expires,
        }
    }

    /// `expires_at` 正好等于现在就是过期；续期只往后推；吊销的 id 再续期什么也不做。
    #[tokio::test]
    async fn find_stops_at_expiry_and_touch_only_moves_forward() {
        let repo = TursoAuthRepo::new(Db::open_memory().await.unwrap());
        let edge = T0 + days(30);
        let web = repo.create(new("h-web", Some(edge))).await.unwrap();

        let find = async |hash: &str, now| repo.find(hash, now).await.unwrap();
        assert!(find("h-web", T0).await.is_some());
        assert!(find("nope", T0).await.is_none());
        assert!(
            find("h-web", edge - SignedDuration::from_secs(1))
                .await
                .is_some()
        );
        assert!(find("h-web", edge).await.is_none(), "到点即过期");

        // 给了新的过期时间才动它；不给只记使用时刻。
        let later = T0 + SignedDuration::from_hours(1);
        repo.touch(&web.id, later, None).await.unwrap();
        let record = find("h-web", later).await.unwrap();
        assert_eq!(record.last_used_at, later);
        assert_eq!(record.expires_at, Some(edge));
        repo.touch(&web.id, later, Some(later + days(30)))
            .await
            .unwrap();
        let record = find("h-web", later).await.unwrap();
        assert_eq!(record.expires_at, Some(later + days(30)));

        assert!(repo.revoke_by_hash("h-web").await.unwrap());
        assert!(!repo.revoke_by_hash("h-web").await.unwrap());
        repo.touch(&web.id, later, Some(later)).await.unwrap();
        assert!(find("h-web", later).await.is_none());

        let other = repo.create(new("h-2", None)).await.unwrap();
        assert!(repo.revoke(&other.id).await.unwrap());
        assert!(!repo.revoke(&other.id).await.unwrap());
    }

    /// 以前给桌面 App / 命令行签发、不过期的设备令牌：升级后认不出，清单里也没有。
    #[tokio::test]
    async fn a_device_row_from_an_older_version_no_longer_signs_in() {
        let db = Db::open_memory().await.unwrap();
        let repo = TursoAuthRepo::new(db.clone());
        let row = repo.create(new("h-dev", None)).await.unwrap();
        db.with_write_retry(move |ex| {
            let id = row.id.clone();
            Box::pin(async move {
                let mut row = AuthSessionRow::filter_by_id(&id)
                    .first()
                    .exec(ex)
                    .await
                    .map_err(map_toasty)?
                    .expect("刚建的那条");
                row.update()
                    .kind("device")
                    .exec(ex)
                    .await
                    .map_err(map_toasty)
            }) as BoxFuture<'_, Result<(), StoreError>>
        })
        .await
        .unwrap();
        assert!(repo.find("h-dev", T0).await.unwrap().is_none());
        assert!(repo.list(T0).await.unwrap().is_empty());
    }

    /// 清过期：到点的删、没到点与不过期的留；清单不含过期的。
    #[tokio::test]
    async fn purge_removes_only_what_has_expired() {
        let repo = TursoAuthRepo::new(Db::open_memory().await.unwrap());
        for (hash, expires) in [
            ("a", Some(T0 + days(1))),
            ("b", Some(T0 + days(3))),
            ("c", None),
        ] {
            repo.create(new(hash, expires)).await.unwrap();
        }
        let now = T0 + days(2);
        assert_eq!(repo.list(now).await.unwrap().len(), 2, "清单不含过期的");
        assert_eq!(repo.purge_expired(now).await.unwrap(), 1);
        assert_eq!(repo.purge_expired(now).await.unwrap(), 0);
        assert_eq!(repo.list(T0 + days(4)).await.unwrap().len(), 1);
    }
}
