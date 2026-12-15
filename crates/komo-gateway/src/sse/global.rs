//! 全局事件流（`GET /v1/events/stream`）：跨会话、只说「什么变了」的轻量帧（[`GlobalFrame`]）。
//!
//! 两个来源：
//! - 会话事件：[`EventHub::publish_event`](super::EventHub::publish_event) 每推一条事件都问 [`change_of`]，
//!   Run 状态变化与不属于 Run 进展的话（`message.user` / `line.reply` / `host.note`）当场推一帧；
//! - 清单变化：worker（任务）、监听、定时、事项没有统一的事件（模型的工具、命令行、HTTP、进程退出、cron 触发都会改），
//!   由 [`watch`] 每秒比一次指纹，变了才推；没有人订阅时不比（重新有人订阅后第一次比对会把期间的变化补出来）。
//!
//! 游标是全局单调递增的 `id`，起点取 Gateway 启动时刻（毫秒 × 1000），重启之后的号总比重启前大。内存里只留最近
//! [`RING`] 帧：客户端交回的游标在这一段里就补发之后的帧，否则（太旧、重启过）先给一帧 [`GlobalChange::Resync`]，
//! 让它把清单全部重取一遍。帧丢了只是晚一点知道，内容都在各自的接口里。

use std::collections::{BTreeMap, VecDeque};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use komo_kernel::events::{Event, EventPayload};
use komo_kernel::protocol::http::TaskListQuery;
use komo_kernel::protocol::sse::{GlobalChange, GlobalFrame};
use komo_kernel::traits::Shutdown;
use komo_kernel::types::status::RunState;
use tokio::sync::broadcast;

use crate::service::state::GatewayState;

/// 内存里留多少帧供断线续传。
pub const RING: usize = 1024;
/// 每个订阅者的缓冲；落后了就给一帧 `resync`。
const CHANNEL_CAPACITY: usize = 256;
/// 清单指纹多久比一次。
pub const PROBE_EVERY: Duration = Duration::from_secs(1);

/// 全局广播加最近一段帧的环。
#[derive(Debug)]
pub struct GlobalHub {
    ring: Mutex<Ring>,
    tx: broadcast::Sender<GlobalFrame>,
}

#[derive(Debug)]
struct Ring {
    /// 下一帧的号。
    next: u64,
    frames: VecDeque<GlobalFrame>,
}

impl Default for GlobalHub {
    fn default() -> Self {
        let millis = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_millis() as u64);
        GlobalHub::starting_at(millis.saturating_mul(1000))
    }
}

impl GlobalHub {
    /// 第一帧的号是 `first`（至少 1：0 留给「从头、不补」）。
    pub fn starting_at(first: u64) -> Self {
        let (tx, _) = broadcast::channel(CHANNEL_CAPACITY);
        GlobalHub {
            ring: Mutex::new(Ring {
                next: first.max(1),
                frames: VecDeque::new(),
            }),
            tx,
        }
    }

    /// 推一帧，回它的号。没有订阅者也进环（断线的客户端回来要补）。
    pub fn publish(&self, change: GlobalChange) -> u64 {
        let mut ring = self.ring.lock().expect("全局事件环");
        let id = ring.next;
        ring.next += 1;
        let frame = GlobalFrame { id, change };
        if ring.frames.len() == RING {
            ring.frames.pop_front();
        }
        ring.frames.push_back(frame.clone());
        let _ = self.tx.send(frame);
        id
    }

    /// 订阅：先补 `after` 之后的帧，再接直播。补读与订阅在同一把锁里，中间不会漏帧也不会重帧。
    /// `after = 0` 是新连接：不补。
    pub fn subscribe(&self, after: u64) -> (Vec<GlobalFrame>, broadcast::Receiver<GlobalFrame>) {
        let ring = self.ring.lock().expect("全局事件环");
        let live = self.tx.subscribe();
        let backlog = if after == 0 {
            Vec::new()
        } else {
            ring.after(after)
        };
        (backlog, live)
    }

