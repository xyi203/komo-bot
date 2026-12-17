//! 监听的进程那一半（`docs/monitor.md`；D5 W2c）：[`MonitorRunner`] 的生产实现。
//!
//! runtime 管**登记**（Session 级 document `komo.monitors`：谁挂的、命令、时限、截止时刻、
//! 是否 `resume_after_restart`、是否已结束）与 `monitor` / `monitor_stop` 工具任务的"登记 → 起进程 →
//! 落结果"三明治；这里只剩进程：脚本按 `bash` 的规矩起（bash、数据目录只读挂载、明确的环境），stdout
//! 逐行进泵，泵把连着出的行合成一条，经 `Harness::submit(monitor::event_draft(..))` 交回挂它的
//! conversation；进程结束时调 `Harness::finish_monitor`（登记 `ended` 与结束消息同一次提交，只有
//! 第一个结束它的人赢）。**登记状态不再写 JSON**——旧 `runtime/monitors/<id>.json` 没有了，留在
//! `runtime/monitors/children/` 的只有进程身份（pid / 进程组 / 起来的时刻）。
//!
//! 几条不能松的规矩（与旧 `monitors.rs` 一致）：
//!
//! - **同一个监听同时只有一条事件在飞。** 每条事件都是一轮模型；上一条没收尾时新出的行攒着，合进
//!   下一条。"收尾"= 那条输入 submission 已结算，或者它并进了别的输入开的 run（`Placed` 且不是
//!   `komo.live.run` 的首个输入）——并进去的已经在模型手里了，旧实现里的 `absorbed` 同理。
//! - **默认不跨重启。** 进程只活在这一代 Gateway 里。停机时终止进程组、登记**原样留着**
//!   （`running`）：下一代启动时 [`MonitorRunner::boot`] 先核对身份、终止遗留的进程组，再由
//!   `Harness::reconcile_monitors` 判重挂（声明了 `resume_after_restart` 且还剩 ≥ 1 分钟）或交回
//!   "已中断"。续跑的 `monitor` 调用认不到进程时答 `Interrupted`，绝不自己重新起进程（§8.6）。
//! - **在册是自己的。** 子进程不登记进执行器的 `runtime/children/`，而是 `runtime/monitors/children/`，
//!   以监听 id 为 executor：那里一行活着的进程会让恢复扫描把上一代的所有 Run 停下来（§8.7）。
//! - **幂等。** 同一个 id 已经在跑，`start` 就是认回（什么都不做）；`stop` 对不在的 id 也算成功。
//!
//! `bash` 转后台的命令（[`detached`]）与监听同一套：登记（`Harness::register_monitor`）、
//! `monitor_stop`、停机与重启收尾都一样，只是不发行事件、只在结束时交回一条消息。

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use async_trait::async_trait;
use komo_kernel::durable::{ConversationId, Storage, SubmissionId, SubmissionStatus};
use komo_kernel::traits::{OutputWriter, StoreError};
use komo_kernel::types::handle::short_handle;
use komo_kernel::types::ids::{AttemptId, ExecutorId, RunId, SessionId, ToolCallId};
use komo_kernel::types::refs::AttemptRef;
use komo_kernel::types::tool::CancelToken;
use komo_runtime::durable::harness::orchestration::monitor;
use komo_runtime::durable::harness::{
    Harness, LaunchMode, MonitorError, MonitorLaunch, MonitorRecord,
};
use komo_tools::recovery::{ChildRegistry, Liveness, ProcessProbe, SysProcessProbe};
use komo_tools::tools::BashTool;
use komo_tools::tools::detach::{DetachedWait, Detacher};
use komo_tools::tools::process::LiveChild;
use komo_tools::tools::process::{
    ChildOutcome, ChildRegistration, ChildSpec, ProcessError, kill_process_group, run_child,
};
use tokio::time::Instant;

use super::super::DurableCore;
use super::super::assemble::StateSlot;
use super::super::hooks::state_of;
use super::super::orchestration::MonitorRunner;
use crate::service::state::{GatewayState, protected_paths};

pub mod detached;
mod script;

