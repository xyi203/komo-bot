//! 用量聚合（`GET /v1/usage`，协议见 `komo_kernel::protocol::usage`）：从 durable 的 entry 里读每条
//! assistant 消息的 `extra.usage`，按 bot、会话、主人时区的日子加总。只扫这段时间里说过话的会话，
//! 每个 conversation 只算它自己的 entry（fork 出来的不重复算祖先那段），倒着扫到时间之前就停。

use std::collections::{BTreeMap, HashMap};
use std::sync::PoisonError;

use jiff::{Timestamp, civil::Date};
use komo_kernel::durable::records::{SessionKind, SessionRecord};
use komo_kernel::durable::storage::StorageWrite;
use komo_kernel::durable::storage::{ConversationQuery, EntryQuery, ScanOrder};
use komo_kernel::durable::{ConversationId, Message, Storage};
use komo_kernel::protocol::http::{
    BotUsage, USAGE_TOP_SESSIONS, UsageDay, UsageReport, UsageSession, UsageTotals,
};
use serde_json::Value;

use super::state::GatewayState;

const PAGE: usize = 256;

/// 一个 bot 的中间结果：每天的累加、各会话的累加。
type BotAcc = (BTreeMap<Date, Acc>, Vec<(SessionRecord, Acc)>);

/// 累加器：未知的项单独计数，不当 0。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Acc {
    requests: u64,
    input: u64,
    output: u64,
    reasoning: Option<u64>,
    cache_read: u64,
    cache_read_reported: u64,
    /// 报了缓存读的那些请求的输入（命中率的分母）。
    cache_read_input: u64,
    cache_write: u64,
    cache_write_reported: u64,
}

impl Acc {
    /// 一条 assistant 消息的 `extra.usage`。
    pub(crate) fn add_usage(&mut self, usage: Option<&Value>) {
        let read = |key: &str| usage.and_then(|u| u.get(key)).and_then(Value::as_u64);
        self.requests += 1;
        let input = read("input").unwrap_or(0);
        self.input += input;
        self.output += read("output").unwrap_or(0);
        if let Some(reasoning) = read("reasoning") {
            self.reasoning = Some(self.reasoning.unwrap_or(0) + reasoning);
        }
        if let Some(cached) = read("cacheRead") {
            self.cache_read += cached;
            self.cache_read_reported += 1;
            self.cache_read_input += input;
        }
        if let Some(written) = read("cacheWrite") {
            self.cache_write += written;
            self.cache_write_reported += 1;
        }
    }

    fn merge(&mut self, other: &Acc) {
        self.requests += other.requests;
        self.input += other.input;
        self.output += other.output;
        if let Some(reasoning) = other.reasoning {
            self.reasoning = Some(self.reasoning.unwrap_or(0) + reasoning);
        }
        self.cache_read += other.cache_read;
        self.cache_read_reported += other.cache_read_reported;
        self.cache_read_input += other.cache_read_input;
        self.cache_write += other.cache_write;
        self.cache_write_reported += other.cache_write_reported;
    }

    pub(crate) fn totals(&self) -> UsageTotals {
        UsageTotals {
            requests: self.requests,
            input: self.input,
            output: self.output,
            reasoning: self.reasoning,
            cache_read: (self.cache_read_reported > 0).then_some(self.cache_read),
            cache_read_reported: self.cache_read_reported,
            cache_write: (self.cache_write_reported > 0).then_some(self.cache_write),
            cache_write_reported: self.cache_write_reported,
            hit_rate: (self.cache_read_input > 0)
                .then(|| self.cache_read as f64 / self.cache_read_input as f64),
        }
    }
}

fn kind_name(kind: SessionKind) -> &'static str {
    match kind {
        SessionKind::Main => "main",
        SessionKind::Normal => "normal",
        SessionKind::Task => "task",
        SessionKind::Cron => "cron",
    }
}

