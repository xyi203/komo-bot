//! 每个 Session 一个纯内存广播；游标就是 seq（`docs/crate.md` §3）。
//!
//! 丢了广播不会丢数据：订阅者先按游标从存储补读历史，再接直播。HTTP SSE 线格式编码留在
//! `komo-gateway` 的 `sse/` 模块。

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use komo_kernel::events::{Event, EventPayload};
use komo_kernel::protocol::sse::{SseEvent, SseFrame};
use komo_kernel::types::ids::{RunId, SessionId};
use komo_kernel::types::status::RunState;

pub mod global;

/// 每个订阅者的缓冲。满了就丢最老的——丢掉只是"晚一点知道"，内容补读仍在账本里。
const CHANNEL_CAPACITY: usize = 256;

/// 每个 Session 一个 `broadcast`。
#[derive(Debug, Default)]
pub struct EventHub {
    channels: Mutex<BTreeMap<SessionId, tokio::sync::broadcast::Sender<SseFrame>>>,
    /// 每个 Session 现在有**几个客户端在看**（HTTP 的 SSE 连接）。
    ///
    /// 与 `channels` 里的订阅者数不是一回事：Run 的看客自己也订阅同一个广播，
    /// 那是内部的一条，不代表屏幕前有人。要判断"有没有人在看"只能用这个计数——
    /// 它由 [`EventHub::watch`] 的守卫加减。
    viewers: Mutex<BTreeMap<SessionId, usize>>,
    /// 跨会话的全局事件流（[`global`]）。
    pub global: global::GlobalHub,
}

/// 一条客户端订阅的凭据：**掉了就减一**（连接断开、任务被取消、进程退出都算）。
pub struct Viewer {
    hub: Arc<EventHub>,
    session: SessionId,
}

impl Drop for Viewer {
    fn drop(&mut self) {
        let mut viewers = self.hub.viewers.lock().expect("看客表");
        if let Some(count) = viewers.get_mut(&self.session) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                viewers.remove(&self.session);
            }
        }
    }
}

impl EventHub {
    pub fn new() -> Self {
        Self::default()
    }

    /// 订阅一个 Session 的直播。**先订阅再补读**，中间新来的事件才不会漏。
    ///
    /// 广播表只留有人订阅的 Session：订阅者都走了的那些顺手在这里清掉（[`publish`]
    /// 也会清自己那一条），否则表随 Session 数只增不减。清掉之后再订阅就新建一个——
    /// 增删都在同一把锁里，不会和订阅抢。
    ///
    /// [`publish`]: EventHub::publish
    pub fn subscribe(&self, session: &SessionId) -> tokio::sync::broadcast::Receiver<SseFrame> {
        let mut channels = self.channels.lock().expect("事件广播表");
        channels.retain(|_, sender| sender.receiver_count() > 0);
        channels
            .entry(session.clone())
            .or_insert_with(|| tokio::sync::broadcast::channel(CHANNEL_CAPACITY).0)
            .subscribe()
    }

    /// 记下"有一个客户端在看这个 Session"，返回一个**掉了就减一**的守卫。
    ///
    /// 谁该调它：真正把帧送到人眼前的那些连接（HTTP 的 SSE 处理器）。Run 的看客是
    /// 自己的一条内部订阅，不算。
    pub fn watch(self: &Arc<Self>, session: &SessionId) -> Viewer {
        *self
            .viewers
            .lock()
            .expect("看客表")
            .entry(session.clone())
            .or_insert(0) += 1;
        Viewer {
            hub: Arc::clone(self),
            session: session.clone(),
        }
    }

    /// 这个 Session 现在有几个客户端在看。
    ///
    /// 介入的周期兜底要问它：屏幕前有人看着时，介入只弹在他面前。
    pub fn viewers(&self, session: &SessionId) -> usize {
        self.viewers
            .lock()
            .expect("看客表")
            .get(session)
            .copied()
            .unwrap_or(0)
    }

    /// 推一帧。没有订阅者就当没发生——不为它建广播，订阅者都走了就把这一条删掉。
    pub fn publish(&self, frame: SseFrame) {
        let mut channels = self.channels.lock().expect("事件广播表");
        let Some(sender) = channels.get(&frame.session) else {
            return;
        };
        if sender.send(frame.clone()).is_err() {
            channels.remove(&frame.session);
        }
    }

