//! Telegram 里一条消息属于哪段对话：长按「回复」它时，话就进那一段（`docs/telegram.md` §3）。
//!
//! 只有消息 id 能认（Bot API 的回复只带被回复那条的 id 与正文），所以每发、每收一条都记一笔。落盘是因为
//! 通知常常隔一阵才回，中间 Gateway 可能重启过。

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

/// 记最近多少条。更早的消息回复它时，说明一句再进默认 bot 的主对话。
const KEEP: usize = 1000;

/// 回复一条消息去哪。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Route {
    /// 进这段会话。
    Session(String),
    /// 那是一张问题卡：回复的文字就是答复。
    Question { item: String, id: String },
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Saved {
    /// 哪个 bot 与哪个人的私聊。消息 id 只在这里面唯一，换了 token 或操作者旧账就作废。
    chat: String,
    messages: VecDeque<(i64, Route)>,
}

pub(super) struct Routes {
    path: PathBuf,
    saved: Mutex<Saved>,
}

impl Routes {
    /// 读上次留下的；读不出、或不是这段私聊的，从空的开始。
    pub(super) fn open(path: PathBuf, chat: String) -> Routes {
        let saved = std::fs::read_to_string(&path)
            .ok()
            .and_then(|text| serde_json::from_str::<Saved>(&text).ok())
            .filter(|saved| saved.chat == chat)
            .unwrap_or_else(|| Saved {
                chat,
                messages: VecDeque::new(),
            });
        Routes {
            path,
            saved: Mutex::new(saved),
        }
    }

    pub(super) fn get(&self, message: i64) -> Option<Route> {
        let saved = self.saved.lock().expect("telegram 消息账");
        saved
            .messages
            .iter()
            .rev()
            .find(|(id, _)| *id == message)
            .map(|(_, route)| route.clone())
    }

    /// 记一条。写不了盘只记日志：本进程里照样认得。
    pub(super) fn put(&self, message: i64, route: Route) {
        // 锁到写完：两条同时记时不会让旧的一份盖掉新的。
        let mut saved = self.saved.lock().expect("telegram 消息账");
        saved.messages.push_back((message, route));
        while saved.messages.len() > KEEP {
            saved.messages.pop_front();
        }
        let written = serde_json::to_string(&*saved)
            .map_err(std::io::Error::other)
            .and_then(|text| crate::app::bot::bot_files::atomic_write(&self.path, &text));
        if let Err(error) = written {
            tracing::warn!(%error, "Telegram：消息属于哪段对话没记下来");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(id: &str) -> Route {
        Route::Session(id.into())
    }

    #[test]
    fn routes_survive_a_restart_but_not_another_chat() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("runtime/telegram-routes.json");
        let question = Route::Question {
            item: "m-1".into(),
            id: "q2".into(),
        };
        let routes = Routes::open(path.clone(), "1:9".into());
        routes.put(7, session("s-1"));
        routes.put(8, question.clone());

        let again = Routes::open(path.clone(), "1:9".into());
        assert_eq!(again.get(7), Some(session("s-1")));
        assert_eq!(again.get(8), Some(question));
        assert_eq!(again.get(9), None);
        assert_eq!(Routes::open(path, "2:9".into()).get(7), None, "换了 bot");
    }

    #[test]
    fn only_the_latest_are_kept() {
        let dir = tempfile::tempdir().unwrap();
        let routes = Routes::open(dir.path().join("r.json"), "1:9".into());
        {
            let mut saved = routes.saved.lock().unwrap();
            saved.messages = (0..KEEP as i64).map(|id| (id, session("s"))).collect();
        }
        routes.put(KEEP as i64, session("s"));
        assert_eq!(routes.get(0), None);
        assert!(routes.get(1).is_some());
        assert!(routes.get(KEEP as i64).is_some());
    }
}