    /// 现在有几条连接在听。
    pub fn subscribers(&self) -> usize {
        self.tx.receiver_count()
    }

    /// 最近一帧的号（还没有帧时是起点减一）。
    pub fn head(&self) -> u64 {
        self.ring.lock().expect("全局事件环").next - 1
    }
}

impl Ring {
    fn after(&self, after: u64) -> Vec<GlobalFrame> {
        let head = self.next - 1;
        let oldest = self.frames.front().map_or(self.next, |frame| frame.id);
        if after == head {
            return Vec::new();
        }
        if after > head || after + 1 < oldest {
            return vec![resync(head)];
        }
        self.frames
            .iter()
            .filter(|frame| frame.id > after)
            .cloned()
            .collect()
    }
}

/// 让客户端全部重取的那一帧：号取当前最新，之后的帧接得上。
pub fn resync(head: u64) -> GlobalFrame {
    GlobalFrame {
        id: head,
        change: GlobalChange::Resync,
    }
}

/// 一条会话事件要不要上全局流、上成什么。
pub fn change_of(event: &Event) -> Option<GlobalChange> {
    let state = match &event.payload {
        EventPayload::RunAccepted(_) => RunState::Accepted,
        EventPayload::RunQueued(_) => RunState::Queued,
        EventPayload::RunStarted(_) => RunState::Running,
        EventPayload::RunWaiting(_) => RunState::Waiting,
        EventPayload::RunAbandoned(_) => RunState::Abandoned,
        EventPayload::RunCompleted(_) => RunState::Completed,
        EventPayload::RunFailed(_) => RunState::Failed,
        EventPayload::RunCancelled(_) => RunState::Cancelled,
        EventPayload::MessageUser(_) => return Some(talk(event, "message.user")),
        EventPayload::LineReply(_) => return Some(talk(event, "line.reply")),
        EventPayload::HostNote(_) => return Some(talk(event, "host.note")),
        _ => return None,
    };
    Some(GlobalChange::Run {
        session: event.session.clone(),
        run: event.run.clone()?,
        state,
    })
}

fn talk(event: &Event, kind: &str) -> GlobalChange {
    GlobalChange::Talk {
        session: event.session.clone(),
        event_type: kind.to_string(),
    }
}

/// 一类清单的指纹：id → 这一行要紧部分的散列。
pub type Prints = BTreeMap<String, u64>;

