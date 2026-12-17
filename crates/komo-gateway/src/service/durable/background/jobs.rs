//! 后台作业的进程那一半（`docs/slim.md` §5）：[`JobRunner`] 的生产实现。
//!
//! runtime 管**登记**（Session 级 document `komo.monitors`，存储名沿用旧名：谁的、命令、是否已结束）；
//! 这里只剩进程：`bash` 转后台的命令（[`detached`]）与到点让出的 codemode 脚本（[`script`]）。
//! 进程结束时调 `Harness::finish_job`（登记 `ended` 与结束消息同一次提交，只有第一个结束它的人赢）。
//! 独立的"持续监听脚本 stdout"已经删除（业务上的盯法是 Automation + precheck）。
//!
//! 几条不能松的规矩：
//!
//! - **默认不跨重启。** 进程只活在这一代 Gateway 里。停机时终止进程组、登记**原样留着**
//!   （`running`）：下一代启动时 [`JobRunner::boot`] 先核对身份、终止遗留的进程组，再由
//!   `Harness::reconcile_jobs` 交回"已中断"。任意命令不自动重跑。
//! - **在册是自己的。** 转后台的子进程登记在 `runtime/monitors/children/`（目录名沿用旧名），以作业 id
//!   为 executor：那里一行活着的进程会让恢复扫描把上一代的所有 Run 停下来（§8.7）。
//! - **幂等。** `stop` 对不在的 id 也算成功。
//! - **停要等。** `stop` 取消之后等进程组确认退出（有上限）才返回，登记才写成 `ended{stopped}`。

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use async_trait::async_trait;
use komo_kernel::durable::{ConversationId, Storage};
use komo_kernel::types::ids::{ExecutorId, SessionId};
use komo_kernel::types::refs::AttemptRef;
use komo_kernel::types::tool::CancelToken;
use komo_runtime::durable::harness::orchestration::jobs;
use komo_runtime::durable::harness::{BackgroundJob, JobError};
use komo_tools::recovery::{ChildRegistry, Liveness, ProcessProbe, SysProcessProbe};
use komo_tools::tools::detach::{DetachedWait, Detacher};
use komo_tools::tools::process::LiveChild;
use komo_tools::tools::process::{ChildOutcome, ProcessError, kill_process_group};
use tokio::time::Instant;

use super::super::DurableCore;
use super::super::assemble::StateSlot;
use super::super::hooks::state_of;
use super::super::orchestration::JobRunner;
use crate::service::state::GatewayState;

pub mod detached;
mod script;

/// 结束消息里命令输出最多留几行：不超过它全留，否则开头 [`HEAD_LINES`] 行加最新的，中间写明省了几行。
pub(crate) const MAX_EVENT_LINES: usize = 40;
pub(crate) const HEAD_LINES: usize = 10;
/// 结束消息里带 stderr 的最后几行。
pub(crate) const STDERR_TAIL_LINES: usize = 20;
/// `komo bg wait` 晚到时还拿得到的最近结果条数。
const RECENT_RESULTS: usize = 32;
/// 停机时等泵收尾的上限（`run_child` 自己 TERM → KILL 各等 5 秒）。
const SHUTDOWN_WAIT: Duration = Duration::from_secs(12);
/// 停一个作业时等它收场的上限：TERM 与 KILL 各等 5 秒，再留一点余量。
const STOP_WAIT: Duration = Duration::from_secs(12);

/// 后台作业为什么结束了。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Ending {
    /// 命令自己退出。
    Exited(Option<i32>),
    /// 到了时限，进程组已终止。
    TimedOut,
    /// 起不来、读不了输出。
    Failed(String),
    /// 操作者 `komo bg stop`：登记已经是 `ended{stopped}`（先停进程、再写登记），不再交回结束消息。
    Stopped,
    /// Gateway 停机：登记留给下一代启动时对账。
    Shutdown,
}

