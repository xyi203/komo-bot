//! `shion dream` — operator view over the usage-driven memory "dreaming"
//! consolidation (the OpenClaw-borrowed back-loop).
//!
//! By default this is a **dry run**: it shows which candidate memories would be
//! promoted (recalled often enough) or archived (old and never recalled), with
//! the dreaming score that drove each verdict — like OpenClaw's `rem-harness` /
//! `promote-explain`. Pass `--apply` to actually run one consolidation cycle
//! (the same `DreamSweep` the gateway runs on `dream_schedule`).

use crate::agent::daemon::DreamSweep;
use crate::domain::memory::{DreamVerdict, Memory, MemoryRepository, dream_score, dream_verdict};
use crate::infra::memory::memory_db::MemoryDb;
use std::sync::Arc;

/// Run a dreaming cycle, or preview one. `apply = false` mutates nothing.
pub async fn run(url: &str, apply: bool) -> anyhow::Result<()> {
    let db = Arc::new(MemoryDb::connect(url).await?);
    let now = time::OffsetDateTime::now_utc().unix_timestamp();

    // Classify the whole library for the report (read-only).
    let memories = db.list().await?;
    let mut promote: Vec<&Memory> = Vec::new();
    let mut archive: Vec<&Memory> = Vec::new();
    for m in &memories {
        match dream_verdict(m, now) {
            DreamVerdict::Promote => promote.push(m),
            DreamVerdict::Archive => archive.push(m),
            DreamVerdict::Keep => {}
        }
    }
    // Strongest case first.
    promote.sort_by(|a, b| {
        dream_score(b, now)
            .partial_cmp(&dream_score(a, now))
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    if promote.is_empty() && archive.is_empty() {
        println!("Nothing to dream about — no candidate meets the promote or archive bar.");
        return Ok(());
    }

    report_bucket("promote → active (well-recalled candidates)", &promote, now);
    report_bucket("archive (old, never recalled)", &archive, now);

    if !apply {
        println!("\n(dry run — pass --apply to execute this cycle)");
        return Ok(());
    }

    let summary = DreamSweep { memories: db }.apply().await?;
    println!(
        "\nApplied: promoted {}, archived {}.",
        summary.memories_promoted, summary.memories_archived
    );
    Ok(())
}

fn report_bucket(label: &str, items: &[&Memory], now: i64) {
    if items.is_empty() {
        return;
    }
    println!("\n{label}: {}", items.len());
    for m in items.iter().take(20) {
        println!(
            "  {}  [recalls={} score={:.2}]  {}",
            m.id,
            m.recall_count,
            dream_score(m, now),
            m.content
        );
    }
    if items.len() > 20 {
        println!("  … and {} more", items.len() - 20);
    }
}
