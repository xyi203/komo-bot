//! `komo goal …` / `komo area …`（`docs/goals.md` §4）：clap 定义与分发。
//!
//! 谁在调由环境说：bash 工具的子进程带着 `KOMO_SESSION` 与 `KOMO_RUN`，CLI 原样带上，
//! Gateway 据此要求改承诺的操作有这个 Run 里用户的原话（Agent 在 Run 里替用户改用户的东西，凭的只能是用户原话）；`list` / `show`
//! 带上会话，给别人用的 Agent 的会话被拒。

use clap::{Args, Subcommand};
use komo_client::KomoClient;
use komo_client::api::RequestKeys;
use komo_client::render;
use komo_kernel::cron::{NotifyPolicy, OverlapPolicy};
use komo_kernel::protocol::http::{
    MatterActionRequest, MatterAddRequest, MatterAnswerRequest, MatterAskRequest, MatterListQuery,
    MatterNoteRequest, ScheduleSpec,
};
use komo_kernel::types::ids::{MatterId, RunId, SessionId};
use komo_kernel::types::matter::{MatterKind, MatterTrigger, MatterVerb, parse_due};
use komo_kernel::types::model::Effort;

use crate::commands::Outcome;

/// 改一条事项都要的：哪一条、预期哪一版。
#[derive(Args)]
pub struct Target {
    /// 事项 ID。
    id: String,
    /// 预期版本；不符报冲突。不带就按当前版本改。
    #[arg(long)]
    revision: Option<u32>,
}

/// 要挂 / 摘的触发器：monitor。定时不再是挂在目标上的引用，而是目标自己的配置（`schedule`）。
#[derive(Args)]
pub struct TriggerArg {
    /// monitor：挂它的会话 ID 与 monitor ID，写成 SESSION_ID:MONITOR_ID（`#` 可省）。
    #[arg(long, value_name = "SESSION_ID:MONITOR_ID")]
    monitor: String,
}

impl TriggerArg {
    fn into_request(self) -> Result<MatterActionRequest, String> {
        let trigger = MatterTrigger::parse_monitor(&self.monitor)?;
        trigger.check_shape()?;
        Ok(MatterActionRequest {
            trigger: Some(trigger),
            ..MatterActionRequest::default()
        })
    }
}

/// 目标上的定时（§10 的 Job 字段全在这里）：创建时随 `add` 一起给，之后用 `schedule`，
/// 给出的字段才改。
#[derive(Args, Default)]
pub struct ScheduleArgs {
    /// 五字段 cron 表达式，或 `@at YYYY-MM-DD HH:MM`。
    #[arg(long)]
    schedule: Option<String>,
    /// IANA 时区名；新设置时不给就是 UTC。
    #[arg(long)]
    timezone: Option<String>,
    /// 到点交给模型做的事（与 `--command` 二选一；都不给取目标的说明）。
    #[arg(long, conflicts_with = "command")]
    prompt: Option<String>,
    /// 命令直跑模式：不经模型，到点固定跑这一条 shell 命令（§10）。
    #[arg(long, conflicts_with = "prompt")]
    command: Option<String>,
    /// 工作目录；**设置时就核实**（§10）。
    #[arg(long)]
    workdir: Option<String>,
    /// 这个定时的主模型：模型目录里的 alias。**按完整模型配置解析**，记忆整理与向量模型不动。
    #[arg(long)]
    model: Option<String>,
    /// 这个定时的 effort。不支持的档位**在请求前**被拒绝并指出支持值（§13.3）。
    #[arg(long)]
    effort: Option<String>,
    /// 触发时预载进首轮上下文的 SKILL.md（§5.6）。可重复。
    #[arg(long = "skill")]
    skills: Vec<String>,
    /// 执行预算：一次触发最多跑几轮模型。
    #[arg(long)]
    max_rounds: Option<u32>,
    /// 上一次还没结束时：skip（默认）/ allow。
    #[arg(long)]
    overlap: Option<String>,
    /// 结果投递：always（默认）/ on_error / never。停着等人**不受它约束**。
    #[arg(long)]
    notify: Option<String>,
    /// 暂停定时（不改定义）。
    #[arg(long, conflicts_with = "resume")]
    pause: bool,
    /// 恢复定时。
    #[arg(long)]
    resume: bool,
}

