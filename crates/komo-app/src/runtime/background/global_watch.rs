//! 全局事件流里"清单变化"那一半（`events::global` 的广播与环在更下层）：每秒读一遍 worker / 后台作业 /
//! 定时 / 事项的指纹，变了才推一帧 [`GlobalChange`]；没有人订阅时不比，重新有人订阅后第一次比对会把
//! 期间的变化补出来。读这几份清单要用 worker 与事项，所以这一半放在装配层，`events` 不反过来依赖它们。

use std::collections::BTreeMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;
use std::time::Duration;

use komo_kernel::protocol::http::TaskListQuery;
use komo_kernel::protocol::sse::GlobalChange;
use komo_kernel::traits::Shutdown;

use crate::App;

/// 清单指纹多久比一次。
pub const PROBE_EVERY: Duration = Duration::from_secs(1);

/// 一类清单的指纹：id → 这一行要紧部分的散列。
pub type Prints = BTreeMap<String, u64>;

/// 一次比对看到的各类清单；某一类没读出来就是 `None`（这一类这次不比，上一次的留着）。
#[derive(Debug, Default, Clone)]
pub struct Snapshot {
    pub workers: Option<Prints>,
    pub jobs: Option<Prints>,
    pub automations: Option<Prints>,
    pub items: Option<Prints>,
}

/// 上一次比对的结果。
#[derive(Debug, Default)]
pub struct Probe {
    last: Snapshot,
}

impl Probe {
    /// 拿新的一份比，回变了的那几类（第一次只记下，不算变）。
    pub fn compare(&mut self, now: Snapshot) -> Vec<GlobalChange> {
        let mut changes = Vec::new();
        let mut step = |last: &mut Option<Prints>,
                        now: Option<Prints>,
                        make: fn(Vec<String>) -> GlobalChange| {
            let Some(now) = now else { return };
            if let Some(before) = last.as_ref() {
                let changed = diff(before, &now);
                if !changed.is_empty() {
                    changes.push(make(changed));
                }
            }
            *last = Some(now);
        };
        step(&mut self.last.workers, now.workers, |changed| {
            GlobalChange::Workers { changed }
        });
        step(&mut self.last.jobs, now.jobs, |changed| {
            GlobalChange::Jobs { changed }
        });
        step(&mut self.last.automations, now.automations, |changed| {
            GlobalChange::Automations { changed }
        });
        step(&mut self.last.items, now.items, |changed| {
            GlobalChange::Items { changed }
        });
        changes
    }
}

/// 新增、删掉、散列变了的 id。
pub fn diff(before: &Prints, now: &Prints) -> Vec<String> {
    let mut changed: Vec<String> = now
        .iter()
        .filter(|(id, print)| before.get(*id) != Some(print))
        .map(|(id, _)| id.clone())
        .collect();
    changed.extend(before.keys().filter(|id| !now.contains_key(*id)).cloned());
    changed
}

fn print_of(value: impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

/// 读一遍各类清单的指纹。worker 与后台作业只看状态（输出、最后一句这类常变的字段不算变化），定时与事项看整行。
pub async fn snapshot(app: &App) -> Snapshot {
    let mut now = Snapshot::default();
    if let Ok(core) = app.core() {
        if let Ok(records) =
            komo_runtime::durable::harness::orchestration::jobs::list(&*core.storage).await
        {
            now.jobs = Some(
                records
                    .iter()
                    .map(|record| (record.handle(), print_of(format!("{:?}", record.state))))
                    .collect(),
            );
        }
    }
    if let Ok(tasks) = crate::worker::list_tasks(app.workers(), TaskListQuery::default()).await {
        now.workers = Some(
            tasks
                .tasks
                .iter()
                .map(|task| {
                    (
                        task.session.to_string(),
                        print_of(format!("{:?}", task.state)),
                    )
                })
                .collect(),
        );
    }
    if let Ok(jobs) = app.cron.list().await {
        now.automations = Some(
            jobs.iter()
                .map(|job| (job.id.to_string(), print_of(format!("{job:?}"))))
                .collect(),
        );
    }
    if let Ok(items) = app.items.list(false).await {
        now.items = Some(
            items
                .iter()
                .map(|item| (item.id.to_string(), print_of(format!("{item:?}"))))
                .collect(),
        );
    }
    now
}

/// 比一次，变了的推出去；回推了几帧。
pub async fn probe_once(app: &App, probe: &mut Probe) -> usize {
    let changes = probe.compare(snapshot(app).await);
    let count = changes.len();
    for change in changes {
        app.hub.global.publish(change);
    }
    count
}

/// 后台循环：起来先记一份底，之后每 [`PROBE_EVERY`] 比一次（没人订阅就跳过）。
pub async fn watch(app: Arc<App>, shutdown: Shutdown) {
    let mut probe = Probe::default();
    probe_once(&app, &mut probe).await;
    while !shutdown.is_cancelled() {
        tokio::time::sleep(PROBE_EVERY).await;
        if app.hub.global.subscribers() == 0 {
            continue;
        }
        probe_once(&app, &mut probe).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prints(rows: &[(&str, u64)]) -> Option<Prints> {
        Some(
            rows.iter()
                .map(|(id, print)| (id.to_string(), *print))
                .collect(),
        )
    }

    #[test]
    fn the_probe_reports_spawned_returned_and_removed_rows_but_not_the_first_look() {
        let mut probe = Probe::default();
        let first = Snapshot {
            workers: prints(&[("w1", 1)]),
            jobs: prints(&[]),
            automations: prints(&[("a1", 1)]),
            items: prints(&[]),
        };
        assert!(probe.compare(first).is_empty(), "第一次只记底");
        // 派出 w2、w1 交回（状态变了）、挂上监听 m1、删掉定时 a1
        let next = Snapshot {
            workers: prints(&[("w1", 2), ("w2", 1)]),
            jobs: prints(&[("m1", 1)]),
            automations: prints(&[]),
            items: prints(&[]),
        };
        let changes = probe.compare(next);
        assert_eq!(
            changes,
            vec![
                GlobalChange::Workers {
                    changed: vec!["w1".into(), "w2".into()]
                },
                GlobalChange::Jobs {
                    changed: vec!["m1".into()]
                },
                GlobalChange::Automations {
                    changed: vec!["a1".into()]
                },
            ]
        );
        // 某一类这次没读出来：不算变，下次照旧拿上次的比
        let partial = Snapshot {
            workers: None,
            jobs: prints(&[]),
            automations: prints(&[]),
            items: prints(&[]),
        };
        assert_eq!(
            probe.compare(partial),
            vec![GlobalChange::Jobs {
                changed: vec!["m1".into()]
            }]
        );
        let same = Snapshot {
            workers: prints(&[("w1", 2), ("w2", 1)]),
            ..Snapshot::default()
        };
        assert!(probe.compare(same).is_empty());
    }
}
