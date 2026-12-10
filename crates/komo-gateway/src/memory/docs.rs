//! `komo memory add / replace / forget / read / write` 与 `komo soul edit`（`docs/memory-redesign.md` §5.1）：
//! 改的是 bot 的文档（[`crate::bot_files`]，库为准），不经 Hindsight，所以没配记忆服务、`memory = off` 的 bot 也能用。
//!
//! 谁能改什么（§5.2）由这里按调用会话定，不靠提示词也不靠沙箱：
//!
//! | 调用方 | `MEMORY.md` / 主题 | 共享 `MEMORY.md`（`--shared`） | `SOUL.md` |
//! |---|---|---|---|
//! | 终端（不带会话，= 主人） | 写 | 写 | 写 |
//! | 主会话里主人发起的 Run | 写 | 写 | 写（提示词：持久的做事方式变了才改，改完告诉主人） |
//! | 主会话里定时 / 监听 / 任务交回唤醒的 Run | 写 | 不能 | 不能 |
//! | 主动看看、worker | 不能 | 不能 | 不能 |
//!
//! 和 `ops` 里的作用域一样，这只防误用，不是安全边界：身份来自环境变量。

use komo_items::looks_like_secret;
use komo_kernel::protocol::http::{
    MemoryEditOp, MemoryEditRequest, MemoryForgetRequest, MemoryLineOp, MemoryReadRequest,
};
use komo_kernel::types::bot_doc::{DocAuthor, DocChange};
use komo_kernel::types::ids::{RunId, SessionId};

use super::ops::writing_agent;
use crate::bot_files::{ARCHIVE, BotFiles, DocError, LineChange, LineOp, MEMORY, SOUL};
use crate::service::durable::background::tidy_up;
use crate::service::error::{OperationError, OperationResult};
use crate::service::state::GatewayState;

/// 定时 / 监听唤醒的 Run 改 `SOUL.md` 的拒绝文本。
pub(crate) const UNATTENDED_SOUL_DENIED: &str =
    "这一轮不是主人发起的（定时、监听或任务交回唤醒），不能改 SOUL.md；要改先问主人。";

/// 定时 / 监听唤醒的 Run 改共享记忆的拒绝文本。
pub(crate) const UNATTENDED_SHARED_DENIED: &str = "这一轮不是主人发起的（定时、监听或任务交回唤醒），不能改共享记忆（关于主人）；\
     记进自己的 MEMORY.md（去掉 --shared），或等主人在的时候再记。";

/// 一次写入的调用方：改哪个 bot、算谁改的、能不能动 `SOUL.md`。
struct Writer {
    agent: String,
    author: DocAuthor,
    session: Option<SessionId>,
    run: Option<RunId>,
    /// 主人在场（终端，或主人发起的 Run）：能改 `SOUL.md` 与共享记忆。
    attended: bool,
}

impl Writer {
    fn change(&self, reason: impl Into<String>) -> DocChange {
        DocChange {
            author: self.author,
            session: self.session.as_ref().map(|id| id.as_str().to_owned()),
            run: self.run.as_ref().map(|id| id.as_str().to_owned()),
            reason: reason.into(),
        }
    }
}

/// 按调用会话定 bot：在 Run 里由会话决定（再给 `--agent` 是 400），终端里用 `agent`，不给是默认 bot。
async fn agent_of(
    state: &GatewayState,
    session: Option<&SessionId>,
    run: Option<&RunId>,
    agent: Option<&str>,
    for_write: bool,
) -> OperationResult<(String, Option<(SessionId, RunId)>)> {
    let snapshot = state.snapshot();
    match (session, run) {
        (Some(session), Some(run)) => {
            if agent.is_some() {
                return Err(OperationError::invalid(
                    "在 Run 里调用时 bot 由会话决定，不要再给 --agent",
                ));
            }
            let core = state.core()?;
            let record = core.session(session.as_str()).await?;
            let agent = if for_write {
                writing_agent(state, &*core.storage, record.current_branch, &snapshot).await?
            } else {
                crate::service::durable::hooks::resolve(
                    state,
                    &*core.storage,
                    record.current_branch,
                    &snapshot,
                )
                .await
                .map_err(|error| OperationError::invalid(error.to_string()))?
                .agent_id
            };
            Ok((agent, Some((session.clone(), run.clone()))))
        }
        (None, None) => {
            let agent = match agent.map(str::trim).filter(|s| !s.is_empty()) {
                Some(wanted) => snapshot
                    .agent
                    .resolve_ref(wanted)
                    .map_err(|err| OperationError::invalid(err.to_string()))?
                    .id
                    .clone(),
                None => snapshot.agent.default_bot.clone(),
            };
            Ok((agent, None))
        }
        _ => Err(OperationError::invalid(
            "session 与 run 要么都给（bot 在 Run 里调），要么都不给（主人在终端里调）",
        )),
    }
}

