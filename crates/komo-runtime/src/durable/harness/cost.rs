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
    // provider 没报的数是未知，不是 0（chat / responses 从不报缓存写入；有的中转对带工具调用的
    // 回复什么都不报，这一轮到此为止的输入、输出也是未知）。
    let known = |value: Option<u64>| value.map_or_else(|| "unknown".to_owned(), format_u64);
    let in_tok = known(input.usage.input);
    let cached = known(input.usage.cache_read);
    let written = known(input.usage.cache_write);
    let out_tok = known(input.usage.output);
    let cost_part = format_cost_segment(input.has_price, input.run_cost)
        .map(|seg| format!(" | {seg}"))
        .unwrap_or_default();
    let mins = (input.elapsed_ms.max(0) as f64) / 60_000.0;
    format!(
        "[komo] turn {} | context {ctx} | in {in_tok} (cached {cached}, written {written}) out {out_tok}{cost_part} | {mins:.1} min",
        input.turn
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unreported_cache_counts_read_unknown_not_zero() {
        let line = format_meter_line(MeterInput {
            turn: 3,
            context: 34_483,
            window: Some(1_000_000),
            usage: TokenUsage {
                input: Some(34_483),
                output: Some(628),
                cache_read: Some(32_768),
                ..TokenUsage::default()
            },
            has_price: false,
            run_cost: 0.0,
            elapsed_ms: 60_000,
        });
        assert_eq!(
            line,
            "[komo] turn 3 | context 34,483 / 1,000,000 | in 34,483 (cached 32,768, written unknown) out 628 | 1.0 min"
        );
    }

    #[test]
    fn an_unreported_round_reads_unknown_not_in_0() {
        let line = format_meter_line(MeterInput {
            turn: 1,
            context: 2_461,
            window: Some(1_000_000),
            usage: TokenUsage::default(),
            has_price: false,
            run_cost: 0.0,
            elapsed_ms: 0,
        });
        assert_eq!(
            line,
            "[komo] turn 1 | context 2,461 / 1,000,000 | in unknown (cached unknown, written unknown) out unknown | 0.0 min"
        );
    }
}
