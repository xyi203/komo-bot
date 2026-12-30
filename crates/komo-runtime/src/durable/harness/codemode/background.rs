//! 让出与转后台（`docs/codemode.md` §5）：脚本跑过 `timeout_s` 还没完，或用户插话了，整段交给接手方接着跑；让出那一刻
//! 交给模型的正文、让出之后跑完的正文，以及嵌套 bash 转后台的时刻。

use super::*;

/// 脚本到点前留这么久给在跑的 bash 转后台（交出进程组、落下结果），免得它先被当成超时杀掉。
pub(super) const DETACH_MARGIN: Duration = Duration::from_secs(2);

pub(super) fn detach_at(limit: Duration) -> Option<u64> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?;
    let at = (now + limit).checked_sub(DETACH_MARGIN)?;
    (at > now).then_some(at.as_millis() as u64)
}

/// 让出之后脚本最多还能跑多久（home；worker 取它自己的上限，取大的）：到了照旧杀。
pub(super) const BACKGROUND_LIMIT: Duration = Duration::from_secs(1800);

/// 为什么让出。
#[derive(Clone, Copy)]
pub(super) enum YieldReason {
    /// 跑满了 `timeout_s`。
    Deadline(Duration),
    /// 用户插话了，到这时跑了多久。
    Interjected(Duration),
}

/// 等到该为插话让出：先给够宽限，再看信号。`take` 让一次插话只换一次转后台。
pub(super) async fn interjected(signal: &InterjectSignal) {
    tokio::time::sleep(INTERJECT_GRACE).await;
    while !signal.take() {
        tokio::time::sleep(INTERJECT_POLL).await;
    }
}

/// 让出：把还在跑的脚本交给接手方，这次调用带着已有输出结算。接手方不收（停机中、写不进
/// 登记）就按到点被杀收场。
#[allow(clippy::too_many_arguments)]
pub(super) async fn yield_script(
    script: &Arc<Script>,
    handle: tokio::task::JoinHandle<Option<ScriptOutcome>>,
    streamed: &Streamed,
    names: &[String],
    outer: &Call,
    ctx: &ToolContext,
    sink: &mut dyn OutputWriter,
    detacher: &dyn Detacher,
    set: &ToolSet,
    reason: YieldReason,
) -> Result<ToolOutput, ToolError> {
    let shown = streamed.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let title = outer.arguments["description"]
        .as_str()
        .filter(|title| !title.trim().is_empty())
        .unwrap_or("codemode 脚本")
        .to_owned();
    let run = {
        let (script, names, skip) = (script.clone(), names.to_vec(), shown.len());
        async move {
            let joined = handle.await;
            abort_nested(&script.host, script.outer_id).await;
            let outcome = match joined {
                Ok(Some(outcome)) => outcome,
                Ok(None) => ScriptOutcome {
                    error: Some("脚本被停止".into()),
                    ..ScriptOutcome::default()
                },
                Err(error) => ScriptOutcome {
                    error: Some(format!("脚本的宿主任务崩了：{error}")),
                    ..ScriptOutcome::default()
                },
            };
            after_yield(&script, &outcome, &names, skip).await
        }
        .boxed()
    };
    let stop: Arc<dyn Fn() + Send + Sync> = {
        let token = script.stop.clone();
        Arc::new(move || token.cancel())
    };
    let adopted = detacher
        .adopt_script(DetachedScript {
            attempt: sink.attempt().clone(),
            title,
            cwd: ctx.cwd.clone(),
            run,
            stop,
        })
        .await;
    let (text, result) = match adopted {
        Ok(handle) => (
            yielded_text(&shown, reason, &handle.short_id),
            json!({ "yielded": handle.id, "yielded_short": handle.short_id }),
        ),
        Err(message) => {
            tracing::warn!(%message, "脚本转不了后台，按到点收场");
            script.stop.cancel();
            abort_nested(&script.host, script.outer_id).await;
            if let Ok(docs) = load_docs(&script.host, script.outer_id).await {
                script.record_unfinished(&docs);
            }
            retire_nested(&script.host, script.outer_id).await;
            let (calls, _) = script.sorted();
            (
                timed_out_text(&shown, &calls, ctx.call_timeout, &set.env.script),
                json!({ "calls": calls, "killed_after_secs": ctx.call_timeout.as_secs() }),
            )
        }
    };
    sink.write_stdout(text.as_bytes())
        .await
        .map_err(|error| ToolError::Failed {
            message: error.to_string(),
        })?;
    Ok(ToolOutput {
        status: ToolResultStatus::Completed,
        result,
        exit_code: None,
        artifacts: vec![],
        images: vec![],
        preview: Some(text),
    })
}

/// 让出那一刻交给模型的正文：已有输出，然后一句话说明去向与注意事项。
pub(super) fn yielded_text(shown: &[String], reason: YieldReason, short: &str) -> String {
    let mut text = join_outputs(shown);
    if text.trim().is_empty() {
        text = "（还没有输出）".into();
    }
    let (why, next) = match reason {
        YieldReason::Deadline(limit) => (format!("脚本到点 {}s", limit.as_secs()), ""),
        YieldReason::Interjected(ran) => (
            format!("用户插话了，脚本跑了 {}s 还没完", ran.as_secs()),
            "先回用户这句话。",
        ),
    };
    text.push_str(&format!(
        "\n\n[{why}，已转后台 #{short}] {next}脚本和它在跑的命令都没被杀，会接着跑完；跑完后最终输出作为一条消息交回这个会话。\
         结果回来之前，别改它正在写的文件，也别重跑它。同一轮里真要等结果：tools.task({{ action: \"wait\", id: \"{short}\" }})；要停：同样写法的 stop。"
    ));
    text
}

/// 让出之后脚本跑完的正文（接手方在前面加「[后台脚本 #短号…结束]」）：让出之后新的输出、
/// 出错与调用摘要；让出前已经交给模型的 `skip` 段输出不再重复。图不附。
pub(super) async fn after_yield(
    script: &Script,
    outcome: &ScriptOutcome,
    names: &[String],
    skip: usize,
) -> String {
    let docs = load_docs(&script.host, script.outer_id)
        .await
        .unwrap_or_default();
    retire_nested(&script.host, script.outer_id).await;
    script.record_unfinished(&docs);
    let unstored = commit_store(script, outcome).await;
    let (calls, images) = script.sorted();
    let mut text = if outcome.timed_out {
        let mut text = join_outputs(outcome.outputs.get(skip..).unwrap_or_default());
        text.push_str(&format!(
            "\n\n[killed after {}s] 转到后台后跑满了上限，在跑的命令已先 SIGTERM、5 秒后 SIGKILL 整个进程组。",
            script.bash_timeout_secs.saturating_sub(BASH_SLACK_SECS)
        ));
        text
    } else {
        compose(outcome, &calls, names, skip)
    };
    if let Some(note) = &unstored {
        text.push_str(note);
    }
    if !images.is_empty() {
        text.push_str(&format!(
            "\n（让出之后读到 {} 张图，后台交回不附图；要看就再 read 一次）",
            images.len()
        ));
    }
    let text = text.trim();
    if text.is_empty() {
        "（让出之后没有新的输出）".into()
    } else {
        text.to_owned()
    }
}
