//! 纯业务通知契约（`docs/crate.md` §3、§4）：不含 URL、按钮、HTTP、Telegram 或 Web Push。
//!
//! 业务层只发出 [`NotifyEvent`]；具体怎么渲染成浏览器通知负载、Telegram 文本、内联按钮或站内链接，
//! 由各接入层自己决定。

use komo_kernel::types::ids::{ItemId, RunId, SessionId};

/// 一段对话的业务出处：哪个会话、给人看的短标签（多 bot 或支线时才非空）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatOrigin {
    pub session: SessionId,
    /// 说话的 bot 叫什么。
    pub bot: String,
    /// 支线的标题；主对话没有。
    pub chat: Option<String>,
    /// 回复前面标的出处。`None` 表示默认 bot 的主对话。
    pub label: Option<String>,
}

/// 通知里的会话形态：接入层据此决定站内路径（主对话 `/`、支线 `/chats/{id}`），
/// `app` 本身不拼任何 URL。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatKind {
    Main,
    Side,
}

/// 一条需要操作者知道的业务事件。**不含任何 URL、按钮文本或渠道格式。**
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotifyEvent {
    /// Item 上有一个待用户回答的问题（`item.ask`）。
    ItemAsked {
        /// 提问的 bot 叫什么。
        bot: String,
        item_id: ItemId,
        item_title: String,
        question_id: String,
        question: String,
        options: Vec<String>,
    },
    /// 停住的运行需要介入，话已投进某段对话。
    InterventionPosted {
        key: String,
        text: String,
        origin: ChatOrigin,
        chat_kind: ChatKind,
    },
    /// 定时任务的结果已投进某段对话。
    CronPosted {
        key: String,
        text: String,
        origin: ChatOrigin,
        chat_kind: ChatKind,
    },
    /// 不是操作者发起的一轮在对话里说了话。
    UnpromptedReply {
        run: RunId,
        text: String,
        origin: ChatOrigin,
        chat_kind: ChatKind,
    },
    /// 对话里出了一张等用户点的卡片。在网页上点，别的渠道只提醒。
    CardPosted {
        card: String,
        bot: String,
        text: String,
        origin: ChatOrigin,
    },
    /// bot 之间来回消息超过深度上限。
    BotLoopExceeded { notice: String },
}

/// 通知出口：立即返回，后台异步投递，失败只记日志，绝不阻塞主流程。
pub trait Notifier: Send + Sync + std::fmt::Debug {
    fn notify(&self, event: NotifyEvent);
}

/// 无通知出口时的空实现（供 `app` 独立测试或无接入层模式使用）。
#[derive(Debug, Default)]
pub struct NoopNotifier;

impl Notifier for NoopNotifier {
    fn notify(&self, _event: NotifyEvent) {}
}

/// 只用于测试断言的记录器。
#[cfg(any(test, feature = "test-support"))]
#[derive(Debug, Default)]
pub struct RecordingNotifier {
    events: std::sync::Mutex<Vec<NotifyEvent>>,
}

#[cfg(any(test, feature = "test-support"))]
impl RecordingNotifier {
    pub fn events(&self) -> Vec<NotifyEvent> {
        self.events.lock().expect("notify events").clone()
    }
}

#[cfg(any(test, feature = "test-support"))]
impl Notifier for RecordingNotifier {
    fn notify(&self, event: NotifyEvent) {
        self.events.lock().expect("notify events").push(event);
    }
}