/// 一次比对看到的各类清单；某一类没读出来就是 `None`（这一类这次不比，上一次的留着）。
#[derive(Debug, Default, Clone)]
pub struct Snapshot {
    pub workers: Option<Prints>,
    pub monitors: Option<Prints>,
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
        step(&mut self.last.monitors, now.monitors, |changed| {
            GlobalChange::Monitors { changed }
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

/// 读一遍各类清单的指纹。worker 与监听只看状态（输出、最后一句这类常变的字段不算变化），定时与事项看整行。
pub async fn snapshot(state: &GatewayState) -> Snapshot {
    let mut now = Snapshot::default();
    if let Ok(core) = state.core() {
        if let Ok(records) =
            komo_runtime::durable::harness::orchestration::monitor::list(&*core.storage).await
        {
            now.monitors = Some(
                records
                    .iter()
                    .map(|record| (record.handle(), print_of(format!("{:?}", record.state))))
                    .collect(),
            );
        }
    }
    if let Ok(tasks) = crate::service::sessions::list_tasks(state, TaskListQuery::default()).await {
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
    if let Ok(jobs) = state.cron.list().await {
        now.automations = Some(
            jobs.iter()
                .map(|job| (job.id.to_string(), print_of(format!("{job:?}"))))
                .collect(),
        );
    }
    if let Ok(items) = state.items.list(None, false).await {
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
pub async fn probe_once(state: &GatewayState, probe: &mut Probe) -> usize {
    let changes = probe.compare(snapshot(state).await);
    let count = changes.len();
    for change in changes {
        state.hub.global.publish(change);
    }
    count
}

/// 后台循环：起来先记一份底，之后每 [`PROBE_EVERY`] 比一次（没人订阅就跳过）。
pub async fn watch(state: Arc<GatewayState>, shutdown: Shutdown) {
    let mut probe = Probe::default();
    probe_once(&state, &mut probe).await;
    while !shutdown.is_cancelled() {
        tokio::time::sleep(PROBE_EVERY).await;
        if state.hub.global.subscribers() == 0 {
            continue;
        }
        probe_once(&state, &mut probe).await;
    }
}

/// 一帧渲染成 SSE（`event:` 是 `kind`）。
pub fn encode(frame: &GlobalFrame) -> String {
    let payload = serde_json::to_string(frame).unwrap_or_else(|_| "null".to_string());
    let kind = serde_json::to_value(&frame.change)
        .ok()
        .and_then(|value| {
            value
                .get("kind")
                .and_then(|kind| kind.as_str().map(str::to_string))
        })
        .unwrap_or_else(|| "message".to_string());
    format!("id: {}\nevent: {kind}\ndata: {payload}\n\n", frame.id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn talk_change(n: u32) -> GlobalChange {
        GlobalChange::Talk {
            session: komo_kernel::types::ids::SessionId::from_raw(format!("s{n}")),
            event_type: "message.user".into(),
        }
    }

    #[test]
    fn a_cursor_inside_the_ring_gets_exactly_the_frames_after_it() {
        let hub = GlobalHub::starting_at(100);
        for n in 0..5 {
            hub.publish(talk_change(n));
        }
        let (backlog, _live) = hub.subscribe(102);
        assert_eq!(
            backlog.iter().map(|frame| frame.id).collect::<Vec<_>>(),
            [103, 104]
        );
        let (backlog, _live) = hub.subscribe(104);
        assert!(backlog.is_empty());
        let (backlog, _live) = hub.subscribe(0);
        assert!(backlog.is_empty(), "新连接不补");
    }

    #[test]
    fn a_cursor_outside_the_ring_or_from_before_a_restart_gets_a_resync() {
        let hub = GlobalHub::starting_at(100);
        for n in 0..(RING as u32 + 10) {
            hub.publish(talk_change(n));
        }
        let head = hub.head();
        let (backlog, _live) = hub.subscribe(101);
        assert_eq!(backlog, vec![resync(head)], "太旧");
        let (backlog, _live) = hub.subscribe(head + 50);
        assert_eq!(backlog, vec![resync(head)], "比最新还新：Gateway 换过");
        // 重启：新的一台起点更大，旧游标落在它的环之前
        let restarted = GlobalHub::starting_at(10_000);
        let (backlog, _live) = restarted.subscribe(head);
        assert_eq!(backlog, vec![resync(9_999)]);
    }

    #[tokio::test]
    async fn a_published_frame_reaches_a_live_subscriber() {
        let hub = GlobalHub::starting_at(1);
        let (_, mut live) = hub.subscribe(0);
        let id = hub.publish(GlobalChange::Monitors {
            changed: vec!["ab12".into()],
        });
        let frame = live.recv().await.unwrap();
        assert_eq!(frame.id, id);
        let text = encode(&frame);
        assert!(
            text.starts_with(&format!("id: {id}\nevent: monitors\n")),
            "{text}"
        );
        assert!(text.contains(r#""kind":"monitors""#), "{text}");
    }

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
            monitors: prints(&[]),
            automations: prints(&[("a1", 1)]),
            items: prints(&[]),
        };
        assert!(probe.compare(first).is_empty(), "第一次只记底");
        // 派出 w2、w1 交回（状态变了）、挂上监听 m1、删掉定时 a1
        let next = Snapshot {
            workers: prints(&[("w1", 2), ("w2", 1)]),
            monitors: prints(&[("m1", 1)]),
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
                GlobalChange::Monitors {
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
            monitors: prints(&[]),
            automations: prints(&[]),
            items: prints(&[]),
        };
        assert_eq!(
            probe.compare(partial),
            vec![GlobalChange::Monitors {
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
