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
//!
//! 按生命周期拆成子模块（`docs/slim.md` §5，纯移动）：本文件是执行（[`execute`]）与共用的状态；
//! [`background`] 到点让出与转后台；[`cancel`] 取消；[`recover`] 重启恢复；[`deliver`] 结果交回；
//! [`calls`] 子调用的准入、等待与汇总。

use super::hooks::{ScriptLimits, ToolSet};
use super::live::{self as progress, NestedToolSlot, ToolSlot};
use super::nested::{NESTED_VERSION, NestedDoc, NestedResult, nested_address, nested_key};
use super::tool::{Call, ToolTask};
use crate::durable::error::{DurableError, TaskError};
use crate::durable::harness::codemode_text::{
    ARGS_PREVIEW, Executed, NestedCall, executed_list, failure_prefix, join_outputs, read_missing,
    summary, truncate,
};
use crate::durable::runtime::DetachedRuntime;
use crate::durable::runtime::TaskRuntime;
use crate::durable::tx::{Ownership, TaskOptions};
use futures_util::FutureExt;
use komo_kernel::durable::{TaskId, TaskOutcome, TaskState};
use komo_kernel::projection::DEFAULT_MODEL_RESULT_BYTES;
use komo_kernel::protocol::nested::bounded_args;
use komo_kernel::traits::OutputWriter;
use komo_kernel::types::plan::Replay;
use komo_kernel::types::refs::{ImageRef, ToolResultStatus};
use komo_kernel::types::tool::{InterjectSignal, ToolContext, ToolError, ToolImage, ToolOutput};
use komo_tools::codemode::{ScriptCatalog, ScriptOutcome, ScriptTool, Streamed};
use komo_tools::tools::bash::INTERJECT_GRACE;
use komo_tools::tools::codemode::NOT_IN_SCRIPTS;
use komo_tools::tools::detach::{DetachedScript, Detacher};
use komo_tools::tools::process::INTERJECT_POLL;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

mod background;
mod calls;
mod cancel;
mod deliver;
mod recover;

use background::*;
use calls::*;
use cancel::*;
use deliver::*;
use recover::*;

pub(crate) use calls::load_docs;
pub(super) use cancel::abort_nested;
pub(super) use recover::interrupted;
pub use recover::interrupted_after_yield;

/// 正常结束的脚本调了不超过这么多次工具、也没有 bash 非零退出时，末尾不附调用摘要。
pub(super) const QUIET_CALLS: usize = 5;
/// 一段脚本最多调这么多次工具。
pub(super) const MAX_CALLS: usize = 256;
/// 脚本里没写 `timeout_secs` 的 shell 命令比脚本的墙钟多给几秒：脚本先到点，由它统一收场。
pub(super) const BASH_SLACK_SECS: u64 = 10;
/// 提交被拒时等 invocation 的取消信号多久：被拒几乎总是因为取消或关闭，别把它当成脚本的结果发布。
pub(super) const CANCEL_GRACE: Duration = Duration::from_secs(2);

/// 这次执行里脚本的状态（宿主一侧）。
#[derive(Default)]
pub(super) struct State {
    /// 已发出的调用数（= 当前调用的序号）。
    cursor: usize,
    /// 宿主的致命错误锁住不放：脚本接住 `ToolError` 也解不开，之后的子调用一律不再执行。
    fatal: Option<ToolError>,
    /// 按序号记：并发的调用交付先后不定，汇总时再排。
    calls: Vec<(usize, NestedCall)>,
    images: Vec<(usize, ImageRef)>,
}

pub(super) fn uncertain(message: impl Into<String>) -> ToolError {
    ToolError::Uncertain {
        message: message.into(),
    }
}

/// 一次子调用的准入失败原因：区分工具错误（`fatal` 锁住 / 超出 `MAX_CALLS`）与宿主提交失败
/// （外层按取消 / 故障语义调 `host_error`）。
#[derive(Debug)]
pub(super) enum AdmitFailure {
    Tool(ToolError),
    Host(DurableError),
}

/// 等待准入的一条子调用请求，按脚本发出顺序排在 [`AdmitQueue::pending`] 里。
pub(super) struct PendingAdmit {
    pub(super) name: String,
    pub(super) args: Value,
    pub(super) reply: oneshot::Sender<Result<(String, TaskId), AdmitFailure>>,
}

/// 有序准入队列：保证 `komo.nested` 的 `c<n>` 严格连续、同批原子落盘。
pub(super) struct AdmitQueue {
    pub(super) next_index: usize,
    pub(super) pending: BTreeMap<usize, PendingAdmit>,
}

impl Default for AdmitQueue {
    fn default() -> Self {
        Self {
            next_index: 1,
            pending: BTreeMap::new(),
        }
    }
}

