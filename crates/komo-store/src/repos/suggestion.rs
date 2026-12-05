use std::collections::BTreeMap;

use async_trait::async_trait;
use jiff::Timestamp;
use komo_kernel::traits::{RepoError, StoreError, SuggestionAddOutcome, SuggestionRepo};
use komo_kernel::types::ids::uuid_v7_at;
use komo_kernel::types::suggestion::{Suggestion, SuggestionStatus};

use crate::db::{BoxFuture, Db, from_ts, from_ts_opt, map_toasty, to_ts};
use crate::models::{MatterRow, SuggestionRow};

#[derive(Debug, Clone)]
pub struct TursoSuggestionRepo {
    db: Db,
}

impl TursoSuggestionRepo {
    pub fn new(db: Db) -> Self {
        Self { db }
    }
}

fn from_row(row: &SuggestionRow, item_title: Option<String>) -> Suggestion {
    Suggestion {
        id: row.id.clone(),
        handle: row.handle.clone(),
        agent: row.agent.clone(),
        run_id: row.run_id.clone(),
        title: row.title.clone(),
        why: row.why.clone(),
        ask: row.ask.clone(),
        link: row.link.clone(),
        item: row.item_id.clone(),
        item_title,
        status: SuggestionStatus::parse(&row.status).unwrap_or(SuggestionStatus::Pending),
        created_at: from_ts(row.created_at),
        decided_at: from_ts_opt(row.decided_at),
    }
}

async fn matter_titles(
    ex: &mut dyn toasty::Executor,
    rows: &[SuggestionRow],
) -> Result<BTreeMap<String, String>, StoreError> {
    if rows.iter().all(|row| row.item_id.is_none()) {
        return Ok(BTreeMap::new());
    }
    Ok(MatterRow::all()
        .exec(ex)
        .await
        .map_err(map_toasty)?
        .into_iter()
        .map(|matter| (matter.id, matter.title))
        .collect())
}

fn matches_key(row: &SuggestionRow, id_or_handle: &str) -> bool {
    let wanted = id_or_handle.trim().trim_start_matches('#');
    row.id == wanted || row.handle.eq_ignore_ascii_case(wanted)
}

#[async_trait]
impl SuggestionRepo for TursoSuggestionRepo {
    #[allow(clippy::too_many_arguments)]
    async fn add(
        &self,
        request_key: &str,
        agent: &str,
        run_id: &str,
        title: &str,
        why: &str,
        ask: &str,
        link: Option<&str>,
        item: Option<&str>,
        max_per_run: usize,
        now: Timestamp,
    ) -> Result<SuggestionAddOutcome, RepoError> {
        let request_key = request_key.to_owned();
        let agent = agent.to_owned();
        let run_id = run_id.to_owned();
        let title = title.to_owned();
        let why = why.to_owned();
        let ask = ask.to_owned();
        let link = link.map(str::to_owned);
        let item = item.map(str::to_owned);
        self.db
            .with_write_retry(move |ex| {
                let (request_key, agent, run_id, title, why, ask, link, item) = (
                    request_key.clone(),
                    agent.clone(),
                    run_id.clone(),
                    title.clone(),
                    why.clone(),
                    ask.clone(),
                    link.clone(),
                    item.clone(),
                );
                Box::pin(async move {
                    let rows = SuggestionRow::all()
                        .exec(&mut *ex)
                        .await
                        .map_err(map_toasty)?;
                    if let Some(existing) = rows.iter().find(|row| row.request_key == request_key) {
                        if existing.title != title
                            || existing.why != why
                            || existing.ask != ask
                            || existing.link != link
                            || existing.item_id != item
                        {
                            return Err(StoreError::Other(format!(
                                "请求键 {request_key} 已经用于另一条内容不同的建议"
                            )));
                        }
                        let titles = matter_titles(ex, std::slice::from_ref(existing)).await?;
                        let item_title = existing
                            .item_id
                            .as_ref()
                            .and_then(|id| titles.get(id).cloned());
                        return Ok(SuggestionAddOutcome::Deduplicated(from_row(
                            existing, item_title,
                        )));
                    }
                    let count = rows.iter().filter(|row| row.run_id == run_id).count();
                    if count >= max_per_run {
                        return Ok(SuggestionAddOutcome::RunLimitReached { count });
                    }
                    let item_title = match &item {
                        Some(item_id) => {
                            let Some(matter) = MatterRow::filter_by_id(item_id.as_str())
                                .first()
                                .exec(&mut *ex)
                                .await
                                .map_err(map_toasty)?
                            else {
                                return Err(StoreError::NotFound {
                                    what: format!("Item {item_id}"),
                                });
                            };
                            Some(matter.title)
                        }
                        None => None,
                    };
                    let seq = rows.iter().map(|row| row.seq).max().unwrap_or(0) + 1;
                    let handle = format!("s{seq}");
                    let id = uuid_v7_at(now).to_string();
                    let created_ns = to_ts(now);
                    let row = toasty::create!(SuggestionRow {
                        id: id.clone(),
                        handle: handle.clone(),
                        seq,
                        agent,
                        run_id,
                        request_key,
                        title,
                        why,
                        ask,
                        link,
                        item_id: item,
                        status: SuggestionStatus::Pending.as_str(),
                        created_at: created_ns,
                        decided_at: 0,
                    })
                    .exec(ex)
                    .await
                    .map_err(map_toasty)?;
                    Ok(SuggestionAddOutcome::Created(from_row(&row, item_title)))
                }) as BoxFuture<'_, Result<SuggestionAddOutcome, StoreError>>
            })
            .await
            .map_err(RepoError::from)
    }

