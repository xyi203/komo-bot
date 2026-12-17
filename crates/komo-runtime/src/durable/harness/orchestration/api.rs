//! 编排的命令行入口（`komo worker start|send|status`、`komo monitor start`）：不挂在某个工具任务上，
//! 一次引擎提交完成"校验调用方 → 查请求键 → 效果 → 记请求键"。
//!
//! 工具路径靠 checkpoint 推进到 `orchestrate { reply }` 保证效果只发生一次；这里没有任务，所以用
//! **请求键账**代替：调用方 conversation 上的 `komo.cli_requests` document 记着最近 [`KEEP`] 个
//! 键和各自的回话，效果与记账在同一次提交里。重发同一个键（命令行重试、重启后模型重跑同一条命令）
//! 返回第一次的回话，不再产生第二遍效果。键由命令行定：`cli:{run}:{sha256(请求体)}`，`--again` 时
//! 拼上 `KOMO_CALL` 强制新建。
//!
//! 调用方身份（`KOMO_SESSION` / `KOMO_RUN` / `KOMO_CALL`）由 gateway 先解析成 [`CliCaller`]；这里
//! 核对 `KOMO_RUN` 是那个 conversation 此刻的 Run（`komo.live.run` 的首个输入），已经结束的 Run
//! 留下的后台进程不能再派活。命令行的身份只防误用：脚本里的 shell 可以改环境变量，不是安全边界。

use komo_kernel::durable::{ConversationId, DocumentAddress, DocumentScope, SubmissionId};
use serde::{Deserialize, Serialize};

use komo_kernel::types::handle::parse_handle;

use super::automation::{self, AutomationRequest, AutomationState, AutomationTask};
use super::{Caller, Env, Reply, monitor, task};
use crate::durable::engine::Engine;
use crate::durable::error::DurableError;
use crate::durable::harness::live;
use crate::durable::harness::submit::Harness;
use crate::durable::tx::Tx;

pub const REQUESTS_KIND: &str = "komo.cli_requests";
const REQUESTS_VERSION: u32 = 1;
/// 记着最近多少个键。
const KEEP: usize = 256;

/// 在 Run 里调命令的人：哪个 conversation、哪条 Run。
#[derive(Debug, Clone)]
pub struct CliCaller {
    pub conversation: ConversationId,
    /// `KOMO_RUN`：这条 Run 的首个输入 submission。
    pub run: SubmissionId,
}

