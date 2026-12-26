//! `komo.generation`（`docs/storage-durable.md` §4.5、§12.3；pi-durable spec §8.3、§8.5，
//! `harness/generation.ts`）：一轮模型调用。
//!
//! 每个阶段是一个小函数，阶段之间的状态只在 checkpoint 里（**不靠看尾巴猜**）。
//!
//! ```text
//! prepare ─▶ request ─▶ answer                      ─▶ 终态（final boundary，收尾或开后继 run）
//!    ▲           │──▶ tool round ─▶ tools(waiting) ─▶ 终态（postTools boundary，交给下一个 generation）
//!    │           └──▶ error ─▶ retry ──┘            ─▶ 终态（失败，输入 unanswered）
//!    └──────────────────────────────────┘
//! ```
//!
//! checkpoint 的形状（`phase` 是判别，字段 camelCase）：
//!
//! ```json
//! { "phase": "prepare", "attempt": 1 }
//! { "phase": "request", "attempt": 1, "model": {…ModelConfig…}, "cutoff": 12,
//!   "limits": { "retry": {"maxAttempts":10,"baseMs":2000,"maxWaitMs":60000}, "maxTokens": null },
//!   "cacheKey": "…", "maxOutputTokens": null }
//! { "phase": "retry", "attempt": 2, "until": 1761206400000 }
//! { "phase": "tools", "assistant": 13, "tools": [14, 15], "pending": ["call_3"] }
//! ```
//!
//! - `prepare` = `prepareNextTurn` + `prepareRequest`：问钩子拿系统段、工具表、模型与预算，
//!   变了才写 `komo.system` entry，再把冻结的模型、预算与 `cutoff`（这次请求包含的最新
//!   entry）写进 `request`。**重试回到这里**，所以配置与设置的变化在下一次尝试生效。
//! - `request` = `stream`：无状态地把 `cutoff` 之前的上下文发给模型。**重启后回到这里**：
//!   已节流提交的部分回复先转成一条 `aborted` 的 assistant entry，再按已提交上下文原样重发。
//! - `retry`：持久化的次数与到点时刻（`until`）；预算 2 s 起、封顶 60 s、10 次，
//!   成功一轮就清零（下一个 generation 从 attempt 1 起）。额度用完（429 带很长的 `Retry-After`）
//!   另走一路（[`quota`]）：带 `quotaSince`，不吃次数，每 10 分钟探一次，最多等 24 小时。
//! - `tools`：等这一轮的工具任务。工具按"组"建：连续的只读调用同时在飞，有副作用的与
//!   codemode 自成一组、一个一个来；`pending` 是还没建的调用。一轮结束在 postTools
//!   boundary 把 run 交给下一个 generation，或在 final boundary 收尾。
//!
//! - **压缩**（`docs/storage-durable.md` §4.5；`docs/lean.md` §4.6）：`prepare` 在装配之后调
//!   `compaction::plan`，只有窗口保护一个触发——上下文到窗口的 `window_ratio`（与
//!   `max_context_tokens` 先到的）才判：先换短视图（一条只带 `edits` 的 `komo.decay` write entry，
//!   和 `komo.system` 一起在同一次提交里追加）；没有可换的就建一个**阻塞压缩**（生成拥有的
//!   子任务）并 `waiting`，checkpoint `{ phase: "prepare", compacted, threshold: true }`，压缩
//!   完回到 `prepare` 读一次它的结局再接着这一轮。
//! - **超长**：`request` 收到 provider 的上下文超长错误（`is_context_overflow`）、这个生成还没
//!   压过（`compacted` 空）、旧实现的"压成之后至少有一次成功请求"也满足时，追加错误 entry、建
//!   阻塞压缩（`reason: overflow`，决策记 `context_overflow: true`）并 `waiting`，checkpoint
//!   `{ phase: "prepare", compacted, overflow }`；这次恢复请求不算重试预算。压缩没产出摘要、或
//!   压过之后又超长，都照旧以 `model_error` 失败——不会无限循环。
//!
//! 按阶段拆成子模块（`docs/slim.md` §5，纯移动）：[`prepare`]、[`request`]、[`finish`]（一轮收尾）、
//! [`helpers`]（共用的小函数）。
//!
//! 预算（轮数、token）落在 `komo.live.run`，重启不重置。被截断的回复（`length`）不按半轮调用
//! 执行：带工具调用的，保留 assistant entry、给每个调用落一条错误结果（同一次提交），交给
//! 下一个 generation 让模型重发；连续 `MAX_TRUNCATIONS` 次之后、以及不带调用的，记成一条失败的
//! assistant entry，run 以 `model_error` 收场。

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use komo_kernel::durable::compaction::{DECAY_ENTRY_KIND, decay_edits, estimate_messages_tokens};
use komo_kernel::durable::context_edit::{CONTEXT_EDIT_ENTRY_KIND, revert_edits, unaccepted_edit};
use komo_kernel::durable::task::RunningTask;
use komo_kernel::durable::{
    AssistantMessage, Content, ContentBlock, ConversationId, EntryId, EntryRecord, Message,
    StopReason, SubmissionSettlement, TaskId, ToolResultMessage, derive_context,
};
use komo_kernel::types::model::{ModelConfig, TokenUsage};
use komo_kernel::types::status::RetryCause;
use komo_kernel::types::turn::LlmError;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use super::compaction::{self, CompactionTask, Plan, PlanInput, Reason, Settled};
use super::entries::{append_assistant, append_assistant_with_data};
use super::fallback;
use super::hooks::{ContextRequest, HarnessDeps, HookError, RetryPolicy, ToolSet};
use super::inbox::{self, At, QueueModes};
use super::live::{self, GenerationLive, RetryLive, ToolSlot};
use super::orchestration::report;
use super::outcome::{aborted, completed, failed, running, unanswered, waiting};
use super::quota::{self, Quota};
use super::system::plan_system_entries;
use super::tool::ToolTask;
use super::{GENERATION_KIND, entries};
use super::{context_edit, cost};
use crate::durable::error::{DurableError, TaskError};
use crate::durable::kind::TaskKind;
use crate::durable::runtime::TaskRuntime;
use crate::durable::tx::{EntryDraft, Ownership, TaskOptions};
use komo_llm::{ModelRequest, RequestOptions, is_context_overflow, retry_cause, usage_of};