impl Ending {
    pub(crate) fn headline(&self) -> String {
        match self {
            Ending::Exited(Some(code)) => format!("已结束：命令退出（exit={code}）"),
            Ending::Exited(None) => "已结束：命令被信号终止".into(),
            Ending::TimedOut => "超时，进程组已终止".into(),
            Ending::Failed(reason) => format!("已停止：{reason}"),
            Ending::Stopped => "已停止".into(),
            Ending::Shutdown => "已中断：Gateway 停机".into(),
        }
    }

    /// 登记里 `ended.reason` 的词。
    pub(crate) fn reason(&self) -> &'static str {
        match self {
            Ending::Exited(_) => "exit",
            Ending::TimedOut => "timeout",
            Ending::Failed(_) => "failed",
            Ending::Stopped => "stopped",
            Ending::Shutdown => "shutdown",
        }
    }
}

#[derive(Clone)]
struct Live {
    pub cancel: CancelToken,
    /// 由外面决定的结束原因（停、停机）。先写原因再取消。
    pub ending: Arc<Mutex<Option<Ending>>>,
}

pub(crate) fn end_with(ending: &Mutex<Option<Ending>>, cancel: &CancelToken, why: Ending) {
    let mut slot = ending.lock().expect("作业的结束原因");
    if slot.is_none() {
        *slot = Some(why);
    }
    drop(slot);
    cancel.cancel();
}

/// 一次调用要用的东西（从 `GatewayState` 现取，不在构造时抓：构造时它还不存在）。
pub(crate) struct Ctx {
    pub state: Arc<GatewayState>,
    pub core: Arc<DurableCore>,
    /// `runtime/monitors/children`：每个作业一份在册（executor 位上写作业 id）。
    pub children: ChildRegistry,
}

pub struct GatewayJobRunner {
    slot: StateSlot,
    pub(crate) me: Weak<GatewayJobRunner>,
    running: Mutex<HashMap<u64, Live>>,
    /// `komo bg wait` 在等的（[`Self::hand_over`]）。锁序：先它，再 `recent`。
    waiters: Mutex<HashMap<u64, Vec<tokio::sync::oneshot::Sender<String>>>>,
    /// 最近结束的交回正文：wait 晚到时直接给。至多 [`RECENT_RESULTS`] 条。
    recent: Mutex<std::collections::VecDeque<(u64, String)>>,
    closing: AtomicBool,
    /// 上一代遗留进程的核对只做一次，而且在任何新进程起来之前（它会清掉在册文件）。
    reaped: tokio::sync::OnceCell<()>,
}

impl GatewayJobRunner {
    pub fn new(slot: StateSlot) -> Arc<Self> {
        Arc::new_cyclic(|me| Self {
            slot,
            me: me.clone(),
            running: Mutex::new(HashMap::new()),
            waiters: Mutex::new(HashMap::new()),
            recent: Mutex::new(std::collections::VecDeque::new()),
            closing: AtomicBool::new(false),
            reaped: tokio::sync::OnceCell::new(),
        })
    }

    pub(crate) fn ctx(&self) -> Result<Ctx, JobError> {
        let state = state_of(&self.slot).map_err(|e| JobError::Failed(e.to_string()))?;
        let core = Arc::clone(state.core().map_err(|e| JobError::Failed(e.to_string()))?);
        let dir = state.snapshot().paths.runtime_dir.join("monitors");
        Ok(Ctx {
            state,
            core,
            children: ChildRegistry::new(dir.join("children")),
        })
    }

    pub(crate) fn is_closing(&self) -> bool {
        self.closing.load(Ordering::SeqCst)
    }

    pub(crate) fn is_running(&self, id: u64) -> bool {
        self.running.lock().expect("作业表").contains_key(&id)
    }

