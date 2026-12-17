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

    async fn prepare(
        &self,
        rt: &TaskRuntime,
        attempt: u32,
        resumed: Resumed,
    ) -> Result<(), TaskError> {
        let conversation = rt.conversation();
        let Resumed {
            empty_timeouts,
            compacted,
            overflow,
            threshold,
            quota_since,
        } = resumed;
        // 阻塞压缩回来了：读一次它的结局（spec §8.3）。有摘要，或阈值压缩"没有可收的"，接着
        // 这一轮；超长救不回来、压缩失败 / 被 abort 都以 `model_error` 收场，不发请求。
        let mut overflow_note = false;
        if let Some(task) = compacted
            && (overflow.is_some() || threshold)
        {
            let outcome = rt
                .outcomes(&[task])
                .await?
                .into_iter()
                .next()
                .ok_or_else(|| TaskError::new("the awaited compaction has no outcome"))?;
            let settled = compaction::task::settled(&outcome);
            let proceed = match &settled {
                Settled::Done { summary } => *summary || overflow.is_none(),
                Settled::Broke(_) => false,
            };
            if !proceed {
                let text = overflow.unwrap_or_else(|| match settled {
                    Settled::Broke(text) => text,
                    Settled::Done { .. } => "Compaction produced no summary".to_owned(),
                });
                return self.fail_run(rt, "model_error", text, None).await;
            }
            if overflow.is_some() {
                overflow_note = true;
            }
        }

        let context = rt.context_snapshot(conversation).await?;
        let entries = &context.entries;
        let view = &context.view;
        let overflow_line = overflow_note.then(|| {
            format!(
                "[komo] 上下文超出窗口，已压缩到 {} token。",
                cost::format_u64(estimate_messages_tokens(&view.messages))
            )
        });
        let now = rt.now()?;
        let live = compaction::read_live(rt, conversation).await?;
        let (setup, added, csetup) = match self
            .deps
            .hooks
            .prepare(ContextRequest {
                conversation,
                run: live
                    .run
                    .as_ref()
                    .and_then(|run| run.inputs.first().copied()),
                entries,
                view,
                now,
            })
            .await
        {
            Ok(setup) => setup,
            Err(HookError::NoModel(message)) => {
                return self.fail_run(rt, "no_model", message, None).await;
            }
            Err(HookError::Failed(message)) => return Err(TaskError::new(message)),
        };

        let mut drafts = plan_system_entries(
            &entries,
            &view,
            &setup.sections,
            &setup.tools.definitions(),
            now,
        );
        // 模型自己登记的上下文编辑（`komo context`）：转成一条 write entry，与这一圈的 checkpoint
        // 同一次提交追加；登记在同一次提交里清掉。
        let pending_edits = context_edit::read_pending(rt, conversation).await?;
        let mut edit_lines: Vec<String> = Vec::new();
        let mut processed_edits: Vec<u64> = Vec::new();
        let mut edited = false;
        if !pending_edits.is_empty() {
            let adoption = context_edit::adopt(view, &pending_edits, now);
            edited = adoption.draft.is_some();
            drafts.extend(adoption.draft);
            edit_lines = adoption.lines;
            processed_edits = adoption.processed;
        }
        let revises = edited || added.iter().any(|draft| !draft.edits.is_empty());
        drafts.extend(added);

        // 本圈所有 `[komo]` 附注合并进同一条 `komo.note`（meter 放首行）。
        let mut note_lines: Vec<String> = Vec::new();
        let mut note_data = Map::new();
        let has_price = setup.model.price.is_some();
        if let Some(run) = live.run.as_ref() {
            if run.rounds > run.metered_round {
                // provider 没报上下文用量时按消息估，行里标 ≈；分母是真正会压缩的地方
                // （worker 取它自己的预算与主阈值的小者），压缩关着时才用模型窗口。
                let reported = context.online_state(None).last_context_tokens;
                let ctx_tokens =
                    reported.unwrap_or_else(|| estimate_messages_tokens(&view.messages));
                let threshold = csetup
                    .enabled
                    .then(|| csetup.settings.threshold(&setup.model));
                note_lines.push(cost::format_meter_line(cost::MeterInput {
                    turn: run.rounds,
                    context: ctx_tokens,
                    context_estimated: reported.is_none(),
                    window: threshold.or(setup.model.context_window),
                    model_window: setup.model.context_window,
                    usage: run.usage,
                    has_price,
                    run_cost: run.cost_usd.unwrap_or(0.0),
                    elapsed_ms: now - run.started_at,
                }));
                note_data.insert("meter".into(), json!(true));
            }
            note_lines.extend(run.notes.iter().cloned());
        }
        if let Some(line) = overflow_line {
            note_lines.push(line);
        }
        if !edit_lines.is_empty() {
            note_lines.extend(edit_lines);
            note_data.insert("contextEdit".into(), json!(true));
        }
        // 同一个调用原样连发了一串：补一句提醒（只追加，不改前缀）。提醒本身含提示文字，
        // 下一轮会截断这一串；普通 meter 附注不会截断。
        if let Some((count, tool, repeated_error)) = identical_streak(&view.messages)
            && count >= NUDGE_AFTER_IDENTICAL_CALLS
        {
            note_lines.push(nudge_text(count, &tool, repeated_error));
            note_data.insert("count".into(), json!(count));
            note_data.insert("tool".into(), json!(tool));
        }
        if let Some(run) = live.run.as_ref() {
            super::working::checkpoint(run, entries, &mut note_lines, &mut note_data);
        }
        super::working::inject(rt, entries, view, &drafts, &mut note_lines, &mut note_data).await?;
        if !note_lines.is_empty() {
            drafts.push(entries::note_draft(
                &note_lines,
                Value::Object(note_data),
                now,
            ));
        }

        // 压缩判断（spec §8.3 / §8.7）：这个生成还没等过压缩才判。
        let mut revised_from = revises
            .then(|| first_revised(conversation, entries, view, &drafts))
            .flatten();
        // 刚采用了模型自己的编辑：上下文刚被它减过，估价还是编辑之前的，这一圈不判压缩——
        // 下一圈按真实用量再判。
        if compacted.is_none() && !edited {
            let online = context.online_state(compaction::refused_after(&live));
            let planned: Vec<Message> = drafts
                .iter()
                .flat_map(|draft| draft.model.iter().flatten().cloned())
                .collect();
            let plan = compaction::plan(PlanInput {
                entries: &entries,
                view: &view,
                planned: &planned,
                online: &online,
                setup: &csetup,
                model: &setup.model,
                decay: setup.tools.env.projection.decay,
            });
            match plan {
                Plan::Nothing => {}
                Plan::Compact { decision } => {
                    return self
                        .wait_for_compaction(rt, attempt, empty_timeouts, decision)
                        .await;
                }
                Plan::Decay {
                    candidates,
                    decision,
                } => {
                    let mut draft = EntryDraft::new(DECAY_ENTRY_KIND);
                    draft.edits = decay_edits(&candidates);
                    draft.data = Some(json!({
                        "decayed": candidates.iter().map(|c| c.entry).collect::<Vec<_>>(),
                        "debt": decision.debt(),
                        "decision": decision,
                    }));
                    drafts.insert(0, draft);
                    revised_from = first_revised(conversation, &entries, &view, &drafts);
                }
            }
        }

        let newest = entries.last().map(|entry| entry.id);
        let request = Checkpoint::Request {
            attempt,
            empty_timeouts,
            compacted,
            revised_from,
            model: setup.model.clone(),
            // 提交里会换成最后一条 system entry 的 ID。
            cutoff: newest.unwrap_or(EntryId::new(0)),
            limits: Limits {
                retry: setup.budget.retry,
                max_tokens: setup.budget.max_tokens,
            },
            cache_key: setup.cache_key.clone(),
            max_output_tokens: setup.max_output_tokens,
            quota_since,
        };
        let budget = setup.budget;
        let this = self.clone();
        let modes = self.modes();
        rt.commit(move |tx, task| {
            Box::pin(async move {
                let mut live = live::load(tx, conversation).await?;
                if let Some(run) = live.run.as_ref()
                    && run.task == task.id()
                    && let Some(message) = over_budget(
                        run,
                        &BudgetCheck {
                            check_rounds: true,
                            max_rounds: budget.max_rounds,
                            max_tokens: budget.max_tokens,
                        },
                    )
                {
                    // 非正常收尾要放排队的输入：表读（head）先于第一次表写，这里还没写过。
                    let successor = inbox::prepare_boundary(tx, conversation, modes).await?;
                    report::end_run_abnormal(
                        tx,
                        &this,
                        conversation,
                        &mut live,
                        task.id(),
                        &unanswered("budget", Some(&message)),
                        successor,
                    )
                    .await?;
                    live::store(tx, conversation, &live).await?;
                    return Ok(Some(failed(message, "budget", None)));
                }
                let mut cutoff = newest;
                for draft in drafts {
                    cutoff = Some(tx.append_entry(conversation, draft).await?.id);
                }
                let Some(cutoff) = cutoff else {
                    return Err(DurableError::rejected(format!(
                        "Conversation {conversation} has no entries to send"
                    )));
                };
                if !processed_edits.is_empty() {
                    context_edit::retire_in(tx, conversation, &processed_edits).await?;
                }
                let mut live_dirty = false;
                if let Some(run) = live.run.as_mut()
                    && run.task == task.id()
                    && (run.rounds > run.metered_round || !run.notes.is_empty())
                {
                    run.metered_round = run.rounds;
                    run.notes.clear();
                    live_dirty = true;
                }
                if live_dirty {
                    live::store(tx, conversation, &live).await?;
                }
                let mut request = request;
                if let Checkpoint::Request { cutoff: slot, .. } = &mut request {
                    *slot = cutoff;
                }
                Ok(Some(running(encode(&request))))
            })
        })
        .await?;
        Ok(())
    }

    /// 越过阻塞阈值：建一个生成拥有的压缩并 `waiting`（spec §8.3）。
    async fn wait_for_compaction(
        &self,
        rt: &TaskRuntime,
        attempt: u32,
        empty_timeouts: u32,
        decision: komo_kernel::compaction::CompactionDecision,
    ) -> Result<(), TaskError> {
        let conversation = rt.conversation();
        let compaction_task = self.compaction.clone();
        rt.commit(move |tx, task| {
            Box::pin(async move {
                let mut live = live::load(tx, conversation).await?;
                let id = compaction::task::create(
                    tx,
                    &compaction_task,
                    conversation,
                    &mut live,
                    &compaction::Input::new(Reason::Threshold, Some(decision)),
                    Some(task.id()),
                )
                .await?;
                live::store(tx, conversation, &live).await?;
                let checkpoint = Checkpoint::Prepare {
                    attempt,
                    empty_timeouts,
                    compacted: Some(id),
                    overflow: None,
                    threshold: true,
                    quota_since: None,
                };
                Ok(Some(waiting(encode(&checkpoint), vec![id])))
            })
        })
        .await?;
        Ok(())
    }

    /// 上下文超长：能救就追加错误 entry、建阻塞压缩并 `waiting`，返回 `true`；救不了
    /// （这个生成已经压过、刚压成摘要还没有成功的请求、切不出可收的一段）返回 `false`，调用方
    /// 照旧失败。这次恢复请求不算重试预算：`attempt` 原样带回 `prepare`。
    async fn start_overflow_compaction(
        &self,
        rt: &TaskRuntime,
        request: &RequestCheckpoint,
        message: &AssistantMessage,
        text: &str,
    ) -> Result<bool, TaskError> {
        if request.compacted.is_some() {
            return Ok(false);
        }
        let conversation = rt.conversation();
        let csetup = match self.deps.hooks.compaction(conversation).await {
            Ok(csetup) => csetup,
            // 拿不到设置就救不了：照旧按超长失败。
            Err(_) => return Ok(false),
        };
        let context = rt.context_snapshot(conversation).await?;
        let view = &context.view;
        let online = context.online_state(None);
        let Some((decision, _)) = compaction::plan_overflow(&view, &online, &csetup.settings)
        else {
            return Ok(false);
        };
        tracing::warn!(attempt = request.attempt, "上下文超长，压缩一次后重发");
        let attempt = request.attempt;
        let message = message.clone();
        let text = text.to_owned();
        let compaction_task = self.compaction.clone();
        rt.commit(move |tx, task| {
            Box::pin(async move {
                let mut live = live::load(tx, conversation).await?;
                append_assistant(tx, conversation, message).await?;
                live.generation = None;
                let id = compaction::task::create(
                    tx,
                    &compaction_task,
                    conversation,
                    &mut live,
                    &compaction::Input::new(Reason::Overflow, Some(decision)),
                    Some(task.id()),
                )
                .await?;
                live::store(tx, conversation, &live).await?;
                let checkpoint = Checkpoint::Prepare {
                    attempt,
                    empty_timeouts: 0,
                    compacted: Some(id),
                    overflow: Some(text),
                    threshold: false,
                    quota_since: None,
                };
                Ok(Some(waiting(encode(&checkpoint), vec![id])))
            })
        })
        .await?;
        Ok(true)
    }

    /// 模型 API 拒收了请求，而上下文里有一条还没被接受过的自管编辑（`komo context`，
    /// `docs/lean.md` §4.7）：追加失败的 assistant entry 与一条退回编辑的 write entry（每个目标
    /// 恢复到编辑之前的视图），附注说明，回到 `prepare` 重发——这次不占重试预算。退回过的不再退
    /// （拒收一直拒收就照常失败，不转圈）。返回 `true` = 已退回。
    async fn revert_context_edit(
        &self,
        rt: &TaskRuntime,
        request: &RequestCheckpoint,
        message: &AssistantMessage,
        text: &str,
    ) -> Result<bool, TaskError> {
        let conversation = rt.conversation();
        let context = rt.context_snapshot(conversation).await?;
        let Some(bad) = unaccepted_edit(&context.entries) else {
            return Ok(false);
        };
        let edits = revert_edits(&context.entries, bad);
        let bad_id = bad.id;
        tracing::warn!(attempt = request.attempt, edit = %bad_id, "上下文编辑被模型 API 拒收，退回");
        let line = format!("[komo] 上下文编辑被模型 API 拒绝，已退回：{text}");
        let data = json!({ "revert": bad_id.get(), "error": text });
        let attempt = request.attempt;
        let compacted = request.compacted;
        let message = message.clone();
        rt.commit(move |tx, task| {
            Box::pin(async move {
                let mut live = live::load(tx, conversation).await?;
                append_assistant(tx, conversation, message).await?;
                let mut draft = EntryDraft::new(CONTEXT_EDIT_ENTRY_KIND).with_data(data);
                draft.edits = edits;
                tx.append_entry(conversation, draft).await?;
                live.generation = None;
                if let Some(run) = live.run.as_mut()
                    && run.task == task.id()
                {
                    run.notes.push(line);
                }
                live::store(tx, conversation, &live).await?;
                let checkpoint = Checkpoint::Prepare {
                    attempt,
                    empty_timeouts: 0,
                    compacted,
                    overflow: None,
                    threshold: false,
                    quota_since: None,
                };
                Ok(Some(running(encode(&checkpoint))))
            })
        })
        .await?;
        Ok(true)
    }

    // ------------------------------------------------------------------ request

    async fn request(&self, rt: &TaskRuntime, request: RequestCheckpoint) -> Result<(), TaskError> {
        let conversation = rt.conversation();
        let attempt = request.attempt;
        // 重启回到这里：上一次中断留下的部分回复转成 aborted entry，再重发。
        rt.commit(move |tx, _| {
            Box::pin(async move {
                let mut live = live::load(tx, conversation).await?;
                live::convert_partial(tx, conversation, &mut live).await?;
                live.generation = Some(GenerationLive {
                    attempt,
                    message: None,
                    retry: None,
                });
                live::store(tx, conversation, &live).await?;
                Ok(None)
            })
        })
        .await?;

        let view = rt.context(conversation, Some(request.cutoff)).await?;
        let images = if view.messages.iter().any(has_image) {
            self.deps
                .hooks
                .request_images(conversation)
                .await
                .map_err(|e| TaskError::new(e.to_string()))?
        } else {
            None
        };
        let result = self
            .stream(rt, &request, &view.messages, images.as_deref())
            .await?;
        // 取消 / 关闭：committed 状态由 abort 或重开后的这个阶段处理。
        let message = match result {
            Ok(message) => message,
            Err(error) => return self.classify_error(rt, &request, error).await,
        };
        self.classify(rt, &request, message).await
    }

    /// 流一次请求，部分回复最多每 `partial_interval` 提交一次；返回前停掉节流并等在飞的提交
    /// 落地，所以不会有过期的部分回复落在结局之后。取消赢了就是 `Err`。
    async fn stream(
        &self,
        rt: &TaskRuntime,
        request: &RequestCheckpoint,
        messages: &[Message],
        images: Option<&dyn komo_llm::ImageResolver>,
    ) -> Result<Result<AssistantMessage, LlmError>, TaskError> {
        let interval = self.deps.settings().partial_interval;
        let latest: Arc<Mutex<Option<AssistantMessage>>> = Arc::default();
        let stop = CancellationToken::new();
        let committer = tokio::spawn(commit_partials(
            rt.clone(),
            latest.clone(),
            stop.clone(),
            interval,
            request.attempt,
        ));
        let model_request =
            ModelRequest::new(&request.model, messages).with_options(RequestOptions {
                images,
                cache_key: request.cache_key.as_deref(),
                max_output_tokens: request.max_output_tokens,
                revised_from: request.revised_from,
                // 快照只有 `commit_partials` 每个间隔取一次，多造的直接被覆盖。
                progress_interval: Some(interval),
            });
        let sink = latest.clone();
        let mut progress = move |partial: &AssistantMessage| {
            // 开头没有内容的部分回复（provider 的 `start` 帧）什么都不展示。
            if !partial.content.is_empty() {
                *sink.lock().unwrap_or_else(|e| e.into_inner()) = Some(partial.clone());
            }
        };
        let cancelled = rt.cancelled();
        let result = tokio::select! {
            biased;
            _ = cancelled.cancelled() => None,
            result = self.deps.stream.stream(&model_request, &mut progress) => Some(result),
        };
        stop.cancel();
        let _ = committer.await;
        result.ok_or_else(|| TaskError::new("the generation was cancelled"))
    }

    /// 终态回复分类（一次提交，同时清掉部分回复）。
    async fn classify(
        &self,
        rt: &TaskRuntime,
        request: &RequestCheckpoint,
        message: AssistantMessage,
    ) -> Result<(), TaskError> {
        match message.stop_reason {
            StopReason::ToolUse | StopReason::Stop => {
                let calls = entries_tool_calls(&message);
                if message.stop_reason == StopReason::ToolUse && !calls.is_empty() {
                    self.start_tool_round(rt, request, message, calls).await
                } else if calls.is_empty() && !answer_said(&message) {
                    let mut message = message;
                    message.stop_reason = StopReason::Error;
                    message
                        .extra
                        .insert("errorMessage".into(), json!(EMPTY_REPLY));
                    self.fail_with_message(rt, message, EMPTY_REPLY.to_owned())
                        .await
                } else {
                    self.answer(rt, request, message).await
                }
            }
            StopReason::Length => {
                let calls = entries_tool_calls(&message);
                if !calls.is_empty() {
                    return self
                        .retry_truncated_calls(rt, request, message, calls)
                        .await;
                }
                // 有字的截断：落账、补一句"接着写"，交给下一个生成（次数用完在里面按失败收场）。
                if answer_said(&message) {
                    return self.continue_truncated_answer(rt, request, message).await;
                }
                // 只有思考、没有字的截断：这一条不进之后的上下文，任务失败。
                let mut message = message;
                message.stop_reason = StopReason::Error;
                message
                    .extra
                    .insert("errorMessage".into(), json!(TRUNCATED));
                self.fail_with_message(rt, message, TRUNCATED.to_owned())
                    .await
            }
            StopReason::Error | StopReason::Aborted | StopReason::Deferred => {
                let text = message
                    .extra
                    .get("errorMessage")
                    .and_then(Value::as_str)
                    .map_or_else(
                        || {
                            format!(
                                "Model response ended with stop reason {:?}",
                                message.stop_reason
                            )
                        },
                        str::to_owned,
                    );
                self.fail_with_message(rt, message, text).await
            }
        }
    }

    /// 带工具调用的回复被输出上限截断：保留这条 assistant entry，给每个调用落一条错误结果
    /// （不执行任何一个），同一次提交里交给下一个 generation，让模型自己重发。assistant 与
    /// 结果 entry 同在一次提交里，所以重启前后上下文一致。连续 [`MAX_TRUNCATIONS`] 次之后
    /// 再截断，按不带调用的截断那样失败。
    async fn retry_truncated_calls(
        &self,
        rt: &TaskRuntime,
        request: &RequestCheckpoint,
        message: AssistantMessage,
        calls: Vec<(String, String)>,
    ) -> Result<(), TaskError> {
        let conversation = rt.conversation();
        let usage = usage_of(&message);
        let turn_cost = request
            .model
            .price
            .as_ref()
            .and_then(|p| p.cost_usd(&usage));
        let limits = request.limits.clone();
        let this = self.clone();
        let modes = self.modes();
        rt.commit(move |tx, task| {
            Box::pin(async move {
                // 表读先于第一次表写。
                let mut boundary = inbox::prepare_boundary(tx, conversation, modes).await?;
                let mut live = live::load(tx, conversation).await?;
                let given_up = live
                    .run
                    .as_ref()
                    .is_some_and(|run| run.task == task.id() && run.truncations >= MAX_TRUNCATIONS);
                if given_up {
                    let mut message = message;
                    message.stop_reason = StopReason::Error;
                    message
                        .extra
                        .insert("errorMessage".into(), json!(TRUNCATED));
                    append_assistant(tx, conversation, message).await?;
                    report::end_run_abnormal(
                        tx,
                        &this,
                        conversation,
                        &mut live,
                        task.id(),
                        &unanswered("model_error", Some(TRUNCATED)),
                        boundary,
                    )
                    .await?;
                    live::store(tx, conversation, &live).await?;
                    return Ok(Some(failed(TRUNCATED.to_owned(), "model_error", None)));
                }
                let entry =
                    append_assistant_with_cost(tx, conversation, message, turn_cost).await?;
                for (call_id, name) in &calls {
                    entries::append_harness_error(
                        tx,
                        conversation,
                        call_id,
                        name,
                        "truncated",
                        TRUNCATED_CALL,
                    )
                    .await?;
                }
                if let Some(run) = live.run.as_mut()
                    && run.task == task.id()
                {
                    run.truncations += 1;
                    run.continued.clear();
                    record_turn_usage(run, true, &usage, turn_cost);
                    if let Some(text) = over_budget(
                        run,
                        &BudgetCheck {
                            check_rounds: false,
                            max_rounds: None,
                            max_tokens: limits.max_tokens,
                        },
                    ) {
                        report::end_run_abnormal(
                            tx,
                            &this,
                            conversation,
                            &mut live,
                            task.id(),
                            &unanswered("budget", Some(&text)),
                            boundary,
                        )
                        .await?;
                        live::store(tx, conversation, &live).await?;
                        return Ok(Some(failed(text, "budget", None)));
                    }
                }
                live.generation = None;
                hand_to_next_generation(
                    tx,
                    &this,
                    conversation,
                    &mut live,
                    task.id(),
                    &mut boundary,
                )
                .await?;
                live::store(tx, conversation, &live).await?;
                Ok(Some(completed(json!({ "entryId": entry.id }))))
            })
        })
        .await?;
        Ok(())
    }

    /// 有字的回复被输出上限截断：这条 assistant entry 照常落账（进之后的上下文），把续写附注
    /// 记进 `run.notes`（在下一圈 `prepare` 与 meter 合并进同一条 `komo.note`），同一次提交里
    /// 交给下一个生成。连续 [`MAX_CONTINUATIONS`] 次之后再截断就失败。
    async fn continue_truncated_answer(
        &self,
        rt: &TaskRuntime,
        request: &RequestCheckpoint,
        message: AssistantMessage,
    ) -> Result<(), TaskError> {
        let conversation = rt.conversation();
        let usage = usage_of(&message);
        let turn_cost = request
            .model
            .price
            .as_ref()
            .and_then(|p| p.cost_usd(&usage));
        let limits = request.limits.clone();
        let this = self.clone();
        let modes = self.modes();
        rt.commit(move |tx, task| {
            Box::pin(async move {
                // 表读先于第一次表写。
                let mut boundary = inbox::prepare_boundary(tx, conversation, modes).await?;
                let mut live = live::load(tx, conversation).await?;
                let given_up = live.run.as_ref().is_some_and(|run| {
                    run.task == task.id() && run.truncations >= MAX_CONTINUATIONS
                });
                if given_up {
                    let mut message = message;
                    message.stop_reason = StopReason::Error;
                    message
                        .extra
                        .insert("errorMessage".into(), json!(TRUNCATED));
                    append_assistant(tx, conversation, message).await?;
                    report::end_run_abnormal(
                        tx,
                        &this,
                        conversation,
                        &mut live,
                        task.id(),
                        &unanswered("model_error", Some(TRUNCATED)),
                        boundary,
                    )
                    .await?;
                    live::store(tx, conversation, &live).await?;
                    return Ok(Some(failed(TRUNCATED.to_owned(), "model_error", None)));
                }
                let entry =
                    append_assistant_with_cost(tx, conversation, message, turn_cost).await?;
                if let Some(run) = live.run.as_mut()
                    && run.task == task.id()
                {
                    run.truncations += 1;
                    run.continued.push(entry.id);
                    run.notes.push(CONTINUE_PROMPT.to_owned());
                    record_turn_usage(run, true, &usage, turn_cost);
                    if let Some(text) = over_budget(
                        run,
                        &BudgetCheck {
                            check_rounds: false,
                            max_rounds: None,
                            max_tokens: limits.max_tokens,
                        },
                    ) {
                        report::end_run_abnormal(
                            tx,
                            &this,
                            conversation,
                            &mut live,
                            task.id(),
                            &unanswered("budget", Some(&text)),
                            boundary,
                        )
                        .await?;
                        live::store(tx, conversation, &live).await?;
                        return Ok(Some(failed(text, "budget", None)));
                    }
                }
                live.generation = None;
                hand_to_next_generation(
                    tx,
                    &this,
                    conversation,
                    &mut live,
                    task.id(),
                    &mut boundary,
                )
                .await?;
                live::store(tx, conversation, &live).await?;
                Ok(Some(completed(json!({ "entryId": entry.id }))))
            })
        })
        .await?;
        Ok(())
    }

    /// `ModelStream` 报错：能退避的写下到点时刻回到 `prepare`，不能的（或预算用完）失败。
    async fn classify_error(
        &self,
        rt: &TaskRuntime,
        request: &RequestCheckpoint,
        error: LlmError,
    ) -> Result<(), TaskError> {
        let text = error.to_string();
        let message = error_message(&request.model, &text, rt.now()?);
        if is_context_overflow(&error)
            && self
                .start_overflow_compaction(rt, request, &message, &text)
                .await?
        {
            return Ok(());
        }
        // 请求被模型 API 拒收（不是超长、不是限流这类"再发一次会好"的）：若上下文里有一条还没被接受
        // 过的自管编辑，先退回它。
        if matches!(error, LlmError::Rejected { .. })
            && retry_cause(&error).is_none()
            && !is_context_overflow(&error)
            && self
                .revert_context_edit(rt, request, &message, &text)
                .await?
        {
            return Ok(());
        }
        let empty_timeouts = if matches!(error, LlmError::Timeout) {
            request.empty_timeouts + 1
        } else {
            0
        };
        if empty_timeouts >= 3 {
            return self
                .fail_with_message(
                    rt,
                    message,
                    format!(
                        "连续 3 次在 {} 秒内没收到数据",
                        request.model.timeout_secs.max(1)
                    ),
                )
                .await;
        }
        let cause = retry_cause(&error);
        let retryable = cause.is_some();
        if retryable {
            match quota::classify(&error, rt.now()?, request.quota_since) {
                Quota::No => {}
                Quota::Wait {
                    since,
                    resumes_at,
                    until,
                } => {
                    return self
                        .wait_for_quota(rt, request, message, text, since, resumes_at, until)
                        .await;
                }
                Quota::TooLong { resumes_at } => {
                    let reason = format!(
                        "模型额度用完，要到 {}才恢复，等得太久，不再自动续跑：{text}",
                        quota::clock_text(resumes_at)
                    );
                    return self.fail_with_message(rt, message, reason).await;
                }
            }
        }
        if retryable && request.limits.retry.allows_another(request.attempt) {
            let conversation = rt.conversation();
            let attempt = request.attempt;
            let compacted = request.compacted;
            // 429 带了 Retry-After 就至少等它要的那么久（长的已经按等额度处理了）；没带照指数退避。
            let wait = komo_llm::retry_after_ms(&error)
                .unwrap_or(0)
                .max(request.limits.retry.delay_ms(attempt));
            let until = rt.now()? + wait as i64;
            tracing::warn!(attempt, until, %error, "模型请求失败，持久化退避后再试");
            return rt
                .commit(move |tx, _| {
                    Box::pin(async move {
                        let mut live = live::load(tx, conversation).await?;
                        append_assistant(tx, conversation, message).await?;
                        live.generation = Some(GenerationLive {
                            attempt,
                            message: None,
                            retry: Some(RetryLive {
                                at: until,
                                error: text,
                                cause,
                            }),
                        });
                        live::store(tx, conversation, &live).await?;
                        Ok(Some(running(encode(&Checkpoint::Retry {
                            attempt,
                            empty_timeouts,
                            until,
                            compacted,
                            quota_since: None,
                        }))))
                    })
                })
                .await
                .map_err(Into::into);
        }
        let reason = if retryable {
            format!(
                "重试预算已用完（{}/{}）：{text}",
                request.attempt, request.limits.retry.max_attempts
            )
        } else {
            text
        };
        self.fail_with_message(rt, message, reason).await
    }

    /// 额度用完：写下恢复时刻挂着，到点探一次。失败的 assistant entry 与给用户看的那句话只在这次
    /// 等待开头写一次，之后的探测不再往对话里添东西。
    #[allow(clippy::too_many_arguments)]
    async fn wait_for_quota(
        &self,
        rt: &TaskRuntime,
        request: &RequestCheckpoint,
        message: AssistantMessage,
        error: String,
        since: i64,
        resumes_at: i64,
        until: i64,
    ) -> Result<(), TaskError> {
        let conversation = rt.conversation();
        let now = rt.now()?;
        let attempt = request.attempt;
        let compacted = request.compacted;
        let first = request.quota_since.is_none();
        tracing::warn!(resumes_at, until, %error, "模型额度用完，挂着等恢复");
        rt.commit(move |tx, _| {
            Box::pin(async move {
                let mut live = live::load(tx, conversation).await?;
                if first {
                    append_assistant(tx, conversation, message).await?;
                    quota::announce(tx, conversation, now, resumes_at).await?;
                }
                live.generation = Some(GenerationLive {
                    attempt,
                    message: None,
                    retry: Some(RetryLive {
                        at: resumes_at,
                        error,
                        cause: Some(RetryCause::RateLimited),
                    }),
                });
                live::store(tx, conversation, &live).await?;
                Ok(Some(running(encode(&Checkpoint::Retry {
                    attempt,
                    empty_timeouts: 0,
                    until,
                    compacted,
                    quota_since: Some(since),
                }))))
            })
        })
        .await?;
        Ok(())
    }

    /// 追加失败的 assistant entry，输入以 `model_error` 收场，任务失败。
    async fn fail_with_message(
        &self,
        rt: &TaskRuntime,
        message: AssistantMessage,
        text: String,
    ) -> Result<(), TaskError> {
        let conversation = rt.conversation();
        let this = self.clone();
        let modes = self.modes();
        rt.commit(move |tx, task| {
            Box::pin(async move {
                let successor = inbox::prepare_boundary(tx, conversation, modes).await?;
                let mut live = live::load(tx, conversation).await?;
                append_assistant(tx, conversation, message).await?;
                report::end_run_abnormal(
                    tx,
                    &this,
                    conversation,
                    &mut live,
                    task.id(),
                    &unanswered("model_error", Some(&text)),
                    successor,
                )
                .await?;
                live::store(tx, conversation, &live).await?;
                Ok(Some(failed(text, "model_error", None)))
            })
        })
        .await?;
        Ok(())
    }

    /// 没有模型 / 预算之类在请求之前就定下来的失败：输入 `unanswered`，任务失败。
    async fn fail_run(
        &self,
        rt: &TaskRuntime,
        reason: &'static str,
        message: String,
        detail: Option<String>,
    ) -> Result<(), TaskError> {
        let conversation = rt.conversation();
        let this = self.clone();
        let modes = self.modes();
        rt.commit(move |tx, task| {
            Box::pin(async move {
                let successor = inbox::prepare_boundary(tx, conversation, modes).await?;
                let mut live = live::load(tx, conversation).await?;
                live::convert_partial(tx, conversation, &mut live).await?;
                let text = detail.unwrap_or_else(|| message.clone());
                report::end_run_abnormal(
                    tx,
                    &this,
                    conversation,
                    &mut live,
                    task.id(),
                    &unanswered(reason, Some(&text)),
                    successor,
                )
                .await?;
                live::store(tx, conversation, &live).await?;
                Ok(Some(failed(message, reason, None)))
            })
        })
        .await?;
        Ok(())
    }

    /// 最终回答：final boundary 放收件箱里排着的项；输入 `done`，选中的用户项开后继 run。
    async fn answer(
        &self,
        rt: &TaskRuntime,
        request: &RequestCheckpoint,
        message: AssistantMessage,
    ) -> Result<(), TaskError> {
        let conversation = rt.conversation();
        let usage = usage_of(&message);
        let turn_cost = request
            .model
            .price
            .as_ref()
            .and_then(|p| p.cost_usd(&usage));
        let modes = self.modes();
        let this = self.clone();
        rt.commit(move |tx, task| {
            Box::pin(async move {
                // 表读先于第一次表写。
                let mut boundary = inbox::prepare_boundary(tx, conversation, modes).await?;
                let mut live = live::load(tx, conversation).await?;
                let now = tx.now();
                // 会话行在这一次提交里记下"最后一句话"的时刻（对话列表按它排序）；Session 行不算表写，
                // 读它不受"表读先于表写"的限制，但 conversation 行要在第一次表写之前读。
                let said = answer_said(&message);
                let session = match said {
                    true => session_of(tx, conversation).await?,
                    false => None,
                };
                // 续写收尾：前面被截断的几段（表读，先于第一次表写）接上这一段，整段正文记进回答
                // entry 的 `data.text`——渠道投递、任务交回只读回答这一条 entry。
                let continued = live
                    .run
                    .as_ref()
                    .filter(|run| run.task == task.id())
                    .map(|run| run.continued.clone())
                    .unwrap_or_default();
                let mut whole = String::new();
                for id in &continued {
                    if let Some(part) = tx.entry(*id).await? {
                        whole.push_str(&entry_text(&part));
                    }
                }
                let entry = if continued.is_empty() {
                    append_assistant_with_cost(tx, conversation, message, turn_cost).await?
                } else {
                    whole.push_str(&message_text(&message));
                    let mut data = json!({ "continued": continued, "text": whole });
                    if let Some(cost_usd) = turn_cost {
                        data["costUsd"] = json!(cost_usd);
                    }
                    entries::append_assistant_with_data(tx, conversation, message, data).await?
                };
                if let Some(run) = live.run.as_mut()
                    && run.task == task.id()
                {
                    record_turn_usage(run, false, &usage, turn_cost);
                }
                if let Some(mut record) = session {
                    record.last_message_at = now;
                    tx.put_session(record);
                }
                let result = inbox::apply_boundary(tx, &mut boundary, At::Final, now).await?;
                let idle = result.users.is_empty() && boundary.inbox.items.is_empty();
                report::end_answered_run(
                    tx,
                    &this,
                    conversation,
                    &mut live,
                    task.id(),
                    entry.id,
                    idle,
                )
                .await?;
                if !result.users.is_empty() {
                    inbox::start_run(tx, &this, conversation, &mut live, result.users).await?;
                }
                live::store(tx, conversation, &live).await?;
                Ok(Some(completed(json!({ "entryId": entry.id }))))
            })
        })
        .await?;
        Ok(())
    }

    /// 追加发起调用的 assistant entry，同一次提交里建第一组工具任务并 `waiting`。
    async fn start_tool_round(
        &self,
        rt: &TaskRuntime,
        request: &RequestCheckpoint,
        message: AssistantMessage,
        calls: Vec<(String, String)>,
    ) -> Result<(), TaskError> {
        let conversation = rt.conversation();
        let size = if calls.len() == 1 {
            1
        } else {
            let tools = self
                .deps
                .hooks
                .tools(conversation)
                .await
                .map_err(|e| TaskError::new(e.to_string()))?;
            group_len(&tools, &calls, Some(&message))
        };
        let usage = usage_of(&message);
        let turn_cost = request
            .model
            .price
            .as_ref()
            .and_then(|p| p.cost_usd(&usage));
        let limits = request.limits.clone();
        let has_budget = limits.max_tokens.is_some();
        let this = self.clone();
        let modes = self.modes();
        rt.commit(move |tx, task| {
            Box::pin(async move {
                // 预算超了要以非正常收尾放排队的输入：表读先于第一次表写，所以有预算才先备好。
                let successor = if has_budget {
                    Some(inbox::prepare_boundary(tx, conversation, modes).await?)
                } else {
                    None
                };
                let mut live = live::load(tx, conversation).await?;
                let entry =
                    append_assistant_with_cost(tx, conversation, message, turn_cost).await?;
                // 预算：先记这一轮，再看 token 有没有超（回复已落账，调用不执行）。
                if let Some(run) = live.run.as_mut()
                    && run.task == task.id()
                {
                    run.truncations = 0;
                    run.continued.clear();
                    record_turn_usage(run, true, &usage, turn_cost);
                    if let Some(text) = over_budget(
                        run,
                        &BudgetCheck {
                            check_rounds: false,
                            max_rounds: None,
                            max_tokens: limits.max_tokens,
                        },
                    ) {
                        report::end_run_abnormal(
                            tx,
                            &this,
                            conversation,
                            &mut live,
                            task.id(),
                            &unanswered("budget", Some(&text)),
                            successor.expect("有预算时备过"),
                        )
                        .await?;
                        live::store(tx, conversation, &live).await?;
                        return Ok(Some(failed(text, "budget", None)));
                    }
                }
                let (group, rest) = calls.split_at(size);
                let ids = create_group(tx, &this, task.id(), entry.id, group).await?;
                let mut slots: Vec<ToolSlot> = Vec::with_capacity(calls.len());
                for (index, (call_id, name)) in calls.iter().enumerate() {
                    let mut slot = ToolSlot::pending(call_id, name);
                    slot.task_id = ids.get(index).copied();
                    slots.push(slot);
                }
                live.generation = None;
                live.tools = Some(slots);
                live::store(tx, conversation, &live).await?;
                let checkpoint = Checkpoint::Tools {
                    assistant: entry.id,
                    tools: ids.clone(),
                    pending: rest.iter().map(|(id, _)| id.clone()).collect(),
                };
                Ok(Some(waiting(encode(&checkpoint), ids)))
            })
        })
        .await?;
        Ok(())
    }

    // ------------------------------------------------------------------ tools

    async fn tools_phase(
        &self,
        rt: &TaskRuntime,
        assistant: EntryId,
        tools: Vec<TaskId>,
        pending: Vec<String>,
    ) -> Result<(), TaskError> {
        if pending.is_empty() {
            return self.finish_round(rt, assistant).await;
        }
        // 顺序组：建下一组调用的工具任务，再等它们。
        let conversation = rt.conversation();
        let message = self.assistant_message(rt, assistant).await?;
        let calls = pending_of(message.as_ref(), &pending);
        let set = match self.deps.hooks.tools(conversation).await {
            Ok(set) => set,
            Err(HookError::NoModel(message)) | Err(HookError::Failed(message)) => {
                return Err(TaskError::new(message));
            }
        };
        let size = group_len(&set, &calls, message.as_ref());
        let this = self.clone();
        rt.commit(move |tx, task| {
            Box::pin(async move {
                let mut live = live::load(tx, conversation).await?;
                let (group, rest) = calls.split_at(size);
                let ids = create_group(tx, &this, task.id(), assistant, group).await?;
                for ((call_id, _), id) in group.iter().zip(&ids) {
                    if let Some(slot) = live
                        .tools
                        .iter_mut()
                        .flatten()
                        .find(|slot| &slot.call_id == call_id && slot.task_id.is_none())
                    {
                        slot.task_id = Some(*id);
                    }
                }
                live::store(tx, conversation, &live).await?;
                let mut all = tools;
                all.extend(&ids);
                let checkpoint = Checkpoint::Tools {
                    assistant,
                    tools: all,
                    pending: rest.iter().map(|(id, _)| id.clone()).collect(),
                };
                Ok(Some(waiting(encode(&checkpoint), ids)))
            })
        })
        .await?;
        Ok(())
    }

    /// `pending` 里的调用（id 与名字），按调用顺序，从发起它们的 assistant entry 读。
    async fn pending_calls(
        &self,
        rt: &TaskRuntime,
        assistant: EntryId,
        pending: &[String],
    ) -> Result<Vec<(String, String)>, TaskError> {
        let message = self.assistant_message(rt, assistant).await?;
        Ok(pending_of(message.as_ref(), pending))
    }

    /// 发起调用的那条 assistant 消息（entry 里没有就是 `None`）。
    async fn assistant_message(
        &self,
        rt: &TaskRuntime,
        assistant: EntryId,
    ) -> Result<Option<AssistantMessage>, TaskError> {
        let entry = rt
            .entry(assistant)
            .await?
            .ok_or_else(|| TaskError::new(format!("entry {assistant} does not exist")))?;
        Ok(entry
            .model
            .iter()
            .flatten()
            .find_map(|message| match message {
                Message::Assistant(message) => Some(message.clone()),
                _ => None,
            }))
    }

    /// 这一轮的工具都终结了：在 postTools boundary 把 run 交给下一个 generation；选中的 reset
    /// 把它变成 final，当前 run 以 `reset` 收场（它的上下文在回答之前被切掉了）。
    async fn finish_round(&self, rt: &TaskRuntime, assistant: EntryId) -> Result<(), TaskError> {
        let conversation = rt.conversation();
        let modes = self.modes();
        let this = self.clone();
        rt.commit(move |tx, task| {
            Box::pin(async move {
                let mut boundary = inbox::prepare_boundary(tx, conversation, modes).await?;
                let mut live = live::load(tx, conversation).await?;
                hand_to_next_generation(
                    tx,
                    &this,
                    conversation,
                    &mut live,
                    task.id(),
                    &mut boundary,
                )
                .await?;
                live::store(tx, conversation, &live).await?;
                Ok(Some(completed(json!({ "entryId": assistant }))))
            })
        })
        .await?;
        Ok(())
    }
}

