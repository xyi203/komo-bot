//! 停住的运行在对话里开口（`docs/redesign.md` P14、§2.1），以及用对话里的回复答复它们。
//!
//! 一个 Run 进入需要人答复的状态——任务出错（faulted）、连续被崩溃打断后停住——
//! 时，往它所在的对话投一句话（[`DurableCore::say_in`]）：说清停在哪、要你决定什么、能怎么答，
//! `data` 里带 `handle`。落在哪段对话见 [`DurableCore::route_of`]：支线里的 Run 投那段支线，主对话里的、
//! 由主对话派出的任务会话（沿 `parent_session` 往上）投主对话，定时触发的会话投 [`DurableCore::cron_route`]（目标绑了支线就是那段支线）。
//!
//! # 什么时候投
//!
//! [`spawn`] 在引擎开始调度**之前**订阅提交，之后写下的 faulted 任务一个不漏；启动时再把
//! 仍未答复的全部回放一遍（上一代可能崩在投之前）。重复由关联键挡掉（`intervention:{kind}:{handle}`，见
//! [`say`](super::say) 的判重），所以回放与订阅对同一条各投一次也只有一句。崩溃停住的任务是调度器的派生
//! 状态、不进提交，只在启动时投一次；键里带它起跑的时刻，放行后再次停住算新的一句。
//!
//! # 怎么答
//!
//! 操作者在对话里回一句话，由这段对话里的模型在脚本里跑 `komo intervention answer <handle> <结论>`
//! （走现有的答复路径 [`DurableCore::answer_intervention`]）：不认的答复报错，答过的返回原结论。

use std::collections::HashSet;
use std::sync::Arc;

use komo_kernel::durable::{
    SessionKind, SessionLifecycle, SessionRecord, StorageWrite, legacy_ids,
};
use komo_kernel::protocol::http::{
    ActivityWaiting, InterventionDetail, InterventionSummary,
    InterventionVerdict,
};
use komo_kernel::traits::Shutdown;
use komo_kernel::types::ids::{RunId, SessionId};
use komo_runtime::durable::harness::is_trigger_input;
use serde_json::json;
use tokio::sync::mpsc;

use super::super::DurableCore;
use super::super::interventions::fault_message;
use super::super::sessions::SessionError;
use super::Route;
use super::say::{Said, Say, SaySource};
use crate::service::state::GatewayState;

/// 轮询停机旗子的间隔（`Shutdown` 只是个标志，不能 await）。
const SHUTDOWN_POLL: std::time::Duration = std::time::Duration::from_millis(250);

/// 一个答复用人话怎么说（话里列「你可以回复……」）。
fn verdict_phrase(verdict: InterventionVerdict) -> &'static str {
    match verdict {
        InterventionVerdict::Resolve => "「重试」",
        InterventionVerdict::Abandon => "「放弃」",
        InterventionVerdict::Satisfied => "「已经做完了」",
        InterventionVerdict::NotPerformed => "「没做，重新做」",
    }
}

fn choices(verdicts: &[InterventionVerdict]) -> String {
    let list = verdicts
        .iter()
        .map(|verdict| verdict_phrase(*verdict))
        .collect::<Vec<_>>()
        .join("、");
    format!("你可以回复：{list}。")
}

/// 给界面看的话：停在哪、要你决定什么、能怎么答。`origin` 是它从哪来（「定时任务「早报」」之类；就在这段
/// 对话里时为空）。
fn spoken(detail: &InterventionDetail, origin: &str) -> String {
    let lead = if origin.is_empty() {
        "这段对话里".to_owned()
    } else {
        origin.to_owned()
    };
    match detail {
        InterventionDetail::Blocked { summary, reason } => {
            let stuck = if summary.verdicts.contains(&InterventionVerdict::Resolve) {
                "停住了"
            } else {
                "出错了"
            };
            format!(
                "{lead}有一步{stuck}：{reason}。{}",
                choices(&summary.verdicts)
            )
        }
        InterventionDetail::Verify {
            summary, reason, ..
        } => format!(
            "{lead}有一次调用结果不明：{reason}。{}",
            choices(&summary.verdicts)
        ),
    }
}

/// 只给模型看的附注：内部句柄与能答什么，以及什么时候才能提交。
fn model_note(summary: &InterventionSummary) -> String {
    let verdicts = summary
        .verdicts
        .iter()
        .map(|verdict| verdict.as_str())
        .collect::<Vec<_>>()
        .join(" / ");
    format!(
        "（内部信息，别念给操作者。待答复事项：handle={}，类型 {}，可答 {verdicts}。\
         只有操作者在回复里明确回答了上面这个问题，才在脚本里跑 komo intervention answer <handle> <结论> 提交；\
         没说清就先问清楚，不要替操作者做决定。）",
        summary.handle,
        summary.kind.as_str(),
    )
}

