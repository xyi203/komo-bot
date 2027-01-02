//! 用量聚合（`GET /v1/usage`，协议见 `komo_kernel::protocol::usage`）：从 durable 的 entry 里读每条
//! assistant 消息的 `extra.usage`，按 bot、会话、用户时区的日子加总。只扫这段时间里说过话的会话，
//! 每个 conversation 只算它自己的 entry（fork 出来的不重复算祖先那段），倒着扫到时间之前就停。

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use jiff::{Timestamp, civil::Date};
use komo_kernel::durable::records::{SessionKind, SessionRecord};
use komo_kernel::durable::storage::{EntryQuery, ScanOrder};
use komo_kernel::durable::{ConversationId, Message, Storage};
use komo_kernel::protocol::http::{
    BotUsage, USAGE_TOP_SESSIONS, UsageDay, UsageReport, UsageSession, UsageTotals,
};
use serde_json::Value;

use super::Activity;
use crate::durable::DurableCore;
use crate::read_cache::{Lookup, ReadCache, Weigh, scan_session_conversations};

const PAGE: usize = 256;

/// 一个 bot 的中间结果：每天的累加、各会话的累加。
type BotAcc = (BTreeMap<Date, Acc>, Vec<(SessionRecord, Acc)>);

/// 累加器：未知的项单独计数，不当 0。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Acc {
    requests: u64,
    input: u64,
    output: u64,
    reasoning: Option<u64>,
    cache_read: u64,
    cache_read_reported: u64,
    /// 报了缓存读、也报了输入的那些请求的输入（命中率的分母）。
    cache_read_input: u64,
    /// 同一批请求的缓存读（命中率的分子）：没报输入的那条不进来，否则分子有、分母没有。
    cache_read_hit: u64,
    cache_write: u64,
    cache_write_reported: u64,
}