/// 一轮收尾在 postTools boundary：把 run 交给下一个 generation；选中的 reset 把它变成 final，
/// 当前 run 以 `reset` 收场（它的上下文在回答之前被切掉了）。
async fn hand_to_next_generation(
    tx: &mut crate::durable::tx::Tx,
    this: &GenerationTask,
    conversation: ConversationId,
    live: &mut live::LiveState,
    task: TaskId,
    boundary: &mut inbox::Boundary,
) -> Result<(), DurableError> {
    let now = tx.now();
    let result = inbox::apply_boundary(tx, boundary, At::PostTools, now).await?;
    if result.reset {
        report::end_run(
            tx,
            this,
            conversation,
            live,
            task,
            &unanswered("reset", None),
        )
        .await?;
        if !result.users.is_empty() {
            inbox::start_run(tx, this, conversation, live, result.users).await?;
        }
    } else {
        live.tools = None;
        let run_of = live
            .run
            .as_ref()
            .and_then(|run| run.inputs.first().copied());
        let next = inbox::create_generation(tx, this, conversation, run_of).await?;
        if let Some(run) = live.run.as_mut()
            && run.task == task
        {
            run.inputs.extend(result.users);
            run.task = next;
        }
    }
    Ok(())
}

/// `prepare` 是从什么恢复的：等过的阻塞压缩与它的起因。
struct Resumed {
    empty_timeouts: u32,
    compacted: Option<TaskId>,
    overflow: Option<String>,
    threshold: bool,
    quota_since: Option<i64>,
}