fn summary_of(detail: &InterventionDetail) -> &InterventionSummary {
    match detail {
        InterventionDetail::Verify { summary, .. } | InterventionDetail::Blocked { summary, .. } => {
            summary
        }
    }
}

/// 关联键：同一条介入只投一次。崩溃停住的（能 `resolve`）带上它起跑的时刻：放行后再停算新的一句。
fn key_of(summary: &InterventionSummary) -> String {
    let base = format!("intervention:{}:{}", summary.kind.as_str(), summary.handle);
    if summary.verdicts.contains(&InterventionVerdict::Resolve) {
        format!("{base}:{}", summary.created_at.as_second())
    } else {
        base
    }
}

impl DurableCore {
    /// 还没答复的介入所在的会话（每条一个，同一会话可重复）：faulted、崩溃停住。
    pub(super) async fn pending_intervention_sessions(
        &self,
    ) -> Result<Vec<SessionRecord>, SessionError> {
        let mut sessions: Vec<SessionRecord> = Vec::new();
        sessions.extend(
            self.faulted(None)
                .await?
                .into_iter()
                .map(|found| found.session),
        );
        sessions.extend(
            self.stopped(None)
                .await?
                .into_iter()
                .map(|found| found.session),
        );
        Ok(sessions)
    }

    /// 一条介入落话的那段对话（会话行）。
    async fn intervention_chat(&self, session: &str) -> Result<SessionRecord, SessionError> {
        let record = self.session(session).await?;
        let route = self.route_of(&record).await?;
        self.resolve_route(route).await
    }

    /// 它从哪来的一小段话（落在别的会话里时才有）。
    async fn origin_of(&self, session: &SessionRecord, chat: &SessionRecord) -> String {
        match session.kind {
            SessionKind::Cron => match session.title.as_deref() {
                Some(name) if !name.is_empty() => format!("定时任务「{name}」里"),
                _ => "定时任务里".to_owned(),
            },
            SessionKind::Task => self
                .task_label(&session.id)
                .await
                .map(|label| format!("{label}里"))
                .unwrap_or_else(|| "后台任务里".to_owned()),
            _ if session.id == chat.id => String::new(),
            _ => match session.title.as_deref() {
                Some(title) if !title.is_empty() => format!("会话「{title}」里"),
                _ => "另一个会话里".to_owned(),
            },
        }
    }

    /// 把这条介入投到它所在的对话。已经答复（清单里没有了）返回 `None`；已经投过返回 [`Said::Duplicate`]。
    pub async fn announce_intervention(&self, handle: &str) -> Result<Option<Said>, SessionError> {
        let Some(detail) = self.intervention(handle).await? else {
            return Ok(None);
        };
        let summary = summary_of(&detail);
        let session = self.session(summary.session.as_str()).await?;
        if !matches!(
            session.lifecycle,
            SessionLifecycle::Active | SessionLifecycle::Closing
        ) {
            return Ok(None);
        }
        let chat = self.intervention_chat(&session.id).await?;
        let say = Say {
            text: spoken(&detail, &self.origin_of(&session, &chat).await),
            model_note: Some(model_note(summary)),
            source: SaySource::Intervention,
            key: key_of(summary),
            data: json!({
                "handle": summary.handle,
                "interventionKind": summary.kind.as_str(),
                "session": summary.session,
            }),
        };
        match self.say_in(&chat.id, say.clone()).await {
            // 目标对话刚好不收输入了：落回主对话。
            Err(SessionError::NotOpen(_)) => {
                let main = self.resolve_route(Route::Main).await?;
                Ok(Some(self.say_in(&main.id, say).await?))
            }
            other => other.map(Some),
        }
    }

    /// 还没答复的介入：会话 id → 问话投在哪段对话、介入的句柄。目标活动 / 运行历史标「在等你」用
    /// （P16）；同一会话有几条时留第一条。
    pub async fn pending_asks(
        &self,
    ) -> Result<std::collections::HashMap<String, ActivityWaiting>, SessionError> {
        let mut out = std::collections::HashMap::new();
        for summary in self.interventions(&Default::default()).await? {
            let session = summary.session.as_str().to_owned();
            if out.contains_key(&session) {
                continue;
            }
            // 会话读不出来（刚被清掉）的不标：这里只是个提示，不让它拖垮整张详情。
            let Ok(chat) = self.intervention_chat(&session).await else {
                continue;
            };
            out.insert(
                session,
                ActivityWaiting {
                    chat: SessionId::from_raw(chat.id),
                    handle: summary.handle.clone(),
                },
            );
        }
        Ok(out)
    }

