//! 资料库（`models::library_item`、`models::library_version`）的读写。没有 kernel trait：只有 App 的 `library` 用。

use std::collections::HashMap;

use jiff::Timestamp;
use komo_kernel::traits::{RepoError, StoreError};
use komo_kernel::types::ids::uuid_v7_at;

use crate::db::{BoxFuture, Db, map_toasty, to_ts};
use crate::models::{LibraryItemRow, LibraryVersionRow};

/// 一个文件的一版。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibraryFile {
    pub id: String,
    pub name: String,
    pub size: i64,
    pub digest: String,
}

/// 要放进来的一样东西；`file` 空着的是链接。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewDelivery {
    pub bot: String,
    /// 更新指定的那一条；没给就按 `source` 找，找不到新建。
    pub item: Option<String>,
    pub source: String,
    /// 没给时：新建用 `fallback_title`，更新保留原来的。
    pub title: Option<String>,
    pub fallback_title: String,
    pub session: String,
    pub file: Option<LibraryFile>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredLibraryItem {
    pub id: String,
    pub bot: String,
    pub source: String,
    pub title: String,
    pub starred: bool,
    pub version: i64,
    pub session: String,
    /// unix 纳秒。
    pub created_at: i64,
    pub updated_at: i64,
    /// 最新一版；链接没有。
    pub file: Option<LibraryFile>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeliveryOutcome {
    Added,
    Updated,
    /// 内容和标题都和最新一版一样。
    Unchanged,
}

const FILE: &str = "file";
const LINK: &str = "link";

#[derive(Debug, Clone)]
pub struct TursoLibraryRepo {
    db: Db,
}

fn stored(row: LibraryItemRow, file: Option<LibraryFile>) -> StoredLibraryItem {
    StoredLibraryItem {
        id: row.id,
        bot: row.bot_id,
        source: row.source,
        title: row.title,
        starred: row.starred,
        version: row.version,
        session: row.session_id,
        created_at: row.created_at,
        updated_at: row.updated_at,
        file,
    }
}

fn file_of(row: LibraryVersionRow) -> LibraryFile {
    LibraryFile {
        id: row.id,
        name: row.file_name,
        size: row.size_bytes,
        digest: row.digest,
    }
}

async fn latest(
    ex: &mut dyn toasty::Executor,
    item: &LibraryItemRow,
) -> Result<Option<LibraryFile>, StoreError> {
    let rows = LibraryVersionRow::filter(LibraryVersionRow::fields().item_id().eq(item.id.clone()))
        .exec(ex)
        .await
        .map_err(map_toasty)?;
    Ok(rows
        .into_iter()
        .find(|row| row.version == item.version)
        .map(file_of))
}

async fn item(ex: &mut dyn toasty::Executor, id: &str) -> Result<LibraryItemRow, StoreError> {
    LibraryItemRow::filter_by_id(id)
        .first()
        .exec(ex)
        .await
        .map_err(map_toasty)?
        .ok_or_else(|| missing(id))
}

fn missing(id: &str) -> StoreError {
    StoreError::NotFound {
        what: format!("资料 {id}"),
    }
}

impl TursoLibraryRepo {
    pub fn new(db: Db) -> Self {
        Self { db }
    }

    /// 放进一样东西。只认 `bot` 自己名下的：指定了别人的条目按找不到算。
    pub async fn deliver(
        &self,
        new: NewDelivery,
        now: Timestamp,
    ) -> Result<(StoredLibraryItem, DeliveryOutcome), RepoError> {
        self.db
            .with_write_retry(move |ex| {
                let new = new.clone();
                Box::pin(async move { deliver_in(ex, new, now).await })
                    as BoxFuture<'_, Result<(StoredLibraryItem, DeliveryOutcome), StoreError>>
            })
            .await
            .map_err(RepoError::from)
    }

    /// 一个 bot 的全部（没给 = 所有 bot 的）：星标的在前，再按更新时间从新到旧。
    pub async fn list(&self, bot: Option<&str>) -> Result<Vec<StoredLibraryItem>, RepoError> {
        let bot = bot.map(str::to_owned);
        self.db
            .read(move |ex| {
                let bot = bot.clone();
                Box::pin(async move {
                    let rows = match bot {
                        Some(bot) => {
                            LibraryItemRow::filter(LibraryItemRow::fields().bot_id().eq(bot))
                                .exec(&mut *ex)
                                .await
                        }
                        None => LibraryItemRow::all().exec(&mut *ex).await,
                    };
                    let mut rows = rows.map_err(map_toasty)?;
                    rows.sort_by(|a, b| {
                        (b.starred, b.updated_at, &b.id).cmp(&(a.starred, a.updated_at, &a.id))
                    });
                    let mut files: HashMap<(String, i64), LibraryFile> = LibraryVersionRow::all()
                        .exec(&mut *ex)
                        .await
                        .map_err(map_toasty)?
                        .into_iter()
                        .map(|row| ((row.item_id.clone(), row.version), file_of(row)))
                        .collect();
                    Ok(rows
                        .into_iter()
                        .map(|row| {
                            let file = files.remove(&(row.id.clone(), row.version));
                            stored(row, file)
                        })
                        .collect())
                }) as BoxFuture<'_, Result<Vec<StoredLibraryItem>, StoreError>>
            })
            .await
            .map_err(RepoError::from)
    }

    pub async fn get(&self, id: &str) -> Result<StoredLibraryItem, RepoError> {
        let id = id.to_owned();
        self.db
            .read(move |ex| {
                let id = id.clone();
                Box::pin(async move {
                    let row = item(&mut *ex, &id).await?;
                    let file = latest(&mut *ex, &row).await?;
                    Ok(stored(row, file))
                }) as BoxFuture<'_, Result<StoredLibraryItem, StoreError>>
            })
            .await
            .map_err(RepoError::from)
    }

    /// 加或去掉星标，不算更新。
    pub async fn star(&self, id: &str, starred: bool) -> Result<(), RepoError> {
        let id = id.to_owned();
        self.db
            .with_write_retry(move |ex| {
                let id = id.clone();
                Box::pin(async move {
                    let mut row = item(&mut *ex, &id).await?;
                    row.update()
                        .starred(starred)
                        .exec(&mut *ex)
                        .await
                        .map_err(map_toasty)
                }) as BoxFuture<'_, Result<(), StoreError>>
            })
            .await
            .map_err(RepoError::from)
    }
}

async fn deliver_in(
    ex: &mut dyn toasty::Executor,
    new: NewDelivery,
    now: Timestamp,
) -> Result<(StoredLibraryItem, DeliveryOutcome), StoreError> {
    let kind = if new.file.is_some() { FILE } else { LINK };
    let found = match &new.item {
        Some(id) => {
            let row = item(&mut *ex, id).await?;
            if row.bot_id != new.bot || row.kind != kind {
                return Err(missing(id));
            }
            Some(row)
        }
        // 走 `library_items_source` 索引。
        None => LibraryItemRow::filter(
            LibraryItemRow::fields()
                .bot_id()
                .eq(new.bot.clone())
                .and(LibraryItemRow::fields().source().eq(new.source.clone())),
        )
        .first()
        .exec(&mut *ex)
        .await
        .map_err(map_toasty)?,
    };
    let stamp = to_ts(now);
    let (id, version, outcome) = match found {
        None => {
            let id = uuid_v7_at(now).to_string();
            toasty::create!(LibraryItemRow {
                id: id.clone(),
                bot_id: new.bot,
                kind: kind.to_owned(),
                source: new.source,
                title: new.title.unwrap_or(new.fallback_title),
                starred: false,
                version: 1,
                session_id: new.session.clone(),
                created_at: stamp,
                updated_at: stamp,
            })
            .exec(&mut *ex)
            .await
            .map_err(map_toasty)?;
            (id, 1, DeliveryOutcome::Added)
        }
        Some(mut row) => {
            let current = latest(&mut *ex, &row).await?;
            let same_file = current.as_ref().map(|file| (&file.name, &file.digest))
                == new.file.as_ref().map(|file| (&file.name, &file.digest));
            let title = new.title.unwrap_or_else(|| row.title.clone());
            if same_file && title == row.title && new.source == row.source {
                return Ok((stored(row, current), DeliveryOutcome::Unchanged));
            }
            let version = if same_file {
                row.version
            } else {
                row.version + 1
            };
            row.update()
                .source(new.source)
                .title(title)
                .version(version)
                .session_id(new.session.clone())
                .updated_at(stamp)
                .exec(&mut *ex)
                .await
                .map_err(map_toasty)?;
            if same_file {
                let row = item(&mut *ex, &row.id).await?;
                return Ok((stored(row, current), DeliveryOutcome::Updated));
            }
            (row.id.clone(), version, DeliveryOutcome::Updated)
        }
    };
    if let Some(file) = new.file.clone() {
        toasty::create!(LibraryVersionRow {
            id: file.id,
            item_id: id.clone(),
            version,
            file_name: file.name,
            size_bytes: file.size,
            digest: file.digest,
            session_id: new.session,
            created_at: stamp,
        })
        .exec(&mut *ex)
        .await
        .map_err(map_toasty)?;
    }
    let row = item(&mut *ex, &id).await?;
    Ok((stored(row, new.file), outcome))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(second: i64) -> Timestamp {
        Timestamp::from_second(1_700_000_000 + second).unwrap()
    }

    fn file(id: &str, digest: &str) -> NewDelivery {
        NewDelivery {
            bot: "a".into(),
            item: None,
            source: "/w/report.md".into(),
            title: None,
            fallback_title: "report.md".into(),
            session: "s1".into(),
            file: Some(LibraryFile {
                id: id.into(),
                name: "report.md".into(),
                size: 3,
                digest: digest.into(),
            }),
        }
    }

    fn link(url: &str) -> NewDelivery {
        NewDelivery {
            source: url.into(),
            fallback_title: url.into(),
            file: None,
            ..file("", "")
        }
    }

    #[tokio::test]
    async fn the_same_source_becomes_a_new_version_only_when_its_content_changes() {
        let repo = TursoLibraryRepo::new(Db::open_memory().await.unwrap());
        let (first, outcome) = repo.deliver(file("v1", "x"), at(0)).await.unwrap();
        assert_eq!(outcome, DeliveryOutcome::Added);
        let (_, outcome) = repo.deliver(file("v2", "x"), at(1)).await.unwrap();
        assert_eq!(outcome, DeliveryOutcome::Unchanged);

        let changed = NewDelivery {
            title: Some("周报".into()),
            session: "s2".into(),
            ..file("v3", "y")
        };
        let (next, outcome) = repo.deliver(changed, at(2)).await.unwrap();
        assert_eq!(outcome, DeliveryOutcome::Updated);
        assert_eq!((next.id.as_str(), next.version), (first.id.as_str(), 2));
        assert_eq!((next.title.as_str(), next.session.as_str()), ("周报", "s2"));
        assert_eq!(next.file.as_ref().unwrap().id, "v3");
        assert_eq!(repo.list(Some("a")).await.unwrap(), vec![next]);
    }

    #[tokio::test]
    async fn a_bot_cannot_update_or_list_another_bots_item() {
        let repo = TursoLibraryRepo::new(Db::open_memory().await.unwrap());
        let (mine, _) = repo.deliver(file("v1", "x"), at(0)).await.unwrap();
        let other = NewDelivery {
            bot: "b".into(),
            item: Some(mine.id.clone()),
            ..file("v2", "y")
        };
        assert!(matches!(
            repo.deliver(other, at(1)).await,
            Err(RepoError::NotFound { .. })
        ));
        // 同一个路径，别的 bot 放的是它自己的一条。
        let same_path = NewDelivery {
            bot: "b".into(),
            ..file("v3", "x")
        };
        let (theirs, outcome) = repo.deliver(same_path, at(2)).await.unwrap();
        assert_eq!(outcome, DeliveryOutcome::Added);
        assert_ne!(theirs.id, mine.id);
        assert_eq!(repo.list(Some("a")).await.unwrap(), vec![mine]);
        assert_eq!(repo.list(None).await.unwrap().len(), 2);
    }

    #[tokio::test]
    async fn starred_items_come_first_then_the_latest() {
        let repo = TursoLibraryRepo::new(Db::open_memory().await.unwrap());
        let (old, _) = repo.deliver(link("https://a.test"), at(0)).await.unwrap();
        repo.deliver(link("https://b.test"), at(1)).await.unwrap();
        repo.deliver(link("https://c.test"), at(2)).await.unwrap();
        repo.star(&old.id, true).await.unwrap();
        let order: Vec<String> = repo
            .list(Some("a"))
            .await
            .unwrap()
            .into_iter()
            .map(|item| item.source)
            .collect();
        assert_eq!(
            order,
            ["https://a.test", "https://c.test", "https://b.test"]
        );
        assert!(repo.star("nope", true).await.is_err());
    }
}
