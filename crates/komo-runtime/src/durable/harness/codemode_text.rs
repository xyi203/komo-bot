//! codemode 结果的正文帮手（`docs/codemode.md` §5）：嵌套调用的摘要、失败首部、多段输出拼接。
//! 脚本本身由 `durable::harness::codemode` 跑，这里只管交给模型的那段文字。

use komo_kernel::types::refs::ToolResultStatus;
use serde::Serialize;
use serde_json::Value;

/// 摘要里每次调用的参数最多留这么长。
pub(crate) const ARGS_PREVIEW: usize = 512;
/// 正文只列少量子调用；完整清单保存在 result.calls，由统一投影给出完整结果入口。
const SUMMARY_CALLS: usize = 8;

/// 一次内层调用的摘要（外层 `output.json` 的 `result.calls`）。
#[derive(Debug, Clone, Serialize)]
pub(crate) struct NestedCall {
    pub(crate) id: String,
    pub(crate) tool: String,
    pub(crate) args: String,
    /// 收窄过的参数本身（`komo_kernel::protocol::nested::bounded_args`），给界面画子调用那一行；
    /// `args` 是截断的文字，可能解不开。
    pub(crate) arguments: Value,
    /// 结果不明（宿主没等到确定的结果，或前面的致命错误拦下了它）。
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub(crate) uncertain: bool,
    /// 宿主是否正常返回；不等同于工具结果的 status，保留旧字段含义。
    pub(crate) ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) status: Option<ToolResultStatus>,
    /// 已发布子输出的可读入口，来自 journal 里的原尝试（恢复时不换成当前 attempt）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) output: Option<String>,
    pub(crate) elapsed_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) error: Option<String>,
    /// bash 正常跑完的退出码（超时、转后台、起不来的没有）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) exit_code: Option<i64>,
    /// 脚本到点时还在跑、转到了后台的 bash：短号（`komo monitor stop <短号>`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) detached: Option<String>,
    /// 转后台那一刻交给脚本的正文（「已转后台 #…」与到那时的输出）；只用来写这次的结果。
    #[serde(skip)]
    pub(crate) detached_text: Option<String>,
    /// `read` 找不到文件：脚本常拿它探路（`status === 'failed'` 就跳过），是答案不是故障；
    /// 摘要里单独计「read 找不到 N 次」，不算失败。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) missing: bool,
}

impl NestedCall {
    /// bash 正常退出、退出码非零（`grep` 没匹配一类）：那是命令的答案，不算工具失败，摘要里单独计。
    pub(crate) fn nonzero_exit(&self) -> Option<i64> {
        self.exit_code.filter(|code| *code != 0)
    }

    /// 真的失败了：宿主没正常返回，或工具报了失败——bash 的非零退出除外。
    pub(crate) fn failed(&self) -> bool {
        (!self.ok || self.status == Some(ToolResultStatus::Failed))
            && self.nonzero_exit().is_none()
            && !self.missing
    }
}

/// `read` 报的是「文件不存在」吗（`komo_tools::tools::read` 的 `missing_message`：
/// `… 不存在` / `… 在本会话里没有对应的文件（… 不存在）`）。
pub(crate) fn read_missing(
    tool: &str,
    status: Option<ToolResultStatus>,
    error: Option<&str>,
) -> bool {
    tool == "read"
        && status == Some(ToolResultStatus::Failed)
        && error.is_some_and(|error| {
            error.trim_end().ends_with("不存在") || error.trim_end().ends_with("不存在）")
        })
}

pub(crate) fn summary(calls: &[NestedCall]) -> String {
    let mut counts: Vec<(&str, usize)> = Vec::new();
    for call in calls {
        match counts.iter_mut().find(|(tool, _)| *tool == call.tool) {
            Some((_, count)) => *count += 1,
            None => counts.push((&call.tool, 1)),
        }
    }
    let failed = calls.iter().filter(|call| call.failed()).count();
    let mut exits: Vec<(i64, usize)> = Vec::new();
    for code in calls.iter().filter_map(NestedCall::nonzero_exit) {
        match exits.iter_mut().find(|(known, _)| *known == code) {
            Some((_, count)) => *count += 1,
            None => exits.push((code, 1)),
        }
    }
    let missing = calls.iter().filter(|call| call.missing).count();
    let unknown = calls
        .iter()
        .filter(|call| call.status == Some(ToolResultStatus::Uncertain))
        .count();
    let listed = counts
        .iter()
        .take(SUMMARY_CALLS)
        .map(|(tool, count)| format!("{tool}×{count}"))
        .collect::<Vec<_>>()
        .join("、");
    let mut text = match failed {
        0 => format!("调用了 {} 次工具：{listed}", calls.len()),
        n => format!("调用了 {} 次工具：{listed}；{n} 次失败", calls.len()),
    };
    if !exits.is_empty() {
        let total: usize = exits.iter().map(|(_, count)| count).sum();
        let each = exits
            .iter()
            .map(|(code, count)| format!("exit {code}×{count}"))
            .collect::<Vec<_>>()
            .join("、");
        text.push_str(&format!("；bash 非零退出 {total} 次（{each}）"));
    }
    if missing > 0 {
        text.push_str(&format!("；read 找不到 {missing} 次"));
    }
    if unknown > 0 {
        text.push_str(&format!("；{unknown} 次结果不明"));
    }
    if counts.len() > SUMMARY_CALLS {
        text.push_str(&format!(
            "；另 {} 种工具，完整清单见 result.calls",
            counts.len() - SUMMARY_CALLS
        ));
    }
    text
}

