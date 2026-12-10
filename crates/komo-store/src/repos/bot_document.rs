//! bot 文档的仓储（`docs/memory-redesign.md` §4）：当前版一张表、每一版一张表，一次保存一个事务。

use async_trait::async_trait;
use jiff::Timestamp;
use komo_kernel::traits::{BotDocRepo, RepoError, StoreError};
use komo_kernel::types::bot_doc::{
    BotDoc, DocAuthor, DocChange, DocKey, DocRevision, DocScope, DocWrite, SessionDocRevision,
};
use komo_kernel::types::ids::uuid_v7_at;

use crate::db::{BoxFuture, Db, from_ts, map_toasty, to_ts};
use crate::models::{BotDocumentRevisionRow, BotDocumentRow};

#[derive(Debug, Clone)]
pub struct TursoBotDocRepo {
    db: Db,
}

impl TursoBotDocRepo {
    pub fn new(db: Db) -> Self {
        Self { db }
    }
}

fn key_of(row: &BotDocumentRow) -> Option<DocKey> {
    Some(DocKey {
        scope: DocScope::parse(&row.scope)?,
        bot: row.bot_id.clone(),
        path: row.path.clone(),
    })
}

fn doc_of(row: &BotDocumentRow) -> Option<BotDoc> {
    Some(BotDoc {
        key: key_of(row)?,
        content: row.content.clone(),
        revision: u32::try_from(row.revision).unwrap_or(u32::MAX),
        updated_at: from_ts(row.updated_at),
    })
}

fn matches(row: &BotDocumentRow, key: &DocKey) -> bool {
    row.scope == key.scope.as_str() && row.bot_id == key.bot && row.path == key.path
}

fn empty_to_none(text: &str) -> Option<String> {
    (!text.is_empty()).then(|| text.to_owned())
}

fn revision_of(row: BotDocumentRevisionRow) -> DocRevision {
    DocRevision {
        revision: u32::try_from(row.revision).unwrap_or(u32::MAX),
        change: DocChange {
            author: DocAuthor::parse(&row.author).unwrap_or(DocAuthor::System),
            session: empty_to_none(&row.session_id),
            run: empty_to_none(&row.run_id),
            reason: row.reason.clone(),
        },
        content: row.content,
        created_at: from_ts(row.created_at),
    }
}

#[async_trait]
impl BotDocRepo for TursoBotDocRepo {
    async fn all(&self) -> Result<Vec<BotDoc>, RepoError> {
        self.db
            .read(move |ex| {
                Box::pin(async move {
                    let rows = BotDocumentRow::all()
                        .exec(&mut *ex)
                        .await
                        .map_err(map_toasty)?;
                    Ok(rows.iter().filter_map(doc_of).collect())
                }) as BoxFuture<'_, Result<Vec<BotDoc>, StoreError>>
            })
            .await
            .map_err(RepoError::from)
    }

    async fn save(
        &self,
        writes: Vec<DocWrite>,
        change: DocChange,
        now: Timestamp,
    ) -> Result<Vec<BotDoc>, RepoError> {
        self.db
            .with_write_retry(move |ex| {
                let writes = writes.clone();
                let change = change.clone();
                Box::pin(async move {
                    let rows = BotDocumentRow::all()
                        .exec(&mut *ex)
                        .await
                        .map_err(map_toasty)?;
                    // 先全部核对：任何一份对不上就什么都不写。
                    for write in &writes {
                        let actual = rows
                            .iter()
                            .find(|row| matches(row, &write.key))
                            .map(|row| u32::try_from(row.revision).unwrap_or(u32::MAX))
                            .unwrap_or(0);
                        if let Some(expected) = write.expected
                            && expected != actual
                        {
                            return Err(StoreError::VersionConflict { expected, actual });
                        }
                    }
                    let stamp = to_ts(now);
                    let mut saved = Vec::new();
                    for write in writes {
                        let existing = rows.iter().find(|row| matches(row, &write.key));
                        let (document_id, revision) = match existing {
                            Some(row) if row.content == write.content => {
                                if let Some(doc) = doc_of(row) {
                                    saved.push(doc);
                                }
                                continue;
                            }
                            Some(row) => {
                                let revision = row.revision + 1;
                                let mut row = BotDocumentRow::filter_by_id(row.id.as_str())
                                    .first()
                                    .exec(&mut *ex)
                                    .await
                                    .map_err(map_toasty)?
                                    .ok_or_else(|| StoreError::NotFound {
                                        what: format!("文档 {}", write.key.path),
                                    })?;
                                row.update()
                                    .content(write.content.clone())
                                    .revision(revision)
                                    .updated_at(stamp)
                                    .exec(&mut *ex)
                                    .await
                                    .map_err(map_toasty)?;
                                (row.id.clone(), revision)
                            }
                            None => {
                                let id = uuid_v7_at(now).to_string();
                                toasty::create!(BotDocumentRow {
                                    id: id.clone(),
                                    scope: write.key.scope.as_str(),
                                    bot_id: write.key.bot.clone(),
                                    path: write.key.path.clone(),
                                    content: write.content.clone(),
                                    revision: 1,
                                    created_at: stamp,
                                    updated_at: stamp,
                                })
                                .exec(&mut *ex)
                                .await
                                .map_err(map_toasty)?;
                                (id, 1)
                            }
                        };
                        toasty::create!(BotDocumentRevisionRow {
                            id: uuid_v7_at(now).to_string(),
                            document_id,
                            revision,
                            content: write.content.clone(),
                            author: change.author.as_str(),
                            session_id: change.session.clone().unwrap_or_default(),
                            run_id: change.run.clone().unwrap_or_default(),
                            reason: change.reason.clone(),
                            created_at: stamp,
                        })
                        .exec(&mut *ex)
                        .await
                        .map_err(map_toasty)?;
                        saved.push(BotDoc {
                            key: write.key,
                            content: write.content,
                            revision: u32::try_from(revision).unwrap_or(u32::MAX),
                            updated_at: now,
                        });
                    }
                    Ok(saved)
                }) as BoxFuture<'_, Result<Vec<BotDoc>, StoreError>>
            })
            .await
            .map_err(RepoError::from)
    }

