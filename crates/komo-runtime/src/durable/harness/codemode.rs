//! codemode 外层（`docs/storage-durable.md` §4.7、§5；`docs/codemode.md` §3、§5；`docs/lean.md` §2.1）：
//! `komo.tool` 任务执行 `Operation::Codemode` 时，在 worker 里跑脚本，脚本里的每次工具调用是名下的
//! 一个嵌套工具任务（`nested.rs`）。
//!
//! **不重放**：脚本是短命的执行壳，被 Gateway 重启打断就不再接着跑。外层任务重启后停在 `execute`，
//! [`interrupted`] 等名下还活着的嵌套任务落下结果（子进程还在的由 `probe` 等到结束），再把已执行的
//! 子调用清单写成"已中断"结果交给模型；对外的调用标 `← 对外`。没有指纹、读数回放与交付序记账。
//!
//! 脚本结束（任何原因）之前，外层先把名下还活着的嵌套任务 abort 掉并等它们落下结果——在跑的 shell
//! 子进程因此收到 SIGTERM、5 秒后 SIGKILL 整个进程组；外层自己被 abort 时由引擎自底向上处理，
//! 嵌套任务各自的 abort handler 写结果。到点（`timeout_s`）同样走这条路，结果是失败而不是结果不明：
//! 已有输出、`[killed after Ns]` 和下一步的提示。

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use komo_kernel::durable::{TaskId, TaskOutcome, TaskState};
use komo_kernel::projection::DEFAULT_MODEL_RESULT_BYTES;
use komo_kernel::protocol::nested::bounded_args;
use komo_kernel::traits::OutputWriter;
use komo_kernel::types::plan::Replay;
use komo_kernel::types::refs::{ImageRef, ToolResultStatus};
use komo_kernel::types::tool::{ToolContext, ToolError, ToolImage, ToolOutput};
use serde_json::{Value, json};

use super::hooks::{ScriptLimits, ToolSet};
use super::live::{self as progress, NestedToolSlot, ToolSlot};
use super::nested::{NESTED_VERSION, NestedDoc, NestedResult, nested_address, nested_key};
use super::tool::{Call, ToolTask};
use crate::durable::error::{DurableError, TaskError};
use crate::durable::harness::codemode_text::{
    ARGS_PREVIEW, Executed, NestedCall, executed_list, failure_prefix, join_outputs, read_missing,
    summary, truncate,
};
use crate::durable::runtime::TaskRuntime;
use crate::durable::tx::{Ownership, TaskOptions};
use futures_util::FutureExt;
use komo_tools::codemode::{ScriptCatalog, ScriptOutcome, ScriptTool, Streamed};
use komo_tools::tools::detach::{DetachedScript, Detacher};
use tokio_util::sync::CancellationToken;

use crate::durable::runtime::DetachedRuntime;
use komo_tools::tools::codemode::NOT_IN_SCRIPTS;

/// 正常结束的脚本调了不超过这么多次工具、也没有 bash 非零退出时，末尾不附调用摘要。
const QUIET_CALLS: usize = 5;
/// 一段脚本最多调这么多次工具。
const MAX_CALLS: usize = 256;
/// 脚本里没写 `timeout_secs` 的 shell 命令比脚本的墙钟多给几秒：脚本先到点，由它统一收场。
const BASH_SLACK_SECS: u64 = 10;
/// 提交被拒时等 invocation 的取消信号多久：被拒几乎总是因为取消或关闭，别把它当成脚本的结果发布。
const CANCEL_GRACE: Duration = Duration::from_secs(2);

/// 这次执行里脚本的状态（宿主一侧）。
#[derive(Default)]
struct State {
    /// 已发出的调用数（= 当前调用的序号）。
    cursor: usize,
    /// 宿主的致命错误锁住不放：脚本接住 `ToolError` 也解不开，之后的子调用一律不再执行。
    fatal: Option<ToolError>,
    /// 按序号记：并发的调用交付先后不定，汇总时再排。
    calls: Vec<(usize, NestedCall)>,
    images: Vec<(usize, ImageRef)>,
}

fn uncertain(message: impl Into<String>) -> ToolError {
    ToolError::Uncertain {
        message: message.into(),
    }
}