impl ScheduleArgs {
    /// 一个字段都没给 = `None`。重叠策略与 notify **在发请求之前**校验：它们是打字打出来的，
    /// 而"不认识就当默认"会让一个写错的 `--notify nerver` 变成"每次都投"。
    pub fn into_spec(self) -> Result<Option<ScheduleSpec>, String> {
        let overlap = self
            .overlap
            .as_deref()
            .map(|raw| match raw.trim().to_ascii_lowercase().as_str() {
                "skip" => Ok(OverlapPolicy::Skip),
                "allow" => Ok(OverlapPolicy::Allow),
                other => Err(format!("--overlap 只接受 skip / allow，收到：{other}")),
            })
            .transpose()?;
        let notify = self
            .notify
            .as_deref()
            .map(|raw| {
                NotifyPolicy::parse(raw).ok_or_else(|| {
                    format!("--notify 只接受 always / on_error / never，收到：{raw}")
                })
            })
            .transpose()?;
        let spec = ScheduleSpec {
            schedule: self.schedule,
            timezone: self.timezone,
            prompt: self.prompt,
            command: self.command,
            workdir: self.workdir,
            model: self.model,
            model_config: None,
            effort: self.effort.as_deref().map(Effort::new),
            skills: (!self.skills.is_empty()).then_some(self.skills),
            overlap,
            max_rounds: self.max_rounds,
            notify,
            enabled: match (self.pause, self.resume) {
                (true, _) => Some(false),
                (_, true) => Some(true),
                _ => None,
            },
        };
        Ok((spec != ScheduleSpec::default()).then_some(spec))
    }
}

#[derive(Subcommand)]
pub enum GoalCommand {
    /// 新建一个目标（active）。
    Add {
        /// 一句能独立看懂的话，≤ 80 字。
        title: String,
        /// 完成标准：怎样算做完。必填（不给，Gateway 拒绝并提示）。
        #[arg(long)]
        done_means: Option<String>,
        /// 下一步。
        #[arg(long)]
        next: Option<String>,
        /// 截止日期，YYYY-MM-DD。
        #[arg(long)]
        due: Option<String>,
        /// 说明：这件事是什么、到点要做什么。
        #[arg(long)]
        description: Option<String>,
        #[command(flatten)]
        schedule: ScheduleArgs,
    },
    /// 改下一步（active / waiting）；给空串清空。
    Next {
        #[command(flatten)]
        target: Target,
        /// 下一步，一句话。
        next: String,
    },
    /// 转等待，写明在等谁、等什么，并挂一个会叫醒你的唤醒（active / waiting）。
    ///
    /// `--wake` 写本会话待触发的 automation 句柄、`monitor:#句柄` 或 `worker:#句柄`；没有有效的唤醒就拒绝。
    Wait {
        #[command(flatten)]
        target: Target,
        /// 在等谁、等什么。
        #[arg(long = "for", value_name = "WHAT")]
        waiting_for: String,
        /// 会叫醒你的那个唤醒：automation 句柄、monitor:#句柄 或 worker:#句柄。
        #[arg(long)]
        wake: Option<String>,
    },
    /// 回到进行中（waiting / parked）。
    Resume {
        #[command(flatten)]
        target: Target,
        /// 顺带改下一步。
        #[arg(long)]
        next: Option<String>,
    },
    /// 搁置（active / waiting）。
    Park {
        #[command(flatten)]
        target: Target,
    },
    /// 完成（active / waiting / parked）。
    Done {
        #[command(flatten)]
        target: Target,
        /// 还有 worker 在为它跑时，确认仍要完成。
        #[arg(long)]
        force: bool,
    },
    /// 放弃（active / waiting / parked）。
    Drop {
        #[command(flatten)]
        target: Target,
    },
    /// 重开回进行中（done / dropped）。
    Reopen {
        #[command(flatten)]
        target: Target,
    },
    /// 改标题、截止日期、说明（未结案）。
    Edit {
        #[command(flatten)]
        target: Target,
        #[arg(long)]
        title: Option<String>,
        /// 截止日期，YYYY-MM-DD。
        #[arg(long, conflicts_with = "no_due")]
        due: Option<String>,
        /// 去掉截止日期。
        #[arg(long)]
        no_due: bool,
        /// 完成标准（不能清空）。
        #[arg(long)]
        done_means: Option<String>,
        /// 说明；给空串清空。
        #[arg(long)]
        description: Option<String>,
    },
    /// 记一条评论；正文从 stdin 读。
    Note {
        /// 事项 ID。
        id: String,
    },
    /// 向主人提问：一行问题加 2–5 个选项（可标推荐项）。答复会唤醒你，问完这一轮就可以结束。
    ///
    /// 只能在 komo 起的那一轮的 shell 里问；同一个 Item 同时只有一个未答的问题。
    Ask {
        /// 事项 ID。
        id: String,
        /// 问题，一行。
        #[arg(long)]
        question: String,
        /// 选项，可重复，2–5 个。
        #[arg(long = "option", required = true)]
        options: Vec<String>,
        /// 推荐项：写某个选项的原文。
        #[arg(long)]
        recommend: Option<String>,
        /// 撤掉这条还没答的问题（如 q1），换成这一条。
        #[arg(long, value_name = "QUESTION")]
        replace: Option<String>,
    },
    /// 答复一个问题（只有主人这一侧能调，komo 起的那一轮里被拒）；唤醒提问的会话。
    Answer {
        /// 事项 ID。
        id: String,
        /// 问题的句柄（`komo item show` 里的 `#q2`）。
        question: String,
        /// 选项原文，或者另写的一段话。
        answer: String,
    },
    /// 挂一个触发器：monitor（未结案）；已挂着的无变化。
    Link {
        #[command(flatten)]
        target: Target,
        #[command(flatten)]
        trigger: TriggerArg,
    },
    /// 摘掉一个触发器（未结案）；没挂着的报错。
    Unlink {
        #[command(flatten)]
        target: Target,
        #[command(flatten)]
        trigger: TriggerArg,
    },
    /// 清单：一条一行；默认只列未结案的。
    List {
        /// 带上已完成、已放弃的。
        #[arg(long)]
        all: bool,
    },
    /// 详情。
    Show {
        /// 事项 ID。
        id: String,
    },
}