/// 追加 `drafts` 之后，请求里第一条被换了视图的消息（工具结果被衰减、记忆召回块被遗忘改写）
/// 的下标（Anthropic 缓存断点要补在它之前）。追加的 entry 在模拟里按顺序编号，推导出来的消息
/// 与现在的逐条比；system 消息另有回放，不算。
fn first_revised(
    conversation: ConversationId,
    entries: &[EntryRecord],
    view: &komo_kernel::durable::ContextView,
    drafts: &[EntryDraft],
) -> Option<usize> {
    let mut simulated = entries.to_vec();
    let mut next = entries.last().map_or(0, |entry| entry.id.get());
    for draft in drafts {
        next += 1;
        let mut record = EntryRecord::new(EntryId::new(next), conversation, draft.kind.clone());
        record.model = draft.model.clone();
        record.edits = draft.edits.clone();
        simulated.push(record);
    }
    let after = derive_context(&simulated, None).messages;
    after
        .iter()
        .zip(&view.messages)
        .position(|(new, old)| !new.is_system() && new != old)
}

fn has_image(message: &Message) -> bool {
    let blocks = match message {
        Message::User(user) => match &user.content {
            Content::Blocks(blocks) => blocks,
            _ => return false,
        },
        Message::ToolResult(result) => &result.content,
        _ => return false,
    };
    blocks
        .iter()
        .any(|block| matches!(block, ContentBlock::Image { .. }))
}