    async fn revisions(&self, key: &DocKey, limit: usize) -> Result<Vec<DocRevision>, RepoError> {
        let key = key.clone();
        self.db
            .read(move |ex| {
                let key = key.clone();
                Box::pin(async move {
                    let rows = BotDocumentRow::all()
                        .exec(&mut *ex)
                        .await
                        .map_err(map_toasty)?;
                    let Some(doc) = rows.iter().find(|row| matches(row, &key)) else {
                        return Ok(Vec::new());
                    };
                    let mut revisions = BotDocumentRevisionRow::filter(
                        BotDocumentRevisionRow::fields()
                            .document_id()
                            .eq(doc.id.as_str()),
                    )
                    .exec(&mut *ex)
                    .await
                    .map_err(map_toasty)?;
                    revisions.sort_by_key(|row| std::cmp::Reverse(row.revision));
                    Ok(revisions.into_iter().take(limit).map(revision_of).collect())
                }) as BoxFuture<'_, Result<Vec<DocRevision>, StoreError>>
            })
            .await
            .map_err(RepoError::from)
    }

    async fn revision(
        &self,
        key: &DocKey,
        revision: u32,
    ) -> Result<Option<DocRevision>, RepoError> {
        let key = key.clone();
        self.db
            .read(move |ex| {
                let key = key.clone();
                Box::pin(async move {
                    let rows = BotDocumentRow::all()
                        .exec(&mut *ex)
                        .await
                        .map_err(map_toasty)?;
                    let Some(doc) = rows.iter().find(|row| matches(row, &key)) else {
                        return Ok(None);
                    };
                    let found = BotDocumentRevisionRow::filter(
                        BotDocumentRevisionRow::fields()
                            .document_id()
                            .eq(doc.id.as_str())
                            .and(
                                BotDocumentRevisionRow::fields()
                                    .revision()
                                    .eq(i64::from(revision)),
                            ),
                    )
                    .first()
                    .exec(&mut *ex)
                    .await
                    .map_err(map_toasty)?;
                    Ok(found.map(revision_of))
                }) as BoxFuture<'_, Result<Option<DocRevision>, StoreError>>
            })
            .await
            .map_err(RepoError::from)
    }

    async fn session_revisions(&self, session: &str) -> Result<Vec<SessionDocRevision>, RepoError> {
        let session = session.to_owned();
        self.db
            .read(move |ex| {
                let session = session.clone();
                Box::pin(async move {
                    if session.is_empty() {
                        return Ok(Vec::new());
                    }
                    let mut found = BotDocumentRevisionRow::filter(
                        BotDocumentRevisionRow::fields()
                            .session_id()
                            .eq(session.as_str()),
                    )
                    .exec(&mut *ex)
                    .await
                    .map_err(map_toasty)?;
                    if found.is_empty() {
                        return Ok(Vec::new());
                    }
                    // 按存的时刻排；同一毫秒里同一份文档按 revision（回执要先看到它的第一版）。
                    found.sort_by_key(|row| (row.created_at, row.revision));
                    let docs = BotDocumentRow::all()
                        .exec(&mut *ex)
                        .await
                        .map_err(map_toasty)?;
                    let mut out = Vec::new();
                    for row in found {
                        let Some(key) = docs
                            .iter()
                            .find(|doc| doc.id == row.document_id)
                            .and_then(key_of)
                        else {
                            continue;
                        };
                        let before = if row.revision > 1 {
                            BotDocumentRevisionRow::filter(
                                BotDocumentRevisionRow::fields()
                                    .document_id()
                                    .eq(row.document_id.as_str())
                                    .and(
                                        BotDocumentRevisionRow::fields()
                                            .revision()
                                            .eq(row.revision - 1),
                                    ),
                            )
                            .first()
                            .exec(&mut *ex)
                            .await
                            .map_err(map_toasty)?
                            .map(|prev| prev.content)
                            .unwrap_or_default()
                        } else {
                            String::new()
                        };
                        out.push(SessionDocRevision {
                            key,
                            revision: revision_of(row),
                            before,
                        });
                    }
                    Ok(out)
                }) as BoxFuture<'_, Result<Vec<SessionDocRevision>, StoreError>>
            })
            .await
            .map_err(RepoError::from)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &str, content: &str, expected: Option<u32>) -> DocWrite {
        DocWrite {
            key: DocKey::bot("bot-1", path),
            content: content.to_owned(),
            expected,
        }
    }