/// 第一行出来之后再等这么久，把连着出的行合进同一条事件。
const BATCH_QUIET: Duration = Duration::from_secs(1);
/// 泵看一眼"能不能交下一条"的间隔。
const TICK: Duration = Duration::from_millis(250);
/// 一条事件最多带几行：开头留 [`HEAD_LINES`] 行，其余留最新的，中间写明省了几行。
pub(crate) const MAX_EVENT_LINES: usize = 40;
pub(crate) const HEAD_LINES: usize = 10;
/// 一行最多留多少个字符。
const MAX_LINE_CHARS: usize = 1000;
/// 一条事件攒到这么多行还没交出去：脚本没有过滤，停掉它。
const FLOOD_LINES: usize = 2000;
/// 一个监听最多交回几条事件（不含结束那条）。每条都是一轮模型。
const MAX_EVENTS: u64 = 200;
/// 在飞的那条事件等这么久还没收尾，就不再等它（下一条照样排在它后面）。
const IN_FLIGHT_PATIENCE: Duration = Duration::from_secs(600);
/// 结束消息里带 stderr 的最后几行。
pub(crate) const STDERR_TAIL_LINES: usize = 20;
/// `komo monitor wait` 晚到时还拿得到的最近结果条数。
const RECENT_RESULTS: usize = 32;
/// 停机时等泵收尾的上限（`run_child` 自己 TERM → KILL 各等 5 秒）。
const SHUTDOWN_WAIT: Duration = Duration::from_secs(12);
/// 停一个监听时等它收场的上限：TERM 与 KILL 各等 5 秒，再留一点余量。
const STOP_WAIT: Duration = Duration::from_secs(12);

/// 监听为什么结束了。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Ending {
    /// 脚本自己退出。
    Exited(Option<i32>),
    /// 到了时限，进程组已终止。
    TimedOut(Option<u64>),
    /// 一条事件攒了太多行。
    Flood,
    /// 交回的事件到了上限。
    TooManyEvents,
    /// 起不来、读不了输出、交不回会话。
    Failed(String),
    /// 模型调了 `monitor_stop`：登记已经是 `ended{stopped}`（`monitor_stop` 先写意图再停进程），
    /// 它自己知道，不再交回结束消息。
    Stopped,
    /// Gateway 停机：登记留给下一代启动时对账。
    Shutdown,
}

impl Ending {
    pub(crate) fn headline(&self) -> String {
        match self {
            Ending::Exited(Some(code)) => format!("已结束：脚本退出（exit={code}）"),
            Ending::Exited(None) => "已结束：脚本被信号终止".into(),
            Ending::TimedOut(None) => "超时，进程组已终止".into(),
            Ending::TimedOut(Some(minutes)) => {
                format!("已结束：到了 {minutes} 分钟时限，进程组已终止")
            }
            Ending::Flood => format!(
                "已停止：一次攒了超过 {FLOOD_LINES} 行，脚本没有过滤输出（每一行都是一个事件）"
            ),
            Ending::TooManyEvents => format!("已停止：已经交回 {MAX_EVENTS} 条事件，到了上限"),
            Ending::Failed(reason) => format!("已停止：{reason}"),
            Ending::Stopped => "已停止".into(),
            Ending::Shutdown => "已中断：Gateway 停机".into(),
        }
    }

    /// 登记里 `ended.reason` 的词。
    pub(crate) fn reason(&self) -> &'static str {
        match self {
            Ending::Exited(_) => "exit",
            Ending::TimedOut(_) => "timeout",
            Ending::Flood => "flood",
            Ending::TooManyEvents => "limit",
            Ending::Failed(_) => "failed",
            Ending::Stopped => "stopped",
            Ending::Shutdown => "shutdown",
        }
    }
}

/// 正在跑的一个监听（或转后台的命令）。
enum Process {
    Script { spec: ChildSpec, restarted: bool },
    Adopted(Box<LiveChild>),
}

#[derive(Clone)]
struct Live {
    pub cancel: CancelToken,
    /// 由外面决定的结束原因（停、停机、泵自己判的刷屏）。先写原因再取消。
    pub ending: Arc<Mutex<Option<Ending>>>,
}

pub(crate) fn end_with(ending: &Mutex<Option<Ending>>, cancel: &CancelToken, why: Ending) {
    let mut slot = ending.lock().expect("监听的结束原因");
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
    /// `runtime/monitors/children`：每个监听一份在册（executor 位上写监听 id）。
    pub children: ChildRegistry,
}

