//! `ItemRepo`：目标与领域（`docs/goals.md` §3）。
//!
//! 版本由调用方算（状态机在 kernel 的 `matter::transition`），这里只守一件事：
//! **带预期版本的写，读到的那一行版本对不上就什么都不写**——读和比在同一个事务里，
//! 并发的两次推进只有一次落库，另一次拿到版本冲突。

use async_trait::async_trait;
use komo_kernel::traits::{ItemRepo, RepoError, StoreError};
use komo_kernel::types::ids::{ItemId, SessionId, uuid_v7_at};
use komo_kernel::types::item::{
    Item, ItemEvent, ItemEventKind, ItemKind, ItemState, ItemTrigger, parse_due,
};
use komo_kernel::types::memory::{Evidence, EvidenceRef};

use toasty::Executor;

use crate::db::{
    BoxFuture, Db, decode, encode, from_ts, from_ts_opt, map_toasty, to_ts, to_ts_opt,
};
use crate::models::{ItemEventRow, ItemRow};

/// Turso 上的 [`ItemRepo`]。
#[derive(Debug, Clone)]
pub struct TursoItemRepo {
    db: Db,
}

impl TursoItemRepo {
    pub fn new(db: Db) -> Self {
        Self { db }
    }
}

#[async_trait]
impl ItemRepo for TursoItemRepo {
    async fn get(&self, id: &ItemId) -> Result<Option<Item>, RepoError> {
        let id = id.to_string();
        self.db
            .read(move |ex| {
                let id = id.clone();
                Box::pin(async move {
                    match ItemRow::filter_by_id(&id)
                        .first()
                        .exec(ex)
                        .await
                        .map_err(map_toasty)?
                    {
                        Some(row) => Ok(Some(item_from_row(&row)?)),
                        None => Ok(None),
                    }
                }) as BoxFuture<'_, Result<Option<Item>, StoreError>>
            })
            .await
            .map_err(RepoError::from)
    }

    async fn list(
        &self,
        kind: Option<ItemKind>,
        include_closed: bool,
    ) -> Result<Vec<Item>, RepoError> {
        self.db
            .read(move |ex| {
                Box::pin(async move {
                    // 清单本来就该短（§5「预算」）：整表读出来在内存里筛，不为它开索引。
                    let mut rows = ItemRow::all().exec(ex).await.map_err(map_toasty)?;
                    rows.sort_by(|a, b| a.id.cmp(&b.id));
                    let mut out = Vec::with_capacity(rows.len());
                    for row in &rows {
                        let item = item_from_row(row)?;
                        if kind.is_some_and(|kind| kind != item.kind) {
                            continue;
                        }
                        if !include_closed && item.state.is_closed() {
                            continue;
                        }
                        out.push(item);
                    }
                    Ok(out)
                }) as BoxFuture<'_, Result<Vec<Item>, StoreError>>
            })
            .await
            .map_err(RepoError::from)
    }