/// 一次执行里的全部东西。自己拥有，不借外层任务的：脚本到点让出后（`docs/codemode.md` §5）
/// 外层任务已经结算，脚本还在用它建子调用。
struct Script {
    kind: ToolTask,
    /// 不绑外层 invocation 的引擎入口：子调用是 conversation 名下的后台任务（外层结算之后还要建、
    /// 还要等），按 document 里记的任务 ID 收。
    host: DetachedRuntime,
    outer_id: TaskId,
    outer_call: String,
    state: Mutex<State>,
    /// 脚本里没写 `timeout_secs` 的 shell 命令的时限：略大于脚本自己的上限（超时统一由 `timeout_s`
    /// 管，不再各有一个 120 秒的默认值）。
    bash_timeout_secs: u64,
    /// 已经过了准入（建好任务）的最大序号。`tools` 的调用并发跑，但准入一个接一个按序号来：
    /// `komo.nested` 的 `c<n>` 必须连续（读清单时缺一个就到头）。
    admitted: tokio::sync::watch::Sender<usize>,
    /// 嵌套 bash 的转后台时刻（Unix 毫秒）：脚本到点前 [`DETACH_MARGIN`]。脚本能整段让出时没有。
    detach_at: Option<u64>,
    /// 脚本该收场了：外层在让出前被取消，或让出后被 `komo monitor stop`。
    stop: CancellationToken,
}

/// 脚本到点前留这么久给在跑的 bash 转后台（交出进程组、落下结果），免得它先被当成超时杀掉。
const DETACH_MARGIN: Duration = Duration::from_secs(2);

fn detach_at(limit: Duration) -> Option<u64> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?;
    let at = (now + limit).checked_sub(DETACH_MARGIN)?;
    (at > now).then_some(at.as_millis() as u64)
}

/// 让出之后脚本最多还能跑多久（home；worker 取它自己的上限，取大的）：到了照旧杀。
const BACKGROUND_LIMIT: Duration = Duration::from_secs(1800);

/// 脚本还没让出就被丢掉（外层被取消、出错返回）：让它收场，名下的子调用一并收掉。让出、或正常
/// 结束之后解除。
struct StopOnDrop(Option<Arc<Script>>);

impl StopOnDrop {
    fn disarm(&mut self) {
        self.0 = None;
    }
}

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        let Some(script) = self.0.take() else {
            return;
        };
        script.stop.cancel();
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move { abort_nested(&script.host, script.outer_id).await });
        }
    }
}

