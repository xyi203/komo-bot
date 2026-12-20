//! 按 conversation 的读缓存（`GET /v1/usage`、`GET /v1/session-search` 用）。
//!
//! entry 不可变：一个 conversation 读过、算过一次，在它再写进 entry 之前结果不变。提交线每次提交后
//! 同步调 [`ReadCache::observe`]（订阅在 `DurableCore::open` 接上，调度开始之前）：写了 entry 的
//! conversation、建了 conversation 的 Session、被 purge 的，作废它们那一份。
//!
//! 填缓存与作废之间的竞争靠版本号：读存储之前记下键的版本（[`Lookup::Miss`]），读完版本没变才放进去。
//! 提交在通知之前已经可读，所以读到的要么包含那次提交、要么版本已经变了、这次的结果被丢掉。
//!
//! 值有重量（[`Weigh`]）：合计超过预算就整个清空 conversation 那一层（简单、不会越界；下一次读重新填）。

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use komo_kernel::durable::storage::{ConversationQuery, StorageResult, StorageWrite};
use komo_kernel::durable::{ConversationId, ScanOrder, Storage};

const PAGE: usize = 256;

/// 缓存值的大约字节数（只用来卡预算）。
pub(crate) trait Weigh {
    fn weight(&self) -> usize;
}

/// 查一个 conversation 的结果：命中，或者没命中时的版本（填回去时要带上）。
pub(crate) enum Lookup<T> {
    Hit(T),
    Miss(Version),
}

/// 一个键在读存储之前的版本。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Version(u64, u64);

#[derive(Debug)]
pub(crate) struct ReadCache<T> {
    state: Mutex<State<T>>,
    budget: usize,
}

#[derive(Debug)]
struct State<T> {
    conversations: HashMap<ConversationId, T>,
    weight: usize,
    sessions: HashMap<String, Vec<ConversationId>>,
    conversation_versions: HashMap<ConversationId, u64>,
    session_versions: HashMap<String, u64>,
    /// purge 时整个 Session 表作废：并进每个 Session 键的版本。
    purges: u64,
}

impl<T> Default for State<T> {
    fn default() -> Self {
        State {
            conversations: HashMap::new(),
            weight: 0,
            sessions: HashMap::new(),
            conversation_versions: HashMap::new(),
            session_versions: HashMap::new(),
            purges: 0,
        }
    }
}

impl<T> State<T> {
    fn session_version(&self, session: &str) -> Version {
        Version(
            self.purges,
            self.session_versions.get(session).copied().unwrap_or(0),
        )
    }

    fn conversation_version(&self, conversation: ConversationId) -> Version {
        Version(
            0,
            self.conversation_versions
                .get(&conversation)
                .copied()
                .unwrap_or(0),
        )
    }
}

impl<T: Weigh> State<T> {
    fn drop_conversation(&mut self, conversation: ConversationId) {
        if let Some(old) = self.conversations.remove(&conversation) {
            self.weight = self.weight.saturating_sub(old.weight());
        }
        *self.conversation_versions.entry(conversation).or_default() += 1;
    }
}

impl<T: Clone + Weigh> ReadCache<T> {
    /// `budget`：conversation 那一层值的合计重量上限（字节，大约）。
    pub(crate) fn new(budget: usize) -> Self {
        ReadCache {
            state: Mutex::new(State::default()),
            budget,
        }
    }

    fn lock(&self) -> MutexGuard<'_, State<T>> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// 一次提交写了什么：作废受影响的那几份。只看 entry、conversation 与 purge。
    pub(crate) fn observe(&self, writes: &[StorageWrite]) {
        let relevant = writes.iter().any(|write| {
            matches!(
                write,
                StorageWrite::Entry(_)
                    | StorageWrite::Conversation(_)
                    | StorageWrite::PurgeConversations { .. }
            )
        });
        if !relevant {
            return;
        }
        let mut state = self.lock();
        for write in writes {
            match write {
                StorageWrite::Entry(entry) => state.drop_conversation(entry.conversation),
                StorageWrite::Conversation(conversation) => {
                    if let Some(session) = &conversation.session {
                        state.sessions.remove(session);
                        *state.session_versions.entry(session.clone()).or_default() += 1;
                    }
                }
                StorageWrite::PurgeConversations { conversations } => {
                    for conversation in conversations {
                        state.drop_conversation(*conversation);
                    }
                    state.sessions.clear();
                    state.purges += 1;
                }
                _ => {}
            }
        }
    }