    async fn put(&self, item: Item, expected_revision: Option<u32>) -> Result<Item, RepoError> {
        self.db
            .with_write_retry(move |ex| {
                let mut item = item.clone();
                Box::pin(async move {
                    let existing = ItemRow::filter_by_id(item.id.as_str())
                        .first()
                        .exec(ex)
                        .await
                        .map_err(map_toasty)?;
                    let evidence = encode(&item.evidence)?;
                    let triggers = encode(&item.triggers)?;
                    let waiting_wake = item.waiting_wake.as_ref().map(encode).transpose()?;
                    let due = item.due.map(|due| due.to_string());
                    match (existing, expected_revision) {
                        (None, None) => {
                            // 短号：全部事项一个序列，取当前最大加一（同一个写事务里读，不会撞号）。
                            let rows = ItemRow::all().exec(ex).await.map_err(map_toasty)?;
                            let number = rows.iter().map(|row| row.number).max().unwrap_or(0) + 1;
                            item.number = u32::try_from(number).unwrap_or(u32::MAX);
                            toasty::create!(ItemRow {
                                id: item.id.as_str(),
                                revision: i64::from(item.revision),
                                kind: item.kind.as_str(),
                                title: item.title.clone(),
                                state: item.state.as_str(),
                                next: item.next.clone(),
                                waiting_for: item.waiting_for.clone(),
                                due: due,
                                standard: item.standard.clone(),
                                evidence: evidence,
                                created_at: to_ts(item.created_at),
                                updated_at: to_ts(item.updated_at),
                                closed_at: to_ts_opt(item.closed_at),
                                triggers: triggers,
                                description: item.description.clone(),
                                // 新建的目标没有定时；定时只由 `CronRepo` 写。
                                schedule: None::<String>,
                                schedule_status: "active",
                                next_run_at: 0,
                                last_error: None::<String>,
                                migrated_from: None::<String>,
                                chat_session: None::<String>,
                                done_means: item.done_means.clone(),
                                assignee: item.assignee.clone(),
                                number: number,
                                waiting_wake: waiting_wake,
                            })
                            .exec(ex)
                            .await
                            .map_err(map_toasty)?;
                            let session = acting_session(&[], &item.evidence);
                            record_event(ex, &item, ItemEventKind::Created, None, session).await?;
                        }
                        (Some(_), None) => {
                            return Err(StoreError::Other(format!("事项 {} 已经存在", item.id)));
                        }
                        (None, Some(_)) => {
                            return Err(StoreError::NotFound {
                                what: format!("事项 {}", item.id),
                            });
                        }
                        (Some(mut row), Some(expected)) => {
                            let actual = u32::try_from(row.revision).unwrap_or(u32::MAX);
                            if actual != expected {
                                return Err(StoreError::VersionConflict { expected, actual });
                            }
                            item.number = u32::try_from(row.number).unwrap_or(0);
                            let before = row.state.parse::<ItemState>().ok();
                            let old_evidence: Vec<Evidence> =
                                decode(&row.evidence, "事项证据").unwrap_or_default();
                            let session = acting_session(&old_evidence, &item.evidence);
                            row.update()
                                .revision(i64::from(item.revision))
                                .title(item.title.clone())
                                .state(item.state.as_str())
                                .next(item.next.clone())
                                .waiting_for(item.waiting_for.clone())
                                .due(due)
                                .standard(item.standard.clone())
                                .done_means(item.done_means.clone())
                                .evidence(evidence)
                                .updated_at(to_ts(item.updated_at))
                                .closed_at(to_ts_opt(item.closed_at))
                                .triggers(triggers)
                                .waiting_wake(waiting_wake)
                                .description(item.description.clone())
                                // 定时的列（schedule / schedule_status / next_run_at / last_error）
                                // 一个字都不写：它们归 `CronRepo`，这里带着旧值写回会把调度器刚推进的
                                // 槽位盖回去。绑定的支线（chat_session）同理，只由 `set_chat` 写。
                                .exec(ex)
                                .await
                                .map_err(map_toasty)?;
                            if before != Some(item.state) {
                                record_event(ex, &item, ItemEventKind::State, before, session)
                                    .await?;
                            }
                        }
                    }
                    Ok(item)
                }) as BoxFuture<'_, Result<Item, StoreError>>
            })
            .await
            .map_err(RepoError::from)
    }

    async fn chat(&self, id: &ItemId) -> Result<Option<String>, RepoError> {
        let id = id.to_string();
        self.db
            .read(move |ex| {
                let id = id.clone();
                Box::pin(async move {
                    match ItemRow::filter_by_id(&id)
                        .first()
                        .exec(ex)
                        .await
                        .map_err(map_toasty)?
                    {
                        Some(row) => Ok(row.chat_session.filter(|chat| !chat.is_empty())),
                        None => Err(StoreError::NotFound {
                            what: format!("事项 {id}"),
                        }),
                    }
                }) as BoxFuture<'_, Result<Option<String>, StoreError>>
            })
            .await
            .map_err(RepoError::from)
    }

    async fn chats(&self) -> Result<Vec<(ItemId, String)>, RepoError> {
        self.db
            .read(move |ex| {
                Box::pin(async move {
                    let mut rows = ItemRow::all().exec(ex).await.map_err(map_toasty)?;
                    rows.sort_by(|a, b| a.id.cmp(&b.id));
                    Ok(rows
                        .into_iter()
                        .filter_map(|row| {
                            let chat = row.chat_session.filter(|chat| !chat.is_empty())?;
                            Some((ItemId::from_raw(row.id), chat))
                        })
                        .collect())
                }) as BoxFuture<'_, Result<Vec<(ItemId, String)>, StoreError>>
            })
            .await
            .map_err(RepoError::from)
    }

