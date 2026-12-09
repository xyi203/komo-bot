//! 看不见的后台会话（`docs/redesign-product.md` §5）：每次定时运行、每次主动看看、watchdog 的会话带
//! `hidden`，不进会话列表与侧栏，在 bot 面板的「运行记录」里看。
//!
//! - 启动时一次幂等迁移：存量的主动看看与 watchdog 会话标成 `hidden`，**不**设 `auto_delete`（不自动删）。
//! - 之后每小时一扫：`auto_delete` 的、建了超过 `execution.hidden_run_retention_days` 天、没有在跑的
//!   Run 的，逻辑删除（与「删除会话」同一条路，之后照常可以恢复）。保留期 0 = 不删。

use std::sync::Arc;
use std::time::Duration;

use komo_kernel::durable::{SessionKind, SessionLifecycle, SessionRecord};
use komo_kernel::traits::Shutdown;

use crate::service::look_around::LOOK_AROUND_JOB_PREFIX;
use crate::service::state::GatewayState;

const SWEEP_EVERY: Duration = Duration::from_secs(3600);
const DAY_MS: i64 = 86_400_000;

/// 旧版侧栏按标题藏起来的那两种（`sidebar.tsx` 的 `HIDDEN_TITLES`）。
const LEGACY_TITLES: [&str; 2] = ["主动看看", "watchdog"];

pub fn spawn(state: &Arc<GatewayState>, shutdown: &Shutdown) {
    let state = Arc::clone(state);
    let shutdown = shutdown.clone();
    tokio::spawn(async move {
        migrate(&state).await;
        loop {
            sweep(&state).await;
            tokio::time::sleep(SWEEP_EVERY).await;
            if shutdown.is_cancelled() {
                return;
            }
        }
    });
}

/// 这段会话是不是存量的后台会话（主动看看 / watchdog）：迁移只认这两种。
pub(crate) fn is_legacy_background(record: &SessionRecord) -> bool {
    if record.kind == SessionKind::Main {
        return false;
    }
    let look_around = record
        .source
        .as_deref()
        .and_then(|source| source.strip_prefix("cron:"))
        .is_some_and(|job| job.starts_with(LOOK_AROUND_JOB_PREFIX));
    look_around
        || record
            .title
            .as_deref()
            .is_some_and(|title| LEGACY_TITLES.contains(&title))
}

async fn migrate(state: &Arc<GatewayState>) {
    let Ok(core) = state.core() else { return };
    let records = match core.list_sessions(true).await {
        Ok(records) => records,
        Err(error) => {
            tracing::warn!(%error, "读不出会话，存量后台会话这次没迁");
            return;
        }
    };
    let ids: Vec<String> = records
        .iter()
        .filter(|record| !record.hidden && is_legacy_background(record))
        .map(|record| record.id.clone())
        .collect();
    if ids.is_empty() {
        return;
    }
    let count = ids.len();
    let marked = core
        .engine
        .commit(move |tx| {
            let ids = ids.clone();
            Box::pin(async move {
                for id in ids {
                    if let Some(mut record) = tx.session(&id).await?
                        && !record.hidden
                    {
                        record.hidden = true;
                        tx.put_session(record);
                    }
                }
                Ok(())
            })
        })
        .await;
    match marked {
        Ok(()) => tracing::info!(
            count,
            "存量的主动看看 / watchdog 会话标成了看不见的后台会话"
        ),
        Err(error) => tracing::warn!(%error, "存量后台会话没标上 hidden"),
    }
}

/// 到保留期了吗（`days` 为 0 = 永不）。
pub(crate) fn delete_after(record: &SessionRecord, days: u32) -> Option<i64> {
    (record.hidden && record.auto_delete && days > 0)
        .then(|| record.created_at + i64::from(days) * DAY_MS)
}

async fn sweep(state: &Arc<GatewayState>) {
    let Ok(core) = state.core() else { return };
    let days = state.snapshot().execution.hidden_run_retention_days;
    if days == 0 {
        return;
    }
    let now = state.clock.now().as_millisecond();
    let records = match core.list_sessions(false).await {
        Ok(records) => records,
        Err(error) => {
            tracing::warn!(%error, "读不出会话，这一拍不清后台会话");
            return;
        }
    };
    for record in records {
        if record.lifecycle != SessionLifecycle::Active
            || delete_after(&record, days).is_none_or(|due| due > now)
        {
            continue;
        }
        match core.unfinished_runs(&record.id).await {
            Ok(runs) if runs.is_empty() => {}
            Ok(_) => continue,
            Err(error) => {
                tracing::warn!(%error, session = %record.id, "看不出后台会话还在不在跑，先不清");
                continue;
            }
        }
        if let Err(error) = core.delete_session(&record.id, false).await {
            tracing::warn!(%error, session = %record.id, "过了保留期的后台会话没删掉");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use komo_kernel::durable::ConversationId;

    fn record(kind: SessionKind, title: &str, source: &str) -> SessionRecord {
        let mut record = SessionRecord::new("s", ConversationId::new(1));
        record.kind = kind;
        record.title = Some(title.into());
        record.source = Some(source.into());
        record
    }

    #[test]
    fn only_look_around_and_watchdog_are_legacy_background() {
        assert!(is_legacy_background(&record(
            SessionKind::Cron,
            "x",
            "cron:look-around:a"
        )));
        assert!(is_legacy_background(&record(
            SessionKind::Cron,
            "watchdog",
            "cron:j1"
        )));
        assert!(is_legacy_background(&record(
            SessionKind::Normal,
            "主动看看",
            "web"
        )));
        assert!(!is_legacy_background(&record(
            SessionKind::Cron,
            "开热水器",
            "cron:j2"
        )));
        assert!(!is_legacy_background(&record(
            SessionKind::Main,
            "watchdog",
            "home"
        )));
    }

    #[test]
    fn only_new_hidden_runs_expire() {
        let mut new = record(SessionKind::Cron, "x", "cron:j");
        new.created_at = 1_000;
        assert_eq!(delete_after(&new, 14), None);
        new.hidden = true;
        assert_eq!(
            delete_after(&new, 14),
            None,
            "存量迁移来的不带 auto_delete，不删"
        );
        new.auto_delete = true;
        assert_eq!(delete_after(&new, 14), Some(1_000 + 14 * DAY_MS));
        assert_eq!(delete_after(&new, 0), None);
    }
}
