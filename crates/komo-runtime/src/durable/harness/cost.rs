use komo_kernel::types::model::TokenUsage;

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

pub fn format_cost_segment(has_price: bool, run_cost: f64) -> Option<String> {
    has_price.then(|| format_usd(run_cost))
}

pub struct MeterInput {
    pub turn: u32,
    pub context: u64,
    pub window: Option<u64>,
    pub usage: TokenUsage,
    pub has_price: bool,
    pub run_cost: f64,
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
    let cost_part = format_cost_segment(input.has_price, input.run_cost)
        .map(|seg| format!(" | {seg}"))
        .unwrap_or_default();
    let mins = (input.elapsed_ms.max(0) as f64) / 60_000.0;
    format!(
        "[komo] turn {} | context {ctx} | in {in_tok} (cached {cached}, written {written}) out {out_tok}{cost_part} | {mins:.1} min",
        input.turn
    )
}