    async fn set_chat(&self, id: &ItemId, chat: Option<String>) -> Result<(), RepoError> {
        let id = id.to_string();
        self.db
            .with_write_retry(move |ex| {
                let (id, chat) = (id.clone(), chat.clone());
                Box::pin(async move {
                    let Some(mut row) = ItemRow::filter_by_id(&id)
                        .first()
                        .exec(ex)
                        .await
                        .map_err(map_toasty)?
                    else {
                        return Err(StoreError::NotFound {
                            what: format!("事项 {id}"),
                        });
                    };
                    // 只写这一列：`revision` / `updated_at` 不动（绑定不是内容修改）。
                    row.update()
                        .chat_session(chat)
                        .exec(ex)
                        .await
                        .map_err(map_toasty)
                }) as BoxFuture<'_, Result<(), StoreError>>
            })
            .await
            .map_err(RepoError::from)
    }

    async fn set_assignee(&self, id: &ItemId, assignee: Option<String>) -> Result<(), RepoError> {
        let id = id.to_string();
        let assignee = assignee.filter(|bot| !bot.trim().is_empty());
        self.db
            .with_write_retry(move |ex| {
                let (id, assignee) = (id.clone(), assignee.clone());
                Box::pin(async move {
                    let Some(mut row) = ItemRow::filter_by_id(&id)
                        .first()
                        .exec(ex)
                        .await
                        .map_err(map_toasty)?
                    else {
                        return Err(StoreError::NotFound {
                            what: format!("事项 {id}"),
                        });
                    };
                    // 同 `set_chat`：只写这一列，负责人不进注入行，不升版。
                    row.update()
                        .assignee(assignee)
                        .exec(ex)
                        .await
                        .map_err(map_toasty)
                }) as BoxFuture<'_, Result<(), StoreError>>
            })
            .await
            .map_err(RepoError::from)
    }

    async fn events(&self, id: &ItemId) -> Result<Vec<ItemEvent>, RepoError> {
        let id = id.to_string();
        self.db
            .read(move |ex| {
                let id = id.clone();
                Box::pin(async move {
                    // 历史表很小（一件事几条）：整表读出来筛，不为它开 toasty 查询。
                    let rows = ItemEventRow::all().exec(ex).await.map_err(map_toasty)?;
                    let mut out = Vec::new();
                    for row in rows.into_iter().filter(|row| row.item_id == id) {
                        let corrupt = |what: String| {
                            StoreError::Corrupt(format!("事项 {id} 的历史 {}：{what}", row.id))
                        };
                        out.push((
                            row.at,
                            row.id.clone(),
                            ItemEvent {
                                kind: row.kind.parse::<ItemEventKind>().map_err(corrupt)?,
                                at: from_ts(row.at),
                                from: row
                                    .prev_state
                                    .as_deref()
                                    .map(str::parse::<ItemState>)
                                    .transpose()
                                    .map_err(corrupt)?,
                                to: row.to_state.parse::<ItemState>().map_err(corrupt)?,
                                session: row.session.clone().map(SessionId::from_raw),
                                bot: None,
                                derived: false,
                            },
                        ));
                    }
                    out.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
                    Ok(out.into_iter().map(|(_, _, event)| event).collect())
                }) as BoxFuture<'_, Result<Vec<ItemEvent>, StoreError>>
            })
            .await
            .map_err(RepoError::from)
    }
}

/// 这次写入新带的证据里最后一条指向会话的：谁做的。
fn acting_session(before: &[Evidence], after: &[Evidence]) -> Option<SessionId> {
    after
        .iter()
        .skip(before.len())
        .rev()
        .find_map(|evidence| match &evidence.reference {
            EvidenceRef::Event { session, .. } | EvidenceRef::Check { session, .. } => {
                Some(session.clone())
            }
            EvidenceRef::Memos { .. } => None,
        })
}