    #[cfg(test)]
    fn channel_count(&self) -> usize {
        self.channels.lock().expect("事件广播表").len()
    }

    /// 一条日志事件进来时推出去的那几帧：事件本身，加上它派生出的状态帧。
    pub fn publish_event(&self, event: &Event) {
        if let Some(change) = global::change_of(event) {
            self.global.publish(change);
        }
        let session = event.session.clone();
        self.publish(SseFrame {
            id: event.seq,
            session: session.clone(),
            event: SseEvent::Event(Box::new(event.clone())),
        });
        for derived in derived_frames(event) {
            self.publish(SseFrame {
                id: event.seq,
                session: session.clone(),
                event: derived,
            });
        }
    }
}

/// 从一条事件派生出的附加帧：Run 状态。
///
/// 「派生自事件，给不想自己 fold 的客户端。」
///
/// **`run.waiting` 只推 `state: waiting`**（帧里没有 `WaitReason` 那一格，那是 kernel 的
/// 形状）："在等什么"要么去 `GET /v1/runs/{id}` 的 `wait`、要么去 `GET /v1/interventions`
/// 的清单——两处都是权威，帧只负责说"它停下了"。
///
/// `run.reclaimed` **不推状态帧**：它是一条审计（"上一次执行没有收尾"），§8.9 明说它
/// 不改状态——那条 Run 由对账当场判成 `queued` 或 `waiting`，那两条各自有自己的事件。
fn derived_frames(event: &Event) -> Vec<SseEvent> {
    let run = |state: RunState| -> Option<SseEvent> {
        event
            .run
            .clone()
            .map(|run: RunId| SseEvent::RunStatus { run, state })
    };
    match &event.payload {
        EventPayload::RunAccepted(_) => run(RunState::Accepted).into_iter().collect(),
        EventPayload::RunQueued(_) => run(RunState::Queued).into_iter().collect(),
        EventPayload::RunStarted(_) => run(RunState::Running).into_iter().collect(),
        EventPayload::RunWaiting(_) => run(RunState::Waiting).into_iter().collect(),
        EventPayload::RunAbandoned(_) => run(RunState::Abandoned).into_iter().collect(),
        EventPayload::RunCompleted(_) => run(RunState::Completed).into_iter().collect(),
        EventPayload::RunFailed(_) => run(RunState::Failed).into_iter().collect(),
        EventPayload::RunCancelled(_) => run(RunState::Cancelled).into_iter().collect(),
        EventPayload::RunReclaimed(_) => Vec::new(),
        _ => Vec::new(),
    }
}

/// 共享的 [`EventHub`]。
pub type SharedHub = Arc<EventHub>;

#[cfg(test)]
mod tests {
    use super::*;
    use komo_kernel::events::{Event, EventPayload, RunCompleted};
    use komo_kernel::types::ids::{EventId, Seq};

    fn completed(seq: u64) -> Event {
        Event {
            v: 1,
            seq: Seq(seq),
            event_id: EventId::from_raw(format!("evt-{seq}")),
            session: SessionId::from_raw("sess-1"),
            run: Some(RunId::from_raw("run-1")),
            ts: "2026-09-16T08:00:00Z".parse::<jiff::Timestamp>().unwrap(),
            payload: EventPayload::RunCompleted(RunCompleted {
                final_message: Some("好了".into()),
                final_message_ref: None,
                rounds: 1,
            }),
        }
    }

    #[tokio::test]
    async fn a_published_event_reaches_a_subscriber_with_its_seq_as_the_id() {
        let hub = EventHub::new();
        let session = SessionId::from_raw("sess-1");
        let mut sub = hub.subscribe(&session);
        hub.publish_event(&completed(7));

        let frame = sub.recv().await.expect("收到事件帧");
        assert_eq!(frame.id, Seq(7));
        assert!(matches!(frame.event, SseEvent::Event(_)));

        let derived = sub.recv().await.expect("收到派生的状态帧");
        assert!(matches!(
            derived.event,
            SseEvent::RunStatus {
                state: RunState::Completed,
                ..
            }
        ));
    }

