use komo_kernel::durable::{DocumentAddress, DocumentScope, Storage, StorageError};
use komo_kernel::types::model::TokenUsage;
use serde::{Deserialize, Serialize};

use crate::durable::error::DurableError;
use crate::durable::tx::Tx;

pub const AGENT_COST_KIND: &str = "komo.agent_cost";
pub const AGENT_COST_VERSION: u32 = 1;

pub fn agent_cost_address(agent_id: &str) -> DocumentAddress {
    DocumentAddress {
        kind: AGENT_COST_KIND.to_owned(),
        scope: DocumentScope::Session,
        key: Some(agent_id.to_owned()),
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentCostDoc {
    pub day: String,
    pub cost_usd: f64,
}

pub fn local_day(now_ms: i64) -> String {
    jiff::Timestamp::from_millisecond(now_ms)
        .map(|ts| {
            ts.to_zoned_datetime(jiff::tz::TimeZone::system())
                .date()
                .to_string()
        })
        .unwrap_or_default()
}

pub async fn load_daily_cost(
    storage: &dyn Storage,
    agent_id: &str,
    now_ms: i64,
) -> Result<f64, StorageError> {
    let address = agent_cost_address(agent_id);
    let Some(record) = storage.find_document(&address).await? else {
        return Ok(0.0);
    };
    let doc: AgentCostDoc = serde_json::from_value(record.value).unwrap_or_default();
    if doc.day == local_day(now_ms) {
        Ok(doc.cost_usd.max(0.0))
    } else {
        Ok(0.0)
    }
}

pub async fn load_daily_cost_tx(
    tx: &mut Tx,
    agent_id: &str,
    now_ms: i64,
) -> Result<f64, DurableError> {
    let address = agent_cost_address(agent_id);
    let Some((_, value)) = tx.document(&address).await? else {
        return Ok(0.0);
    };
    let doc: AgentCostDoc = serde_json::from_value(value).unwrap_or_default();
    if doc.day == local_day(now_ms) {
        Ok(doc.cost_usd.max(0.0))
    } else {
        Ok(0.0)
    }
}

pub async fn add_daily_cost(
    tx: &mut Tx,
    agent_id: &str,
    delta_usd: f64,
    now_ms: i64,
) -> Result<f64, DurableError> {
    let today = local_day(now_ms);
    let current = load_daily_cost_tx(tx, agent_id, now_ms).await?;
    if !(delta_usd.is_finite() && delta_usd > 0.0) {
        return Ok(current);
    }
    let next = current + delta_usd;
    let doc = AgentCostDoc {
        day: today,
        cost_usd: next,
    };
    let value = serde_json::to_value(doc).map_err(|e| DurableError::rejected(e.to_string()))?;
    tx.put_document(agent_cost_address(agent_id), AGENT_COST_VERSION, value)
        .await?;
    Ok(next)
}

pub fn format_u64(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (idx, ch) in s.chars().enumerate() {
        if idx > 0 && (s.len() - idx).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

pub fn format_usd(v: f64) -> String {
    if !v.is_finite() || v <= 0.0 {
        "$0.00".to_owned()
    } else if v < 0.01 {
        format!("${v:.3}")
    } else {
        format!("${v:.2}")
    }
}

pub fn format_cost_segment(
    has_price: bool,
    daily_cost: f64,
    daily_cap: Option<f64>,
    run_cost: f64,
    run_cap: Option<f64>,
) -> Option<String> {
    if !has_price {
        return None;
    }
    let mut segment = match daily_cap.filter(|&c| c > 0.0) {
        Some(cap) => format!("{} / {}", format_usd(daily_cost), format_usd(cap)),
        None => format_usd(daily_cost),
    };
    if let Some(cap) = run_cap.filter(|&c| c > 0.0) {
        segment.push_str(&format!(
            ", run {}/{}",
            format_usd(run_cost),
            format_usd(cap)
        ));
    }
    Some(segment)
}

pub struct MeterInput {
    pub turn: u32,
    pub context: u64,
    pub window: Option<u64>,
    pub usage: TokenUsage,
    pub has_price: bool,
    pub daily_cost: f64,
    pub daily_cap: Option<f64>,
    pub run_cost: f64,
    pub run_cap: Option<f64>,
    pub elapsed_ms: i64,
}

pub fn format_meter_line(input: MeterInput) -> String {
    let ctx = match input.window {
        Some(w) => format!("{} / {}", format_u64(input.context), format_u64(w)),
        None => format_u64(input.context),
    };
    let in_tok = format_u64(input.usage.input.unwrap_or(0));
    let cached = format_u64(input.usage.cache_read.unwrap_or(0));
    let written = format_u64(input.usage.cache_write.unwrap_or(0));
    let out_tok = format_u64(input.usage.output.unwrap_or(0));
    let cost_part = format_cost_segment(
        input.has_price,
        input.daily_cost,
        input.daily_cap,
        input.run_cost,
        input.run_cap,
    )
    .map(|seg| format!(" | {seg}"))
    .unwrap_or_default();
    let mins = (input.elapsed_ms.max(0) as f64) / 60_000.0;
    format!(
        "[komo] turn {} | context {ctx} | in {in_tok} (cached {cached}, written {written}) out {out_tok}{cost_part} | {mins:.1} min",
        input.turn
    )
}