/// 这条最终回答有字（只有思考或空回复不算"说了话"）。
fn answer_said(message: &AssistantMessage) -> bool {
    message
        .content
        .iter()
        .any(|block| matches!(block, ContentBlock::Text { text, .. } if !text.trim().is_empty()))
}

fn same_args(tool: &str, a: &Value, b: &Value) -> bool {
    if tool != "codemode" {
        return a == b;
    }
    // 没写 timeout_s 的按「没写」比，不拿 home 会话的 120 秒去补：worker 的默认值是 600 秒，
    // 补成 120 会把「没写」和「显式 120」当成同一次调用。
    let timeout = |args: &Value| args.get("timeout_s").and_then(Value::as_u64);
    a.get("code") == b.get("code") && timeout(a) == timeout(b)
}

fn same_result(a: &ToolResultMessage, b: &ToolResultMessage) -> bool {
    if a.is_error != b.is_error {
        return false;
    }
    match (
        a.details.as_ref().and_then(|d| d.get("progress")),
        b.details.as_ref().and_then(|d| d.get("progress")),
    ) {
        (Some(a), Some(b)) => a == b,
        _ => a.content == b.content,
    }
}

/// 只比较同一段中的连续调用。旧结果没有稳定摘要时，用可见内容比较。
fn identical_streak(messages: &[Message]) -> Option<(usize, String, bool)> {
    let mut first: Option<(&str, &Value, Option<&ToolResultMessage>)> = None;
    let mut count = 0;
    let mut results = std::collections::HashMap::new();
    let mut repeated_error = false;
    'history: for message in messages.iter().rev() {
        let assistant = match message {
            Message::ToolResult(result) => {
                results.insert(result.tool_call_id.as_str(), result);
                continue;
            }
            Message::System(_) => continue,
            Message::User(user)
                if user.host_origin() == Some("host") && !is_nudge_note(&user.content) =>
            {
                continue;
            }
            Message::Assistant(assistant) => assistant,
            _ => break,
        };
        let mut called = false;
        for block in assistant.content.iter().rev() {
            let ContentBlock::ToolCall {
                id,
                name,
                arguments,
                ..
            } = block
            else {
                continue;
            };
            called = true;
            let result = results.remove(id.as_str());
            let (tool, previous, prior) = *first.get_or_insert((name, arguments, result));
            if tool != name {
                break 'history;
            }
            let mut failed = false;
            if name == "codemode"
                && let (Some(a), Some(b)) = (result, prior)
            {
                if !same_result(a, b) {
                    break 'history;
                }
                failed = a.is_error
                    || a.details
                        .as_ref()
                        .is_some_and(|d| d["nestedFailed"] == true);
            }
            if !same_args(name, previous, arguments) {
                if !failed {
                    break 'history;
                }
                repeated_error = true;
            }
            count += 1;
        }
        if !called {
            break;
        }
    }
    first.map(|(name, _, _)| (count, name.to_owned(), repeated_error))
}