    #[test]
    fn publishing_to_an_unwatched_session_keeps_no_channel() {
        let hub = EventHub::new();
        hub.publish_event(&completed(1));
        assert_eq!(hub.channel_count(), 0);
    }

    #[tokio::test]
    async fn a_channel_is_dropped_once_its_last_subscriber_leaves() {
        let hub = EventHub::new();
        let session = SessionId::from_raw("sess-1");
        drop(hub.subscribe(&session));
        assert_eq!(hub.channel_count(), 1, "还没推过帧，表里先留着");

        hub.publish_event(&completed(1));
        assert_eq!(hub.channel_count(), 0, "推帧时发现没人订阅就删掉");

        let mut sub = hub.subscribe(&session);
        hub.publish_event(&completed(2));
        let frame = sub.recv().await.expect("删掉后再订阅照样收得到");
        assert_eq!(frame.id, Seq(2));
    }

    #[test]
    fn subscribing_sweeps_channels_nobody_listens_to() {
        let hub = EventHub::new();
        drop(hub.subscribe(&SessionId::from_raw("sess-old")));
        let _sub = hub.subscribe(&SessionId::from_raw("sess-new"));
        assert_eq!(hub.channel_count(), 1);
    }

    /// `run.waiting` 推的是 `waiting` 这一个状态帧——**四类等待共用它**（§8.4 把"等什么"
    /// 收进了 `WaitReason`）：界面靠这一帧知道"它停下了"，再去问清单/详情在等谁。
    #[test]
    fn a_waiting_run_pushes_one_waiting_frame_whatever_it_waits_for() {
        let run = RunId::from_raw("run-1");
        let waiting = |reason: komo_kernel::types::status::WaitReason| Event {
            v: 1,
            seq: Seq(3),
            event_id: EventId::from_raw("evt-3"),
            session: SessionId::from_raw("sess-1"),
            run: Some(run.clone()),
            ts: "2026-09-16T08:00:00Z".parse::<jiff::Timestamp>().unwrap(),
            payload: EventPayload::RunWaiting(komo_kernel::events::RunWaiting { reason }),
        };
        for reason in [
            // 只解码旧数据的那一类（审批已删除，§7）同样只是一帧 waiting。
            komo_kernel::types::status::WaitReason::Approval {
                approval: "ap-1".into(),
            },
            komo_kernel::types::status::WaitReason::Intervention {
                intervention: komo_kernel::types::ids::InterventionId::from_raw("run-1"),
            },
            komo_kernel::types::status::WaitReason::Retry {
                attempts: 1,
                not_before: "2026-09-16T08:05:00Z".parse::<jiff::Timestamp>().unwrap(),
                cause: komo_kernel::types::status::RetryCause::RateLimited,
            },
            komo_kernel::types::status::WaitReason::Dependency {
                run: RunId::from_raw("run-0"),
            },
        ] {
            let frames = derived_frames(&waiting(reason.clone()));
            assert_eq!(frames.len(), 1, "{reason:?}");
            assert!(
                matches!(
                    &frames[0],
                    SseEvent::RunStatus {
                        state: RunState::Waiting,
                        ..
                    }
                ),
                "{reason:?} 推出的是 {frames:?}"
            );
        }
    }

    /// `run.reclaimed`（上一次执行没收尾，领取权已交还）**不推状态帧**：§8.9 明说它不改
    /// 状态——推一个 `interrupted` 会让客户端显示一个数据库里根本没有的状态。
    #[test]
    fn a_reclaim_audit_pushes_no_state_frame() {
        let event = Event {
            v: 1,
            seq: Seq(4),
            event_id: EventId::from_raw("evt-4"),
            session: SessionId::from_raw("sess-1"),
            run: Some(RunId::from_raw("run-1")),
            ts: "2026-09-16T08:00:00Z".parse::<jiff::Timestamp>().unwrap(),
            payload: EventPayload::RunReclaimed(komo_kernel::events::RunReclaimed {
                executor: Some(komo_kernel::types::ids::ExecutorId::from_raw("exec-0")),
                reason: "上一次执行没有收尾".into(),
            }),
        };
        assert!(derived_frames(&event).is_empty());
    }
}