pub(crate) fn failure_prefix(error: &str, calls: &[NestedCall], _names: &[String]) -> String {
    // JS 异常格式为首行 `ErrorName: message`，随后是 `    at ...` 栈帧；取第一条非空行作为错因。
    let reason = error
        .lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or(error);
    let mut text = format!("脚本出错：{}\n", truncate(reason, 1024));
    if !calls.is_empty() {
        text.push_str(&format!("（{}）\n", summary(calls)));
        if calls.iter().any(|call| call.output.is_some()) {
            text.push_str(
                "已执行的子调用不会因脚本报错回滚；先核对原始输出，再继续剩余步骤，勿整段重做。\n",
            );
        }
        for call in calls.iter().take(SUMMARY_CALLS) {
            let status = match call.status {
                Some(ToolResultStatus::Completed) => "completed",
                Some(ToolResultStatus::Failed) => "failed",
                Some(ToolResultStatus::Uncertain) => "uncertain",
                None => "未返回工具结果",
            };
            text.push_str(&format!("- {} {}：{status}", call.id, call.tool));
            if let Some(output) = &call.output {
                text.push_str(&format!("；原始输出：{output}"));
            }
            text.push('\n');
        }
        if calls.len() > SUMMARY_CALLS {
            text.push_str(&format!(
                "另 {} 次子调用未展开，完整清单与引用见本次完整输出的 result.calls。\n",
                calls.len() - SUMMARY_CALLS
            ));
        }
    }
    text
}

/// 被中断的脚本里一个已建任务的子调用：清单的一行（`docs/lean.md` §3.3）。
pub(crate) struct Executed {
    pub(crate) key: String,
    pub(crate) tool: String,
    pub(crate) args: Value,
    /// 结果：`None` = 被中断，没有交付结果。
    pub(crate) outcome: Option<ToolResultStatus>,
    /// 会对外做事（点名的对外工具、没有声明只读的 MCP 工具）。
    pub(crate) outward: bool,
}

/// 清单里每行的参数最多留这么长。
const LIST_ARGS_PREVIEW: usize = 80;

/// "已执行的子调用"清单：每个子调用一行，对外的标 `← 对外`，结尾说明没列出的都没执行。
pub(crate) fn executed_list(calls: &[Executed]) -> String {
    if calls.is_empty() {
        return "中断前没有执行任何子调用。".into();
    }
    let mut text = format!("已执行的子调用（共 {} 个）：\n", calls.len());
    for call in calls {
        let args = match (
            call.tool.as_str(),
            call.args.get("command").and_then(Value::as_str),
        ) {
            ("bash", Some(command)) => command.to_owned(),
            _ => call.args.to_string(),
        };
        let outward = if call.outward { " ← 对外" } else { "" };
        let outcome = match call.outcome {
            Some(ToolResultStatus::Completed) => "完成",
            Some(ToolResultStatus::Failed) => "失败",
            Some(ToolResultStatus::Uncertain) => "结果不明",
            None => "被中断，没有结果",
        };
        text.push_str(&format!(
            "- {} {}({}){outward} → {outcome}\n",
            call.key,
            call.tool,
            truncate(&args, LIST_ARGS_PREVIEW)
        ));
    }
    text.push_str(
        "没列出的调用都没有执行；已做的不会回滚，也不会自动重跑。先核对目标的实际状态（对外的尤其要查），\
         再决定从哪一步接着做，别整段重来。",
    );
    text
}

/// 多段 `text()` 拼起来：两段以上时每段前加 `==> text N/M <==`（学 pi 1.1.0）——直接用换行
/// 拼，模型分不清一段多行输出和两段输出的边界。只有一段时原样给，不多一个字。
pub(crate) fn join_outputs(outputs: &[String]) -> String {
    if outputs.len() <= 1 {
        return outputs.join("\n");
    }
    let total = outputs.len();
    outputs
        .iter()
        .enumerate()
        .map(|(index, output)| format!("==> text {}/{total} <==\n{output}", index + 1))
        .collect::<Vec<_>>()
        .join("\n")
}

pub(crate) fn truncate(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_string();
    }
    let mut end = limit;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…（截断）", &text[..end])
}

#[cfg(test)]
mod tests {
    use komo_kernel::types::refs::ToolResultStatus;
    use serde_json::json;