#[derive(Subcommand)]
pub enum AreaCommand {
    /// 新建一个领域（active）。
    Add {
        /// 名称，一句话，≤ 80 字。
        title: String,
        /// 要维持的标准。
        #[arg(long)]
        standard: Option<String>,
        /// 说明：这件事是什么、到点要做什么。
        #[arg(long)]
        description: Option<String>,
        #[command(flatten)]
        schedule: ScheduleArgs,
    },
    /// 改名称、标准、说明（active）；标准、说明给空串清空。
    Edit {
        #[command(flatten)]
        target: Target,
        #[arg(long)]
        title: Option<String>,
        #[arg(long)]
        standard: Option<String>,
        /// 说明；给空串清空。
        #[arg(long)]
        description: Option<String>,
    },
    /// 不再管（active）。
    Retire {
        #[command(flatten)]
        target: Target,
    },
    /// 重开（retired）。
    Reopen {
        #[command(flatten)]
        target: Target,
    },
    /// 挂一个触发器：monitor（在管）；已挂着的无变化。
    Link {
        #[command(flatten)]
        target: Target,
        #[command(flatten)]
        trigger: TriggerArg,
    },
    /// 摘掉一个触发器（在管）；没挂着的报错。
    Unlink {
        #[command(flatten)]
        target: Target,
        #[command(flatten)]
        trigger: TriggerArg,
    },
    /// 清单：一条一行；默认只列在管的。
    List {
        /// 带上不再管的。
        #[arg(long)]
        all: bool,
    },
    /// 详情。
    Show {
        /// 事项 ID。
        id: String,
    },
}