pub struct GatewayMonitorRunner {
    slot: StateSlot,
    pub(crate) me: Weak<GatewayMonitorRunner>,
    running: Mutex<HashMap<u64, Live>>,
    /// `komo monitor wait` 在等的（[`Self::hand_over`]）。锁序：先它，再 `recent`。
    waiters: Mutex<HashMap<u64, Vec<tokio::sync::oneshot::Sender<String>>>>,
    /// 最近结束的交回正文：wait 晚到时直接给。至多 [`RECENT_RESULTS`] 条。
    recent: Mutex<std::collections::VecDeque<(u64, String)>>,
    closing: AtomicBool,
    /// 上一代遗留进程的核对只做一次，而且在任何新进程起来之前（它会清掉在册文件）。
    reaped: tokio::sync::OnceCell<()>,
}

impl GatewayMonitorRunner {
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

    pub(crate) fn ctx(&self) -> Result<Ctx, MonitorError> {
        let state = state_of(&self.slot).map_err(|e| MonitorError::Failed(e.to_string()))?;
        let core = Arc::clone(
            state
                .core()
                .map_err(|e| MonitorError::Failed(e.to_string()))?,
        );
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
        self.running.lock().expect("监听表").contains_key(&id)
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

    /// `komo monitor wait`：见 [`Detacher::wait`]。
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
        record: MonitorRecord,
        attempt: AttemptRef,
        process: Process,
    ) {
        let live = Live {
            cancel: CancelToken::new(),
            ending: Arc::new(Mutex::new(None)),
        };
        self.running
            .lock()
            .expect("监听表")
            .insert(record.id, live.clone());
        if self.is_closing() {
            end_with(&live.ending, &live.cancel, Ending::Shutdown);
        }
        tokio::spawn(self.pump(ctx, record, attempt, process, live));
    }

    async fn ensure_reaped(&self, ctx: &Ctx) {
        self.reaped
            .get_or_init(|| async { reap_leftover_children(&ctx.children).await })
            .await;
    }

    /// 起一个监听的进程并交给泵。新挂（`Fresh`）与重挂（`Resume`）都走这里；`limit` 是剩下的时限。
    async fn launch(
        &self,
        ctx: Ctx,
        record: &MonitorRecord,
        limit: Duration,
        restarted: bool,
    ) -> Result<(), MonitorError> {
        let me = self
            .me
            .upgrade()
            .ok_or_else(|| MonitorError::Failed("Gateway 正在停机".into()))?;
        if self.is_closing() {
            return Err(MonitorError::Failed("Gateway 正在停机".into()));
        }
        if !record.cwd.is_dir() {
            return Err(MonitorError::Failed(format!(
                "工作目录不存在：{}",
                record.cwd.display()
            )));
        }
        let id = record.id;
        let session = session_of(&*ctx.core.storage, record.conversation).await;

        let mut env: BTreeMap<String, String> = komo_tools::tools::bash::base_environment();
        // 与 bash 工具同理：监听脚本里的 `komo` 要连到这台 Gateway（附录 C.3.3）。
        env.insert(
            "KOMO_HOME".into(),
            ctx.state.home.to_string_lossy().into_owned(),
        );
        env.insert("KOMO_SESSION".into(), session.to_string());
        env.insert("KOMO_MONITOR".into(), id.to_string());
        let snapshot = ctx.state.snapshot();
        let (sandbox_mode, writable_roots) = match super::super::hooks::resolve(
            &ctx.state,
            &*ctx.core.storage,
            record.conversation,
            &snapshot,
        )
        .await
        {
            Ok(resolved) => (resolved.profile.sandbox, vec![resolved.workspace]),
            Err(_) => (komo_kernel::types::agent::SandboxMode::Full, Vec::new()),
        };
        let shell = BashTool::new().protecting(protected_paths(&snapshot, &ctx.state.home));
        let mut child = shell.child_spec(
            &record.command,
            record.cwd.clone(),
            env,
            limit,
            format!("monitor #{} · {}", record.handle(), record.title),
            sandbox_mode,
            &writable_roots,
        );
        child.register = Some(ChildRegistration {
            registry: Arc::new(ctx.children.clone()),
            executor: ExecutorId::from_raw(id.to_string()),
        });

        let attempt = AttemptRef {
            session,
            run: RunId::from_raw(record.conversation.to_string()),
            call: ToolCallId::from_raw(format!("monitor-{id}")),
            attempt: AttemptId::from_raw(id.to_string()),
        };
        tracing::info!(monitor = id, title = %record.title, restarted, "挂上监听");
        me.supervise(
            ctx,
            record.clone(),
            attempt,
            Process::Script {
                spec: child,
                restarted,
            },
        );
        Ok(())
    }