/// 执行 codemode 一次（`docs/codemode.md` §5）：脚本在 `timeout_s` 之内跑完就交回整段结果；
/// 到点还没完、且有接手方时**让出**——这次调用带着已有输出和「已转后台 #短号」结算，JS 与在跑的
/// 子调用继续跑，跑完由接手方把最终正文作为一条消息交回。没有接手方（测试、没装配监听的
/// Gateway）照旧到点杀。被取消时这个 future 直接被丢掉，[`StopOnDrop`] 收场。
pub(super) async fn execute(
    task: &ToolTask,
    rt: &TaskRuntime,
    set: &ToolSet,
    outer: &Call,
    code: &str,
    ctx: &ToolContext,
    sink: &mut dyn OutputWriter,
) -> Result<ToolOutput, ToolError> {
    let Some(worker) = task.deps.codemode() else {
        return Err(ToolError::Failed {
            message: "这台 Gateway 没有接 codemode".into(),
        });
    };
    let mut names: Vec<String> = set
        .surface()
        .names()
        .iter()
        .filter(|name| !NOT_IN_SCRIPTS.contains(&name.as_str()))
        .cloned()
        .collect();
    names.sort();

    let detacher = task.deps.orchestration.detacher();
    let yield_after = ctx.call_timeout;
    let hard = match &detacher {
        Some(_) => set.env.script.max.max(BACKGROUND_LIMIT),
        None => yield_after,
    };
    let script = Arc::new(Script {
        kind: task.clone(),
        host: rt.detached(),
        outer_id: rt.task_id(),
        outer_call: outer.id.clone(),
        state: Mutex::new(State::default()),
        // 脚本里没写 `timeout_secs` 的 shell 命令：略大于脚本自己的硬上限。
        bash_timeout_secs: hard.as_secs() + BASH_SLACK_SECS,
        admitted: tokio::sync::watch::Sender::new(0),
        // 整段能让出时，嵌套 bash 不再自己转后台：脚本要拿到它真正的结果。
        detach_at: match &detacher {
            Some(_) => None,
            None => detach_at(yield_after),
        },
        stop: CancellationToken::new(),
    });
    let mut guard = StopOnDrop(Some(script.clone()));

    // 被接续的 Run 里 MCP 工具可能还没挂上：等它们的服务器是钩子（`AgentHooks::tools`）的事，
    // 这里按工具表现在有的算。
    let catalog = script_catalog(set, &names);
    let streamed = Streamed::default();
    let mut handle = {
        let (script, streamed, code, names) = (
            script.clone(),
            streamed.clone(),
            code.to_owned(),
            names.clone(),
        );
        let worker = worker.in_dir(ctx.cwd.clone());
        tokio::spawn(async move {
            let stop = script.stop.clone();
            let run = worker.run_streamed(&code, &names, &catalog, hard, streamed, |name, args| {
                // 序号按 worker 发来的顺序定，不等 future 被轮询。
                let index = script.reserve();
                let script = script.clone();
                async move { script.nested_call(index, name, args).await }
            });
            tokio::select! {
                outcome = run => Some(outcome),
                _ = stop.cancelled() => None,
            }
        })
    };
    let finished = tokio::select! {
        joined = &mut handle => Some(joined),
        _ = tokio::time::sleep(yield_after), if detacher.is_some() => None,
    };
    let Some(joined) = finished else {
        let detacher = detacher.expect("只有有接手方时才让出");
        let result = yield_script(
            &script, handle, &streamed, &names, outer, ctx, sink, &*detacher, set,
        )
        .await;
        guard.disarm();
        return result;
    };
    let outcome = match joined {
        Ok(Some(outcome)) => outcome,
        Ok(None) => return Err(uncertain("脚本被叫停了")),
        Err(error) => {
            return Err(ToolError::Failed {
                message: format!("脚本的宿主任务崩了：{error}"),
            });
        }
    };
    if let Some(message) = outcome.incompatible {
        return Err(ToolError::Failed { message });
    }

    // 不论脚本怎么结束（超时、被杀、崩了），名下还活着的嵌套任务都先收掉，等它们落下结果。
    abort_nested(&script.host, script.outer_id).await;
    let docs = match load_docs(&script.host, script.outer_id).await {
        Ok(docs) => docs,
        Err(error) => return Err(host_error(&script.stop, error).await),
    };
    retire_nested(&script.host, script.outer_id).await;
    script.record_unfinished(&docs);
    if !outcome.timed_out {
        script.check_end(set, &docs)?;
    }
    guard.disarm();
    let (calls, images) = script.sorted();
    let text = if outcome.timed_out {
        timed_out_text(&outcome.outputs, &calls, ctx.call_timeout, &set.env.script)
    } else {
        compose(&outcome, &calls, &names, 0)
    };
    let text = text.trim_start();
    let mut tool_images = Vec::new();
    for image in &images {
        match set.env.outputs.open_image(image).await {
            Ok(bytes) => tool_images.push(ToolImage {
                mime: image.mime.clone(),
                bytes,
            }),
            Err(error) => {
                tracing::warn!(task = %rt.task_id(), %error, "读不回嵌套调用的图片");
            }
        }
    }
    let output = ToolOutput {
        status: if outcome.error.is_some() {
            ToolResultStatus::Failed
        } else {
            ToolResultStatus::Completed
        },
        result: json!({
            "calls": calls,
            "nestedProgress": nested_progress(&docs),
            "error": outcome.error,
            "killed_after_secs": outcome.timed_out.then(|| ctx.call_timeout.as_secs()),
        }),
        exit_code: None,
        artifacts: vec![],
        // 子调用交出来的图：脚本只拿得到文字，图随外层结果交给模型。
        images: tool_images,
        preview: Some(text.to_owned()),
    };
    sink.write_stdout(text.as_bytes())
        .await
        .map_err(|error| ToolError::Failed {
            message: error.to_string(),
        })?;
    Ok(output)
}

