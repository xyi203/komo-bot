//! 历史修复的属性测试（定时推进条件写回，d085d21e），见 `docs/regression-properties.md`。

use proptest::prelude::*;

use super::*;

/// 触发期间别人可能做的事。
#[derive(Debug, Clone)]
enum Edit {
    Pause,
    Resume,
    /// 改下一槽到 NOW 之后若干小时。
    Reschedule(i64),
    /// 改定义（`put`，版本 +1）。
    Redefine,
}

fn edit() -> impl Strategy<Value = Edit> {
    prop_oneof![
        Just(Edit::Pause),
        Just(Edit::Resume),
        (1i64..48).prop_map(Edit::Reschedule),
        Just(Edit::Redefine),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]

    /// d085d21e：调度器触发完写回下一槽，原来无条件覆盖，把触发期间的暂停 / 改时间冲掉。
    /// 性质：任意一串并发修改之后，`advance_from` 只在库里的调度状态仍是触发前看到的那份时写；
    /// 不写时库里的 Job 一字不变。
    #[test]
    fn advancing_never_overwrites_a_change_made_while_firing(
        edits in prop::collection::vec(edit(), 0..4),
    ) {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(async {
            let (db, _dir) = temp().await;
            let repo = TursoAutomationRepo::new(db);
            let id = CronJobId::from_raw("a");
            let seen = repo.put(job("a", None)).await.unwrap().seen();
            for edit in &edits {
                let now = repo.get(&id).await.unwrap().unwrap();
                match edit {
                    Edit::Pause => {
                        repo.advance(&id, now.next_run_at, JobStatus::Paused, None).await.unwrap();
                    }
                    Edit::Resume => {
                        repo.advance(&id, now.next_run_at, JobStatus::Active, None).await.unwrap();
                    }
                    Edit::Reschedule(hours) => {
                        let slot = NOW + jiff::SignedDuration::from_hours(*hours);
                        repo.advance(&id, Some(slot), now.status, None).await.unwrap();
                    }
                    Edit::Redefine => {
                        let mut again = job("a", None);
                        again.status = now.status;
                        again.next_run_at = now.next_run_at;
                        repo.put(again).await.unwrap();
                    }
                }
            }
            let before = repo.get(&id).await.unwrap().unwrap();
            let next = Some(NOW + jiff::SignedDuration::from_hours(100));
            let wrote = repo
                .advance_from(&id, seen, next, JobStatus::Done, Some("x".into()))
                .await
                .unwrap();
            let after = repo.get(&id).await.unwrap().unwrap();
            prop_assert_eq!(wrote, before.seen() == seen);
            if wrote {
                prop_assert_eq!(after.next_run_at, next);
                prop_assert_eq!(after.status, JobStatus::Done);
            } else {
                prop_assert_eq!(after, before);
            }
            Ok(())
        })?;
    }
}
