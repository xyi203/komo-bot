//! 到点让出、转到后台的 codemode 脚本（`docs/codemode.md` §5）在 Gateway 这边：和转后台的 `bash`
//! 命令同一套登记（`komo.monitors`，`detached` 与 `script` 都为真，`id` 取那次 codemode 调用的
//! 工具任务 ID），所以 `komo monitor stop`、停机、重启对账、`komo monitor wait` 都认它。
//!
//! - 脚本的 JS 与在跑的子调用由 runtime 那边的 future（[`DetachedScript::run`]）接着跑，这里只等它
//!   交回正文；
//! - 停（`monitor stop`）：登记已经写成 `ended{stopped}`，这里调 `stop` 让脚本收场，不再交回；
//! - 停机：同样 `stop`，登记留着 `running` 给下一代；
//! - 重启对账：JS 没法续跑，交回已执行的子调用清单（[`codemode::interrupted_after_yield`]）。

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::future::BoxFuture;
use komo_kernel::durable::{ConversationId, TaskId};
use komo_kernel::types::handle::short_handle;
use komo_kernel::types::refs::AttemptRef;
use komo_kernel::types::tool::CancelToken;
use komo_runtime::durable::harness::codemode;
use komo_runtime::durable::harness::orchestration::monitor;
use komo_runtime::durable::harness::{MonitorRecord, MonitorState};
use komo_tools::tools::detach::{Detached, DetachedScript};

use super::detached::{SYSTEM_NOTE, duration};
use super::{Ctx, DurableCore, Ending, GatewayMonitorRunner, Live, end_with};

/// `CancelToken` 只是个旗子：每隔这么久看一眼有没有被停。
const TICK: Duration = Duration::from_millis(200);

impl GatewayMonitorRunner {
    pub(super) async fn adopt_script_inner(
        &self,
        script: DetachedScript,
    ) -> Result<Detached, String> {
        let DetachedScript {
            attempt,
            title,
            cwd,
            run,
            stop,
        } = script;
        let (ctx, record) = match self.register_script(&attempt, &title, cwd).await {
            Ok(registered) => registered,
            Err(message) => {
                stop();
                return Err(message);
            }
        };
        let handle = Detached {
            id: record.id.to_string(),
            short_id: short_handle(record.id),
        };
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
        let me = self.me.upgrade().expect("刚用过 self");
        tokio::spawn(me.drive_script(ctx, record, run, stop, live));
        Ok(handle)
    }

    async fn register_script(
        &self,
        attempt: &AttemptRef,
        title: &str,
        cwd: std::path::PathBuf,
    ) -> Result<(Ctx, MonitorRecord), String> {
        if self.is_closing() {
            return Err("Gateway 正在停机".into());
        }
        let ctx = self.ctx().map_err(|error| error.to_string())?;
        let parse = |raw: &str, what: &str| {
            raw.parse::<u64>()
                .map_err(|_| format!("转后台的调用身份不是 Durable 的（{what} = {raw}）"))
        };
        let conversation = ConversationId::new(parse(attempt.run.as_str(), "conversation")?);
        let id = parse(attempt.call.as_str(), "工具任务")?;
        let now = ctx.core.engine.line().now_ms();
        let record = MonitorRecord {
            id,
            conversation,
            title: title.to_owned(),
            command: "codemode".into(),
            cwd,
            timeout_minutes: 0,
            resume_after_restart: false,
            detached: true,
            script: true,
            delivery: monitor::MonitorDelivery::Exit,
            started_at: now,
            deadline: now,
            state: MonitorState::Running,
        };
        ctx.core
            .harness
            .register_monitor(&ctx.core.engine, record.clone())
            .await
            .map_err(|error| format!("登记写不进去：{error}"))?;
        Ok((ctx, record))
    }

    async fn drive_script(
        self: Arc<Self>,
        ctx: Ctx,
        record: MonitorRecord,
        mut run: BoxFuture<'static, String>,
        stop: Arc<dyn Fn() + Send + Sync>,
        live: Live,
    ) {
        let started = Instant::now();
        let body = loop {
            tokio::select! {
                body = &mut run => break body,
                _ = tokio::time::sleep(TICK) => {
                    if live.cancel.is_cancelled() {
                        stop();
                        // 停机：不等脚本收场。收场会退役子调用记录，下一代对账就列不出已执行的子调用了；
                        // 登记留着 running，交给下一代。
                        if matches!(*live.ending.lock().expect("监听的结束原因"), Some(Ending::Shutdown)) {
                            drop(run);
                            self.running.lock().expect("监听表").remove(&record.id);
                            return;
                        }
                        break run.await;
                    }
                }
            }
        };
        let elapsed = started.elapsed().as_secs();
        let decided = live.ending.lock().expect("监听的结束原因").clone();
        match decided {
            // 登记留着 running，下一代启动时对账。
            Some(Ending::Shutdown) => {}
            // 登记已经是 ended{stopped}；在等的人拿到停下时的正文。
            Some(Ending::Stopped) => {
                self.hand_over(
                    record.id,
                    &script_text(record.id, &record.title, "已停", elapsed, &body),
                );
            }
            _ => {
                let text = script_text(record.id, &record.title, "结束", elapsed, &body);
                let reason = if self.hand_over(record.id, &text) {
                    monitor::MonitorEnd::from(monitor::WAITED)
                } else {
                    monitor::MonitorEnd::Exit(Some(0))
                };
                let core = &ctx.core;
                if let Err(error) = core
                    .harness
                    .finish_monitor(&core.engine, record.id, reason, Some("脚本结束"), text)
                    .await
                {
                    tracing::warn!(%error, script = record.id, "后台脚本结束状态提交失败");
                }
            }
        }
        self.running.lock().expect("监听表").remove(&record.id);
    }
}

/// 重启对账：JS 没法续跑，交回已执行的子调用清单。
pub(super) async fn interrupted(core: &DurableCore, record: MonitorRecord) -> String {
    let host = core.engine.detached(record.conversation);
    let body = codemode::interrupted_after_yield(&host, TaskId::new(record.id))
        .await
        .unwrap_or_else(|error| {
            format!("Gateway 重启打断了这段转到后台的脚本，JS 不会续跑；已执行的子调用读不出来（{error}）")
        });
    let elapsed = ((core.engine.line().now_ms() - record.started_at).max(0) / 1000) as u64;
    script_text(record.id, &record.title, "中断", elapsed, &body)
}

/// `[后台脚本 #id「标题」结束] 用时 …`，正文，系统消息说明。
pub(super) fn script_text(id: u64, title: &str, what: &str, elapsed: u64, body: &str) -> String {
    format!(
        "[后台脚本 #{}「{title}」{what}] 转后台后又跑了 {}\n\n{}{SYSTEM_NOTE}",
        short_handle(id),
        duration(elapsed),
        body.trim()
    )
}