pub async fn goal(client: &KomoClient, action: GoalCommand) -> Outcome {
    let kind = MatterKind::Goal;
    let blank = MatterActionRequest::default;
    match action {
        GoalCommand::Add {
            title,
            done_means,
            next,
            due,
            description,
            schedule,
        } => {
            add(
                client,
                MatterAddRequest {
                    kind,
                    title,
                    next,
                    due: due.as_deref().map(parse_due).transpose()?,
                    standard: None,
                    done_means,
                    description,
                    schedule: schedule.into_spec()?,
                    session: None,
                    run: None,
                    request_key: None,
                },
            )
            .await
        }
        GoalCommand::Next { target, next } => {
            let request = MatterActionRequest {
                next: Some(next),
                ..blank()
            };
            act(client, kind, target, MatterVerb::Next, request).await
        }
        GoalCommand::Wait {
            target,
            waiting_for,
            wake,
        } => {
            let request = MatterActionRequest {
                waiting_for: Some(waiting_for),
                wake,
                ..blank()
            };
            act(client, kind, target, MatterVerb::Wait, request).await
        }
        GoalCommand::Resume { target, next } => {
            let request = MatterActionRequest { next, ..blank() };
            act(client, kind, target, MatterVerb::Resume, request).await
        }
        GoalCommand::Park { target } => act(client, kind, target, MatterVerb::Park, blank()).await,
        GoalCommand::Done { target, force } => {
            let request = MatterActionRequest { force, ..blank() };
            act(client, kind, target, MatterVerb::Done, request).await
        }
        GoalCommand::Drop { target } => act(client, kind, target, MatterVerb::Drop, blank()).await,
        GoalCommand::Reopen { target } => {
            act(client, kind, target, MatterVerb::Reopen, blank()).await
        }
        GoalCommand::Edit {
            target,
            title,
            due,
            no_due,
            done_means,
            description,
        } => {
            let request = MatterActionRequest {
                title,
                due: due.as_deref().map(parse_due).transpose()?,
                clear_due: no_due,
                done_means,
                description,
                ..blank()
            };
            act(client, kind, target, MatterVerb::Edit, request).await
        }
        GoalCommand::Link { target, trigger } => {
            act(
                client,
                kind,
                target,
                MatterVerb::Link,
                trigger.into_request()?,
            )
            .await
        }
        GoalCommand::Unlink { target, trigger } => {
            act(
                client,
                kind,
                target,
                MatterVerb::Unlink,
                trigger.into_request()?,
            )
            .await
        }
        GoalCommand::Note { id } => note(client, &id).await,
        GoalCommand::Ask {
            id,
            question,
            options,
            recommend,
            replace,
        } => ask(client, &id, question, options, recommend, replace).await,
        GoalCommand::Answer {
            id,
            question,
            answer,
        } => answer_question(client, &id, question, answer).await,
        GoalCommand::List { all } => list(client, kind, all).await,
        GoalCommand::Show { id } => show(client, &id).await,
    }
}

pub async fn area(client: &KomoClient, action: AreaCommand) -> Outcome {
    let kind = MatterKind::Area;
    let blank = MatterActionRequest::default;
    match action {
        AreaCommand::Add {
            title,
            standard,
            description,
            schedule,
        } => {
            add(
                client,
                MatterAddRequest {
                    kind,
                    title,
                    next: None,
                    due: None,
                    standard,
                    done_means: None,
                    description,
                    schedule: schedule.into_spec()?,
                    session: None,
                    run: None,
                    request_key: None,
                },
            )
            .await
        }
        AreaCommand::Edit {
            target,
            title,
            standard,
            description,
        } => {
            let request = MatterActionRequest {
                title,
                standard,
                description,
                ..blank()
            };
            act(client, kind, target, MatterVerb::Edit, request).await
        }
        AreaCommand::Retire { target } => {
            act(client, kind, target, MatterVerb::Retire, blank()).await
        }
        AreaCommand::Reopen { target } => {
            act(client, kind, target, MatterVerb::Reopen, blank()).await
        }
        AreaCommand::Link { target, trigger } => {
            act(
                client,
                kind,
                target,
                MatterVerb::Link,
                trigger.into_request()?,
            )
            .await
        }
        AreaCommand::Unlink { target, trigger } => {
            act(
                client,
                kind,
                target,
                MatterVerb::Unlink,
                trigger.into_request()?,
            )
            .await
        }
        AreaCommand::List { all } => list(client, kind, all).await,
        AreaCommand::Show { id } => show(client, &id).await,
    }
}

fn from_env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

fn session() -> Option<SessionId> {
    from_env("KOMO_SESSION").map(SessionId::from_raw)
}

fn run() -> Option<RunId> {
    from_env("KOMO_RUN").map(RunId::from_raw)
}

fn fresh_key() -> Option<komo_kernel::types::ids::RequestKey> {
    Some(RequestKeys::fresh(jiff::Timestamp::now()))
}