/// 被截断的回复失败时的文字（沿用 `AgentLoop` 的）。
const TRUNCATED: &str = "模型回复被截断，调用参数未收齐——不按半轮调用执行";

/// 正常结束却既没有字也没有调用的回复：按失败收场（`StopReason::Error`，不进之后的上下文），
/// 而不是记成"已回答"。
const EMPTY_REPLY: &str = "模型正常结束了这一轮，但没有给出任何文字或调用（empty reply）";

/// 带工具调用的回复连续被截断几次之后放弃（再截断就按 [`TRUNCATED`] 失败）。
const MAX_TRUNCATIONS: u32 = 2;

/// 截断的回复里每个调用的错误结果：模型看到的文字。
const TRUNCATED_CALL: &str = "[komo] 这次回复超出了输出上限被截断，调用参数未收齐，没有执行。请重新发出这个调用；内容很长时拆成几次。";

/// 纯文字回复连续被截断几次之内接着写；再截断就按 [`TRUNCATED`] 失败。长报告、大段代码一次
/// 写不完是输出上限的事，压缩救不回来，续写救得回来。
const MAX_CONTINUATIONS: u32 = 3;

/// 续写时补给模型的那句话（合并进下一圈 `komo.note` entry）。
const CONTINUE_PROMPT: &str = "[komo] 你上一条回复超出了单次输出上限，在中途被截断了。\
从断开的地方直接接着写：不要重复已经写过的内容，不要加开场白；剩下的内容还很长就写得紧凑些。";

/// 同一个调用（名字与参数都一样）连续出现这么多次，补一句提醒；之后每多这么多次再提醒一次。
/// 只提醒、不停：总轮数不设上限（§6），停一条 Run 靠取消。
const NUDGE_AFTER_IDENTICAL_CALLS: usize = 6;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Limits {
    pub retry: RetryPolicy,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u64>,
}