/// 最近 `days` 天（含今天，主人时区）的用量；`bot` 是已解析的 bot id。
pub async fn report(
    state: &GatewayState,
    bot: Option<&str>,
    days: u32,
) -> Result<UsageReport, String> {
    let days = days.clamp(1, 31);
    let snapshot = state.snapshot();
    let zone = super::owner_time::owner_zone(&snapshot);
    let today = state.clock.now().to_zoned_datetime(zone.clone()).date();
    let since = today.saturating_sub(jiff::Span::new().days(i64::from(days - 1)));
    let cutoff_ms = since
        .to_zoned_datetime(zone.clone())
        .map_err(|error| error.to_string())?
        .timestamp()
        .as_millisecond();
    let core = state.core().map_err(|error| error.to_string())?;
    let default_bot = snapshot.agent.default_bot.clone();

    let mut per_bot: BTreeMap<String, BotAcc> = BTreeMap::new();
    if let Some(bot) = bot {
        per_bot.entry(bot.to_owned()).or_default();
    }
    let sessions = core
        .list_sessions(true)
        .await
        .map_err(|error| error.to_string())?;
    for record in sessions {
        if record.last_message_ms() < cutoff_ms {
            continue;
        }
        let owner = record.agent.clone().unwrap_or_else(|| default_bot.clone());
        if bot.is_some_and(|wanted| wanted != owner) {
            continue;
        }
        let by_day =
            session_usage(&*core.storage, Some(&core.usage), &record, cutoff_ms, &zone).await?;
        if by_day.is_empty() {
            continue;
        }
        let (bot_days, bot_sessions) = per_bot.entry(owner).or_default();
        let mut whole = Acc::default();
        for (date, acc) in by_day {
            whole.merge(&acc);
            bot_days.entry(date).or_default().merge(&acc);
        }
        bot_sessions.push((record, whole));
    }

    let mut bots = Vec::new();
    for (id, (by_day, mut sessions)) in per_bot {
        let mut total = Acc::default();
        let mut day_rows = Vec::new();
        let mut date = since;
        while date <= today {
            let acc = by_day.get(&date).cloned().unwrap_or_default();
            total.merge(&acc);
            day_rows.push(UsageDay {
                date: date.to_string(),
                totals: acc.totals(),
            });
            match date.tomorrow() {
                Ok(next) => date = next,
                Err(_) => break,
            }
        }
        sessions.sort_by(|a, b| b.1.input.cmp(&a.1.input).then_with(|| a.0.id.cmp(&b.0.id)));
        let session_rows = sessions
            .into_iter()
            .take(USAGE_TOP_SESSIONS)
            .map(|(record, acc)| UsageSession {
                session: record.id.clone(),
                title: record.title.clone(),
                kind: kind_name(record.kind).to_owned(),
                parent_session: record.parent_session.clone(),
                totals: acc.totals(),
            })
            .collect();
        let name = snapshot
            .agent
            .get(&id)
            .map(|profile| profile.name.clone())
            .unwrap_or_else(|| id.clone());
        bots.push(BotUsage {
            bot: id,
            name,
            totals: total.totals(),
            days: day_rows,
            sessions: session_rows,
        });
    }
    bots.sort_by_key(|row| std::cmp::Reverse(row.totals.input));
    Ok(UsageReport {
        since: since.to_string(),
        until: today.to_string(),
        timezone: zone.iana_name().unwrap_or("UTC").to_owned(),
        bots,
    })
}

/// 一条 assistant 消息花的：时刻与 `extra.usage`。
#[derive(Debug, Clone)]
struct Spent {
    at: i64,
    /// 祖先那段的消息不算钱，但和旧扫描一样参与「碰到早于 cutoff 就停」的判断。
    own: bool,
    usage: Option<Value>,
}

/// 一个 conversation 自己的 assistant 消息，按扫描次序（entry 降序、entry 内消息升序），一直到第一条
/// 早于 `floor` 的为止（不含）或扫到开头。`cutoff >= floor` 的请求都能只看这一份。
#[derive(Debug, Clone)]
struct ConversationSpent {
    floor: i64,
    spent: Vec<Spent>,
}

/// 用量的读缓存（`GET /v1/usage`）：entry 不可变，所以一个 conversation 扫过一次，在它再写进 entry
/// 之前结果不变。提交线每次提交后同步调 [`UsageCache::observe`]（订阅在 `DurableCore::open` 接上）：
/// 写了 entry 的 conversation、建了 conversation 的 Session、被 purge 的，作废它们的那一份。
///
/// 填缓存与作废之间的竞争靠版本号：读存储之前记下键的版本，读完版本没变才放进去（提交在通知之前
/// 已经可读，所以读到的要么包含那次提交、要么版本已经变了）。
#[derive(Debug, Default)]
pub struct UsageCache {
    state: std::sync::Mutex<CacheState>,
}