async fn writer(
    state: &GatewayState,
    session: Option<&SessionId>,
    run: Option<&RunId>,
    agent: Option<&str>,
) -> OperationResult<Writer> {
    let (agent, in_run) = agent_of(state, session, run, agent, true).await?;
    Ok(match in_run {
        None => Writer {
            agent,
            author: DocAuthor::Owner,
            session: None,
            run: None,
            attended: true,
        },
        Some((session, run)) => {
            let core = state.core()?;
            let attended = core.run_started_by_operator(&run).await;
            Writer {
                agent,
                author: DocAuthor::Model,
                session: Some(session),
                run: Some(run),
                attended,
            }
        }
    })
}

fn failure(error: DocError) -> OperationError {
    match error {
        DocError::Conflict => OperationError::new(
            komo_kernel::protocol::http::ErrorCode::Conflict,
            error.to_string(),
        ),
        DocError::Io(message) => OperationError::new(
            komo_kernel::protocol::http::ErrorCode::Internal,
            format!("读写 bot 的文档失败：{message}"),
        ),
        other => OperationError::invalid(other.to_string()),
    }
}

fn refuse_secret(text: &str, what: &str) -> OperationResult<()> {
    if looks_like_secret(text) {
        return Err(OperationError::invalid(format!(
            "{what}像是有密钥或令牌，不写：去掉后再写"
        )));
    }
    Ok(())
}

/// `komo memory forget --fact`：`MEMORY.md` 里逐字匹配的行移到 `memory/archive.md`。
pub(crate) async fn forget(
    state: &GatewayState,
    request: MemoryForgetRequest,
) -> OperationResult<String> {
    let writer = writer(
        state,
        request.session.as_ref(),
        request.run.as_ref(),
        request.agent.as_deref(),
    )
    .await?;
    target(state, &writer, request.shared)?
        .forget(
            &request.fact,
            tidy_up::today(state),
            writer.change("忘掉一行"),
            state.clock.now(),
        )
        .await
        .map_err(failure)?;
    Ok(format!("已移到 {}", where_archive(request.shared)))
}

fn where_archive(shared: bool) -> String {
    if shared {
        format!("共享的 {ARCHIVE}")
    } else {
        ARCHIVE.to_owned()
    }
}

/// 行操作改哪份：这个 bot 的，或共享的（要主人在场）。
fn target(state: &GatewayState, writer: &Writer, shared: bool) -> OperationResult<BotFiles> {
    if !shared {
        return Ok(state.bot_files(&writer.agent));
    }
    if !writer.attended {
        return Err(OperationError::invalid(UNATTENDED_SHARED_DENIED));
    }
    Ok(state.shared_files())
}

/// 一次行操作的回执：每条改动一行。
fn describe(changes: &[LineChange], shared: bool) -> String {
    let doc = if shared { "共享 MEMORY.md" } else { MEMORY };
    if changes.is_empty() {
        return format!("{doc} 里已经有这一句了，没再加");
    }
    let mut out = Vec::new();
    for change in changes {
        out.push(match (&change.old, &change.new) {
            (None, Some(new)) => format!("已记进 {doc}：{new}"),
            (Some(old), Some(new))
                if crate::bot_files::fact_body(old) == crate::bot_files::fact_body(new) =>
            {
                format!("{doc} 里已经有这一句了，日期刷新为：{new}")
            }
            (Some(old), Some(new)) => {
                format!("已换成：{new}（原行「{old}」在 {}）", where_archive(shared))
            }
            (Some(old), None) => format!("已忘掉：{old}（移到 {}）", where_archive(shared)),
            (None, None) => continue,
        });
    }
    out.join("\n")
}

/// `komo memory add / replace / write`、`komo soul edit`。
pub(crate) async fn edit(
    state: &GatewayState,
    request: MemoryEditRequest,
) -> OperationResult<String> {
    let writer = writer(
        state,
        request.session.as_ref(),
        request.run.as_ref(),
        request.agent.as_deref(),
    )
    .await?;
    let shared = request.shared;
    let date = tidy_up::today(state);
    let now = state.clock.now();
    let (ops, reason) = match request.op {
        MemoryEditOp::Add { text } => (vec![LineOp::Add(text)], "记一行"),
        MemoryEditOp::Replace { old, new } => (vec![LineOp::Replace { old, new }], "换一行"),
        MemoryEditOp::Apply { ops } => (
            ops.into_iter()
                .map(|op| match op {
                    MemoryLineOp::Add(text) => LineOp::Add(text),
                    MemoryLineOp::Replace(old, new) => LineOp::Replace { old, new },
                    MemoryLineOp::Forget(old) => LineOp::Forget(old),
                })
                .collect(),
            "一次改几行",
        ),
        other => {
            if shared {
                return Err(OperationError::invalid(
                    "共享记忆只有 MEMORY.md：只能 add / replace / forget / apply",
                ));
            }
            return edit_whole(state, &writer, other).await;
        }
    };
    for op in &ops {
        if let LineOp::Add(text) | LineOp::Replace { new: text, .. } = op {
            refuse_secret(text, "这一行")?;
        }
    }
    let files = target(state, &writer, shared)?;
    let changes = files
        .apply_lines(&ops, date, writer.change(reason), now)
        .await
        .map_err(failure)?;
    Ok(describe(&changes, shared))
}