    /// 一个 conversation 的缓存值；`usable` 说命中的这份能不能用（比如扫得够不够早）。
    pub(crate) fn conversation(
        &self,
        conversation: ConversationId,
        usable: impl Fn(&T) -> bool,
    ) -> Lookup<T> {
        let state = self.lock();
        match state.conversations.get(&conversation) {
            Some(found) if usable(found) => Lookup::Hit(found.clone()),
            _ => Lookup::Miss(state.conversation_version(conversation)),
        }
    }

    /// 放回读到的值：读之前的版本没变才放（见模块文档）。
    pub(crate) fn put_conversation(
        &self,
        conversation: ConversationId,
        version: Version,
        value: T,
    ) {
        let mut state = self.lock();
        if state.conversation_version(conversation) != version {
            return;
        }
        let weight = value.weight();
        if weight > self.budget {
            return;
        }
        if state.weight + weight > self.budget {
            state.conversations.clear();
            state.weight = 0;
        }
        if let Some(old) = state.conversations.insert(conversation, value) {
            state.weight = state.weight.saturating_sub(old.weight());
        }
        state.weight += weight;
    }

    /// 一个会话的 conversation（升序）。命中缓存就不读存储。
    pub(crate) async fn session_conversations(
        &self,
        storage: &dyn Storage,
        session: &str,
    ) -> StorageResult<Vec<ConversationId>> {
        let version = {
            let state = self.lock();
            if let Some(found) = state.sessions.get(session) {
                return Ok(found.clone());
            }
            state.session_version(session)
        };
        let ids = scan_session_conversations(storage, session).await?;
        let mut state = self.lock();
        if state.session_version(session) == version {
            state.sessions.insert(session.to_owned(), ids.clone());
        }
        Ok(ids)
    }
}

/// 不经缓存：一个会话的 conversation（升序）。
pub(crate) async fn scan_session_conversations(
    storage: &dyn Storage,
    session: &str,
) -> StorageResult<Vec<ConversationId>> {
    let query = ConversationQuery {
        session: Some(session.to_owned()),
        order: Some(ScanOrder::Ascending),
        ..ConversationQuery::default()
    };
    let mut ids = Vec::new();
    let mut cursor = None;
    loop {
        let page = storage
            .scan_conversations(&query, PAGE, cursor.as_ref())
            .await?;
        ids.extend(page.items.iter().map(|conversation| conversation.id));
        match page.next {
            Some(next) => cursor = Some(next),
            None => return Ok(ids),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use komo_kernel::durable::ConversationRecord;

    impl Weigh for u32 {
        fn weight(&self) -> usize {
            *self as usize
        }
    }

    fn miss(cache: &ReadCache<u32>, id: ConversationId) -> Version {
        match cache.conversation(id, |_| true) {
            Lookup::Miss(version) => version,
            Lookup::Hit(value) => panic!("不该命中：{value}"),
        }
    }

    fn hit(cache: &ReadCache<u32>, id: ConversationId) -> Option<u32> {
        match cache.conversation(id, |_| true) {
            Lookup::Hit(value) => Some(value),
            Lookup::Miss(_) => None,
        }
    }

    /// 读之前记的版本被一次提交改过：读到的结果不放进去（它可能不含那次提交）。
    #[test]
    fn a_fill_that_raced_with_a_commit_is_dropped() {
        let cache = ReadCache::<u32>::new(1000);
        let id = ConversationId::new(7);
        let version = miss(&cache, id);
        let entry_write =
            StorageWrite::Conversation(ConversationRecord::root(ConversationId::new(99)));
        cache.observe(&[entry_write]); // 别的 conversation：不影响
        cache.put_conversation(id, version, 1);
        assert_eq!(hit(&cache, id), Some(1));

        let version = miss(&cache, ConversationId::new(8));
        cache.observe(&[StorageWrite::PurgeConversations {
            conversations: vec![ConversationId::new(8), id],
        }]);
        assert_eq!(hit(&cache, id), None, "purge 作废");
        cache.put_conversation(ConversationId::new(8), version, 2);
        assert_eq!(
            hit(&cache, ConversationId::new(8)),
            None,
            "竞争的填充被丢掉"
        );
    }

    /// 超预算整层清空；单个超预算的值不放。
    #[test]
    fn the_budget_is_never_exceeded() {
        let cache = ReadCache::<u32>::new(10);
        for n in 1..=4u64 {
            let id = ConversationId::new(n);
            let version = miss(&cache, id);
            cache.put_conversation(id, version, 4);
            assert!(cache.lock().weight <= 10);
        }
        let id = ConversationId::new(50);
        let version = miss(&cache, id);
        cache.put_conversation(id, version, 11);
        assert_eq!(hit(&cache, id), None);
        assert!(cache.lock().weight <= 10);
    }
}