#[derive(Debug, Default)]
struct CacheState {
    conversations: HashMap<ConversationId, ConversationSpent>,
    sessions: HashMap<String, Vec<ConversationId>>,
    conversation_versions: HashMap<ConversationId, u64>,
    session_versions: HashMap<String, u64>,
    /// purge 时整个 Session 表作废：并进每个 Session 键的版本。
    purges: u64,
}

impl CacheState {
    fn session_version(&self, session: &str) -> (u64, u64) {
        (
            self.purges,
            self.session_versions.get(session).copied().unwrap_or(0),
        )
    }

    fn conversation_version(&self, conversation: ConversationId) -> u64 {
        self.conversation_versions
            .get(&conversation)
            .copied()
            .unwrap_or(0)
    }
}

impl UsageCache {
    fn lock(&self) -> std::sync::MutexGuard<'_, CacheState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// 一次提交写了什么：作废受影响的那几份。只看 entry、conversation 与 purge（document 的进度提交
    /// 不碰这里）。
    pub fn observe(&self, writes: &[StorageWrite]) {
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
                StorageWrite::Entry(entry) => {
                    state.conversations.remove(&entry.conversation);
                    *state
                        .conversation_versions
                        .entry(entry.conversation)
                        .or_default() += 1;
                }
                StorageWrite::Conversation(conversation) => {
                    if let Some(session) = &conversation.session {
                        state.sessions.remove(session);
                        *state.session_versions.entry(session.clone()).or_default() += 1;
                    }
                }
                StorageWrite::PurgeConversations { conversations } => {
                    for conversation in conversations {
                        state.conversations.remove(conversation);
                        *state
                            .conversation_versions
                            .entry(*conversation)
                            .or_default() += 1;
                    }
                    state.sessions.clear();
                    state.purges += 1;
                }
                _ => {}
            }
        }
    }
}

/// 一个会话的 conversation（升序）。有缓存先看缓存。
async fn conversations_of(
    storage: &dyn Storage,
    cache: Option<&UsageCache>,
    session: &str,
) -> Result<Vec<ConversationId>, String> {
    let version = match cache {
        Some(cache) => {
            let state = cache.lock();
            if let Some(found) = state.sessions.get(session) {
                return Ok(found.clone());
            }
            Some(state.session_version(session))
        }
        None => None,
    };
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
            .await
            .map_err(|error| error.to_string())?;
        ids.extend(page.items.iter().map(|conversation| conversation.id));
        match page.next {
            Some(next) => cursor = Some(next),
            None => break,
        }
    }
    if let (Some(cache), Some(version)) = (cache, version) {
        let mut state = cache.lock();
        if state.session_version(session) == version {
            state.sessions.insert(session.to_owned(), ids.clone());
        }
    }
    Ok(ids)
}

/// 一个 conversation 链上的 assistant 消息（倒着扫），扫到第一条早于 `cutoff_ms` 的为止。祖先那段的
/// 标成 `own: false`：只算自己的（祖先那段算在祖先头上，不重复算），但停的位置与逐条扫一样。
async fn spent_of(
    storage: &dyn Storage,
    cache: Option<&UsageCache>,
    conversation: ConversationId,
    cutoff_ms: i64,
) -> Result<Vec<Spent>, String> {
    let version = match cache {
        Some(cache) => {
            let state = cache.lock();
            if let Some(found) = state.conversations.get(&conversation)
                && found.floor <= cutoff_ms
            {
                return Ok(found.spent.clone());
            }
            Some(state.conversation_version(conversation))
        }
        None => None,
    };
    let entries = EntryQuery {
        order: Some(ScanOrder::Descending),
        ..EntryQuery::new(conversation)
    };
    let mut spent = Vec::new();
    let mut cursor = None;
    'entries: loop {
        let page = storage
            .scan_entries(&entries, PAGE, cursor.as_ref())
            .await
            .map_err(|error| error.to_string())?;
        for entry in &page.items {
            let Some(messages) = &entry.model else {
                continue;
            };
            for message in messages {
                let Message::Assistant(assistant) = message else {
                    continue;
                };
                if assistant.timestamp < cutoff_ms {
                    // 倒着扫：再往前的都更早。
                    break 'entries;
                }
                let own = entry.conversation == conversation;
                spent.push(Spent {
                    at: assistant.timestamp,
                    own,
                    usage: own.then(|| assistant.extra.get("usage").cloned()).flatten(),
                });
            }
        }
        match page.next {
            Some(next) => cursor = Some(next),
            None => break,
        }
    }
    if let (Some(cache), Some(version)) = (cache, version) {
        let mut state = cache.lock();
        if state.conversation_version(conversation) == version {
            state.conversations.insert(
                conversation,
                ConversationSpent {
                    floor: cutoff_ms,
                    spent: spent.clone(),
                },
            );
        }
    }
    Ok(spent)
}