// 每次只造一个、立刻编码进任务记录，装箱省不了什么。
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "phase",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Checkpoint {
    Prepare {
        attempt: u32,
        #[serde(default)]
        empty_timeouts: u32,
        /// 这个生成等过的阻塞压缩：之后不再起别的压缩（要么这一轮已经压过，要么压不动）。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        compacted: Option<TaskId>,
        /// 起 `compacted` 的那次超长的错误文字；`prepare` 恢复时查一次它有没有产出摘要。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        overflow: Option<String>,
        /// `compacted` 是越过阻塞阈值起的；`prepare` 恢复时查一次它的结局。
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        threshold: bool,
        /// 在等额度时，这次等待的起点（毫秒，`quota`）：等额度不吃重试次数。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        quota_since: Option<i64>,
    },
    Request {
        attempt: u32,
        #[serde(default)]
        empty_timeouts: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        compacted: Option<TaskId>,
        /// 这一轮刚把 `messages[i]` 起的工具结果换了短视图（衰减）：Anthropic 的缓存断点要补在
        /// 它之前（`RequestOptions::revised_from`）。重启后重发时带同一个值。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        revised_from: Option<usize>,
        /// 这次请求冻结的模型与 effort（配置热重载不换正在发的这一个）。
        model: ModelConfig,
        /// 这次请求包含的最新 entry。
        cutoff: EntryId,
        limits: Limits,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cache_key: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_output_tokens: Option<u32>,
        /// 主模型用不了时可换的备用模型的名字（`AgentSetup::fallback`）。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fallback: Option<String>,
        /// 在等额度时，这次等待的起点（毫秒，`quota`）：等额度不吃重试次数。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        quota_since: Option<i64>,
    },
    Retry {
        attempt: u32,
        #[serde(default)]
        empty_timeouts: u32,
        /// 到点时刻（毫秒）。
        until: i64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        compacted: Option<TaskId>,
        /// 在等额度时，这次等待的起点（毫秒，`quota`）：等额度不吃重试次数。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        quota_since: Option<i64>,
    },
    Tools {
        /// 发起这一轮调用的 assistant entry。
        assistant: EntryId,
        /// 到目前为止建的工具任务，按调用顺序。
        tools: Vec<TaskId>,
        /// 还没建的调用（顺序组），按调用顺序。
        pending: Vec<String>,
    },
}

fn encode(checkpoint: &Checkpoint) -> Value {
    serde_json::to_value(checkpoint).expect("Checkpoint 可序列化")
}

impl Checkpoint {
    fn prepare(attempt: u32, compacted: Option<TaskId>, empty_timeouts: u32) -> Self {
        Checkpoint::Prepare {
            attempt,
            empty_timeouts,
            compacted,
            overflow: None,
            threshold: false,
            quota_since: None,
        }
    }
}

/// 只有定义没有行为的生成任务：`inbox` / `compaction` 在一次提交里建生成任务时只要它的名字、
/// 版本与初始 checkpoint（`Tx::create_task` 的 `&dyn TaskKind`），真正跑它的是注册表里的
/// [`GenerationTask`]。
pub(super) struct GenerationDefinition;

#[async_trait]
impl TaskKind for GenerationDefinition {
    fn name(&self) -> &str {
        GENERATION_KIND
    }

    fn initial(&self, _input: &Value) -> Value {
        encode(&Checkpoint::prepare(1, None, 0))
    }

    async fn run_phase(&self, _task: &RunningTask, _rt: &TaskRuntime) -> Result<(), TaskError> {
        Err(TaskError::new(
            "GenerationDefinition only describes the task",
        ))
    }

    async fn abort(&self, _task: &RunningTask, _rt: &TaskRuntime) -> Result<(), TaskError> {
        Err(TaskError::new(
            "GenerationDefinition only describes the task",
        ))
    }
}

fn decode(task: &RunningTask) -> Result<Checkpoint, TaskError> {
    serde_json::from_value(task.checkpoint.clone())
        .map_err(|e| TaskError::new(format!("generation checkpoint is malformed: {e}")))
}

/// 生成任务。克隆便宜（共享同一份依赖），闭包里要建任务时克隆一份进去。
#[derive(Clone)]
pub struct GenerationTask {
    deps: Arc<HarnessDeps>,
    tool: ToolTask,
    compaction: CompactionTask,
}

mod finish;
mod helpers;
mod prepare;
mod request;

use finish::*;
use helpers::*;
use prepare::*;

pub(super) use helpers::settle_scheduler_outcome;

impl GenerationTask {
    pub fn new(deps: Arc<HarnessDeps>, tool: ToolTask) -> Self {
        let compaction = CompactionTask::new(deps.clone());
        Self {
            deps,
            tool,
            compaction,
        }
    }

    /// 它建的压缩任务的定义：`Harness::install` 一并装进注册表。
    pub fn compaction(&self) -> &CompactionTask {
        &self.compaction
    }

    pub fn deps(&self) -> &Arc<HarnessDeps> {
        &self.deps
    }

    pub(super) fn modes(&self) -> QueueModes {
        let settings = self.deps.settings();
        QueueModes {
            steering: settings.steering_mode,
            follow_up: settings.follow_up_mode,
        }
    }

    // ------------------------------------------------------------------ prepare
}

/// `request` 阶段 checkpoint 的字段（解出来给各函数传）。
#[derive(Debug, Clone)]
pub(super) struct RequestCheckpoint {
    attempt: u32,
    empty_timeouts: u32,
    compacted: Option<TaskId>,
    revised_from: Option<usize>,
    model: ModelConfig,
    cutoff: EntryId,
    limits: Limits,
    cache_key: Option<String>,
    max_output_tokens: Option<u32>,
    fallback: Option<String>,
    quota_since: Option<i64>,
}