/// `komo memory write <主题>`、`komo soul edit`：整份写这个 bot 的一份文档。
async fn edit_whole(
    state: &GatewayState,
    writer: &Writer,
    op: MemoryEditOp,
) -> OperationResult<String> {
    let files = state.bot_files(&writer.agent);
    let now = state.clock.now();
    match op {
        MemoryEditOp::Add { .. } | MemoryEditOp::Replace { .. } | MemoryEditOp::Apply { .. } => {
            unreachable!("行操作在 edit 里处理")
        }
        MemoryEditOp::Write { topic, text } => {
            refuse_secret(&text, "这份主题")?;
            let topic = crate::bot_files::valid_topic(&topic).map_err(failure)?;
            files
                .write_topic(&topic, &text, writer.change(format!("写主题 {topic}")), now)
                .await
                .map_err(failure)?;
            let path = format!("memory/{topic}.md");
            Ok(format!("已写 {path}（第 {} 版）", files.revision(&path)))
        }
        MemoryEditOp::Soul { text } => {
            if !writer.attended {
                return Err(OperationError::invalid(UNATTENDED_SOUL_DENIED));
            }
            refuse_secret(&text, "SOUL.md 里")?;
            if text.trim().is_empty() {
                return Err(OperationError::invalid("SOUL.md 不能写成空的"));
            }
            let from = files.revision(SOUL);
            files
                .write_soul(&text, None, writer.change("改身份说明"), now)
                .await
                .map_err(failure)?;
            // 在一轮里改的由那一轮的记忆回执带出（`memory-changes`）；终端里主人直接改的，在主会话放一行回执。
            let to = files.revision(SOUL);
            if writer.session.is_none() && to != from {
                super::receipts::say_soul_changed(
                    state,
                    &writer.agent,
                    super::receipts::SoulEditVia::Terminal,
                    from,
                    to,
                )
                .await;
            }
            Ok(format!(
                "{SOUL} 已更新（第 {} 版），从下一个会话起生效",
                files.revision(SOUL)
            ))
        }
    }
}

/// `komo memory read`：谁都能读（worker 也能），读的是调用会话那个 bot 的。
pub(crate) async fn read(
    state: &GatewayState,
    request: MemoryReadRequest,
) -> OperationResult<String> {
    let (agent, _) = agent_of(
        state,
        request.session.as_ref(),
        request.run.as_ref(),
        request.agent.as_deref(),
        false,
    )
    .await?;
    let files = if request.shared {
        state.shared_files()
    } else {
        state.bot_files(&agent)
    };
    if request.archive {
        let archive = files.read_archive();
        return Ok(if archive.trim().is_empty() {
            format!("{ARCHIVE} 是空的")
        } else {
            archive
        });
    }
    match request
        .topic
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
    {
        Some(topic) => {
            let topic = crate::bot_files::valid_topic(topic).map_err(failure)?;
            files.topic(&topic).ok_or_else(|| {
                OperationError::invalid(format!("没有主题「{topic}」。{}", listing(&files)))
            })
        }
        None => Ok(listing(&files)),
    }
}

/// 共享 `MEMORY.md` 的全文（`komo memory read --shared`）。
fn shared_listing(files: &BotFiles) -> String {
    let memory = files.read_memory();
    let mut out = format!(
        "共享 {MEMORY}（关于主人，所有 bot 共用；第 {} 版，{} / {} 字节）：\n",
        files.revision(MEMORY),
        memory.len(),
        files.memory_limit()
    );
    if memory.trim().is_empty() {
        out.push_str("（空的）");
    } else {
        out.push_str(memory.trim_end());
    }
    out
}

/// `MEMORY.md` 全文（替换、忘掉时从这里逐字复制原文）与各主题文档的大小，`read <主题>` 读全文。
fn listing(files: &BotFiles) -> String {
    if files.is_shared() {
        return shared_listing(files);
    }
    let memory = files.read_memory();
    let mut out = format!(
        "{MEMORY}（第 {} 版，{} / {} 字节）：\n",
        files.revision(MEMORY),
        memory.len(),
        files.memory_limit()
    );
    if memory.trim().is_empty() {
        out.push_str("（空的）\n");
    } else {
        out.push_str(memory.trim_end());
        out.push('\n');
    }
    out.push('\n');
    let topics = files.topics();
    if topics.is_empty() {
        out.push_str("还没有主题文档；komo memory write <主题> 写一份");
    } else {
        out.push_str("主题（komo memory read <主题> 读全文）：\n");
        for (name, text) in topics {
            let title = text
                .lines()
                .map(str::trim)
                .find(|line| !line.is_empty())
                .unwrap_or("");
            out.push_str(&format!("- {name}（{} 字节）{title}\n", text.len()));
        }
    }
    out.trim_end().to_owned()
}