    /// 结束了：交回正文先给正在 `wait` 的人。有人当场拿走就返回 `true`，调用方只登记结束、
    /// 不再交回消息。正文同时留进 `recent`，晚到的 wait 也拿得到。
    pub(crate) fn hand_over(&self, id: u64, text: &str) -> bool {
        let text = text
            .strip_suffix(detached::SYSTEM_NOTE)
            .unwrap_or(text)
            .trim_end()
            .to_owned();
        let mut waiters = self.waiters.lock().expect("等待表");
        let mut recent = self.recent.lock().expect("最近结果");
        recent.retain(|(seen, _)| *seen != id);
        recent.push_back((id, text.clone()));
        while recent.len() > RECENT_RESULTS {
            recent.pop_front();
        }
        drop(recent);
        let mut taken = false;
        for waiter in waiters.remove(&id).unwrap_or_default() {
            taken |= waiter.send(text.clone()).is_ok();
        }
        taken
    }

    /// `komo bg wait`：见 [`Detacher::wait`]。
    pub(crate) async fn wait_for(&self, id: u64, timeout: Duration) -> DetachedWait {
        let receiver = {
            let mut waiters = self.waiters.lock().expect("等待表");
            if let Some((_, text)) = self
                .recent
                .lock()
                .expect("最近结果")
                .iter()
                .find(|(seen, _)| *seen == id)
            {
                return DetachedWait::Done {
                    text: text.clone(),
                    earlier: true,
                };
            }
            if !self.is_running(id) {
                return DetachedWait::Gone;
            }
            let (sender, receiver) = tokio::sync::oneshot::channel();
            waiters.entry(id).or_default().push(sender);
            receiver
        };
        match tokio::time::timeout(timeout, receiver).await {
            Ok(Ok(text)) => DetachedWait::Done {
                text,
                earlier: false,
            },
            // 发送端没交就没了：停机或被停。
            Ok(Err(_)) => DetachedWait::Gone,
            Err(_) => {
                // 超时：接收端随这次返回被丢掉，把它留在表里的发送端清掉，
                // 否则 `hand_over` 会把结束正文交给一个没人听的 waiter，真正的消息也就不发了。
                let mut waiters = self.waiters.lock().expect("等待表");
                if let Some(senders) = waiters.get_mut(&id) {
                    senders.retain(|sender| !sender.is_closed());
                    if senders.is_empty() {
                        waiters.remove(&id);
                    }
                }
                DetachedWait::Running
            }
        }
    }

    fn supervise(
        self: Arc<Self>,
        ctx: Ctx,
        record: BackgroundJob,
        attempt: AttemptRef,
        child: Box<LiveChild>,
    ) {
        let live = Live {
            cancel: CancelToken::new(),
            ending: Arc::new(Mutex::new(None)),
        };
        self.running
            .lock()
            .expect("作业表")
            .insert(record.id, live.clone());
        if self.is_closing() {
            end_with(&live.ending, &live.cancel, Ending::Shutdown);
        }
        tokio::spawn(self.pump(ctx, record, attempt, child, live));
    }

    async fn ensure_reaped(&self, ctx: &Ctx) {
        self.reaped
            .get_or_init(|| async { reap_leftover_children(&ctx.children).await })
            .await;
    }

    /// 泵：把转后台的进程收完，结束后交回结束消息。
    async fn pump(
        self: Arc<Self>,
        ctx: Ctx,
        record: BackgroundJob,
        attempt: AttemptRef,
        child: Box<LiveChild>,
        live: Live,
    ) {
        let core = &ctx.core;
        let id = record.id;
        let title = record.title;
        let Live { cancel, ending } = live;
        let log = detached::Log::new(&ctx, &attempt, &child);
        let task = tokio::spawn(detached::capture(
            *child,
            attempt,
            cancel.clone(),
            log.path.clone(),
        ));
        let outcome = task.await;
        let decided = ending.lock().expect("作业的结束原因").clone();
        let (end, outcome) = settle(decided, outcome);
        let _ = ctx
            .children
            .forget(&ExecutorId::from_raw(id.to_string()), log.pid);
        if !matches!(end, Ending::Stopped | Ending::Shutdown) {
            let detail = end.headline();
            let text = log.message(id, &title, &end, &outcome);
            let reason = if self.hand_over(id, &text) {
                jobs::JobEnd::from(jobs::WAITED)
            } else {
                match end {
                    Ending::Exited(code) => jobs::JobEnd::Exit(code),
                    _ => end.reason().into(),
                }
            };
            if let Err(error) = core
                .harness
                .finish_job(&core.engine, id, reason, Some(&detail), text)
                .await
            {
                tracing::warn!(%error, job = id, "后台作业结束状态提交失败");
            }
        }
        self.running.lock().expect("作业表").remove(&id);
    }
}