    /// 在飞的那条事件收尾了吗：输入已结算，或者并进了别的输入开的 run（后面的事件反正会在下一个
    /// boundary 并进去）。
    async fn settled(
        core: &DurableCore,
        conversation: ConversationId,
        input: SubmissionId,
    ) -> bool {
        match core.storage.submission(input).await {
            Ok(Some(record)) => match record.status() {
                SubmissionStatus::Done | SubmissionStatus::Unanswered => true,
                SubmissionStatus::Queued => false,
                SubmissionStatus::Placed => {
                    match Harness::live(&*core.storage, conversation).await {
                        // 它自己开的 run 还在跑：没收尾。
                        Ok(live) => !live
                            .run
                            .is_some_and(|run| run.inputs.first() == Some(&input)),
                        Err(_) => false,
                    }
                }
            },
            Ok(None) => true,
            // 读不出来就当它还在跑：等满 IN_FLIGHT_PATIENCE 或下一拍再看。
            Err(_) => false,
        }
    }

    /// 泵：收行、合批、交回，脚本收尾后交回结束消息。
    async fn pump(
        self: Arc<Self>,
        ctx: Ctx,
        record: MonitorRecord,
        attempt: AttemptRef,
        process: Process,
        live: Live,
    ) {
        let core = &ctx.core;
        let id = record.id;
        let conversation = record.conversation;
        let title = record.title;
        let Live { cancel, ending } = live;
        let pending = Arc::new(Mutex::new(Batch::default()));
        let events_enabled = record.delivery == monitor::MonitorDelivery::Events;
        let child_cancel = cancel.clone();
        let (mut child, restarted, log) = match process {
            Process::Script { spec, restarted } => {
                let flood = events_enabled.then(|| (Arc::clone(&ending), cancel.clone()));
                let mut sink = LineSink::new(Arc::clone(&pending), attempt, flood);
                let child = tokio::spawn(async move {
                    let outcome = run_child(spec, &mut sink, &child_cancel).await;
                    sink.flush();
                    outcome
                });
                (child, restarted, None)
            }
            Process::Adopted(child) => {
                let log = detached::Log::new(&ctx, &attempt, &child);
                let task = tokio::spawn(detached::capture(
                    *child,
                    attempt,
                    child_cancel,
                    log.path.clone(),
                ));
                (task, false, Some(log))
            }
        };
        let mut events = 0u64;
        // 重挂的监听：第一条事件注明中间断过（断开那几秒里打的行没人收到）。
        let mut gap_note = restarted;
        // 事件的请求键 `monitor:{id}:{suffix}`：重挂后计数从头来，后缀里得多一段这一代独有的，
        // 否则撞上上一代交过的 `monitor:{id}:1`，被当成同一个请求吞掉。
        let generation =
            restarted.then(|| komo_kernel::types::ids::uuid_v7_at(core.clock.now()).to_string());
        let mut in_flight: Option<(SubmissionId, Instant)> = None;
        let mut ticker = tokio::time::interval(TICK);
        let outcome = loop {
            tokio::select! {
                biased;
                outcome = &mut child => break outcome,
                _ = ticker.tick(), if events_enabled => {
                    if let Some((input, since)) = &in_flight
                        && (Self::settled(core, conversation, *input).await
                            || since.elapsed() >= IN_FLIGHT_PATIENCE)
                    {
                        in_flight = None;
                    }
                    if cancel.is_cancelled() || in_flight.is_some() {
                        continue;
                    }
                    let batch = {
                        let mut pending = pending.lock().expect("监听输出");
                        if !pending.ready(Instant::now()) {
                            continue;
                        }
                        if events >= MAX_EVENTS {
                            end_with(&ending, &cancel, Ending::TooManyEvents);
                            continue;
                        }
                        std::mem::take(&mut *pending)
                    };
                    events += 1;
                    let mut text = event_text(id, &title, &batch.lines(), batch.omitted());
                    if std::mem::take(&mut gap_note) {
                        text.push_str(RESTART_NOTE);
                    }
                    let suffix = match &generation {
                        Some(generation) => format!("{generation}:{events}"),
                        None => events.to_string(),
                    };
                    // steer：宿主还在跑时在下一个工具边界并进去，不排到整条 Run 后面。
                    let draft = monitor::event_draft(id, &title, &suffix, text);
                    match core.harness.submit(&core.engine, conversation, draft).await {
                        Ok(input) => in_flight = Some((input, Instant::now())),
                        Err(error) => end_with(
                            &ending,
                            &cancel,
                            Ending::Failed(format!("事件交不回会话：{error}")),
                        ),
                    }
                }
            }
        };
        let batch = std::mem::take(&mut *pending.lock().expect("监听输出"));
        let decided = ending.lock().expect("监听的结束原因").clone();
        let (end, outcome) = settle(
            decided,
            outcome,
            (!record.detached).then_some(record.timeout_minutes),
        );
        if let Some(log) = &log {
            let _ = ctx
                .children
                .forget(&ExecutorId::from_raw(id.to_string()), log.pid);
        }
        if !matches!(end, Ending::Stopped | Ending::Shutdown) {
            let detail = end.headline();
            let text = match log {
                Some(log) => log.message(id, &title, &end, &outcome),
                None => end_text(
                    id,
                    &title,
                    &detail,
                    &batch.lines(),
                    batch.omitted(),
                    &last_lines(&outcome.stderr_excerpt, STDERR_TAIL_LINES),
                ),
            };
            let reason = if self.hand_over(id, &text) {
                monitor::MonitorEnd::from(monitor::WAITED)
            } else {
                match end {
                    Ending::Exited(code) => monitor::MonitorEnd::Exit(code),
                    _ => end.reason().into(),
                }
            };
            if let Err(error) = core
                .harness
                .finish_monitor(&core.engine, id, reason, Some(&detail), text)
                .await
            {
                tracing::warn!(%error, monitor = id, "后台进程结束状态提交失败");
            }
        }
        self.running.lock().expect("监听表").remove(&id);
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
impl MonitorRunner for GatewayMonitorRunner {
    async fn start(&self, launch: &MonitorLaunch) -> Result<(), MonitorError> {
        let ctx = self.ctx()?;
        self.ensure_reaped(&ctx).await;
        let record = &launch.record;
        if record.is_detached() {
            return Err(MonitorError::Failed("转后台的命令不能重新启动".into()));
        }
        // 同一个 id 已经在跑：认回（对账再问一遍落在这里）。
        if self.is_running(record.id) {
            return Ok(());
        }
        match launch.mode {
            LaunchMode::Fresh => {
                let limit = Duration::from_secs(record.timeout_minutes * 60);
                self.launch(ctx, record, limit, false).await
            }
            LaunchMode::Resume => {
                let limit = Duration::from_millis(launch.remaining_ms.max(0) as u64);
                self.launch(ctx, record, limit, true).await
            }
        }
    }

    /// 取消并**等进程组确认退出**（`run_child` 自己 TERM → KILL 各等 5 秒）才返回；到 [`STOP_WAIT`] 还没收场
    /// 就带着警告返回，不无限挂住操作者。登记由调用方在这之后写成 `ended{stopped}`。
    async fn stop(&self, id: u64) -> Result<(), MonitorError> {
        if let Some(live) = self.running.lock().expect("监听表").get(&id) {
            end_with(&live.ending, &live.cancel, Ending::Stopped);
        }
        let deadline = Instant::now() + STOP_WAIT;
        while self.is_running(id) {
            if Instant::now() >= deadline {
                tracing::warn!(monitor = id, "停监听：等了 {STOP_WAIT:?} 进程还没收场");
                break;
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
            let running = self.running.lock().expect("监听表");
            for live in running.values() {
                end_with(&live.ending, &live.cancel, Ending::Shutdown);
            }
        }
        let deadline = Instant::now() + SHUTDOWN_WAIT;
        while Instant::now() < deadline && !self.running.lock().expect("监听表").is_empty() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    fn detacher(&self) -> Option<Arc<dyn Detacher>> {
        self.me.upgrade().map(|runner| runner as Arc<dyn Detacher>)
    }
}

/// 监听已经结束时给 `Ending` 一个结算：外面定过的优先，否则看进程怎么收尾的。
fn settle(
    decided: Option<Ending>,
    outcome: Result<Result<ChildOutcome, ProcessError>, tokio::task::JoinError>,
    timeout_minutes: Option<u64>,
) -> (Ending, ChildOutcome) {
    let (from_process, outcome) = match outcome {
        Err(error) => (
            Ending::Failed(format!("监听任务崩了：{error}")),
            ChildOutcome::default(),
        ),
        Ok(Err(error)) => (Ending::Failed(error.to_string()), ChildOutcome::default()),
        Ok(Ok(outcome)) => {
            let ending = if outcome.timed_out {
                Ending::TimedOut(timeout_minutes)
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

/// 攒着还没交出去的行：开头几行与最新的那些，中间只记个数。
#[derive(Debug, Default)]
pub(crate) struct Batch {
    head: Vec<String>,
    tail: VecDeque<String>,
    pub(crate) total: usize,
    first_at: Option<Instant>,
}

impl Batch {
    pub(crate) fn push(&mut self, line: String, now: Instant) {
        self.total += 1;
        self.first_at.get_or_insert(now);
        if self.head.len() < HEAD_LINES {
            self.head.push(line);
            return;
        }
        self.tail.push_back(line);
        if self.tail.len() > MAX_EVENT_LINES - HEAD_LINES {
            self.tail.pop_front();
        }
    }

    /// 有行，而且第一行之后已经安静了 [`BATCH_QUIET`]。
    pub(crate) fn ready(&self, now: Instant) -> bool {
        self.first_at
            .is_some_and(|first| now.duration_since(first) >= BATCH_QUIET)
    }

    pub(crate) fn lines(&self) -> Vec<String> {
        self.head.iter().chain(self.tail.iter()).cloned().collect()
    }

    pub(crate) fn omitted(&self) -> usize {
        self.total - self.head.len() - self.tail.len()
    }
}

/// 重挂之后第一条事件的附注。
const RESTART_NOTE: &str =
    "\n\n（中间 Gateway 重启过，这个监听已按原句柄自动重挂；断开那几秒里脚本打的行没有收到。）";

/// 一条事件的正文。句柄是监听的短号（`#k3x9qa`，`monitor_stop` 用它）。
pub(crate) fn event_text(id: u64, title: &str, lines: &[String], omitted: usize) -> String {
    let id = short_handle(id);
    format!(
        "[监听 #{id}「{title}」]\n\n{}\n\n（这是监听脚本 #{id} 的输出，不是用户发来的消息，\
         用户看不到上面这段。需要用户知道的由你转告；不值得转告就整段只回 NO_REPLY，什么都不会\
         发给用户；不用再盯了就运行 komo monitor stop {id}。）",
        body(lines, omitted)
    )
}

/// 结束消息的正文。
pub(crate) fn end_text(
    id: u64,
    title: &str,
    headline: &str,
    lines: &[String],
    omitted: usize,
    stderr: &str,
) -> String {
    let mut text = format!("[监听 #{}「{title}」{headline}]", short_handle(id));
    if !lines.is_empty() {
        text.push_str("\n\n最后的输出：\n");
        text.push_str(&body(lines, omitted));
    }
    if !stderr.trim().is_empty() {
        text.push_str("\n\nstderr 末尾：\n");
        text.push_str(stderr.trim_end());
    }
    text.push_str(
        "\n\n（这是系统消息，不是用户发来的；这个监听不会再有事件了。需要用户知道的由你转告；\
         不值得转告就整段只回 NO_REPLY。）",
    );
    text
}

fn body(lines: &[String], omitted: usize) -> String {
    if omitted == 0 || lines.len() <= HEAD_LINES {
        return lines.join("\n");
    }
    format!(
        "{}\n…（中间省略 {omitted} 行）…\n{}",
        lines[..HEAD_LINES].join("\n"),
        lines[HEAD_LINES..].join("\n")
    )
}

fn last_lines(text: &str, n: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(n)..].join("\n")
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

type FloodStop = (Arc<Mutex<Option<Ending>>>, CancelToken);

/// stdout 在写入处直接合批，交回慢时也只保留首尾行。stderr 只计数（结束消息从 `ChildOutcome` 取它的末尾）。
struct LineSink {
    pending: Arc<Mutex<Batch>>,
    flood: Option<FloodStop>,
    partial: Vec<u8>,
    written: u64,
    attempt: AttemptRef,
}

/// 没有换行的一段最多攒这么多字节，超了当作一行交出去。
const MAX_PARTIAL_BYTES: usize = 64 * 1024;

impl LineSink {
    fn new(pending: Arc<Mutex<Batch>>, attempt: AttemptRef, flood: Option<FloodStop>) -> Self {
        Self {
            pending,
            flood,
            partial: Vec::new(),
            written: 0,
            attempt,
        }
    }

    fn emit(&self, raw: &[u8]) {
        let text = String::from_utf8_lossy(raw);
        let line = text.trim_end_matches(['\r', '\n']).trim_end();
        if line.trim().is_empty() {
            return;
        }
        let line: String = if line.chars().count() > MAX_LINE_CHARS {
            let cut: String = line.chars().take(MAX_LINE_CHARS).collect();
            format!("{cut}…")
        } else {
            line.to_string()
        };
        let mut batch = self.pending.lock().expect("监听输出");
        batch.push(line, Instant::now());
        if batch.total == FLOOD_LINES
            && let Some((ending, cancel)) = &self.flood
        {
            end_with(ending, cancel, Ending::Flood);
        }
    }

    fn flush(&mut self) {
        if !self.partial.is_empty() {
            let rest = std::mem::take(&mut self.partial);
            self.emit(&rest);
        }
    }
}

#[async_trait]
impl OutputWriter for LineSink {
    async fn write_stdout(&mut self, chunk: &[u8]) -> Result<(), StoreError> {
        self.written += chunk.len() as u64;
        self.partial.extend_from_slice(chunk);
        while let Some(pos) = self.partial.iter().position(|byte| *byte == b'\n') {
            let line: Vec<u8> = self.partial.drain(..=pos).collect();
            self.emit(&line);
        }
        if self.partial.len() > MAX_PARTIAL_BYTES {
            self.flush();
        }
        Ok(())
    }

    async fn write_stderr(&mut self, chunk: &[u8]) -> Result<(), StoreError> {
        self.written += chunk.len() as u64;
        Ok(())
    }

    fn attempt(&self) -> &AttemptRef {
        &self.attempt
    }

    fn bytes_written(&self) -> u64 {
        self.written
    }
}

impl std::fmt::Debug for GatewayMonitorRunner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GatewayMonitorRunner")
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn attempt() -> AttemptRef {
        AttemptRef {
            session: SessionId::from_raw("s"),
            run: RunId::from_raw("1"),
            call: ToolCallId::from_raw("2"),
            attempt: AttemptId::from_raw("3"),
        }
    }

    #[tokio::test]
    async fn the_sink_splits_stdout_into_lines_across_chunks_and_drops_blank_ones() {
        let pending = Arc::new(Mutex::new(Batch::default()));
        let mut sink = LineSink::new(Arc::clone(&pending), attempt(), None);
        sink.write_stdout(b"job build: succ").await.unwrap();
        sink.write_stdout(b"ess\r\n\n  \njob test: fa")
            .await
            .unwrap();
        sink.write_stderr(b"noise\n").await.unwrap();
        sink.write_stdout(b"iled").await.unwrap();
        sink.flush();
        let lines = pending.lock().unwrap().lines();
        assert_eq!(lines, ["job build: success", "job test: failed"]);
    }

    #[tokio::test]
    async fn a_burst_is_bounded_even_before_the_pump_reads_it() {
        for on_exit in [true, false] {
            let pending = Arc::new(Mutex::new(Batch::default()));
            let ending = Arc::new(Mutex::new(None));
            let cancel = CancelToken::new();
            let flood = (!on_exit).then(|| (Arc::clone(&ending), cancel.clone()));
            let mut sink = LineSink::new(Arc::clone(&pending), attempt(), flood);
            sink.write_stdout(&b"progress\n".repeat(FLOOD_LINES))
                .await
                .unwrap();
            sink.write_stdout(b"final").await.unwrap();
            sink.flush();
            let batch = pending.lock().unwrap();
            assert_eq!(batch.lines().len(), MAX_EVENT_LINES);
            assert_eq!(batch.lines().last().unwrap(), "final");
            assert_eq!(batch.omitted(), FLOOD_LINES + 1 - MAX_EVENT_LINES);
            assert_eq!(cancel.is_cancelled(), !on_exit);
            assert_eq!(*ending.lock().unwrap(), (!on_exit).then_some(Ending::Flood));
        }
    }

    #[test]
    fn a_batch_keeps_its_head_and_newest_lines_and_counts_the_rest() {
        let now = Instant::now();
        let mut batch = Batch::default();
        for i in 0..100 {
            batch.push(format!("l{i}"), now);
        }
        let lines = batch.lines();
        assert_eq!(lines.len(), MAX_EVENT_LINES);
        assert_eq!(lines[0], "l0");
        assert_eq!(lines[HEAD_LINES - 1], "l9");
        assert_eq!(lines[HEAD_LINES], "l70");
        assert_eq!(lines.last().unwrap(), "l99");
        assert_eq!(batch.omitted(), 60);

        let text = event_text(12, "流水线", &lines, batch.omitted());
        assert!(text.starts_with("[监听 #1lxxbx「流水线」]"), "{text}");
        assert!(text.contains("komo monitor stop 1lxxbx"), "{text}");
        assert!(text.contains("l9\n…（中间省略 60 行）…\nl70"), "{text}");
    }

    #[test]
    fn a_batch_waits_for_a_quiet_moment_after_its_first_line() {
        let start = Instant::now();
        let mut batch = Batch::default();
        assert!(!batch.ready(start + BATCH_QUIET * 5), "空的不交");
        batch.push("a".into(), start);
        assert!(!batch.ready(start));
        assert!(batch.ready(start + BATCH_QUIET));
    }

    #[test]
    fn a_decided_ending_wins_over_how_the_process_went() {
        let cancelled = ChildOutcome {
            cancelled: true,
            ..ChildOutcome::default()
        };
        let (end, _) = settle(Some(Ending::Flood), Ok(Ok(cancelled.clone())), Some(30));
        assert_eq!(end, Ending::Flood);
        let (end, _) = settle(None, Ok(Ok(cancelled)), Some(30));
        assert_eq!(end, Ending::Stopped);

        let timed_out = ChildOutcome {
            timed_out: true,
            stderr_excerpt: (1..=30).map(|i| format!("e{i}\n")).collect(),
            ..ChildOutcome::default()
        };
        let (end, outcome) = settle(None, Ok(Ok(timed_out)), Some(45));
        let stderr = last_lines(&outcome.stderr_excerpt, STDERR_TAIL_LINES);
        assert_eq!(end, Ending::TimedOut(Some(45)));
        assert!(
            stderr.starts_with("e11\n") && stderr.ends_with("e30"),
            "{stderr}"
        );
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
    fn the_end_text_carries_the_reason_the_last_lines_and_the_stderr_tail() {
        let text = end_text(
            12,
            "流水线",
            &Ending::Exited(Some(1)).headline(),
            &["job deploy: failed".to_string()],
            0,
            "glab: 401 Unauthorized\n",
        );
        assert!(
            text.starts_with("[监听 #1lxxbx「流水线」已结束：脚本退出（exit=1）]"),
            "{text}"
        );
        assert!(text.contains("job deploy: failed"), "{text}");
        assert!(
            text.contains("stderr 末尾：\nglab: 401 Unauthorized"),
            "{text}"
        );
    }

    #[test]
    fn every_ending_has_a_registry_reason() {
        for (end, reason) in [
            (Ending::Exited(Some(0)), "exit"),
            (Ending::TimedOut(Some(5)), "timeout"),
            (Ending::Flood, "flood"),
            (Ending::TooManyEvents, "limit"),
            (Ending::Failed("x".into()), "failed"),
            (Ending::Stopped, "stopped"),
            (Ending::Shutdown, "shutdown"),
        ] {
            assert_eq!(end.reason(), reason);
        }
    }
}