fn nudge_text(count: usize, tool: &str, repeated_error: bool) -> String {
    let reason = if repeated_error {
        format!("调用 `{tool}` 遇到相同错误")
    } else {
        format!("用完全相同的参数调用 `{tool}`")
    };
    format!(
        "[komo] 你已经连续 {count} 次{reason}。请核对结果是否有变化。若在等条件满足，可用 komo automation create --every 5m --precheck '<命令>' --once 登记条件等待；否则换个办法，或者说明卡在哪里、需要什么。"
    )
}

fn is_nudge_note(content: &Content) -> bool {
    match content {
        Content::Text(text) => text.contains("用完全相同的参数调用") || text.contains("遇到相同错误"),
        Content::Blocks(blocks) => blocks.iter().any(|block| {
            matches!(block, ContentBlock::Text { text, .. } if text.contains("用完全相同的参数调用") || text.contains("遇到相同错误"))
        }),
    }
}

/// 一条 assistant 消息的正文（文字块直接相连：续写是从断开处接着写的）。
fn message_text(message: &AssistantMessage) -> String {
    message
        .content
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Text { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

/// 一条 assistant entry 的正文（[`message_text`]）；不是 assistant entry 就是空的。
fn entry_text(entry: &EntryRecord) -> String {
    entry
        .model
        .iter()
        .flatten()
        .find_map(|message| match message {
            Message::Assistant(message) => Some(message_text(message)),
            _ => None,
        })
        .unwrap_or_default()
}

/// conversation 所在的 Session 行（还没有行的测试 conversation 是 `None`）。
async fn session_of(
    tx: &mut crate::durable::tx::Tx,
    conversation: ConversationId,
) -> Result<Option<komo_kernel::durable::SessionRecord>, DurableError> {
    let Some(session) = tx
        .conversation(conversation)
        .await?
        .and_then(|record| record.session)
    else {
        return Ok(None);
    };
    tx.session(&session).await
}

fn entries_tool_calls(message: &AssistantMessage) -> Vec<(String, String)> {
    message
        .tool_calls()
        .map(|(id, name)| (id.to_owned(), name.to_owned()))
        .collect()
}

/// `pending` 里的调用（id 与名字），按调用顺序。
fn pending_of(message: Option<&AssistantMessage>, pending: &[String]) -> Vec<(String, String)> {
    let calls = message.map(entries_tool_calls).unwrap_or_default();
    pending
        .iter()
        .filter_map(|id| calls.iter().find(|(call, _)| call == id).cloned())
        .collect()
}

/// 一组只读调用最多同时在飞几个；再多的排进下一组（模型一轮发几十个 `read` / `rg` 时
/// 不一下子全压上去）。
const MAX_PARALLEL_CALLS: usize = 10;

/// 下一组有几个调用：第一个是只读的，就连同后面连续的只读调用一起（同时在飞，至多
/// [`MAX_PARALLEL_CALLS`] 个）；否则它自成一组。只读与否看工具名与这个调用的参数（`komo`
/// 一个工具里既有读也有写）。
fn group_len(
    tools: &ToolSet,
    calls: &[(String, String)],
    message: Option<&AssistantMessage>,
) -> usize {
    let parallel = |(id, name): &(String, String)| {
        let args = message
            .and_then(|message| {
                message.content.iter().find_map(|block| match block {
                    ContentBlock::ToolCall {
                        id: call,
                        arguments,
                        ..
                    } if call == id => Some(arguments),
                    _ => None,
                })
            })
            .unwrap_or(&serde_json::Value::Null);
        tools.parallel_safe(name, args)
    };
    let Some(first) = calls.first() else {
        return 0;
    };
    if !parallel(first) {
        return 1;
    }
    calls
        .iter()
        .take_while(|call| parallel(call))
        .take(MAX_PARALLEL_CALLS)
        .count()
}

/// 建一组工具任务，由生成任务拥有；返回任务 ID，按调用顺序。
async fn create_group(
    tx: &mut crate::durable::tx::Tx,
    generation: &GenerationTask,
    owner: TaskId,
    assistant: EntryId,
    group: &[(String, String)],
) -> Result<Vec<TaskId>, DurableError> {
    let mut ids = Vec::with_capacity(group.len());
    for (call_id, _) in group {
        let id = tx
            .create_task(
                &generation.tool,
                json!({ "kind": "model", "assistant": assistant, "callId": call_id }),
                Ownership::Task(owner),
                TaskOptions::default(),
            )
            .await?;
        ids.push(id);
    }
    Ok(ids)
}

/// 失败的请求记成一条 assistant entry：没有内容，`stopReason: error`，错误文字在 `errorMessage`。
fn error_message(model: &ModelConfig, text: &str, now: i64) -> AssistantMessage {
    let mut extra = Map::new();
    extra.insert("provider".into(), json!(model.provider));
    extra.insert("model".into(), json!(model.model));
    extra.insert("errorMessage".into(), json!(text));
    AssistantMessage {
        content: Vec::<ContentBlock>::new(),
        stop_reason: StopReason::Error,
        timestamp: now,
        extra,
    }
}

/// 节流提交部分回复（§3.6）：每 `interval` 最多一次、同一时刻一次在飞，只写 `komo.live` 的
/// 一个字段，所以经 `Line` 走 `commit_progress`。`stop` 之后返回；在飞的那次先完成。
async fn commit_partials(
    rt: TaskRuntime,
    latest: Arc<Mutex<Option<AssistantMessage>>>,
    stop: CancellationToken,
    interval: std::time::Duration,
    attempt: u32,
) {
    let conversation = rt.conversation();
    let mut written: Option<Value> = None;
    loop {
        tokio::select! {
            biased;
            _ = stop.cancelled() => return,
            _ = tokio::time::sleep(interval) => {}
        }
        let Some(partial) = latest.lock().unwrap_or_else(|e| e.into_inner()).take() else {
            continue;
        };
        let Ok(value) = serde_json::to_value(&partial) else {
            continue;
        };
        if written.as_ref() == Some(&value) {
            continue;
        }
        let stored = value.clone();
        let committed = rt
            .commit(move |tx, _| {
                Box::pin(async move {
                    tx.mark_progress();
                    let mut live = live::load(tx, conversation).await?;
                    let generation = live.generation.get_or_insert(GenerationLive {
                        attempt,
                        message: None,
                        retry: None,
                    });
                    generation.message = Some(stored);
                    live::store(tx, conversation, &live).await?;
                    Ok(None)
                })
            })
            .await;
        match committed {
            Ok(()) => written = Some(value),
            // abort 标记或关闭之后的拒绝是预期的；已提交状态保持一致。
            Err(_) if rt.cancelled().is_cancelled() => return,
            Err(error) => {
                let _ = rt.report(&format!("committing a partial reply failed: {error}"));
            }
        }
    }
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

/// 给 `HarnessHooks` 用：生成任务被调度器写成 faulted / orphaned 时的清理。
pub(super) async fn settle_scheduler_outcome(
    tx: &mut crate::durable::tx::Tx,
    this: &GenerationTask,
    conversation: ConversationId,
    task: TaskId,
    settlement: &SubmissionSettlement,
) -> Result<(), DurableError> {
    // 这笔提交已经写过任务记录，但 head 标记只来自 entry、这里在 `convert_partial` 之前读，
    // `Tx::latest_head_marker` 认这种读。
    let successor = inbox::prepare_boundary(tx, conversation, this.modes()).await?;
    let mut live = live::load(tx, conversation).await?;
    if live.run.as_ref().is_none_or(|run| run.task != task) {
        return Ok(());
    }
    live::convert_partial(tx, conversation, &mut live).await?;
    report::end_run_abnormal(
        tx,
        this,
        conversation,
        &mut live,
        task,
        settlement,
        successor,
    )
    .await?;
    live::store(tx, conversation, &live).await
}

/// 已知的用量之和。**未知不是零**（§8.5）：`None` 贡献 0 只是因为它压根没进预算比较。
/// `reasoning` 已经算在 `output` 里，不再另加。
fn spent(usage: &komo_kernel::types::model::TokenUsage) -> u64 {
    usage.input.unwrap_or(0) + usage.output.unwrap_or(0)
}

struct BudgetCheck {
    check_rounds: bool,
    max_rounds: Option<u32>,
    max_tokens: Option<u64>,
}

fn over_budget(run: &live::RunControl, check: &BudgetCheck) -> Option<String> {
    if check.check_rounds
        && let Some(max) = check.max_rounds
        && run.rounds >= max
    {
        return Some(format!("超过总轮数预算（{max}）"));
    }
    if let Some(limit) = check.max_tokens
        && run.tokens > limit
    {
        return Some(format!("超过 token 预算（{limit}）"));
    }
    None
}

fn record_turn_usage(
    run: &mut live::RunControl,
    bump_round: bool,
    usage: &TokenUsage,
    turn_cost: Option<f64>,
) {
    if bump_round {
        run.rounds += 1;
    }
    run.tokens += spent(usage);
    run.usage.add(usage);
    if let Some(cost_usd) = turn_cost {
        run.cost_usd = Some(run.cost_usd.unwrap_or(0.0) + cost_usd);
    }
}

async fn append_assistant_with_cost(
    tx: &mut crate::durable::tx::Tx,
    conversation: ConversationId,
    message: AssistantMessage,
    cost_usd: Option<f64>,
) -> Result<EntryRecord, DurableError> {
    match cost_usd {
        Some(cost_usd) => {
            append_assistant_with_data(tx, conversation, message, json!({ "costUsd": cost_usd }))
                .await
        }
        None => append_assistant(tx, conversation, message).await,
    }
}

/// 重复调用的判定：没写 `timeout_s` 与显式写了 120 不是同一次调用（worker 默认 600 秒）。
#[cfg(test)]
mod same_args_tests {
    use super::same_args;
    use serde_json::json;

    #[test]
    fn an_unwritten_timeout_is_not_the_same_as_an_explicit_120() {
        let bare = json!({ "code": "x" });
        let explicit = json!({ "code": "x", "timeout_s": 120 });
        assert!(!same_args("codemode", &bare, &explicit));
        assert!(same_args(
            "codemode",
            &bare,
            &json!({ "code": "x", "description": "别的" })
        ));
        assert!(same_args(
            "codemode",
            &explicit,
            &json!({ "code": "x", "timeout_s": 120 })
        ));
    }
}