async fn record_event(
    ex: &mut dyn Executor,
    item: &Item,
    kind: ItemEventKind,
    from: Option<ItemState>,
    session: Option<SessionId>,
) -> Result<(), StoreError> {
    toasty::create!(ItemEventRow {
        id: uuid_v7_at(item.updated_at).to_string(),
        item_id: item.id.as_str(),
        kind: kind.as_str(),
        prev_state: from.map(|state| state.as_str().to_owned()),
        to_state: item.state.as_str(),
        session: session.map(|session| session.as_str().to_owned()),
        at: to_ts(item.updated_at),
    })
    .exec(ex)
    .await
    .map_err(map_toasty)?;
    Ok(())
}

/// 还没有短号的事项（加这一列之前建的）按创建先后接着现有最大号编下去。可重入：都编过了就什么都不做。
/// Gateway 启动时跑一次。回 编了几条。
pub async fn backfill_numbers(db: &Db) -> Result<usize, StoreError> {
    db.with_write_retry(move |ex| {
        Box::pin(async move {
            let rows = ItemRow::all().exec(ex).await.map_err(map_toasty)?;
            let mut next = rows.iter().map(|row| row.number).max().unwrap_or(0);
            let mut missing: Vec<ItemRow> =
                rows.into_iter().filter(|row| row.number <= 0).collect();
            missing.sort_by(|a, b| {
                a.created_at
                    .cmp(&b.created_at)
                    .then_with(|| a.id.cmp(&b.id))
            });
            let count = missing.len();
            for mut row in missing {
                next += 1;
                row.update()
                    .number(next)
                    .exec(ex)
                    .await
                    .map_err(map_toasty)?;
            }
            Ok(count)
        }) as BoxFuture<'_, Result<usize, StoreError>>
    })
    .await
}

/// 触发器列：逐个读，认不出的（旧的 monitor 触发器，独立监听已删）丢掉，不让一行旧数据读不出来。
fn decode_triggers(raw: &str) -> Result<Vec<ItemTrigger>, StoreError> {
    let values: Vec<serde_json::Value> = decode(raw, "事项触发器")?;
    Ok(values
        .into_iter()
        .filter_map(|value| serde_json::from_value::<ItemTrigger>(value).ok())
        .collect())
}