    use super::{
        Executed, NestedCall, executed_list, failure_prefix, join_outputs, read_missing, summary,
    };

    fn call(tool: &str, status: ToolResultStatus, error: Option<&str>) -> NestedCall {
        NestedCall {
            id: "c1".into(),
            tool: tool.into(),
            args: String::new(),
            arguments: json!({}),
            uncertain: false,
            ok: true,
            status: Some(status),
            output: None,
            elapsed_ms: 0,
            error: None,
            exit_code: None,
            detached: None,
            detached_text: None,
            missing: read_missing(tool, Some(status), error),
        }
    }

    /// read 找不到文件：单独计「read 找不到 N 次」，不算失败；别的失败照常计。
    #[test]
    fn a_missing_read_is_counted_on_its_own_not_as_a_failure() {
        let calls = [
            call("read", ToolResultStatus::Failed, Some("/w/a.txt 不存在")),
            call(
                "read",
                ToolResultStatus::Failed,
                Some("artifact://1/2 在本会话里没有对应的文件（/x 不存在）"),
            ),
            call(
                "read",
                ToolResultStatus::Failed,
                Some("artifact://1 的父会话文件校验失败"),
            ),
            call("bash", ToolResultStatus::Completed, None),
        ];
        assert!(calls[0].missing && calls[1].missing && !calls[2].missing);
        assert!(!calls[0].failed() && calls[2].failed());
        let text = summary(&calls);
        assert_eq!(
            text, "调用了 4 次工具：read×3、bash×1；1 次失败；read 找不到 2 次",
            "{text}"
        );
        assert!(!read_missing(
            "edit",
            Some(ToolResultStatus::Failed),
            Some("/a 不存在")
        ));
    }

    #[test]
    fn the_executed_list_marks_outward_calls_and_what_is_unknown() {
        let list = executed_list(&[
            Executed {
                key: "c1".into(),
                tool: "bash".into(),
                args: json!({ "command": "git pull" }),
                outcome: Some(ToolResultStatus::Completed),
                outward: false,
            },
            Executed {
                key: "c2".into(),
                tool: "mcp__devops__issue_transit".into(),
                args: json!({ "id": 123, "to": "done" }),
                outcome: Some(ToolResultStatus::Uncertain),
                outward: true,
            },
            Executed {
                key: "c3".into(),
                tool: "read".into(),
                args: json!({ "path": "a" }),
                outcome: None,
                outward: false,
            },
        ]);
        assert!(list.contains("共 3 个"), "{list}");
        assert!(list.contains("- c1 bash(git pull) → 完成\n"), "{list}");
        assert!(
            list.contains(
                r#"- c2 mcp__devops__issue_transit({"id":123,"to":"done"}) ← 对外 → 结果不明"#
            ),
            "{list}"
        );
        assert!(
            list.contains("- c3 read({\"path\":\"a\"}) → 被中断，没有结果"),
            "{list}"
        );
        assert_eq!(list.matches("← 对外").count(), 1, "{list}");
        assert_eq!(executed_list(&[]), "中断前没有执行任何子调用。");
    }

    #[test]
    fn failure_prefix_extracts_the_first_line_of_a_js_stack_trace() {
        let err =
            "ToolError: 没有叫 raed 的工具，最接近的是 tools.read\n    at <eval> (codemode.ts:2:7)";
        let prefix = failure_prefix(err, &[], &[]);
        assert!(
            prefix.starts_with("脚本出错：ToolError: 没有叫 raed 的工具，最接近的是 tools.read\n"),
            "{prefix}"
        );
    }

    #[test]
    fn a_single_output_is_left_as_is() {
        assert_eq!(join_outputs(&["a\nb".to_string()]), "a\nb");
        assert_eq!(join_outputs(&[]), "");
    }

    #[test]
    fn several_outputs_are_headed_with_their_position() {
        let joined = join_outputs(&["a\nb".to_string(), "c".to_string()]);
        assert_eq!(joined, "==> text 1/2 <==\na\nb\n==> text 2/2 <==\nc");
    }
}

/// 截断的不变量（docs/invariants.md C-1）：不 panic、切在字符边界、保留的前缀不超过预算、没超就原样。
#[cfg(test)]
mod props {
    use proptest::prelude::*;

    use super::truncate;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(2000))]

        #[test]
        fn truncation_keeps_a_whole_char_prefix_within_the_budget(
            text in "(a|好|😀|\\n| ){0,40}",
            limit in 0usize..80,
        ) {
            let out = truncate(&text, limit);
            if text.len() <= limit {
                prop_assert_eq!(out, text);
            } else {
                let kept = out.strip_suffix("…（截断）").expect("超了就带截断标记");
                prop_assert!(kept.len() <= limit);
                prop_assert!(text.starts_with(kept));
                prop_assert!(limit - kept.len() < 4, "最多退一个字符");
            }
        }
    }
}
