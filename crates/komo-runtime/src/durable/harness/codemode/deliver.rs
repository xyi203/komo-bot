//! 结果交回：把脚本的输出、子调用摘要、超时 / 转后台的说明拼成交给模型的那段正文。

use super::*;

/// 正常结束（或出错）的脚本正文：失败首部、各段输出（跳过前 `skip` 段）、console、traceback、
/// 有信息时的调用摘要、转后台的命令。
pub(super) fn compose(
    outcome: &ScriptOutcome,
    calls: &[NestedCall],
    names: &[String],
    skip: usize,
) -> String {
    // 非 bash 结果的模型视图保留头部：失败原因与已交付调用必须先于大段脚本输出。
    let child_failed = calls.iter().any(NestedCall::failed);
    // 正常结束时末尾的调用摘要只在有信息时给：有 bash 非零退出、调用多（模型未必记得调了什么）、
    // 或正文要被截断。两三个顺利的调用，模型自己知道调了什么。
    let nonzero = calls.iter().any(|call| call.nonzero_exit().is_some());
    let mut text = match &outcome.error {
        Some(error) => failure_prefix(error, calls, names),
        None if child_failed => format!("（{}；脚本已正常结束）\n", summary(calls)),
        None => String::new(),
    };
    text.push_str(&join_outputs(
        outcome.outputs.get(skip..).unwrap_or_default(),
    ));
    if !outcome.console.is_empty() {
        text.push_str(&format!("\n<console>\n{}</console>", outcome.console));
    }
    if let Some(error) = &outcome.error {
        text.push_str(&format!("\n<traceback>\n{error}\n</traceback>"));
    }
    let busy = calls.len() > QUIET_CALLS || text.len() > DEFAULT_MODEL_RESULT_BYTES;
    if outcome.error.is_none() && !child_failed && (nonzero || busy) {
        text.push_str(&format!("\n（{}）", summary(calls)));
    }
    let note = detached_note(calls, &text);
    if !note.is_empty() {
        text.push_str(&format!("\n\n{note}"));
    }
    text
}

/// bash 的 text 投影含每次不同的耗时和路径，result 已有退出码与输出摘录。
pub(super) fn nested_progress(
    docs: &[NestedDoc],
) -> Vec<Option<komo_kernel::types::digest::ContentHash>> {
    docs.iter()
        .map(|doc| {
            let value = doc.result.as_ref()?.value.as_ref()?;
            let stable = if doc.name == "bash" {
                &value["result"]
            } else {
                value
            };
            Some(komo_kernel::types::digest::ContentHash::of_bytes(
                &serde_json::to_vec(stable).expect("工具结果可序列化"),
            ))
        })
        .collect()
}

/// 到点被杀的结果正文：脚本已经 `text()` 出来的、被终止的子调用的已有输出，然后是
/// `[killed after Ns]` 与下一步（`docs/lean.md` §2.1）。
pub(super) fn timed_out_text(
    outputs: &[String],
    calls: &[NestedCall],
    limit: Duration,
    limits: &ScriptLimits,
) -> String {
    let mut text = join_outputs(outputs);
    for call in calls.iter().filter(|call| call.uncertain) {
        if let Some(left) = &call.error {
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(&format!(
                "—— 被终止的子调用 {} {} ——\n{left}",
                call.id, call.tool
            ));
        }
    }
    let note = detached_note(calls, &text);
    if !note.is_empty() {
        if !text.is_empty() {
            text.push_str("\n\n");
        }
        text.push_str(&note);
        // 到点时在跑的只有转了后台的命令：没杀任何东西，不用重跑。
        if !calls.iter().any(|call| call.uncertain) {
            text.push_str(&format!(
                "\n[脚本到点 {}s，已结束] 在跑的命令转到了后台，没有被杀；不用重跑，也别 sleep 等它——跑完会唤醒你。",
                limit.as_secs()
            ));
            return text;
        }
    }
    if !text.is_empty() {
        text.push_str("\n\n");
    }
    let secs = limit.as_secs();
    let max = limits.max.as_secs();
    let default = limits.default.as_secs();
    text.push_str(&format!("[killed after {secs}s] "));
    if secs < max {
        text.push_str(&format!(
            "到了时限 timeout_s={secs}（这个会话没写 timeout_s 时默认 {default} 秒），在跑的命令已先 SIGTERM、5 秒后 SIGKILL 整个进程组。\
             需要更久就调大 timeout_s（上限 {max} 秒）；更久的事交给 worker（komo worker start）。"
        ));
    } else if limits.worker {
        text.push_str(&format!(
            "这段脚本超过 worker 会话的上限（{max} 秒），在跑的命令已先 SIGTERM、5 秒后 SIGKILL 整个进程组。\
             拆小后重跑，或在最后一行写「受阻：原因」交回。"
        ));
    } else {
        text.push_str(&format!(
            "这段脚本超过 home 会话的上限（{max} 秒），在跑的命令已先 SIGTERM、5 秒后 SIGKILL 整个进程组。\
             要跑完：交给 worker（komo worker start）。"
        ));
    }
    text
}

/// 转到后台的 bash（`docs/codemode.md` §5）：每个一行「c1 bash 已转后台 #短号」，脚本没把那时的
/// 输出 `text()` 出来的，接着给出那段输出。没有转后台的就是空串。
pub(super) fn detached_note(calls: &[NestedCall], shown: &str) -> String {
    let mut out = String::new();
    for call in calls {
        let Some(short) = &call.detached else {
            continue;
        };
        // 脚本已经把那句「已转后台 #短号」text() 出来了，不再重复。
        if shown.contains(&format!("已转后台 #{short}")) {
            continue;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&format!(
            "—— {} {} 已转后台 #{short}：跑完退出码和输出尾部会作为一条消息交回这个会话（komo bg stop {short} 可停）——",
            call.id, call.tool
        ));
        if let Some(left) = call
            .detached_text
            .as_deref()
            .filter(|left| !left.is_empty() && !shown.contains(*left))
        {
            out.push('\n');
            out.push_str(left.trim_end());
        }
    }
    out
}

/// `read` 找不到文件：交给脚本一个 `{status: "failed", text: 原因, result: null}`，不抛
/// `ToolError`——和 bash 的非零退出一样是个值，脚本查 `status` 自己决定（`docs/codemode.md` §5）。
/// 只认「不存在」这一种业务失败；参数错、被拒、结果不明照旧抛。`edit` 不动：改错文件的代价大。
pub(super) fn missing_file_as_value(name: &str, mut result: NestedResult) -> NestedResult {
    if name != "read" || result.uncertain || result.value.is_some() {
        return result;
    }
    let Some(error) = result.error.take() else {
        return result;
    };
    if error.contains("不存在") {
        result.value = Some(json!({ "status": "failed", "text": error, "result": Value::Null }));
    } else {
        result.error = Some(error);
    }
    result
}