/// 到点让出：把还在跑的脚本交给接手方，这次调用带着已有输出结算。接手方不收（停机中、写不进
/// 登记）就按到点被杀收场。
#[allow(clippy::too_many_arguments)]
async fn yield_script(
    script: &Arc<Script>,
    handle: tokio::task::JoinHandle<Option<ScriptOutcome>>,
    streamed: &Streamed,
    names: &[String],
    outer: &Call,
    ctx: &ToolContext,
    sink: &mut dyn OutputWriter,
    detacher: &dyn Detacher,
    set: &ToolSet,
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
            yielded_text(&shown, ctx.call_timeout, &handle.short_id),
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
fn yielded_text(shown: &[String], limit: Duration, short: &str) -> String {
    let mut text = join_outputs(shown);
    if text.trim().is_empty() {
        text = "（还没有输出）".into();
    }
    text.push_str(&format!(
        "\n\n[脚本到点 {}s，已转后台 #{short}] 脚本和它在跑的命令都没被杀，会接着跑完；跑完后最终输出作为一条消息交回这个会话。\
         结果回来之前，别改它正在写的文件，也别重跑它。同一轮里真要等结果：komo monitor wait {short}（带 --timeout）；要停：komo monitor stop {short}。",
        limit.as_secs()
    ));
    text
}

/// 让出之后脚本跑完的正文（接手方在前面加「[后台脚本 #短号…结束]」）：让出之后新的输出、
/// 出错与调用摘要；让出前已经交给模型的 `skip` 段输出不再重复。图不附。
async fn after_yield(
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

/// 正常结束（或出错）的脚本正文：失败首部、各段输出（跳过前 `skip` 段）、console、traceback、
/// 有信息时的调用摘要、转后台的命令。
fn compose(outcome: &ScriptOutcome, calls: &[NestedCall], names: &[String], skip: usize) -> String {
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
fn nested_progress(docs: &[NestedDoc]) -> Vec<Option<komo_kernel::types::digest::ContentHash>> {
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
fn timed_out_text(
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
             需要更久就调大 timeout_s（上限 {max} 秒）；更久的事用 komo monitor start --on-exit 重跑，或交给 worker。"
        ));
    } else if limits.worker {
        text.push_str(&format!(
            "这段脚本超过 worker 会话的上限（{max} 秒），在跑的命令已先 SIGTERM、5 秒后 SIGKILL 整个进程组。\
             拆小后重跑，或在最后一行写「受阻：原因」交回。"
        ));
    } else {
        text.push_str(&format!(
            "这段脚本超过 home 会话的上限（{max} 秒），在跑的命令已先 SIGTERM、5 秒后 SIGKILL 整个进程组。\
             要跑完：用 komo monitor start --on-exit -- '<同一条命令>' 重跑，退出时会叫醒你；或交给 worker（komo worker start）。"
        ));
    }
    text
}

impl Script {
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// 锁住宿主的致命错误：之后任何子调用都不再执行。
    fn lock_fatal(&self, error: ToolError) {
        self.state().fatal.get_or_insert(error);
    }

    /// 已记下的调用与图，按序号排好（不取走：让出之后还会接着记）。
    fn sorted(&self) -> (Vec<NestedCall>, Vec<ImageRef>) {
        let state = self.state();
        let mut calls = state.calls.clone();
        calls.sort_by_key(|(index, _)| *index);
        let mut images = state.images.clone();
        images.sort_by_key(|(index, _)| *index);
        (
            calls.into_iter().map(|(_, call)| call).collect(),
            images.into_iter().map(|(_, image)| image).collect(),
        )
    }

    /// 给下一次调用分序号。在 worker 发来调用的那一刻做。
    fn reserve(&self) -> usize {
        let mut state = self.state();
        state.cursor += 1;
        state.cursor
    }

    /// 脚本里的第 `index` 次工具调用（`docs/codemode.md` §5）。错误就是交给脚本的 `ToolError` 正文；
    /// 结果不明或宿主自己出错时锁住 fatal，之后的调用一律不再执行，脚本接住异常也解不开。
    async fn nested_call(
        &self,
        index: usize,
        name: String,
        mut args: Value,
    ) -> Result<Value, String> {
        if name == "bash"
            && let Some(map) = args.as_object_mut()
        {
            map.entry("timeout_secs")
                .or_insert_with(|| json!(self.bash_timeout_secs));
        }
        let started = Instant::now();
        let preview = truncate(&args.to_string(), ARGS_PREVIEW);
        let arguments = bounded_args(&args);
        let shown = (preview, arguments);
        let result = self.admit_and_wait_at(index, &name, args).await;
        let result = match result {
            Ok(result) => {
                let images = result.images.iter().cloned().map(|image| (index, image));
                self.state().images.extend(images);
                result
            }
            Err(error) => {
                let message = error.to_string();
                let unknown = error.is_uncertain();
                self.lock_fatal(error);
                let reply = Err(message.clone());
                self.record_call(index, name, shown, started, &reply, None, unknown);
                return Err(message);
            }
        };
        let result = missing_file_as_value(&name, result);
        let reply = if result.uncertain {
            let message = result
                .error
                .clone()
                .unwrap_or_else(|| "子调用结果不明；停止脚本后续调用".into());
            self.lock_fatal(uncertain(message));
            Err("子调用结果不明；停止脚本后续调用".to_owned())
        } else {
            result.script_result()
        };
        let unknown = result.uncertain;
        self.record_call(index, name, shown, started, &reply, Some(&result), unknown);
        reply
    }

    /// `shown` 是参数的两种样子：截断的文字（给模型摘要）与收窄的值（给界面）。
    #[allow(clippy::too_many_arguments)]
    fn record_call(
        &self,
        index: usize,
        tool: String,
        shown: (String, Value),
        started: Instant,
        reply: &Result<Value, String>,
        result: Option<&NestedResult>,
        uncertain: bool,
    ) {
        let (args, arguments) = shown;
        let is_bash = tool == "bash";
        let detached = result
            .filter(|_| is_bash)
            .and_then(|result| result.value.as_ref())
            .and_then(|value| {
                let inner = &value["result"];
                let short = inner["detached_short"]
                    .as_str()
                    .or_else(|| inner["detached"].as_str())?;
                Some((
                    short.to_owned(),
                    value["text"].as_str().unwrap_or_default().to_owned(),
                ))
            });
        let call = NestedCall {
            id: nested_key(index),
            tool,
            args,
            arguments,
            uncertain,
            ok: reply.is_ok(),
            status: result
                .filter(|_| reply.is_ok())
                .and_then(NestedResult::status),
            output: result.and_then(|result| result.output.clone()),
            elapsed_ms: started.elapsed().as_millis() as u64,
            error: reply.as_ref().err().cloned(),
            exit_code: result
                .filter(|_| is_bash)
                .and_then(|result| result.value.as_ref())
                .filter(|value| value["result"]["timed_out"] != true)
                .and_then(|value| value["result"]["exit_code"].as_i64()),
            detached: detached.as_ref().map(|(short, _)| short.clone()),
            detached_text: detached.map(|(_, text)| text),
            missing: false,
        };
        let call = NestedCall {
            missing: read_missing(
                &call.tool,
                call.status,
                result.and_then(|result| result.error.as_deref()),
            ),
            ..call
        };
        self.state().calls.push((index, call));
    }

    /// 脚本被杀、崩了的时候，在跑的调用的 future 随之丢掉，来不及 `record_call`：它们的结果在
    /// 名下的 document 里（abort 时落的），补进清单，结果里才看得到被终止的是什么。
    fn record_unfinished(&self, docs: &[NestedDoc]) {
        let mut state = self.state();
        for (position, doc) in docs.iter().enumerate() {
            let index = position + 1;
            if state.calls.iter().any(|(known, _)| *known == index) {
                continue;
            }
            let result = doc.result.as_ref();
            state.calls.push((
                index,
                NestedCall {
                    id: nested_key(index),
                    tool: doc.name.clone(),
                    args: truncate(&doc.arguments.to_string(), ARGS_PREVIEW),
                    arguments: bounded_args(&doc.arguments),
                    uncertain: true,
                    ok: false,
                    status: None,
                    output: result.and_then(|result| result.output.clone()),
                    elapsed_ms: 0,
                    error: result.and_then(|result| result.error.clone()),
                    exit_code: None,
                    detached: None,
                    detached_text: None,
                    missing: false,
                },
            ));
        }
    }

    /// 第 `index` 个调用：建一个嵌套任务再等它。准入按序号一个接一个，等结果可以并发。
    async fn admit_and_wait_at(
        &self,
        index: usize,
        name: &str,
        args: Value,
    ) -> Result<NestedResult, ToolError> {
        let mut turn = self.admitted.subscribe();
        // Sender 活得比这里久，`wait_for` 不会因为通道关闭而失败。
        let _ = turn.wait_for(|admitted| *admitted + 1 >= index).await;
        let admitted = self.admit_at(index, name, args).await;
        // 不论成败都轮到下一个；失败的已经锁了 fatal（或只是这一次被拒），后面的自己会看到。
        self.admitted
            .send_modify(|admitted| *admitted = (*admitted).max(index));
        let (key, id) = admitted?;
        self.wait_nested(&key, id).await
    }

    /// 准入第 `index` 个调用：建任务与它的 document 成员。返回它的 key 与任务。
    async fn admit_at(
        &self,
        index: usize,
        name: &str,
        args: Value,
    ) -> Result<(String, TaskId), ToolError> {
        {
            let state = self.state();
            if let Some(error) = &state.fatal {
                return Err(error.clone());
            }
            if index > MAX_CALLS {
                return Err(uncertain(format!("codemode 子调用超过 {MAX_CALLS} 次")));
            }
        }
        let key = nested_key(index);
        match self.admit(&key, name, args).await {
            Ok(id) => Ok((key, id)),
            Err(error) => Err(host_error(&self.stop, error).await),
        }
    }

    /// 等嵌套任务终结，读它交付的结果。
    async fn wait_nested(&self, key: &str, id: TaskId) -> Result<NestedResult, ToolError> {
        let record = match self.host.wait_for_task(id).await {
            Ok(record) => record,
            Err(error) => return Err(host_error(&self.stop, error).await),
        };
        let doc = match read_doc(&self.host, self.outer_id, key).await {
            Ok(doc) => doc,
            Err(error) => return Err(host_error(&self.stop, error).await),
        };
        if let Some(result) = doc.and_then(|doc| doc.result) {
            return Ok(result);
        }
        // 任务终结了，却没有结果：调度器自己写的 `faulted` / `orphaned`（没来得及写结果），做没做过
        // 不知道。
        Ok(NestedResult::from_scheduler(&match record.state {
            TaskState::Terminal {
                outcome: TaskOutcome::Faulted { error },
            } => error.message,
            TaskState::Terminal {
                outcome: TaskOutcome::Orphaned { reason },
            } => reason,
            other => format!("{:?}", other.status()),
        }))
    }

    /// 同一次提交里建嵌套任务与它的 document 成员。嵌套任务是 conversation 名下的后台任务，
    /// 不是外层的子任务：外层让出、结算之后脚本还要建（结算了的任务不能再拥有新任务），外层也不该
    /// 因为名下还有活的调用而结算不了。收它们靠 document 里的任务 ID（[`abort_nested`]）。
    async fn admit(&self, key: &str, name: &str, args: Value) -> Result<TaskId, DurableError> {
        let kind = self.kind.clone();
        let key = key.to_owned();
        let call_id = format!("{}/{key}", self.outer_call);
        let name = name.to_owned();
        let detach_at = self.detach_at;
        let conversation = self.host.conversation();
        let parent = self.outer_id;
        self.host
            .commit(move |tx| {
                Box::pin(async move {
                    let mut live = progress::load(tx, conversation).await?;
                    let input = json!({
                        "kind": "nested",
                        "parent": parent,
                        "key": key,
                        "callId": call_id,
                        "name": name,
                        "arguments": args,
                        "detachAt": detach_at,
                    });
                    let id = tx
                        .create_task(
                            &kind,
                            input,
                            Ownership::Conversation,
                            TaskOptions {
                                conversation: Some(conversation),
                                background: true,
                                ..TaskOptions::default()
                            },
                        )
                        .await?;
                    let mut slot = ToolSlot::pending(call_id, name.clone());
                    slot.task_id = Some(id);
                    live.nested_tools
                        .get_or_insert_with(Vec::new)
                        .push(NestedToolSlot {
                            parent_task_id: parent,
                            slot,
                        });
                    progress::store(tx, conversation, &live).await?;
                    let doc = NestedDoc {
                        task_id: id,
                        name,
                        arguments: args,
                        result: None,
                    };
                    tx.put_document(
                        nested_address(parent, &key),
                        NESTED_VERSION,
                        serde_json::to_value(&doc).expect("NestedDoc 可序列化"),
                    )
                    .await?;
                    Ok(id)
                })
            })
            .await
    }

    /// 脚本结束后的核对：宿主的致命错误、没交付结果的调用、结果不明的调用。
    fn check_end(&self, set: &ToolSet, docs: &[NestedDoc]) -> Result<(), ToolError> {
        let reason = match &self.state().fatal {
            Some(error) => Some(error.to_string()),
            None => docs.iter().enumerate().find_map(|(position, doc)| {
                let key = nested_key(position + 1);
                match &doc.result {
                    None => Some(format!(
                        "子调用 {key} ({}) 被中断且没有交付结果；停止脚本",
                        doc.name
                    )),
                    Some(result) if result.uncertain => Some(format!(
                        "子调用 {key} ({}) 的结果不明：{}",
                        doc.name,
                        result.error.as_deref().unwrap_or("uncertain")
                    )),
                    Some(_) => None,
                }
            }),
        };
        match reason {
            None => Ok(()),
            Some(reason) => Err(uncertain(interruption(&reason, docs, |name| {
                is_outward(set, name)
            }))),
        }
    }
}

/// 转到后台的 bash（`docs/codemode.md` §5）：每个一行「c1 bash 已转后台 #短号」，脚本没把那时的
/// 输出 `text()` 出来的，接着给出那段输出。没有转后台的就是空串。
fn detached_note(calls: &[NestedCall], shown: &str) -> String {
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
            "—— {} {} 已转后台 #{short}：跑完退出码和输出尾部会作为一条消息交回这个会话（komo monitor stop {short} 可停）——",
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
fn missing_file_as_value(name: &str, mut result: NestedResult) -> NestedResult {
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

/// "已中断"的正文：为什么中断，加已执行的子调用清单（有副作用的标 `← 对外`）。
/// 脚本不重放，所以这是模型判断"哪些已经做过"的全部依据。
fn interruption(reason: &str, docs: &[NestedDoc], outward: impl Fn(&str) -> bool) -> String {
    let executed: Vec<Executed> = docs
        .iter()
        .enumerate()
        .map(|(position, doc)| Executed {
            key: nested_key(position + 1),
            tool: doc.name.clone(),
            args: doc.arguments.clone(),
            outcome: match &doc.result {
                None => None,
                Some(result) if result.uncertain => Some(ToolResultStatus::Uncertain),
                Some(result) if result.error.is_some() => Some(ToolResultStatus::Failed),
                Some(result) => result.status().or(Some(ToolResultStatus::Completed)),
            },
            outward: outward(&doc.name),
        })
        .collect();
    format!("脚本已中断：{reason}。\n{}", executed_list(&executed))
}

/// 这个调用会对外做事：操作者点名的对外工具，或者没有声明只读的 MCP 工具（带组名、重放策略
/// 不是 `Safe`）。bash 不算（`docs/confirm.md`）。
fn is_outward(set: &ToolSet, name: &str) -> bool {
    set.get(name).is_some_and(|tool| {
        tool.outward() || (tool.namespace().is_some() && tool.replay() != Replay::Safe)
    })
}

/// 提交被拒：几乎总是因为脚本该收场了（外层被取消、关闭、让出后被停）。那就等收场信号到，
/// 让这个调用的 future 随脚本一起被丢掉——不能把"提交被拒"当成脚本的结果发布出去。
/// 等不到的才是真的存储错误，按结果不明处理。
async fn host_error(stop: &CancellationToken, error: DurableError) -> ToolError {
    let _ = tokio::time::timeout(CANCEL_GRACE, stop.cancelled()).await;
    if stop.is_cancelled() {
        std::future::pending::<()>().await;
    }
    uncertain(format!("codemode 的状态提交失败：{error}；停止脚本"))
}

/// 外层 `outer` 名下所有嵌套调用的 document，按序号（`c1`、`c2`……连续，缺一个就到头）。
pub(crate) async fn load_docs(
    host: &DetachedRuntime,
    outer: TaskId,
) -> Result<Vec<NestedDoc>, DurableError> {
    host.commit(move |tx| {
        Box::pin(async move {
            let mut docs = Vec::new();
            for index in 1..=MAX_CALLS {
                let address = nested_address(outer, &nested_key(index));
                let Some((_, value)) = tx.document(&address).await? else {
                    break;
                };
                let doc: NestedDoc = serde_json::from_value(value).map_err(|e| {
                    DurableError::rejected(format!("komo.nested is malformed: {e}"))
                })?;
                docs.push(doc);
            }
            Ok(docs)
        })
    })
    .await
}

/// 脚本收场：退役它的子调用 document，清掉进度里挂在外层下面的子调用槽。外层结算时引擎不会替它
/// 做（document 不在外层任务的作用域里，让出之后的槽外层也管不到）。失败只记日志。
async fn retire_nested(host: &DetachedRuntime, outer: TaskId) {
    let conversation = host.conversation();
    let retired = host
        .commit(move |tx| {
            Box::pin(async move {
                for index in 1..=MAX_CALLS {
                    let address = nested_address(outer, &nested_key(index));
                    if !tx.retire_document(&address).await? {
                        break;
                    }
                }
                let mut live = progress::load(tx, conversation).await?;
                if live.remove_nested(outer) {
                    progress::store(tx, conversation, &live).await?;
                }
                Ok(())
            })
        })
        .await;
    if let Err(error) = retired {
        tracing::warn!(task = %outer, %error, "退役脚本的子调用记录没成功");
    }
}

async fn read_doc(
    host: &DetachedRuntime,
    outer: TaskId,
    key: &str,
) -> Result<Option<NestedDoc>, DurableError> {
    let key = key.to_owned();
    host.commit(move |tx| {
        Box::pin(async move {
            match tx.document(&nested_address(outer, &key)).await? {
                Some((_, value)) => Ok(Some(serde_json::from_value::<NestedDoc>(value).map_err(
                    |e| DurableError::rejected(format!("komo.nested is malformed: {e}")),
                )?)),
                None => Ok(None),
            }
        })
    })
    .await
}

/// abort 外层名下所有还活着的嵌套任务并等它们终结。它们是 conversation 名下的后台任务，不随外层
/// 级联，按 document 里的任务 ID 一个个收。失败不挡路。
/// 终结那笔提交会把结果写进 document，所以 `result` 已有的不再 abort（正常结束时绝大多数都是这样）。
pub(super) async fn abort_nested(host: &DetachedRuntime, outer: TaskId) {
    let Ok(docs) = load_docs(host, outer).await else {
        return;
    };
    let live = docs
        .iter()
        .filter(|doc| doc.result.is_none())
        .map(|doc| doc.task_id)
        .map(|id| {
            let host = host.clone();
            async move {
                if let Err(error) = host.abort_task(id).await {
                    tracing::debug!(task = %id, %error, "abort 嵌套任务没成功");
                }
            }
        });
    futures_util::future::join_all(live).await;
}

/// 重启后结算外层名下没有结果的嵌套任务：还没开始的（意图都没提交）收掉，其余的等它们落下结果——
/// 子进程还活着的由它们自己的 `probe` 等到结束。前台恢复（[`interrupted`]）与让出之后的恢复
/// （[`interrupted_after_yield`]）共用，先结算、再退役记录。`cancelled` 给了就在等的时候听它：外层被
/// abort 时 run 要能停下来，abort handler 再收子调用。
async fn settle_nested(
    host: &DetachedRuntime,
    outer: TaskId,
    cancelled: Option<&CancellationToken>,
) -> Result<(), DurableError> {
    for doc in load_docs(host, outer).await? {
        if doc.result.is_some() {
            continue;
        }
        let begun = match host.get_task(doc.task_id).await? {
            Some(record) => match &record.state {
                TaskState::Pending { checkpoint }
                | TaskState::Running { checkpoint }
                | TaskState::Waiting { checkpoint, .. } => checkpoint["phase"] != "call",
                _ => true,
            },
            None => true,
        };
        let settle = async {
            if begun {
                host.wait_for_task(doc.task_id).await.map(|_| ())
            } else {
                host.abort_task(doc.task_id).await
            }
        };
        match cancelled {
            Some(token) => tokio::select! {
                settled = settle => settled?,
                _ = token.cancelled() => return Err(DurableError::InvocationEnded(outer)),
            },
            None => settle.await?,
        }
    }
    Ok(())
}

/// 外层任务在重启后停在 `execute`：脚本不重放。结算名下的嵌套任务（[`settle_nested`]）后，把已执行的
/// 子调用清单写成"已中断"的正文。
pub(super) async fn interrupted(rt: &TaskRuntime, set: &ToolSet) -> Result<String, TaskError> {
    let host = rt.detached();
    let outer = rt.task_id();
    settle_nested(&host, outer, Some(&rt.cancelled())).await?;
    let docs = load_docs(&host, outer).await?;
    retire_nested(&host, outer).await;
    Ok(interruption(
        "Gateway 重启打断了它，不会自动重跑",
        &docs,
        |name| is_outward(set, name),
    ))
}

/// 让出后被 Gateway 重启打断的脚本（`docs/codemode.md` §5）：JS 没法续跑，交回已执行的子调用清单。
/// 与前台恢复同一套结算：先等或取消没结束的子调用，再退役记录，否则退役之后它们的结果无处可落。
/// 这时没有工具表，除读写文件与 bash 之外的调用一律按对外标 `← 对外`（宁可多标）。
pub async fn interrupted_after_yield(
    host: &DetachedRuntime,
    outer: TaskId,
) -> Result<String, DurableError> {
    settle_nested(host, outer, None).await?;
    let docs = load_docs(host, outer).await?;
    retire_nested(host, outer).await;
    Ok(interruption(
        "Gateway 重启打断了这段转到后台的脚本，JS 不会续跑，也不会自动重跑",
        &docs,
        |name| !matches!(name, "read" | "edit" | "bash"),
    ))
}

/// 脚本里发现工具用的说明（`docs/codemode.md` §6）：`names` 里每个工具的说明与 schema，
/// 以及它们所属的组。不进指纹：发现只影响脚本往哪里调，调用本身已由工具名与参数核对。
fn script_catalog(set: &ToolSet, names: &[String]) -> ScriptCatalog {
    let mut catalog = ScriptCatalog::default();
    for name in names {
        let Some(tool) = set.get(name) else {
            continue;
        };
        let definition = tool.definition();
        let namespace = tool.namespace();
        if let Some(namespace) = &namespace
            && !catalog
                .namespaces
                .iter()
                .any(|known| known.name == namespace.name)
        {
            catalog.namespaces.push(namespace.clone());
        }
        catalog.tools.push(ScriptTool {
            name: definition.name,
            description: definition.description,
            parameters: definition.parameters,
            namespace: namespace.map(|namespace| namespace.name),
        });
    }
    catalog
}