/// conversation 属于哪个 Session（`KOMO_SESSION` 与泵的输出身份用）；没登记就是 `c{conversation}`。
pub(crate) async fn session_of(storage: &dyn Storage, conversation: ConversationId) -> SessionId {
    match storage.conversation(conversation).await {
        Ok(Some(record)) => match record.session {
            Some(session) => SessionId::from_raw(session),
            None => SessionId::from_raw(format!("c{conversation}")),
        },
        _ => SessionId::from_raw(format!("c{conversation}")),
    }
}

/// 上一代的监听进程组：还活着、而且起来的时刻对得上登记，才终止它。pid 会被复用，对不上时宁可留着
/// 一个孤儿，也不误杀别人的进程组。登记文件随后删掉。
async fn reap_leftover_children(children: &ChildRegistry) {
    let Ok(entries) = std::fs::read_dir(children.dir()) else {
        return;
    };
    let now = jiff::Timestamp::now();
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        let Some(id) = path.file_stem().and_then(|stem| stem.to_str()) else {
            continue;
        };
        let executor = ExecutorId::from_raw(id.to_string());
        for child in children.children(&executor) {
            if SysProcessProbe.probe(&child) != Liveness::Alive {
                continue;
            }
            let same = child.started_at.is_some_and(|started| {
                elapsed_secs(child.pid).is_some_and(|elapsed| {
                    let then = now - jiff::SignedDuration::from_secs(elapsed as i64);
                    (then - started).as_secs().abs() <= 10
                })
            });
            if !same {
                tracing::warn!(pid = child.pid, what = %child.what, "上一代的监听进程核对不了身份，没有终止它");
                continue;
            }
            let pgid = child.pgid.unwrap_or(child.pid);
            tracing::info!(pgid, what = %child.what, "终止上一代留下的监听进程组");
            kill_process_group(pgid, "TERM").await;
        }
        let _ = std::fs::remove_file(&path);
    }
}