fn item_from_row(row: &ItemRow) -> Result<Item, StoreError> {
    let corrupt = |what: String| StoreError::Corrupt(format!("事项 {}：{what}", row.id));
    Ok(Item {
        id: ItemId::from_raw(row.id.clone()),
        number: u32::try_from(row.number).unwrap_or(0),
        revision: u32::try_from(row.revision).map_err(|_| corrupt("revision 越界".into()))?,
        kind: row.kind.parse::<ItemKind>().map_err(corrupt)?,
        title: row.title.clone(),
        state: row.state.parse::<ItemState>().map_err(corrupt)?,
        next: row.next.clone(),
        waiting_for: row.waiting_for.clone(),
        due: row
            .due
            .as_deref()
            .map(parse_due)
            .transpose()
            .map_err(corrupt)?,
        standard: row.standard.clone(),
        done_means: row.done_means.clone().filter(|text| !text.is_empty()),
        description: row.description.clone(),
        evidence: decode::<Vec<Evidence>>(&row.evidence, "事项证据")?,
        triggers: decode_triggers(&row.triggers)?,
        waiting_wake: row
            .waiting_wake
            .as_deref()
            .filter(|s| !s.is_empty())
            // 旧的 monitor 触发器（独立监听已删，`docs/slim.md` §5）读不出来就当没有。
            .and_then(|s| serde_json::from_str::<ItemTrigger>(s).ok()),
        created_at: from_ts(row.created_at),
        updated_at: from_ts(row.updated_at),
        closed_at: from_ts_opt(row.closed_at),
        assignee: row.assignee.clone().filter(|bot| !bot.is_empty()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::Timestamp;
    use komo_kernel::types::ids::{CronJobId, EventId, RunId, Seq, SessionId};
    use komo_kernel::types::item::{ItemChange, NewItem, transition};
    use komo_kernel::types::memory::{EvidenceRef, Provenance};

    const T0: Timestamp = jiff::Timestamp::constant(1793260800, 123456789) /* 2026-10-29T08:00:00.123456789Z */;

    async fn temp() -> (TursoItemRepo, tempfile::TempDir) {
        let dir = tempfile::tempdir().expect("临时目录");
        let db = Db::connect(dir.path().join("aux.db"))
            .await
            .expect("打开库");
        (TursoItemRepo::new(db), dir)
    }

    fn goal(id: &str) -> Item {
        let mut item = NewItem {
            kind: ItemKind::Goal,
            title: "这周把 owl 的发布观察做完".into(),
            next: Some("看 AB 组的 5xx".into()),
            due: Some(jiff::civil::date(2026, 11, 1)),
            standard: None,
            done_means: None,
        }
        .build(ItemId::from_raw(id), T0)
        .unwrap();
        item.evidence.push(Evidence {
            reference: EvidenceRef::Event {
                session: SessionId::from_raw("sess-1"),
                event: EventId::from_raw("evt-1"),
                seq: Seq(1),
            },
            provenance: Provenance::UserStatement,
            observed_at: T0,
            extracted_from_run: Some(RunId::from_raw("run-1")),
        });
        item
    }

    fn area(id: &str) -> Item {
        NewItem {
            kind: ItemKind::Area,
            title: "告警值班轮换".into(),
            next: None,
            due: None,
            standard: Some("每周一前完成".into()),
            done_means: None,
        }
        .build(ItemId::from_raw(id), T0)
        .unwrap()
    }

    /// 存进去什么读出来就是什么：截止日期、证据、纳秒时间、结案时间都不丢。
    #[tokio::test]
    async fn an_item_round_trips_through_the_row() {
        let (repo, _dir) = temp().await;
        let stored = repo.put(goal("g-1"), None).await.unwrap();
        assert_eq!(repo.get(&stored.id).await.unwrap(), Some(stored.clone()));

        let waiting = transition(
            &stored,
            &ItemChange::Wait {
                waiting_for: "SRE 审批".into(),
                wake: None,
            },
            T0,
        )
        .unwrap()
        .unwrap();
        repo.put(waiting.clone(), Some(1)).await.unwrap();
        assert_eq!(repo.get(&stored.id).await.unwrap(), Some(waiting.clone()));

        // 挂着的触发器按挂上的先后存、原样读回。
        let linked = transition(
            &waiting,
            &ItemChange::Link(ItemTrigger::cron(CronJobId::from_raw("job-1"))),
            T0,
        )
        .unwrap()
        .unwrap();
        let linked = transition(
            &linked,
            &ItemChange::Link(ItemTrigger::Task {
                handle: "3f2a".into(),
            }),
            T0,
        )
        .unwrap()
        .unwrap();
        repo.put(linked.clone(), Some(2)).await.unwrap();
        let read = repo.get(&stored.id).await.unwrap().unwrap();
        assert_eq!(read, linked);
        assert_eq!(read.triggers.len(), 2);

        let done = transition(&linked, &ItemChange::Done, T0).unwrap().unwrap();
        repo.put(done.clone(), Some(4)).await.unwrap();
        let read = repo.get(&stored.id).await.unwrap().unwrap();
        assert_eq!(read, done);
        assert_eq!(read.closed_at, Some(T0));
        assert_eq!(repo.get(&ItemId::from_raw("nope")).await.unwrap(), None);
    }

    /// 预期版本对不上：报冲突，什么都不写。新建撞上已有的 id、改一条不存在的也报错。
    #[tokio::test]
    async fn a_stale_revision_writes_nothing() {
        let (repo, _dir) = temp().await;
        let stored = repo.put(goal("g-1"), None).await.unwrap();
        let mut edited = stored.clone();
        edited.title = "换个标题".into();
        edited.revision = 2;
        assert_eq!(
            repo.put(edited.clone(), Some(7)).await,
            Err(RepoError::VersionConflict {
                expected: 7,
                actual: 1
            })
        );
        assert_eq!(repo.get(&stored.id).await.unwrap(), Some(stored.clone()));
        assert!(repo.put(goal("g-1"), None).await.is_err());
        assert!(matches!(
            repo.put(goal("g-2"), Some(1)).await,
            Err(RepoError::NotFound { .. })
        ));
    }

    /// 短号按新建先后递增；换状态记进历史（带这次新证据的会话），只改标题不记；存量按创建时刻回填短号。
    #[tokio::test]
    async fn numbers_go_up_and_state_changes_are_recorded() {
        let (repo, _dir) = temp().await;
        let first = repo.put(goal("g-1"), None).await.unwrap();
        let second = repo.put(goal("g-2"), None).await.unwrap();
        assert_eq!((first.number, second.number), (1, 2));

        let mut renamed = first.clone();
        renamed.title = "换个标题".into();
        renamed.revision = 2;
        let renamed = repo.put(renamed, Some(1)).await.unwrap();
        assert_eq!(renamed.number, 1, "改别的不动短号");

        let mut done = renamed.clone();
        done.state = ItemState::Done;
        done.revision = 3;
        done.updated_at = T0 + jiff::SignedDuration::from_hours(1);
        done.closed_at = Some(done.updated_at);
        done.evidence.push(Evidence {
            reference: EvidenceRef::Check {
                session: SessionId::from_raw("sess-9"),
                run: RunId::from_raw("run-9"),
                note: "核对过".into(),
            },
            provenance: Provenance::UserStatement,
            observed_at: done.updated_at,
            extracted_from_run: None,
        });
        repo.put(done, Some(2)).await.unwrap();

        let events = repo.events(&first.id).await.unwrap();
        let brief: Vec<_> = events
            .iter()
            .map(|e| {
                (
                    e.kind,
                    e.from,
                    e.to,
                    e.session.as_ref().map(|s| s.as_str().to_owned()),
                )
            })
            .collect();
        assert_eq!(
            brief,
            vec![
                (
                    ItemEventKind::Created,
                    None,
                    ItemState::Active,
                    Some("sess-1".to_owned())
                ),
                (
                    ItemEventKind::State,
                    Some(ItemState::Active),
                    ItemState::Done,
                    Some("sess-9".to_owned())
                ),
            ]
        );
        assert_eq!(repo.events(&second.id).await.unwrap().len(), 1);

        // 存量：号被清成 0 的两行按创建先后接着最大号编
        repo.db
            .with_write_retry(|ex| {
                Box::pin(async move {
                    for mut row in ItemRow::all().exec(&mut *ex).await.map_err(map_toasty)? {
                        row.update()
                            .number(0)
                            .exec(&mut *ex)
                            .await
                            .map_err(map_toasty)?;
                    }
                    Ok(())
                }) as BoxFuture<'_, Result<(), StoreError>>
            })
            .await
            .unwrap();
        let mut third = goal("g-0");
        third.created_at = T0 - jiff::SignedDuration::from_hours(1);
        let third = repo.put(third, None).await.unwrap();
        assert_eq!(third.number, 1);
        assert_eq!(backfill_numbers(&repo.db).await.unwrap(), 2);
        assert_eq!(backfill_numbers(&repo.db).await.unwrap(), 0, "可重入");
        let numbers: Vec<_> = repo
            .list(None, true)
            .await
            .unwrap()
            .into_iter()
            .map(|item| (item.id.as_str().to_owned(), item.number))
            .collect();
        assert_eq!(
            numbers,
            vec![("g-0".into(), 1), ("g-1".into(), 2), ("g-2".into(), 3)]
        );
    }

    /// 清单默认只给未结案的，按创建先后；可按种类筛。
    #[tokio::test]
    async fn the_list_hides_closed_items_unless_asked() {
        let (repo, _dir) = temp().await;
        let g1 = repo.put(goal("g-1"), None).await.unwrap();
        repo.put(area("g-2"), None).await.unwrap();
        repo.put(goal("g-3"), None).await.unwrap();
        let dropped = transition(&g1, &ItemChange::Drop, T0).unwrap().unwrap();
        repo.put(dropped, Some(1)).await.unwrap();

        let ids = |items: Vec<Item>| {
            items
                .into_iter()
                .map(|m| m.id.to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(repo.list(None, false).await.unwrap()), ["g-2", "g-3"]);
        assert_eq!(
            ids(repo.list(None, true).await.unwrap()),
            ["g-1", "g-2", "g-3"]
        );
        assert_eq!(
            ids(repo.list(Some(ItemKind::Goal), true).await.unwrap()),
            ["g-1", "g-3"]
        );
        assert_eq!(
            ids(repo.list(Some(ItemKind::Area), false).await.unwrap()),
            ["g-2"]
        );
    }

    /// 负责人：存量（没写过）的读成用户（`None`）；只由 `set_assignee` 写，不升版，改内容不覆盖它；空串读成用户。
    #[tokio::test]
    async fn the_assignee_defaults_to_the_owner_and_survives_edits() {
        let (repo, _dir) = temp().await;
        let stored = repo.put(goal("g-1"), None).await.unwrap();
        let id = stored.id.clone();
        assert_eq!(repo.get(&id).await.unwrap().unwrap().assignee, None);

        repo.set_assignee(&id, Some("bot-ops".into()))
            .await
            .unwrap();
        let read = repo.get(&id).await.unwrap().unwrap();
        assert_eq!(read.assignee.as_deref(), Some("bot-ops"));
        assert_eq!(read.revision, stored.revision, "换负责人不升版");

        let edited = transition(
            &stored,
            &ItemChange::Wait {
                waiting_for: "账单出来".into(),
                wake: None,
            },
            T0,
        )
        .unwrap()
        .unwrap();
        repo.put(edited, Some(stored.revision)).await.unwrap();
        assert_eq!(
            repo.get(&id).await.unwrap().unwrap().assignee.as_deref(),
            Some("bot-ops")
        );

        repo.set_assignee(&id, Some(String::new())).await.unwrap();
        assert_eq!(repo.get(&id).await.unwrap().unwrap().assignee, None);
        assert!(matches!(
            repo.set_assignee(&ItemId::from_raw("nope"), None).await,
            Err(RepoError::NotFound { .. })
        ));
    }

    /// 绑定的支线只由 `set_chat` 写：改目标内容（`put`）不覆盖它，绑定也不动目标的版本；`None` 与空串都读成没绑；
    /// 目标不存在是 NotFound；清单只含绑着的。
    #[tokio::test]
    async fn the_bound_chat_survives_edits_and_is_written_only_by_set_chat() {
        let (repo, _dir) = temp().await;
        let stored = repo.put(goal("g-1"), None).await.unwrap();
        repo.put(goal("g-2"), None).await.unwrap();
        let id = stored.id.clone();
        assert_eq!(repo.chat(&id).await.unwrap(), None);
        assert!(repo.chats().await.unwrap().is_empty());

        repo.set_chat(&id, Some("sess-chat".into())).await.unwrap();
        assert_eq!(repo.chat(&id).await.unwrap().as_deref(), Some("sess-chat"));
        assert_eq!(
            repo.get(&id).await.unwrap().unwrap().revision,
            stored.revision,
            "绑定不升版"
        );
        assert_eq!(
            repo.chats().await.unwrap(),
            vec![(id.clone(), "sess-chat".to_string())]
        );

        // 用绑定之前读到的旧状态改目标：revision 对得上就写进去，绑定还在。
        let edited = transition(
            &stored,
            &ItemChange::Wait {
                waiting_for: "SRE 审批".into(),
                wake: None,
            },
            T0,
        )
        .unwrap()
        .unwrap();
        repo.put(edited, Some(stored.revision)).await.unwrap();
        assert_eq!(repo.chat(&id).await.unwrap().as_deref(), Some("sess-chat"));

        repo.set_chat(&id, Some(String::new())).await.unwrap();
        assert_eq!(repo.chat(&id).await.unwrap(), None, "空串当没绑");
        repo.set_chat(&id, Some("again".into())).await.unwrap();
        repo.set_chat(&id, None).await.unwrap();
        assert_eq!(repo.chat(&id).await.unwrap(), None);
        assert!(repo.chats().await.unwrap().is_empty());

        let missing = ItemId::from_raw("nope");
        assert!(matches!(
            repo.set_chat(&missing, Some("x".into())).await,
            Err(RepoError::NotFound { .. })
        ));
        assert!(matches!(
            repo.chat(&missing).await,
            Err(RepoError::NotFound { .. })
        ));
    }
}
