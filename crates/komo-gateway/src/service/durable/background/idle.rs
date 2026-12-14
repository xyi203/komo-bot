use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use komo_kernel::durable::storage::{EntryQuery, SessionQuery};
use komo_kernel::durable::{EntryId, SessionKind, SessionLifecycle, SessionRecord};
use komo_kernel::protocol::config::CompactionConfig;
use komo_kernel::traits::Shutdown;
use komo_runtime::durable::harness::orchestration::{item, monitor};
use komo_runtime::durable::harness::{Harness, entries};

use super::super::{DurableCore, sessions::SessionError};
use crate::service::state::GatewayState;

pub(super) fn spawn(state: &Arc<GatewayState>, shutdown: &Shutdown) {
    let state = Arc::clone(state);
    let shutdown = shutdown.clone();
    tokio::spawn(async move {
        let mut checked = HashMap::new();
        loop {
            tokio::time::sleep(Duration::from_secs(30)).await;
            if shutdown.is_cancelled() {
                return;
            }
            let Ok(core) = state.core() else { return };
            let now = state.clock.now().as_millisecond();
            if let Err(error) = sweep(core, &state.snapshot().compaction, now, &mut checked).await {
                tracing::warn!(%error, "空闲压缩检查失败");
            }
        }
    });
}

async fn sweep(
    core: &DurableCore,
    config: &CompactionConfig,
    now: i64,
    checked: &mut HashMap<String, (EntryId, CompactionConfig)>,
) -> Result<(), SessionError> {
    if !config.enabled || config.idle_secs == 0 || config.idle_context_tokens == 0 {
        return Ok(());
    }
    let threshold = config.idle_context_tokens;
    let idle_ms = config.idle_secs.saturating_mul(1000);
    let query = SessionQuery {
        kind: Some(SessionKind::Main),
        lifecycle: Some(SessionLifecycle::Active),
        ..Default::default()
    };
    let mut cursor = None;
    loop {
        let page = core
            .storage
            .scan_sessions(&query, 64, cursor.as_ref())
            .await?;
        for session in page.items {
            let last = session.last_message_ms();
            if session.hidden
                || session.removed
                || session.leaf.is_some()
                || last <= 0
                || (now.saturating_sub(last).max(0) as u64) < idle_ms
            {
                continue;
            }
            let branch = session.current_branch;
            let Some(tail) = core
                .storage
                .scan_entries(&EntryQuery::new(branch), 1, None)
                .await?
                .items
                .pop()
            else {
                continue;
            };
            if tail.kind != entries::SETTLED
                || !tail
                    .data
                    .is_some_and(|d| d["status"] == "done" && d["answer"].is_u64())
                || checked
                    .get(&session.id)
                    .is_some_and(|(id, cfg)| *id == tail.id && cfg == config)
                || waiting(core, &session).await?
            {
                continue;
            }
            // 用量未上报时也统一按 runtime 的估算判断。相同末尾只展开一次历史。
            let task = core
                .harness
                .compact_idle(&core.engine, branch, tail.id, threshold)
                .await?;
            checked.insert(session.id.clone(), (tail.id, config.clone()));
            if let Some(task) = task {
                tracing::info!(session = %session.id, task = task.get(), threshold, "已开始空闲压缩");
                core.engine.wait_for_task(task).await?;
                return Ok(());
            }
        }
        let Some(next) = page.next else { return Ok(()) };
        cursor = Some(next);
    }
}

async fn waiting(core: &DurableCore, session: &SessionRecord) -> Result<bool, SessionError> {
    let storage = &*core.storage;
    if !core.pending_of(&session.id).await?.is_empty()
        || item::open_asks(storage)
            .await?
            .iter()
            .any(|(_, q)| q.session.as_ref().is_some_and(|s| s.as_str() == session.id))
        || monitor::list(storage)
            .await?
            .iter()
            .any(|r| r.conversation == session.current_branch && r.is_live())
    {
        return Ok(true);
    }
    let query = SessionQuery {
        kind: Some(SessionKind::Task),
        lifecycle: Some(SessionLifecycle::Active),
        ..Default::default()
    };
    let mut cursor = None;
    loop {
        let page = storage.scan_sessions(&query, 64, cursor.as_ref()).await?;
        for task in page.items {
            if task.parent_session.as_deref() == Some(&session.id)
                && Harness::live(storage, task.current_branch).await?.is_busy()
            {
                return Ok(true);
            }
        }
        let Some(next) = page.next else {
            return Ok(false);
        };
        cursor = Some(next);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::test_support::harness::{
        DEFAULT_BOT_ID, FakeLlm, Home, config_toml, text_round,
    };
    use komo_kernel::types::ids::SessionId;

    #[tokio::test]
    async fn settled_main_is_compacted_only_after_the_idle_deadline() {
        let home = Home::with_config(&config_toml(
            "[compaction]\nenabled = true\nidle_context_tokens = 3000\nkeep_recent_tokens = 1\nmemo_token_estimate = 100",
        ));
        let llm = FakeLlm::new(vec![
            vec![text_round(1, "第一轮完成")],
            vec![text_round(1, "第二轮完成")],
            vec![text_round(1, &"早期工作的摘要".repeat(50))],
            vec![text_round(1, "接着做")],
        ]);
        let gw = home.start(llm.clone()).await;
        let core = gw.state().core().unwrap();
        let (main, _) = core.main_session(DEFAULT_BOT_ID).await.unwrap();
        let session = SessionId::from_raw(&main.id);
        for (key, text) in [("first", "a".repeat(24000)), ("second", "继续".into())] {
            let run = gw.submit(&session, key, &text).await.run;
            gw.wait_terminal(&run).await;
        }
        let last = core.session(&main.id).await.unwrap().last_message_ms();
        let mut config = gw.state().snapshot().compaction.clone();
        let before = llm.turns();
        let mut checked = HashMap::new();
        sweep(core, &config, last + 299_999, &mut checked)
            .await
            .unwrap();
        config.idle_secs = 0;
        sweep(core, &config, last + 300_000, &mut checked)
            .await
            .unwrap();
        config.idle_secs = 300;
        config.enabled = false;
        sweep(core, &config, last + 300_000, &mut checked)
            .await
            .unwrap();
        assert_eq!(llm.turns(), before);
        config.enabled = true;
        config.idle_context_tokens = 100_000;
        sweep(core, &config, last + 300_000, &mut checked)
            .await
            .unwrap();
        assert_eq!(llm.turns(), before);
        assert!(checked.contains_key(&main.id));
        config.idle_context_tokens = 3000;
        sweep(core, &config, last + 300_000, &mut checked)
            .await
            .unwrap();
        sweep(core, &config, last + 400_000, &mut checked)
            .await
            .unwrap();
        assert_eq!(llm.turns(), before + 1);
        let tail = core
            .storage
            .scan_entries(&EntryQuery::new(main.current_branch), 1, None)
            .await
            .unwrap()
            .items
            .pop()
            .unwrap();
        assert_eq!(tail.data.unwrap()["reason"], "idle");
        let run = gw.submit(&session, "after", "再继续").await.run;
        gw.wait_terminal(&run).await;
        let request = format!("{:?}", llm.requests.lock().unwrap().last().unwrap());
        assert!(request.contains("早期工作的摘要"));
        assert!(request.contains("第二轮完成"));
        assert!(!request.contains(&"a".repeat(1000)));
        gw.stop().await;
    }
}