fn requests_address(conversation: ConversationId) -> DocumentAddress {
    DocumentAddress {
        kind: REQUESTS_KIND.to_owned(),
        scope: DocumentScope::Conversation { conversation },
        key: None,
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Ledger {
    items: Vec<(String, Reply)>,
}

async fn replay(
    tx: &mut Tx,
    conversation: ConversationId,
    key: &str,
) -> Result<Option<Reply>, DurableError> {
    let Some((_, value)) = tx.document(&requests_address(conversation)).await? else {
        return Ok(None);
    };
    let ledger: Ledger = serde_json::from_value(value)
        .map_err(|e| DurableError::rejected(format!("komo.cli_requests is malformed: {e}")))?;
    Ok(ledger
        .items
        .into_iter()
        .find(|(known, _)| known == key)
        .map(|(_, reply)| reply))
}

async fn remember(
    tx: &mut Tx,
    conversation: ConversationId,
    key: &str,
    reply: &Reply,
) -> Result<(), DurableError> {
    let address = requests_address(conversation);
    let mut ledger: Ledger = match tx.document(&address).await? {
        None => Ledger::default(),
        Some((_, value)) => serde_json::from_value(value)
            .map_err(|e| DurableError::rejected(format!("komo.cli_requests is malformed: {e}")))?,
    };
    ledger.items.push((key.to_owned(), reply.clone()));
    let excess = ledger.items.len().saturating_sub(KEEP);
    ledger.items.drain(..excess);
    tx.put_document(
        address,
        REQUESTS_VERSION,
        serde_json::to_value(&ledger).expect("Ledger 可序列化"),
    )
    .await
}

/// `KOMO_RUN` 必须是调用方 conversation 此刻的 Run。
pub(super) async fn check_run(tx: &mut Tx, who: &CliCaller) -> Result<Option<Reply>, DurableError> {
    let live = live::load(tx, who.conversation).await?;
    let current = live.run.and_then(|run| run.inputs.first().copied());
    Ok(if current == Some(who.run) {
        None
    } else {
        Some(Reply::error(
            "调用方 Run 已结束：这个命令只能在它所属的那一轮里跑（后台留下的进程不能再派活）",
        ))
    })
}

impl Harness {
    fn orchestration_env(&self, engine: &Engine) -> Env {
        Env::new(
            self.deps().clone(),
            self.generation_task().clone(),
            engine.line().clone(),
        )
    }

    /// `komo worker start`：派出一个后台任务。`key` 是命令行定的请求键。
    pub async fn worker_start(
        &self,
        engine: &Engine,
        who: &CliCaller,
        request: task::Request,
        key: String,
    ) -> Result<Reply, DurableError> {
        engine.resume();
        let env = self.orchestration_env(engine);
        let caller = Caller {
            conversation: who.conversation,
            assistant: None,
            call: None,
        };
        let plan = match task::plan_spawn(&env, &caller, request).await? {
            Ok(plan) => plan,
            Err(reply) => return Ok(reply),
        };
        let who = who.clone();
        engine
            .commit(move |tx| {
                Box::pin(async move {
                    if let Some(known) = replay(tx, who.conversation, &key).await? {
                        return Ok(known);
                    }
                    if let Some(refused) = check_run(tx, &who).await? {
                        return Ok(refused);
                    }
                    let reply = task::spawn_in_tx(&env, tx, who.conversation, plan, &key).await?;
                    remember(tx, who.conversation, &key, &reply).await?;
                    Ok(reply)
                })
            })
            .await
    }

    /// `komo worker send`：给自己派出去的任务再说一句。
    pub async fn worker_send(
        &self,
        engine: &Engine,
        who: &CliCaller,
        handle: &str,
        request: task::Request,
        key: String,
    ) -> Result<Reply, DurableError> {
        engine.resume();
        let env = self.orchestration_env(engine);
        let caller = Caller {
            conversation: who.conversation,
            assistant: None,
            call: None,
        };
        let plan = match task::plan_follow(&env, &caller, handle, request).await? {
            Ok(plan) => plan,
            Err(reply) => return Ok(reply),
        };
        let who = who.clone();
        engine
            .commit(move |tx| {
                Box::pin(async move {
                    if let Some(known) = replay(tx, who.conversation, &key).await? {
                        return Ok(known);
                    }
                    if let Some(refused) = check_run(tx, &who).await? {
                        return Ok(refused);
                    }
                    let reply = task::follow_in_tx(&env, tx, plan, &key).await?;
                    remember(tx, who.conversation, &key, &reply).await?;
                    Ok(reply)
                })
            })
            .await
    }

    /// `komo worker status`：`parent` 给了（Run 里）只认自己派出去的；`None` 是操作者。
    pub async fn worker_status(
        &self,
        engine: &Engine,
        parent: Option<ConversationId>,
        handle: &str,
    ) -> Result<Reply, DurableError> {
        task::status(&self.orchestration_env(engine), parent, handle).await
    }

    /// `komo monitor start`：登记（`starting`，与请求键记账同一次提交）→ 起进程 → 登记 `running`。
    /// 登记之后、进程确认之前崩溃，重启对账（`reconcile_monitors`）把它判成中断。
    pub async fn monitor_start(
        &self,
        engine: &Engine,
        who: &CliCaller,
        request: monitor::Request,
        key: String,
    ) -> Result<Reply, DurableError> {
        self.monitor_start_checked(engine, who, Some(request), key)
            .await
            .map(|(reply, _)| reply)
    }

    /// 关联事项时，版本过期只允许重放。仅首次启动的调用方可以写事项、失败时停进程。
    pub async fn monitor_start_checked(
        &self,
        engine: &Engine,
        who: &CliCaller,
        request: Option<monitor::Request>,
        key: String,
    ) -> Result<(Reply, bool), DurableError> {
        engine.resume();
        let env = self.orchestration_env(engine);
        let who = who.clone();
        let outcome = engine
            .commit(move |tx| {
                Box::pin(async move {
                    if let Some(known) = replay(tx, who.conversation, &key).await? {
                        return Ok(Started::Replayed(known));
                    }
                    if let Some(refused) = check_run(tx, &who).await? {
                        return Ok(Started::Refused(refused));
                    }
                    let Some(request) = request else {
                        return Ok(Started::Refused(Reply::error("事项状态或版本已变化")));
                    };
                    let id = tx.mint_id().await?;
                    let record = monitor::register(tx, id, who.conversation, request).await?;
                    remember(
                        tx,
                        who.conversation,
                        &key,
                        &monitor::started_reply_for(&record),
                    )
                    .await?;
                    Ok(Started::Registered(record))
                })
            })
            .await?;
        match outcome {
            Started::Refused(reply) => Ok((reply, false)),
            Started::Replayed(known) => monitor::replayed(engine, known)
                .await
                .map(|reply| (reply, false)),
            Started::Registered(record) => monitor::start_via_engine(&env, engine, record)
                .await
                .map(|reply| (reply, true))
                .map_err(|error| DurableError::rejected(error.to_string())),
        }
    }
}

impl Harness {
    /// 条件等待（`komo automation create --once`）满足或到截止：往登记它的会话放一条 `wake.fire` 输入
    /// （无人值守，同一次性唤醒）。会话已经不在、在删或任务已停下，返回 `None`，由调用方退回别的投递方式。
    /// 请求键 `request_id` 保证同一槽重发只交回一次。
    pub async fn wake_conversation(
        &self,
        engine: &Engine,
        conversation: ConversationId,
        job: &str,
        item: Option<&str>,
        text: String,
        request_id: String,
    ) -> Result<Option<SubmissionId>, DurableError> {
        engine.resume();
        let this = self.clone();
        let draft = automation::condition_fire_draft(job, item, text, request_id);
        engine
            .commit(move |tx| {
                Box::pin(async move {
                    if !super::can_wake(tx, conversation).await? {
                        return Ok(None);
                    }
                    match this.admit_in_tx(tx, conversation, &draft).await? {
                        crate::durable::harness::inbox::Admitted::Id(id) => Ok(Some(id)),
                        crate::durable::harness::inbox::Admitted::Busy => Ok(None),
                    }
                })
            })
            .await
    }

    /// `komo automation create --after|--at`：登记一次性定时唤醒（登记与睡到点的任务同一次提交）。
    pub async fn automation_create(
        &self,
        engine: &Engine,
        who: &CliCaller,
        request: AutomationRequest,
        key: String,
    ) -> Result<Reply, DurableError> {
        engine.resume();
        let task = AutomationTask::new(self.deps().clone(), self.generation_task().clone());
        let who = who.clone();
        engine
            .commit(move |tx| {
                Box::pin(async move {
                    if let Some(known) = replay(tx, who.conversation, &key).await? {
                        return Ok(known);
                    }
                    if let Some(refused) = check_run(tx, &who).await? {
                        return Ok(refused);
                    }
                    let reply =
                        automation::create(tx, &task, who.conversation, who.run, request).await?;
                    // 被限额拒绝的不记：条件变了（先删一个）之后同一条命令该能成。
                    if !reply.is_error {
                        remember(tx, who.conversation, &key, &reply).await?;
                    }
                    Ok(reply)
                })
            })
            .await
    }

    /// `komo automation remove` 一个一次性的：`scope` 给了（Run 里）只认自己会话登记的。已经触发或取消的
    /// 不算失败，答它怎么结束的。
    pub async fn automation_cancel(
        &self,
        engine: &Engine,
        scope: Option<ConversationId>,
        raw: &str,
    ) -> Result<Reply, DurableError> {
        let candidates = parse_handle(raw);
        let wanted = raw.trim().trim_start_matches('#').to_owned();
        let (reply, aborts) = engine
            .commit(move |tx| {
                Box::pin(async move {
                    let Some(record) = automation::find_in_tx(tx, &candidates, scope).await? else {
                        return Ok((
                            Reply::error(format!("#{wanted} 不是这里登记的一次性 automation")),
                            Vec::new(),
                        ));
                    };
                    let title = record.title.clone().unwrap_or_else(|| record.note.clone());
                    let reply = match record.state {
                        AutomationState::Pending => Reply::ok(
                            format!("已取消 #{}", record.handle()),
                            serde_json::json!({ "handle": record.handle() }),
                        ),
                        AutomationState::Fired { .. } => Reply::ok(
                            format!("不用取消了：#{}「{title}」已经触发过了", record.handle()),
                            serde_json::json!({ "handle": record.handle(), "already": "fired" }),
                        ),
                        AutomationState::Cancelled { .. } => Reply::ok(
                            format!("不用取消了：#{}「{title}」已经取消了", record.handle()),
                            serde_json::json!({ "handle": record.handle(), "already": "cancelled" }),
                        ),
                    };
                    let aborts = automation::cancel_in_tx(tx, Some(record.id), None).await?;
                    Ok((reply, aborts))
                })
            })
            .await?;
        for task in aborts {
            engine.abort_task(task).await?;
        }
        Ok(reply)
    }

    /// 删会话、任务停下时：这些 conversation 名下 pending 的一次性唤醒标成取消、任务停掉。幂等。
    pub async fn cancel_automations(
        &self,
        engine: &Engine,
        conversations: &[ConversationId],
    ) -> Result<usize, DurableError> {
        let conversations = conversations.to_vec();
        let aborts = engine
            .commit(move |tx| {
                Box::pin(
                    async move { automation::cancel_in_tx(tx, None, Some(&conversations)).await },
                )
            })
            .await?;
        for task in &aborts {
            engine.abort_task(*task).await?;
        }
        Ok(aborts.len())
    }
}

enum Started {
    Refused(Reply),
    Replayed(Reply),
    Registered(monitor::MonitorRecord),
}

/// 回执里的短号对应的数字句柄（给测试与 gateway 用）。
pub fn handle_of(reply: &Reply) -> Option<String> {
    reply
        .result
        .get("handle")
        .and_then(|value| value.as_str())
        .map(str::to_owned)
}