impl Acc {
    /// 一条 assistant 消息的 `extra.usage`。
    pub(crate) fn add_usage(&mut self, usage: Option<&Value>) {
        let read = |key: &str| usage.and_then(|u| u.get(key)).and_then(Value::as_u64);
        self.requests += 1;
        let input = read("input");
        self.input += input.unwrap_or(0);
        self.output += read("output").unwrap_or(0);
        if let Some(reasoning) = read("reasoning") {
            self.reasoning = Some(self.reasoning.unwrap_or(0) + reasoning);
        }
        if let Some(cached) = read("cacheRead") {
            self.cache_read += cached;
            self.cache_read_reported += 1;
            if let Some(input) = input {
                self.cache_read_input += input;
                self.cache_read_hit += cached;
            }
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
        self.cache_read_hit += other.cache_read_hit;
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
                .then(|| self.cache_read_hit as f64 / self.cache_read_input as f64),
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

/// 最近 `days` 天（含今天，用户时区）的用量；`bot` 是已解析的 bot id。
pub(crate) async fn report(
    activity: &Activity,
    bot: Option<&str>,
    days: u32,
) -> Result<UsageReport, String> {
    let days = days.clamp(1, 31);
    let snapshot = activity.base.snapshot();
    let zone = crate::owner_time::owner_zone(&snapshot);
    let today = activity
        .base
        .clock
        .now()
        .to_zoned_datetime(zone.clone())
        .date();
    let since = today.saturating_sub(jiff::Span::new().days(i64::from(days - 1)));
    let cutoff_ms = since
        .to_zoned_datetime(zone.clone())
        .map_err(|error| error.to_string())?
        .timestamp()
        .as_millisecond();
    let core = activity.base.core().map_err(|error| error.to_string())?;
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
        let by_day = session_usage(
            &*core.storage,
            Some(&activity.usage),
            &record,
            cutoff_ms,
            &zone,
        )
        .await?;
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
            .map(|profile| snapshot.agent.display_name(profile).to_owned())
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
    /// 祖先那段的消息不算钱，但和逐条扫一样参与「碰到早于 cutoff 就停」的判断。
    own: bool,
    usage: Option<Value>,
}

/// 一个 conversation 链上的 assistant 消息，按扫描次序（entry 降序、entry 内消息升序），一直到第一条
/// 早于 `floor` 的为止（不含）或扫到开头。`cutoff >= floor` 的请求都能只看这一份。
#[derive(Debug, Clone)]
pub struct ConversationSpent {
    floor: i64,
    spent: Arc<Vec<Spent>>,
}

impl Weigh for ConversationSpent {
    fn weight(&self) -> usize {
        // 一条大约：时刻、标记与一个小 JSON 对象。
        64 + self.spent.len() * 160
    }
}

/// 用量的读缓存（见 [`crate::read_cache`]）。
pub(crate) type UsageCache = ReadCache<ConversationSpent>;

/// 缓存预算：一条约 160 字节，16 MB 够十万条消息。
pub(crate) const USAGE_CACHE_BUDGET: usize = 16 << 20;

/// 造用量缓存并接上提交订阅：写了 entry 的 conversation 随提交作废。
///
/// 订阅要在引擎调度开始之前接上（`core.resume()` 之前），之后的 entry 写入才一条不漏地作废缓存
/// （Drop 不退订，随线一起清）；`App::assemble` 调它，一定早于 `resume`。
pub(crate) fn new_usage_cache(core: &DurableCore) -> Arc<UsageCache> {
    let usage = Arc::new(UsageCache::new(USAGE_CACHE_BUDGET));
    {
        let usage = Arc::clone(&usage);
        let _ = core
            .engine
            .line()
            .subscribe_commits(move |publication| usage.observe(&publication.writes));
    }
    usage
}

/// 一个 conversation 链上的 assistant 消息（倒着扫），扫到第一条早于 `cutoff_ms` 的为止。祖先那段的
/// 标成 `own: false`：只算自己的（祖先那段算在祖先头上，不重复算），但停的位置与逐条扫一样。
async fn spent_of(
    storage: &dyn Storage,
    cache: Option<&UsageCache>,
    conversation: ConversationId,
    cutoff_ms: i64,
) -> Result<Arc<Vec<Spent>>, String> {
    let version = match cache
        .map(|cache| cache.conversation(conversation, |found| found.floor <= cutoff_ms))
    {
        Some(Lookup::Hit(found)) => return Ok(found.spent),
        Some(Lookup::Miss(version)) => Some(version),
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
    let spent = Arc::new(spent);
    if let (Some(cache), Some(version)) = (cache, version) {
        cache.put_conversation(
            conversation,
            version,
            ConversationSpent {
                floor: cutoff_ms,
                spent: Arc::clone(&spent),
            },
        );
    }
    Ok(spent)
}

/// 一个会话在 `cutoff_ms` 之后每天的用量。给了 `cache` 就先看它、读过的放回去。
pub async fn session_usage(
    storage: &dyn Storage,
    cache: Option<&UsageCache>,
    record: &SessionRecord,
    cutoff_ms: i64,
    zone: &jiff::tz::TimeZone,
) -> Result<BTreeMap<Date, Acc>, String> {
    let mut by_day: BTreeMap<Date, Acc> = BTreeMap::new();
    let mut dates: HashMap<i64, Date> = HashMap::new();
    let conversations = match cache {
        Some(cache) => cache.session_conversations(storage, &record.id).await,
        None => scan_session_conversations(storage, &record.id).await,
    }
    .map_err(|error| error.to_string())?;
    for conversation in conversations {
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

/// 用量累加的不变量（docs/invariants.md U-1…U-3）：按任意切分先各自累加再合并，等于一口气累加；
/// 报了的请求数不超过请求数，一次都没报的项是未知（\`None\`）不是 0；每条请求的缓存读不超过它的
/// 输入时，命中率落在 [0, 1]。
#[cfg(test)]
mod props {
    use proptest::prelude::*;
    use serde_json::{Map, Value, json};

    use super::*;

    /// 一条 assistant 消息的 \`extra.usage\`：每项都可能没报；报了的缓存读不超过同一条的输入。
    fn usage() -> impl Strategy<Value = Option<Value>> {
        let one = (
            proptest::option::of(0u64..100_000),
            proptest::option::of(0u64..10_000),
            proptest::option::of(0u64..10_000),
            proptest::option::of(0u64..=100),
            proptest::option::of(0u64..10_000),
        )
            .prop_map(|(input, output, reasoning, cache_percent, cache_write)| {
                let mut out = Map::new();
                for (key, value) in [
                    ("input", input),
                    ("output", output),
                    ("reasoning", reasoning),
                    (
                        "cacheRead",
                        cache_percent.map(|p| input.unwrap_or(0) * p / 100),
                    ),
                    ("cacheWrite", cache_write),
                ] {
                    if let Some(value) = value {
                        out.insert(key.into(), json!(value));
                    }
                }
                Value::Object(out)
            });
        proptest::option::of(one)
    }

    fn sum(usages: &[Option<Value>]) -> Acc {
        let mut acc = Acc::default();
        for usage in usages {
            acc.add_usage(usage.as_ref());
        }
        acc
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(2000))]

        #[test]
        fn merging_partial_sums_is_the_same_as_summing_once(
            usages in proptest::collection::vec(usage(), 0..20),
            cut in 0usize..20,
        ) {
            let cut = cut.min(usages.len());
            let mut merged = sum(&usages[..cut]);
            merged.merge(&sum(&usages[cut..]));
            prop_assert_eq!(&merged, &sum(&usages));
        }

        #[test]
        fn unknown_is_not_zero_and_the_hit_rate_is_a_rate(
            usages in proptest::collection::vec(usage(), 0..20),
        ) {
            let totals = sum(&usages).totals();
            prop_assert_eq!(totals.requests, usages.len() as u64);
            prop_assert!(totals.cache_read_reported <= totals.requests);
            prop_assert!(totals.cache_write_reported <= totals.requests);
            let reported = |key: &str| usages.iter().flatten().any(|u| u.get(key).is_some());
            prop_assert_eq!(totals.cache_read.is_some(), reported("cacheRead"));
            prop_assert_eq!(totals.cache_write.is_some(), reported("cacheWrite"));
            prop_assert_eq!(totals.reasoning.is_some(), reported("reasoning"));
            if let Some(rate) = totals.hit_rate {
                prop_assert!((0.0..=1.0).contains(&rate), "命中率 {}", rate);
            }
        }
    }

    /// 反例（docs/invariants.md U-3）：报了缓存读、没报输入的那条请求，缓存读进了命中率的分子，
    /// 分母却记 0，于是命中率可以大于 1。
    #[test]
    fn a_cache_read_without_its_input_does_not_inflate_the_hit_rate() {
        let mut acc = Acc::default();
        acc.add_usage(Some(&json!({ "cacheRead": 900 })));
        acc.add_usage(Some(&json!({ "input": 100, "cacheRead": 50 })));
        let rate = acc.totals().hit_rate.unwrap();
        assert!(rate <= 1.0, "命中率 {rate}");
        assert_eq!(acc.totals().cache_read, Some(950), "缓存读的合计照旧");
    }
}
