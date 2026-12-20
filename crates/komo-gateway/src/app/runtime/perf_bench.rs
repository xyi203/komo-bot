//! 读路径的计时基准（`#[ignore]`，手动跑）：在一份 `durable.db` 的**副本**上只开存储、不起引擎，
//! 给会话列表、跨会话搜索、用量聚合、历史补读计时。
//!
//! ```text
//! KOMO_BENCH_HOME=/tmp/copy cargo test -p komo-gateway --release perf_bench -- --ignored --nocapture
//! ```
//!
//! `KOMO_BENCH_HOME` 是放着 `durable.db`（连同 `-wal`）的目录；不给就跳过。会写这份副本（开库时的
//! DDL 与 id 高水位），**不要指向正在用的数据目录**。

use std::time::{Duration, Instant};

use komo_kernel::durable::storage::{SessionQuery, Storage};
use komo_kernel::durable::{ScanOrder, SessionLifecycle, SessionRecord};
use komo_kernel::types::ids::Seq;
use komo_store::durable::TursoStorage;

use crate::app::chat::feed;
use crate::app::chat::sessions::search;

const RUNS: usize = 5;

fn report(name: &str, mut times: Vec<Duration>) {
    times.sort();
    let ms = |d: Duration| d.as_secs_f64() * 1000.0;
    eprintln!(
        "BENCH {name:<32} first {:>9.2} ms  median {:>9.2} ms  min {:>9.2} ms",
        ms(times[0].max(Duration::ZERO)),
        ms(times[times.len() / 2]),
        ms(times[0])
    );
}

async fn timed<T, F, Fut>(name: &str, mut f: F) -> T
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = T>,
{
    let mut times = Vec::new();
    let mut first = None;
    let mut out = None;
    for _ in 0..RUNS {
        let start = Instant::now();
        let value = f().await;
        let took = start.elapsed();
        first.get_or_insert(took);
        times.push(took);
        out = Some(value);
    }
    let first = first.unwrap();
    times.sort();
    let ms = |d: Duration| d.as_secs_f64() * 1000.0;
    eprintln!(
        "BENCH {name:<32} first {:>9.2} ms  median {:>9.2} ms  min {:>9.2} ms",
        ms(first),
        ms(times[times.len() / 2]),
        ms(times[0])
    );
    out.unwrap()
}