    /// 每个目标此刻是否在等你（`GET /v1/matters` 的 `waiting`）：目标 id → 问话所在的对话与介入句柄。
    /// 一个会话属于哪个目标的判断同目标活动（`carries_goal`：定时触发的会话、带着目标键的任务）；
    /// 没有在等的目标不在表里，同一目标有几条留第一条。
    pub async fn waiting_by_goal(
        &self,
        goals: &[komo_kernel::types::matter::Matter],
    ) -> Result<std::collections::HashMap<String, ActivityWaiting>, SessionError> {
        let asks = self.pending_asks().await?;
        let mut out = std::collections::HashMap::new();
        if asks.is_empty() {
            return Ok(out);
        }
        for (session, waiting) in asks {
            // 会话读不出来的不标（同 `pending_asks`：这只是个提示）。
            let Ok(record) = self.session(&session).await else {
                continue;
            };
            for goal in goals {
                if out.contains_key(goal.id.as_str()) {
                    continue;
                }
                if self.carries_goal(&record, &goal.id).await.unwrap_or(false) {
                    out.insert(goal.id.as_str().to_owned(), waiting.clone());
                }
            }
        }
        Ok(out)
    }

    /// 这个 Run 是不是操作者亲自发消息开始的：第一条输入放置成的 entry 不是触发器的
    /// （`cron.input` / 监听 / 任务交回）。读不出来按"不是"算。
    pub async fn run_started_by_operator(&self, run: &RunId) -> bool {
        use komo_kernel::durable::{InputState, SubmissionKind};
        let Some(first) = legacy_ids::submission_of(run) else {
            return false;
        };
        let Ok(Some(submission)) = self.storage.submission(first).await else {
            return false;
        };
        let entry = match submission.kind {
            SubmissionKind::Input {
                state: InputState::Placed { entry } | InputState::Done { entry, .. },
            } => entry,
            _ => return false,
        };
        match self.storage.entry(entry).await {
            Ok(Some(stored)) => !is_trigger_input(&stored.entry.kind),
            _ => false,
        }
    }
}

// ------------------------------------------------------------------- 订阅

/// 起介入的投递（`service::start` 调，**在 `core.resume()` 之前**）：订阅是同步建好的，之后出现的任务一个
/// 不漏；任务里先回放仍未答复的，再等新的。
pub fn spawn(state: &Arc<GatewayState>, shutdown: &Shutdown) {
    let Ok(core) = state.core() else { return };
    let (sender, mut receiver) = mpsc::unbounded_channel::<u64>();
    let _ = core.engine.line().subscribe_commits(move |publication| {
        // 回调在提交线上同步执行：只把任务号送出去。
        for write in &publication.writes {
            if let StorageWrite::Task(record) = write
                && fault_message(record).is_some()
            {
                let _ = sender.send(record.id.get());
            }
        }
    });
    let weak = Arc::downgrade(state);
    let shutdown = shutdown.clone();
    tokio::spawn(async move {
        let mut seen: HashSet<u64> = HashSet::new();
        if let Some(state) = weak.upgrade()
            && let Ok(core) = state.core()
        {
            replay(core, &mut seen).await;
        }
        loop {
            let received = tokio::time::timeout(SHUTDOWN_POLL, receiver.recv()).await;
            if shutdown.is_cancelled() {
                return;
            }
            let id = match received {
                Err(_) => continue,
                Ok(Some(id)) => id,
                Ok(None) => return,
            };
            // 同一个任务的检查点每拍都会写：投过的不再过一遍（判重本来也会挡，这里省掉提交）。
            if !seen.insert(id) {
                continue;
            }
            let Some(state) = weak.upgrade() else { return };
            let Ok(core) = state.core() else { return };
            if let Err(error) = core.announce_intervention(&id.to_string()).await {
                // 没投成：下次这个任务再写时重试。
                seen.remove(&id);
                tracing::warn!(%error, handle = id, "停住的运行没能投到对话里");
            }
        }
    });
}

/// 启动时回放：全部仍未答复的介入各过一遍。
async fn replay(core: &crate::service::durable::DurableCore, seen: &mut HashSet<u64>) {
    let mut handles: Vec<String> = Vec::new();
    match core.faulted(None).await {
        Ok(all) => handles.extend(all.iter().map(|found| found.handle())),
        Err(error) => tracing::warn!(%error, "读不出 faulted 任务，启动时的补投没做成"),
    }
    match core.stopped(None).await {
        Ok(all) => handles.extend(all.iter().map(|found| found.handle())),
        Err(error) => tracing::warn!(%error, "读不出停住的任务，启动时的补投没做成"),
    }
    for handle in handles {
        match core.announce_intervention(&handle).await {
            Ok(_) => {
                if let Ok(id) = handle.parse() {
                    seen.insert(id);
                }
            }
            Err(error) => tracing::warn!(%error, %handle, "停住的运行没能投到对话里"),
        }
    }
}