/// 在 Run 里的写命令请求键：`cli:{run}:{sha256(请求体)}`（同一条命令重发得到同一个结果）；不在 Run 里是新键。
fn command_key(
    body: &impl serde::Serialize,
) -> Result<Option<komo_kernel::types::ids::RequestKey>, String> {
    match crate::orchestrate::Identity::from_env() {
        Some(who) => who.key(body, false).map(Some),
        None => Ok(fresh_key()),
    }
}

/// 评论正文从 stdin 读。
fn read_body(what: &str) -> Result<String, String> {
    use std::io::{IsTerminal, Read};
    let mut stdin = std::io::stdin();
    if stdin.is_terminal() {
        return Err(format!(
            "{what} 的内容从 stdin 读：例如 `komo item note ID <<'EOF'` 后面接文字再写 EOF"
        ));
    }
    let mut text = String::new();
    stdin
        .read_to_string(&mut text)
        .map_err(|e| format!("读 stdin 失败：{e}"))?;
    Ok(text.trim_end().to_owned())
}

async fn note(client: &KomoClient, id: &str) -> Outcome {
    let body = read_body("item note")?;
    let request = MatterNoteRequest {
        request_key: command_key(&(id, &body))?,
        body,
        session: session(),
        run: run(),
    };
    let reply = client
        .matter_note(&MatterId::from_raw(id), &request)
        .await
        .map_err(|e| e.to_string())?;
    Ok(render::note_reply(&reply))
}

async fn ask(
    client: &KomoClient,
    id: &str,
    question: String,
    options: Vec<String>,
    recommend: Option<String>,
    replace: Option<String>,
) -> Outcome {
    let request = MatterAskRequest {
        request_key: command_key(&(id, &question, &options, &recommend, &replace))?,
        question,
        options,
        recommend,
        replace,
        session: session(),
        run: run(),
    };
    let reply = client
        .matter_ask(&MatterId::from_raw(id), &request)
        .await
        .map_err(|e| e.to_string())?;
    Ok(render::note_reply(&reply))
}

async fn answer_question(
    client: &KomoClient,
    id: &str,
    question: String,
    answer: String,
) -> Outcome {
    // 带上 Run 里的身份，Gateway 据此拒绝：答复只能由主人给出。
    let request = MatterAnswerRequest {
        request_key: fresh_key(),
        question,
        answer,
        session: session(),
        run: run(),
    };
    let reply = client
        .matter_answer(&MatterId::from_raw(id), &request)
        .await
        .map_err(|e| e.to_string())?;
    Ok(render::note_reply(&reply))
}

async fn add(client: &KomoClient, mut request: MatterAddRequest) -> Outcome {
    request.session = session();
    request.run = run();
    request.request_key = fresh_key();
    let detail = client
        .matter_add(&request)
        .await
        .map_err(|e| e.to_string())?;
    Ok(render::matter_changed(&detail))
}

async fn act(
    client: &KomoClient,
    kind: MatterKind,
    target: Target,
    verb: MatterVerb,
    mut request: MatterActionRequest,
) -> Outcome {
    request.kind = Some(kind);
    request.expected_revision = target.revision;
    request.session = session();
    request.run = run();
    request.request_key = fresh_key();
    let detail = client
        .matter_act(&MatterId::from_raw(target.id), verb, &request)
        .await
        .map_err(|e| e.to_string())?;
    Ok(render::matter_changed(&detail))
}

async fn list(client: &KomoClient, kind: MatterKind, all: bool) -> Outcome {
    let response = client
        .matters(&MatterListQuery {
            kind: Some(kind),
            all,
            session: session(),
        })
        .await
        .map_err(|e| e.to_string())?;
    Ok(render::matter_list(&response))
}

async fn show(client: &KomoClient, id: &str) -> Outcome {
    let detail = client
        .matter(&MatterId::from_raw(id), session().as_ref())
        .await
        .map_err(|e| e.to_string())?;
    Ok(render::matter_show(&detail))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_trigger_argument_becomes_one_monitor_trigger_or_an_error() {
        let monitor = TriggerArg {
            monitor: "sess-1:#3f2a".into(),
        }
        .into_request()
        .unwrap();
        assert_eq!(
            monitor.trigger,
            Some(MatterTrigger::parse_monitor("sess-1:3f2a").unwrap())
        );
        for bad in ["没有冒号", "", "sess-1:"] {
            let arg = TriggerArg {
                monitor: bad.into(),
            };
            assert!(arg.into_request().is_err(), "{bad:?}");
        }
    }
}