#[async_trait]
impl JobRunner for GatewayJobRunner {
    /// 取消并**等进程组确认退出**（`run_child` 自己 TERM → KILL 各等 5 秒）才返回。到 [`STOP_WAIT`] 还没收场
    /// 返回 [`JobError::StillRunning`]（不无限挂住操作者），调用方据此**不**登记 `ended{stopped}`。
    async fn stop(&self, id: u64) -> Result<(), JobError> {
        if let Some(live) = self.running.lock().expect("作业表").get(&id) {
            end_with(&live.ending, &live.cancel, Ending::Stopped);
        }
        let deadline = Instant::now() + STOP_WAIT;
        while self.is_running(id) {
            if Instant::now() >= deadline {
                tracing::warn!(job = id, "停作业：等了 {STOP_WAIT:?} 进程还没收场");
                return Err(JobError::StillRunning(format!(
                    "后台作业 #{} 已经 TERM / KILL，等了 {} 秒进程还没退出，没有登记为已停",
                    komo_kernel::types::handle::short_handle(id),
                    STOP_WAIT.as_secs()
                )));
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        Ok(())
    }

    async fn boot(&self) {
        let Ok(ctx) = self.ctx() else { return };
        self.ensure_reaped(&ctx).await;
    }

    async fn shutdown(&self) {
        self.closing.store(true, Ordering::SeqCst);
        {
            let running = self.running.lock().expect("作业表");
            for live in running.values() {
                end_with(&live.ending, &live.cancel, Ending::Shutdown);
            }
        }
        let deadline = Instant::now() + SHUTDOWN_WAIT;
        while Instant::now() < deadline && !self.running.lock().expect("作业表").is_empty() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    fn detacher(&self) -> Option<Arc<dyn Detacher>> {
        self.me.upgrade().map(|runner| runner as Arc<dyn Detacher>)
    }
}

/// 作业已经结束时给 `Ending` 一个结算：外面定过的优先，否则看进程怎么收尾的。
fn settle(
    decided: Option<Ending>,
    outcome: Result<Result<ChildOutcome, ProcessError>, tokio::task::JoinError>,
) -> (Ending, ChildOutcome) {
    let (from_process, outcome) = match outcome {
        Err(error) => (
            Ending::Failed(format!("作业任务崩了：{error}")),
            ChildOutcome::default(),
        ),
        Ok(Err(error)) => (Ending::Failed(error.to_string()), ChildOutcome::default()),
        Ok(Ok(outcome)) => {
            let ending = if outcome.timed_out {
                Ending::TimedOut
            } else if outcome.cancelled {
                Ending::Stopped
            } else {
                Ending::Exited(outcome.exit_code)
            };
            (ending, outcome)
        }
    };
    (decided.unwrap_or(from_process), outcome)
}

/// `ps -o etime=` 的那一格：`[[dd-]hh:]mm:ss`，换成秒。
fn parse_etime(raw: &str) -> Option<u64> {
    let raw = raw.trim();
    let (days, clock) = match raw.split_once('-') {
        Some((days, clock)) => (days.parse::<u64>().ok()?, clock),
        None => (0, raw),
    };
    let parts: Vec<u64> = clock
        .split(':')
        .map(|part| part.parse::<u64>().ok())
        .collect::<Option<_>>()?;
    let seconds = match parts.as_slice() {
        [m, s] => m * 60 + s,
        [h, m, s] => h * 3600 + m * 60 + s,
        _ => return None,
    };
    Some(days * 86_400 + seconds)
}

/// 这个 pid 已经跑了多少秒（`ps -o etime=`；Linux 与 macOS 都有）。
fn elapsed_secs(pid: u32) -> Option<u64> {
    let output = std::process::Command::new("ps")
        .args(["-o", "etime=", "-p", &pid.to_string()])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    parse_etime(&String::from_utf8_lossy(&output.stdout))
}

impl std::fmt::Debug for GatewayJobRunner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GatewayJobRunner").finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_decided_ending_wins_over_how_the_process_went() {
        let cancelled = ChildOutcome {
            cancelled: true,
            ..ChildOutcome::default()
        };
        let (end, _) = settle(Some(Ending::Shutdown), Ok(Ok(cancelled.clone())));
        assert_eq!(end, Ending::Shutdown);
        let (end, _) = settle(None, Ok(Ok(cancelled)));
        assert_eq!(end, Ending::Stopped);
        let timed_out = ChildOutcome {
            timed_out: true,
            ..ChildOutcome::default()
        };
        let (end, _) = settle(None, Ok(Ok(timed_out)));
        assert_eq!(end, Ending::TimedOut);
        let exited = ChildOutcome {
            exit_code: Some(3),
            ..ChildOutcome::default()
        };
        let (end, _) = settle(None, Ok(Ok(exited)));
        assert_eq!(end, Ending::Exited(Some(3)));
        let (end, _) = settle(None, Ok(Err(ProcessError::Spawn("没有 sh".into()))));
        assert!(matches!(end, Ending::Failed(_)));
    }

    #[test]
    fn etime_parses_every_shape_ps_prints() {
        assert_eq!(parse_etime("  00:07"), Some(7));
        assert_eq!(parse_etime("12:34"), Some(754));
        assert_eq!(parse_etime("01:00:00"), Some(3600));
        assert_eq!(parse_etime("2-00:00:01"), Some(172_801));
        assert_eq!(parse_etime("garbage"), None);
    }

    #[test]
    fn every_ending_has_a_registry_reason() {
        for (ending, reason) in [
            (Ending::Exited(Some(0)), "exit"),
            (Ending::TimedOut, "timeout"),
            (Ending::Failed("x".into()), "failed"),
            (Ending::Stopped, "stopped"),
            (Ending::Shutdown, "shutdown"),
        ] {
            assert_eq!(ending.reason(), reason);
        }
    }
}