async fn all_sessions(
    storage: &dyn Storage,
    lifecycles: Vec<SessionLifecycle>,
) -> Vec<SessionRecord> {
    let query = SessionQuery {
        lifecycles,
        order: Some(ScanOrder::Descending),
        ..SessionQuery::default()
    };
    let mut out = Vec::new();
    let mut cursor = None;
    loop {
        let page = storage
            .scan_sessions(&query, 256, cursor.as_ref())
            .await
            .unwrap();
        out.extend(page.items);
        match page.next {
            Some(next) => cursor = Some(next),
            None => return out,
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "手动跑的计时基准，要 KOMO_BENCH_HOME"]
async fn perf_bench_read_paths() {
    let Some(home) = std::env::var_os("KOMO_BENCH_HOME") else {
        eprintln!("没给 KOMO_BENCH_HOME，跳过");
        return;
    };
    let home = std::path::PathBuf::from(home);
    let start = Instant::now();
    let storage = TursoStorage::open(&home).await.expect("打开副本");
    eprintln!(
        "BENCH open                              {:>9.2} ms",
        start.elapsed().as_secs_f64() * 1000.0
    );
    let storage: &dyn Storage = &storage;
    let _ = report;

    let live = vec![SessionLifecycle::Active, SessionLifecycle::Closing];
    let everything = vec![
        SessionLifecycle::Active,
        SessionLifecycle::Closing,
        SessionLifecycle::Deleted,
    ];
    let records = timed("list_sessions(all=false)", || {
        all_sessions(storage, live.clone())
    })
    .await;
    let all = timed("list_sessions(all=true)", || {
        all_sessions(storage, everything.clone())
    })
    .await;
    eprintln!("  sessions: live {} all {}", records.len(), all.len());

    let agents = komo_kernel::test_support::snapshot_fixture().agent;
    let search_cache = search::SearchCache::new(search::SEARCH_CACHE_BUDGET);
    for q in ["komo", "zzzqqqxx", "性能 优化"] {
        let terms = search::terms(q);
        let hits = timed(&format!("search {q:?} (live)"), || {
            search::search_in(storage, None, &records, &terms, None, &agents)
        })
        .await
        .unwrap();
        let cached = timed(&format!("search {q:?} cached"), || {
            search::search_in(
                storage,
                Some(&search_cache),
                &records,
                &terms,
                None,
                &agents,
            )
        })
        .await
        .unwrap();
        assert_eq!(hits, cached, "缓存与直读的结果要一样");
        eprintln!("  hits {}", hits.len());
    }

    // 用量：最近 7 天说过话的会话（含已删的，与 usage_report 相同）。
    let now_ms = jiff::Timestamp::now().as_millisecond();
    let cutoff = now_ms - 7 * 86_400_000;
    let zone = jiff::tz::TimeZone::UTC;
    let recent: Vec<_> = all
        .iter()
        .filter(|r| r.last_message_ms() >= cutoff)
        .cloned()
        .collect();
    eprintln!("  usage sessions in window: {}", recent.len());
    timed("usage 7d (session_usage x N)", || async {
        let mut n = 0;
        for record in &recent {
            n += crate::app::activity::usage_report::session_usage(
                storage, None, record, cutoff, &zone,
            )
            .await
            .unwrap()
            .len();
        }
        n
    })
    .await;
    let cache = crate::app::activity::usage_report::UsageCache::new(
        crate::app::activity::usage_report::USAGE_CACHE_BUDGET,
    );
    timed("usage 7d cached (1st = fill)", || async {
        let mut n = 0;
        for record in &recent {
            n += crate::app::activity::usage_report::session_usage(
                storage,
                Some(&cache),
                record,
                cutoff,
                &zone,
            )
            .await
            .unwrap()
            .len();
        }
        n
    })
    .await;

    // 用量细分：会话 → conversation 查询、entry 扫描（含解码）、单纯的 JSON 解码。
    {
        use komo_kernel::durable::EntryRecord;
        use komo_kernel::durable::storage::{ConversationQuery, EntryQuery};
        let mut convs = Vec::new();
        let start = Instant::now();
        for record in &recent {
            let q = ConversationQuery {
                session: Some(record.id.clone()),
                order: Some(ScanOrder::Ascending),
                ..ConversationQuery::default()
            };
            convs.extend(
                storage
                    .scan_conversations(&q, 256, None)
                    .await
                    .unwrap()
                    .items,
            );
        }
        eprintln!(
            "BENCH usage: scan_conversations x{}   {:>9.2} ms",
            recent.len(),
            start.elapsed().as_secs_f64() * 1000.0
        );
        let start = Instant::now();
        let mut entries: Vec<EntryRecord> = Vec::new();
        for c in &convs {
            let q = EntryQuery {
                order: Some(ScanOrder::Descending),
                ..EntryQuery::new(c.id)
            };
            let mut cursor = None;
            loop {
                let page = storage
                    .scan_entries(&q, 256, cursor.as_ref())
                    .await
                    .unwrap();
                entries.extend(page.items);
                match page.next {
                    Some(n) => cursor = Some(n),
                    None => break,
                }
            }
        }
        eprintln!(
            "BENCH usage: scan_entries x{} ({} entries) {:>9.2} ms",
            convs.len(),
            entries.len(),
            start.elapsed().as_secs_f64() * 1000.0
        );
        let texts: Vec<String> = entries
            .iter()
            .map(|e| serde_json::to_string(e).unwrap())
            .collect();
        let bytes: usize = texts.iter().map(String::len).sum();
        let start = Instant::now();
        for t in &texts {
            let _: EntryRecord = serde_json::from_str(t).unwrap();
        }
        eprintln!(
            "BENCH usage: decode EntryRecord {} MB   {:>9.2} ms",
            bytes / 1_000_000,
            start.elapsed().as_secs_f64() * 1000.0
        );
        let start = Instant::now();
        for t in &texts {
            let _: serde::de::IgnoredAny = serde_json::from_str(t).unwrap();
        }
        eprintln!(
            "BENCH usage: skim JSON (IgnoredAny)      {:>9.2} ms",
            start.elapsed().as_secs_f64() * 1000.0
        );
    }

    // 历史补读：最长的几个会话从头补读（冷补读路径，SSE 首连 / JSON 第一页）。
    let mut biggest: Vec<(usize, String)> = Vec::new();
    for record in &all {
        let records = feed::read_session_records(storage, &record.id)
            .await
            .unwrap();
        biggest.push((records.entries.len(), record.id.clone()));
    }
    biggest.sort_by_key(|a| std::cmp::Reverse(a.0));
    for (entries, id) in biggest.iter().take(2) {
        timed(&format!("read_session_records {entries} entries"), || {
            feed::read_session_records(storage, id)
        })
        .await
        .unwrap();
        let events = timed(&format!("backfill {entries} entries"), || {
            feed::backfill(storage, id, Seq::ZERO)
        })
        .await
        .unwrap();
        eprintln!("  events {}", events.len());
    }
}