    #[tokio::test]
    async fn each_save_bumps_the_revision_and_keeps_every_version() {
        let repo = TursoBotDocRepo::new(Db::open_memory().await.unwrap());
        let now = Timestamp::now();
        let change = DocChange::new(DocAuthor::Model, "记住一行");
        repo.save(
            vec![write("MEMORY.md", "- a\n", Some(0))],
            change.clone(),
            now,
        )
        .await
        .unwrap();
        let saved = repo
            .save(vec![write("MEMORY.md", "- a\n- b\n", Some(1))], change, now)
            .await
            .unwrap();
        assert_eq!(saved[0].revision, 2);

        let all = repo.all().await.unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].content, "- a\n- b\n");
        let revisions = repo
            .revisions(&DocKey::bot("bot-1", "MEMORY.md"), 10)
            .await
            .unwrap();
        let contents: Vec<_> = revisions.iter().map(|r| r.content.as_str()).collect();
        assert_eq!(contents, ["- a\n- b\n", "- a\n"]);
        assert_eq!(revisions[0].change.reason, "记住一行");
    }

    #[tokio::test]
    async fn a_stale_expected_revision_writes_nothing_in_the_whole_save() {
        let repo = TursoBotDocRepo::new(Db::open_memory().await.unwrap());
        let now = Timestamp::now();
        let change = DocChange::new(DocAuthor::Owner, "改");
        repo.save(vec![write("MEMORY.md", "- a\n", None)], change.clone(), now)
            .await
            .unwrap();
        let error = repo
            .save(
                vec![
                    write("memory/archive.md", "[x] a\n", Some(0)),
                    write("MEMORY.md", "", Some(5)),
                ],
                change,
                now,
            )
            .await
            .unwrap_err();
        assert!(matches!(
            error,
            RepoError::VersionConflict {
                expected: 5,
                actual: 1
            }
        ));
        let all = repo.all().await.unwrap();
        assert_eq!(all.len(), 1, "archive 也没写：{all:?}");
    }

    #[tokio::test]
    async fn a_session_lists_its_revisions_with_the_version_before() {
        let repo = TursoBotDocRepo::new(Db::open_memory().await.unwrap());
        let now = Timestamp::now();
        repo.save(
            vec![write("MEMORY.md", "- a\n", None)],
            DocChange::new(DocAuthor::Owner, "用户"),
            now,
        )
        .await
        .unwrap();
        let mut change = DocChange::new(DocAuthor::Model, "记一行");
        change.session = Some("s-1".into());
        change.run = Some("r-1".into());
        repo.save(vec![write("MEMORY.md", "- b\n- a\n", None)], change, now)
            .await
            .unwrap();
        let found = repo.session_revisions("s-1").await.unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].before, "- a\n");
        assert_eq!(found[0].revision.content, "- b\n- a\n");
        assert_eq!(found[0].revision.change.run.as_deref(), Some("r-1"));
        assert!(repo.session_revisions("other").await.unwrap().is_empty());
        let first = repo
            .revision(&DocKey::bot("bot-1", "MEMORY.md"), 1)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(first.content, "- a\n");
    }

    #[tokio::test]
    async fn saving_the_same_content_adds_no_revision() {
        let repo = TursoBotDocRepo::new(Db::open_memory().await.unwrap());
        let now = Timestamp::now();
        let change = DocChange::new(DocAuthor::Owner, "改");
        repo.save(vec![write("SOUL.md", "x\n", None)], change.clone(), now)
            .await
            .unwrap();
        let saved = repo
            .save(vec![write("SOUL.md", "x\n", None)], change, now)
            .await
            .unwrap();
        assert_eq!(saved[0].revision, 1);
        let key = DocKey::bot("bot-1", "SOUL.md");
        assert_eq!(repo.revisions(&key, 10).await.unwrap().len(), 1);
    }
}