#[async_trait]
impl TaskKind for GenerationTask {
    fn name(&self) -> &str {
        GENERATION_KIND
    }

    fn initial(&self, _input: &Value) -> Value {
        encode(&Checkpoint::prepare(1, None, 0))
    }

    async fn run_phase(&self, task: &RunningTask, rt: &TaskRuntime) -> Result<(), TaskError> {
        match decode(task)? {
            Checkpoint::Prepare {
                attempt,
                empty_timeouts,
                compacted,
                overflow,
                threshold,
                quota_since,
            } => {
                let resumed = Resumed {
                    empty_timeouts,
                    compacted,
                    overflow,
                    threshold,
                    quota_since,
                };
                self.prepare(rt, attempt, resumed).await
            }
            Checkpoint::Request {
                attempt,
                empty_timeouts,
                compacted,
                revised_from,
                model,
                cutoff,
                limits,
                cache_key,
                max_output_tokens,
                fallback,
                quota_since,
            } => {
                self.request(
                    rt,
                    RequestCheckpoint {
                        attempt,
                        empty_timeouts,
                        compacted,
                        revised_from,
                        model,
                        cutoff,
                        limits,
                        cache_key,
                        max_output_tokens,
                        fallback,
                        quota_since,
                    },
                )
                .await
            }
            Checkpoint::Retry {
                attempt,
                empty_timeouts,
                until,
                compacted,
                quota_since,
            } => {
                rt.sleep_until(until).await?;
                let conversation = rt.conversation();
                // 等额度不吃重试次数。
                let attempt = if quota_since.is_some() {
                    attempt
                } else {
                    attempt + 1
                };
                rt.commit(move |tx, _| {
                    Box::pin(async move {
                        let mut live = live::load(tx, conversation).await?;
                        live.generation = Some(GenerationLive {
                            attempt,
                            message: None,
                            retry: None,
                        });
                        live::store(tx, conversation, &live).await?;
                        Ok(Some(running(encode(&Checkpoint::Prepare {
                            attempt,
                            empty_timeouts,
                            compacted,
                            overflow: None,
                            threshold: false,
                            quota_since,
                        }))))
                    })
                })
                .await?;
                Ok(())
            }
            Checkpoint::Tools {
                assistant,
                tools,
                pending,
            } => self.tools_phase(rt, assistant, tools, pending).await,
        }
    }

    /// 转换已提交的部分回复；没开始的调用写 `aborted` 错误结果；输入 `unanswered{aborted}`，
    /// 移除 `run` / `generation` / `tools`，以 `aborted` 收场。在它的工具任务都终结之后才跑。
    async fn abort(&self, task: &RunningTask, rt: &TaskRuntime) -> Result<(), TaskError> {
        let checkpoint = decode(task)?;
        let conversation = rt.conversation();
        let unstarted = match &checkpoint {
            Checkpoint::Tools {
                assistant, pending, ..
            } if !pending.is_empty() => self.pending_calls(rt, *assistant, pending).await?,
            _ => Vec::new(),
        };
        let this = self.clone();
        let modes = self.modes();
        rt.commit(move |tx, task| {
            Box::pin(async move {
                let successor = inbox::prepare_boundary(tx, conversation, modes).await?;
                let mut live = live::load(tx, conversation).await?;
                live::convert_partial(tx, conversation, &mut live).await?;
                for (call_id, name) in &unstarted {
                    entries::append_harness_error(
                        tx,
                        conversation,
                        call_id,
                        name,
                        "aborted",
                        &format!("工具 {name} 在开始之前被取消"),
                    )
                    .await?;
                }
                // 取消不撤内部输入（`withdraw_queued_inputs` 只撤用户的），`abort_run` 连用户输入也
                // 不撤：run 收尾后同一次提交里放置收件箱里全部排着的项、起后继 run（任务结果
                // 转告用户，排队的消息接着跑）。后继 run 若再被取消，放进去的输入已是它的输入、
                // 随它 settle，收件箱里不会再有，不会死循环。
                report::end_run_abnormal(
                    tx,
                    &this,
                    conversation,
                    &mut live,
                    task.id(),
                    &unanswered("aborted", None),
                    successor,
                )
                .await?;
                live::store(tx, conversation, &live).await?;
                Ok(Some(aborted(None)))
            })
        })
        .await?;
        Ok(())
    }
}