/// 一个会话在 `cutoff_ms` 之后每天的用量。给了 `cache` 就先看它、读过的放回去（见 [`UsageCache`]）。
pub(crate) async fn session_usage(
    storage: &dyn Storage,
    cache: Option<&UsageCache>,
    record: &SessionRecord,
    cutoff_ms: i64,
    zone: &jiff::tz::TimeZone,
) -> Result<BTreeMap<Date, Acc>, String> {
    let mut by_day: BTreeMap<Date, Acc> = BTreeMap::new();
    let mut dates: HashMap<i64, Date> = HashMap::new();
    for conversation in conversations_of(storage, cache, &record.id).await? {
        let spent = spent_of(storage, cache, conversation, cutoff_ms).await?;
        // 缓存里那份可能扫得更早：同样在第一条早于 cutoff 的地方停。
        for item in spent
            .iter()
            .take_while(|item| item.at >= cutoff_ms)
            .filter(|item| item.own)
        {
            let day = *dates.entry(item.at / 60_000).or_insert_with(|| {
                Timestamp::from_millisecond(item.at)
                    .unwrap_or(Timestamp::UNIX_EPOCH)
                    .to_zoned_datetime(zone.clone())
                    .date()
            });
            by_day
                .entry(day)
                .or_default()
                .add_usage(item.usage.as_ref());
        }
    }
    Ok(by_day)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// 没报缓存写入的请求不当 0：一次都没报是未知，命中率只按报了缓存读的请求算。
    #[test]
    fn unreported_cache_counts_stay_unknown() {
        let mut acc = Acc::default();
        acc.add_usage(Some(
            &json!({ "input": 1000, "output": 10, "cacheRead": 800 }),
        ));
        acc.add_usage(Some(&json!({ "input": 500, "output": 5 })));
        acc.add_usage(None);
        let totals = acc.totals();
        assert_eq!(totals.requests, 3);
        assert_eq!(totals.input, 1500);
        assert_eq!(totals.cache_read, Some(800));
        assert_eq!(totals.cache_read_reported, 1);
        assert_eq!(totals.cache_write, None, "没人报的缓存写入是未知，不是 0");
        assert_eq!(totals.hit_rate, Some(0.8));
        assert_eq!(totals.reasoning, None);
    }

    /// `GET /v1/usage`：一轮报了用量的对话，按 bot、天、会话加总；没人报的缓存写入是未知。
    #[tokio::test]
    async fn the_usage_endpoint_sums_a_reported_round() {
        use crate::service::test_support::harness::{FakeLlm, Home, text_round};
        use komo_kernel::types::model::TokenUsage;
        use komo_kernel::types::status::RunState;

        let round = komo_kernel::types::turn::Round {
            usage: TokenUsage {
                input: Some(50),
                output: Some(5),
                cache_read: Some(30),
                ..TokenUsage::default()
            },
            ..text_round(1, "好了。").unwrap()
        };
        let home = Home::new();
        let gateway = home.start(FakeLlm::new(vec![vec![Ok(round)]])).await;
        let session = gateway.open_session().await;
        let run = gateway.submit(&session, "ins-1", "看一下").await.run;
        gateway
            .wait_db_state(&run, RunState::is_terminal, "终态")
            .await;

        let (status, body) = gateway.get("/v1/usage?days=7").await;
        assert_eq!(status, 200, "{body}");
        let report: UsageReport = serde_json::from_str(&body).unwrap();
        assert_eq!(report.bots.len(), 1, "{body}");
        let bot = &report.bots[0];
        assert_eq!(bot.totals.requests, 1, "{body}");
        assert_eq!(bot.totals.input, 50);
        assert_eq!(bot.totals.cache_read, Some(30));
        assert_eq!(bot.totals.cache_write, None);
        assert_eq!(bot.totals.hit_rate, Some(0.6));
        assert_eq!(bot.days.len(), 7);
        assert_eq!(bot.days.last().unwrap().date, report.until);
        assert_eq!(bot.days.last().unwrap().totals.requests, 1);
        assert_eq!(bot.sessions.len(), 1);
        assert_eq!(bot.sessions[0].session, session.to_string());

        let (status, body) = gateway.get("/v1/usage?bot=nope").await;
        assert_eq!(status, 404, "{body}");
    }

    /// 读缓存（`UsageCache`）：读过一次之后同一会话再说一轮、再开一个会话，第二次读都看得到，
    /// 且与不带缓存直接扫存储的结果相同。
    #[tokio::test]
    async fn the_usage_cache_follows_new_rounds_and_sessions() {
        use crate::service::test_support::harness::{FakeLlm, Home, text_round};
        use komo_kernel::types::model::TokenUsage;
        use komo_kernel::types::status::RunState;

        let round = |input: u64| komo_kernel::types::turn::Round {
            usage: TokenUsage {
                input: Some(input),
                output: Some(1),
                ..TokenUsage::default()
            },
            ..text_round(1, "好了。").unwrap()
        };
        let home = Home::new();
        let gateway = home
            .start(FakeLlm::new(vec![
                vec![Ok(round(10))],
                vec![Ok(round(20))],
                vec![Ok(round(40))],
            ]))
            .await;
        let inputs = |body: &str| -> (u64, u64, usize) {
            let report: UsageReport = serde_json::from_str(body).unwrap();
            let bot = &report.bots[0];
            (bot.totals.requests, bot.totals.input, bot.sessions.len())
        };
        let session = gateway.open_session().await;
        let run = gateway.submit(&session, "ins-1", "一").await.run;
        gateway
            .wait_db_state(&run, RunState::is_terminal, "终态")
            .await;
        let (_, body) = gateway.get("/v1/usage?days=7").await;
        assert_eq!(inputs(&body), (1, 10, 1), "{body}");

        let run = gateway.submit(&session, "ins-2", "二").await.run;
        gateway
            .wait_db_state(&run, RunState::is_terminal, "终态")
            .await;
        let (_, body) = gateway.get("/v1/usage?days=7").await;
        assert_eq!(
            inputs(&body),
            (2, 30, 1),
            "同一会话的新一轮要作废缓存：{body}"
        );

        let other = gateway.open_session().await;
        let run = gateway.submit(&other, "ins-3", "三").await.run;
        gateway
            .wait_db_state(&run, RunState::is_terminal, "终态")
            .await;
        let (_, body) = gateway.get("/v1/usage?days=7").await;
        assert_eq!(inputs(&body), (3, 70, 2), "新会话要算进来：{body}");

        // 与不带缓存逐个会话直接扫存储的结果一致。
        let core = gateway.state().core().unwrap();
        let zone = jiff::tz::TimeZone::UTC;
        let cutoff = jiff::Timestamp::now().as_millisecond() - 7 * 86_400_000;
        for id in [&session, &other] {
            let record = core
                .storage
                .session(id.as_str())
                .await
                .unwrap()
                .expect("会话在");
            let cached = session_usage(&*core.storage, Some(&core.usage), &record, cutoff, &zone)
                .await
                .unwrap();
            let plain = session_usage(&*core.storage, None, &record, cutoff, &zone)
                .await
                .unwrap();
            assert_eq!(cached, plain);
        }
    }

    /// 报了 0 的缓存写入是 0，不是未知。
    #[test]
    fn a_reported_zero_is_zero() {
        let mut acc = Acc::default();
        acc.add_usage(Some(
            &json!({ "input": 10, "cacheWrite": 0, "cacheRead": 0 }),
        ));
        let totals = acc.totals();
        assert_eq!(totals.cache_write, Some(0));
        assert_eq!(totals.hit_rate, Some(0.0));
    }
}