    async fn list(&self, agent: Option<&str>, all: bool) -> Result<Vec<Suggestion>, RepoError> {
        let agent = agent.map(str::to_owned);
        self.db
            .read(move |ex| {
                let agent = agent.clone();
                Box::pin(async move {
                    let mut rows = SuggestionRow::all()
                        .exec(&mut *ex)
                        .await
                        .map_err(map_toasty)?;
                    rows.sort_by(|a, b| b.seq.cmp(&a.seq));
                    let titles = matter_titles(ex, &rows).await?;
                    let out = rows
                        .into_iter()
                        .filter(|row| agent.as_deref().is_none_or(|wanted| row.agent == wanted))
                        .filter(|row| all || row.status == SuggestionStatus::Pending.as_str())
                        .map(|row| {
                            let item_title =
                                row.item_id.as_ref().and_then(|id| titles.get(id).cloned());
                            from_row(&row, item_title)
                        })
                        .collect();
                    Ok(out)
                }) as BoxFuture<'_, Result<Vec<Suggestion>, StoreError>>
            })
            .await
            .map_err(RepoError::from)
    }

    async fn get(&self, id_or_handle: &str) -> Result<Option<Suggestion>, RepoError> {
        let wanted = id_or_handle.to_owned();
        self.db
            .read(move |ex| {
                let wanted = wanted.clone();
                Box::pin(async move {
                    let rows = SuggestionRow::all()
                        .exec(&mut *ex)
                        .await
                        .map_err(map_toasty)?;
                    let Some(row) = rows.into_iter().find(|row| matches_key(row, &wanted)) else {
                        return Ok(None);
                    };
                    let titles = matter_titles(ex, std::slice::from_ref(&row)).await?;
                    let item_title = row.item_id.as_ref().and_then(|id| titles.get(id).cloned());
                    Ok(Some(from_row(&row, item_title)))
                }) as BoxFuture<'_, Result<Option<Suggestion>, StoreError>>
            })
            .await
            .map_err(RepoError::from)
    }

    async fn decide(
        &self,
        id_or_handle: &str,
        status: SuggestionStatus,
        now: Timestamp,
    ) -> Result<Suggestion, RepoError> {
        let wanted = id_or_handle.to_owned();
        self.db
            .with_write_retry(move |ex| {
                let wanted = wanted.clone();
                Box::pin(async move {
                    let rows = SuggestionRow::all()
                        .exec(&mut *ex)
                        .await
                        .map_err(map_toasty)?;
                    let Some(mut row) = rows.into_iter().find(|row| matches_key(row, &wanted))
                    else {
                        return Err(StoreError::NotFound {
                            what: format!("建议 {wanted}"),
                        });
                    };
                    let titles = matter_titles(ex, std::slice::from_ref(&row)).await?;
                    let item_title = row.item_id.as_ref().and_then(|id| titles.get(id).cloned());
                    let current =
                        SuggestionStatus::parse(&row.status).unwrap_or(SuggestionStatus::Pending);
                    if current == status {
                        return Ok(from_row(&row, item_title));
                    }
                    if current != SuggestionStatus::Pending {
                        return Err(StoreError::Other(format!(
                            "建议 #{} 已经{}，不能再改",
                            row.handle,
                            match current {
                                SuggestionStatus::Accepted => "采纳",
                                SuggestionStatus::Dismissed => "忽略",
                                SuggestionStatus::Pending => "",
                            }
                        )));
                    }
                    let decided_ns = to_ts(now);
                    row.update()
                        .status(status.as_str())
                        .decided_at(decided_ns)
                        .exec(ex)
                        .await
                        .map_err(map_toasty)?;
                    row.status = status.as_str().to_owned();
                    row.decided_at = decided_ns;
                    Ok(from_row(&row, item_title))
                }) as BoxFuture<'_, Result<Suggestion, StoreError>>
            })
            .await
            .map_err(RepoError::from)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn add_enforces_limit_per_run_and_deduplicates_request_key() {
        let db = Db::open_memory().await.unwrap();
        let repo = TursoSuggestionRepo::new(db);
        let now = Timestamp::now();

        for i in 1..=3 {
            let outcome = repo
                .add(
                    &format!("key-{i}"),
                    "assistant",
                    "run-1",
                    &format!("Title {i}"),
                    "Why",
                    "Ask",
                    None,
                    None,
                    3,
                    now,
                )
                .await
                .unwrap();
            assert!(matches!(outcome, SuggestionAddOutcome::Created(_)));
        }

        let dup = repo
            .add(
                "key-2",
                "assistant",
                "run-1",
                "Title 2",
                "Why",
                "Ask",
                None,
                None,
                3,
                now,
            )
            .await
            .unwrap();
        assert!(matches!(dup, SuggestionAddOutcome::Deduplicated(s) if s.handle == "s2"));

        let over = repo
            .add(
                "key-4",
                "assistant",
                "run-1",
                "Title 4",
                "Why",
                "Ask",
                None,
                None,
                3,
                now,
            )
            .await
            .unwrap();
        assert_eq!(over, SuggestionAddOutcome::RunLimitReached { count: 3 });

        let pending = repo.list(Some("assistant"), false).await.unwrap();
        assert_eq!(pending.len(), 3);

        let accepted = repo
            .decide("s1", SuggestionStatus::Accepted, now)
            .await
            .unwrap();
        assert_eq!(accepted.status, SuggestionStatus::Accepted);
        assert_eq!(repo.list(Some("assistant"), false).await.unwrap().len(), 2);
        assert_eq!(repo.list(Some("assistant"), true).await.unwrap().len(), 3);
    }
}
