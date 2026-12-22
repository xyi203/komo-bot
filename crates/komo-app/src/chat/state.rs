//! [`ChatState`]：对话子系统自己的内存状态。
//!
//! 这些状态原先挂在 `DurableCore` 上，造成 `chat ↔ runtime` 的环。现在 `DurableCore` 只管
//! 引擎、harness 与存储，对话层的索引与缓存归这里，由 `App::assemble` 造一份、放在
//! `Chats::state`；需要它们的函数显式接收（`&FaultIndex`、`&RecentEvents`、
//! `&SearchCache`、`&RunningShells`）。

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use super::feed::RecentEvents;
use super::interventions::FaultIndex;
use super::sessions::search::{SEARCH_CACHE_BUDGET, SearchCache};
use super::submit::shell::RunningShells;
use crate::durable::DurableCore;

pub struct ChatState {
    /// faulted 任务的索引（W4a，`interventions`）。
    pub faults: Arc<FaultIndex>,
    /// 还没落账的 `!` 命令（只在内存里，`shell`）：停机时先终止它们、等它们落账，再关提交线。
    pub(crate) shells: Arc<RunningShells>,
    /// feed 推过的最近事件：重连补读先看它（`feed::backfill_recent`）。
    pub recent: Arc<RecentEvents>,
    /// `GET /v1/session-search` 的读缓存：写了 entry 的 conversation 随提交作废。
    pub(crate) search: Arc<SearchCache>,
    /// feed 已经起过了：重复 `feed::spawn` 不再起第二份，否则每一帧推两遍。
    pub(super) feed_started: AtomicBool,
}

impl std::fmt::Debug for ChatState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChatState").finish_non_exhaustive()
    }
}

impl ChatState {
    /// 接上提交订阅与停机收尾。
    ///
    /// **必须在 `core.resume()` 之前调用**：订阅要在引擎调度开始之前接上，之后出现的 faulted
    /// 任务、写了 entry 的 conversation 才一个不漏（Drop 不退订，随提交线一起清）。
    /// `App::assemble` 一定早于 `resume`（`DurableCore::open` 之后调度是暂停的），所以经它造的
    /// 都满足；只造 `DurableCore` 的测试自己调用，同样要在 `resume` 之前。
    pub fn new(core: &DurableCore) -> Arc<ChatState> {
        let faults = Arc::new(FaultIndex::default());
        {
            let faults = Arc::clone(&faults);
            let _ = core
                .engine
                .line()
                .subscribe_commits(move |publication| faults.observe(&publication.writes));
        }
        let search = Arc::new(SearchCache::new(SEARCH_CACHE_BUDGET));
        {
            let search = Arc::clone(&search);
            let _ = core
                .engine
                .line()
                .subscribe_commits(move |publication| search.observe(&publication.writes));
        }
        let shells = Arc::new(RunningShells::default());
        {
            // 只捕获 shells 的 Arc：回调存在 `DurableCore` 里，不能再握着 `ChatState`/`DurableCore`
            // 形成强引用环。
            let shells = Arc::clone(&shells);
            core.before_close(move || Box::pin(async move { shells.shutdown().await }));
        }
        Arc::new(ChatState {
            faults,
            shells,
            recent: Arc::default(),
            search,
            feed_started: AtomicBool::new(false),
        })
    }
}