/// 一次执行里的全部东西。自己拥有，不借外层任务的：脚本到点让出后（`docs/codemode.md` §5）
/// 外层任务已经结算，脚本还在用它建子调用。
pub(super) struct Script {
    kind: ToolTask,
    /// 不绑外层 invocation 的引擎入口：子调用是 conversation 名下的后台任务（外层结算之后还要建、
    /// 还要等），按 document 里记的任务 ID 收。
    host: DetachedRuntime,
    outer_id: TaskId,
    outer_call: String,
    state: Mutex<State>,
    /// 脚本里没写 `timeout_secs` 的 shell 命令的时限：略大于脚本自己的上限（超时统一由 `timeout_s`
    /// 管，不再各有一个默认值）。
    bash_timeout_secs: u64,
    /// 有序微批准入队列：同拍到达的连续调用在 `on_call` 同步入队，由单个 leader 一次性原子落盘
    /// （`komo.nested` 的 `c<n>` 仍严格连续，缺一个就到头）。
    admit_queue: Mutex<AdmitQueue>,
    /// 保证同一时刻只有一个 leader 做批准入提交；future 被 drop 时自动释放，绝不死锁。
    admit_lock: tokio::sync::Mutex<()>,
    /// 嵌套 bash 的转后台时刻（Unix 毫秒）：脚本到点前 [`DETACH_MARGIN`]。脚本能整段让出时没有。
    detach_at: Option<u64>,
    /// 脚本该收场了：外层在让出前被取消，或让出后被 `task.stop`。
    stop: CancellationToken,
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
        admit_queue: Mutex::new(AdmitQueue::default()),
        admit_lock: tokio::sync::Mutex::new(()),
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
    // 会话里存着的 store：脚本开始时的快照。成功结束才提交它的写入（`store.rs`）。
    let saved = match super::store::load(&script.host).await {
        Ok(saved) => saved,
        Err(error) => return Err(host_error(&script.stop, error).await),
    };
    let streamed = Streamed::default();
    let mut handle = {
        let (script, streamed, code, names) = (
            script.clone(),
            streamed.clone(),
            code.to_owned(),
            names.clone(),
        );
        let worker = worker.in_dir(ctx.cwd.clone()).with_store(saved);
        tokio::spawn(async move {
            let stop = script.stop.clone();
            let run = worker.run_streamed(&code, &names, &catalog, hard, streamed, |name, args| {
                // 序号按 worker 发来的顺序定并同步入队，不等 future 被轮询。
                let (index, name, args, rx) = script.enqueue(name, args);
                let script = script.clone();
                async move { script.nested_call(index, name, args, rx).await }
            });
            tokio::select! {
                outcome = run => Some(outcome),
                _ = stop.cancelled() => None,
            }
        })
    };
    let started = Instant::now();
    let finished = tokio::select! {
        joined = &mut handle => Ok(joined),
        _ = tokio::time::sleep(yield_after), if detacher.is_some() => Err(YieldReason::Deadline(yield_after)),
        _ = interjected(&ctx.interjected), if detacher.is_some() => Err(YieldReason::Interjected(started.elapsed())),
    };
    let joined = match finished {
        Ok(joined) => joined,
        Err(reason) => {
            let detacher = detacher.expect("只有有接手方时才让出");
            let result = yield_script(
                &script, handle, &streamed, &names, outer, ctx, sink, &*detacher, set, reason,
            )
            .await;
            guard.disarm();
            return result;
        }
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
    let docs = match abort_and_load_docs(&script.host, script.outer_id).await {
        Ok(docs) => docs,
        Err(error) => return Err(host_error(&script.stop, error).await),
    };
    retire_nested(&script.host, script.outer_id).await;
    script.record_unfinished(&docs);
    if !outcome.timed_out {
        script.check_end(set, &docs)?;
    }
    guard.disarm();
    let unstored = commit_store(&script, &outcome).await;
    let (calls, images) = script.sorted();
    let mut text = if outcome.timed_out {
        timed_out_text(&outcome.outputs, &calls, ctx.call_timeout, &set.env.script)
    } else {
        compose(&outcome, &calls, &names, 0)
    };
    if let Some(note) = &unstored {
        text.push_str(note);
    }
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
        status: if outcome.error.is_some() || unstored.is_some() {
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

/// 脚本正常跑完（没出错、没到点被杀）才提交它的 `store()` 写入；失败的脚本 worker 就不交回写入。
/// 提交不成时返回接在正文后面的说明（这次调用随之算失败）。让出的脚本在 [`after_yield`] 里同样走这里。
pub(super) async fn commit_store(script: &Script, outcome: &ScriptOutcome) -> Option<String> {
    if outcome.error.is_some() || outcome.timed_out || outcome.store_writes.is_empty() {
        return None;
    }
    match super::store::commit(&script.host, outcome.store_writes.clone()).await {
        Ok(()) => None,
        Err(error) => {
            tracing::warn!(task = %script.outer_id, %error, "codemode 的 store 写入没提交");
            Some(format!(
                "\n[store 写入没提交] {error}；这段脚本的 store() 一个都没生效"
            ))
        }
    }
}

/// 脚本里发现工具用的说明（`docs/codemode.md` §6）：`names` 里每个工具的说明与 schema，
/// 以及它们所属的组。不进指纹：发现只影响脚本往哪里调，调用本身已由工具名与参数核对。
pub(super) fn script_catalog(set: &ToolSet, names: &[String]) -> ScriptCatalog {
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
