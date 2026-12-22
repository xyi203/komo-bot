//! 全局事件流（跨会话、只说「什么变了」的轻量帧 [`GlobalFrame`]）。
//!
//! 两个来源：
//! - 会话事件：[`EventHub::publish_event`](super::EventHub::publish_event) 每推一条事件都问 [`change_of`]，
//!   Run 状态变化与不属于 Run 进展的话（`message.user` / `line.reply` / `host.note`）当场推一帧；
//! - 清单变化：worker（任务）、监听、定时、事项没有统一的事件（模型的工具、命令行、HTTP、进程退出、cron 触发都会改），
//!   由 `runtime::background::global_watch` 每秒比一次指纹，变了才推；没有人订阅时不比（重新有人订阅后第一次比对会把期间的变化补出来）。
//!   读清单要用上层的 worker / 事项，所以那一半不在这里：本文件只有广播、环与会话事件的映射。
//!
//! 游标是全局单调递增的 `id`，起点取启动时刻（毫秒 × 1000），重启之后的号总比重启前大。内存里只留最近
//! [`RING`] 帧：客户端交回的游标在这一段里就补发之后的帧，否则（太旧、重启过）先给一帧 [`GlobalChange::Resync`]，
//! 让它把清单全部重取一遍。帧丢了只是晚一点知道，内容都在各自的接口里。

use std::collections::VecDeque;
use std::sync::Mutex;

use komo_kernel::events::{Event, EventPayload};
use komo_kernel::protocol::sse::{GlobalChange, GlobalFrame};
use komo_kernel::types::status::RunState;
use tokio::sync::broadcast;

/// 内存里留多少帧供断线续传。
pub const RING: usize = 1024;
/// 每个订阅者的缓冲；落后了就给一帧 `resync`。
const CHANNEL_CAPACITY: usize = 256;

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
        let id = hub.publish(GlobalChange::Jobs {
            changed: vec!["ab12".into()],
        });
        let frame = live.recv().await.unwrap();
        assert_eq!(frame.id, id);
        assert_eq!(
            frame.change,
            GlobalChange::Jobs {
                changed: vec!["ab12".into()]
            }
        );
    }
}
