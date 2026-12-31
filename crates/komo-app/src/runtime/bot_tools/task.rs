//! `tools.task`：在后台跑、之后会叫醒你的事——派出去的任务、定时、转后台的命令，以及别的 bot。
//!
//! 短号共用一种写法（`#k3x9qa`），`list { id }` / `stop` 按清单认出它是哪一种。

use std::collections::HashMap;

use async_trait::async_trait;
use komo_kernel::durable::SessionKind;
use komo_kernel::protocol::bot_message::{BotMessageKind, BotSendRequest};
use komo_kernel::protocol::http::{
    AutomationCreateRequest, CommandReply, ErrorCode, JobSummary, JobWaitRequest, TaskListQuery,
    TaskSummary, WorkerSendRequest, WorkerStartRequest,
};
use komo_kernel::types::ids::SessionId;
use komo_kernel::types::model::Effort;
use serde::{Deserialize, Serialize};

use super::render::{self, Dispatcher};
use super::{Action, Call, Effect, text};
use crate::bot::bot_messages::{self, Sent};
use crate::chat::sessions::task_handle;
use crate::error::{OperationError, OperationResult};
use crate::runtime::guard;

#[derive(Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Task {
    Start(Box<Start>),
    Schedule(Box<Schedule>),
    List {
        #[serde(default)]
        id: Option<String>,
        #[serde(default)]
        all: bool,
    },
    Send {
        id: String,
        prompt: String,
        #[serde(default)]
        model: Option<String>,
        #[serde(default)]
        effort: Option<Effort>,
        #[serde(default)]
        contract: Option<serde_json::Value>,
        #[serde(default)]
        item: Option<String>,
        #[serde(default)]
        again: bool,
    },
    Wait {
        id: String,
        #[serde(default)]
        timeout_s: Option<u64>,
    },
    Stop {
        id: String,
    },
    Message {
        #[serde(default)]
        to: Option<String>,
        #[serde(default)]
        reply: Option<String>,
        #[serde(default)]
        kind: Option<BotMessageKind>,
        text: String,
        #[serde(default)]
        subject: Option<String>,
        #[serde(default)]
        item: Option<String>,
        #[serde(default)]
        again: bool,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Start {
    title: String,
    prompt: String,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    effort: Option<Effort>,
    #[serde(default)]
    fork: bool,
    #[serde(default)]
    contract: Option<serde_json::Value>,
    #[serde(default)]
    item: Option<String>,
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    worktree: bool,
    #[serde(default)]
    keep: Option<String>,
    #[serde(default)]
    secrets: Vec<String>,
    #[serde(default)]
    again: bool,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Schedule {
    #[serde(default)]
    after: Option<String>,
    #[serde(default)]
    at: Option<String>,
    #[serde(default)]
    every: Option<String>,
    #[serde(default)]
    cron: Option<String>,
    #[serde(default)]
    timezone: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    prompt: String,
    #[serde(default)]
    item: Option<String>,
    #[serde(default)]
    precheck: Option<String>,
    #[serde(default)]
    once: bool,
    #[serde(default)]
    until: Option<String>,
    #[serde(default)]
    again: bool,
}

/// `20m` / `2h` / `90s` / `1d` 换成秒；不带单位按分钟。
fn seconds(raw: &str) -> OperationResult<u64> {
    let raw = raw.trim();
    let bad = || OperationError::invalid(format!("`{raw}` 看不懂：写 20m、2h、90s、1d 这样的"));
    let split = raw.find(|c: char| !c.is_ascii_digit()).unwrap_or(raw.len());
    let (digits, unit) = raw.split_at(split);
    let value: u64 = digits.parse().map_err(|_| bad())?;
    let factor = match unit {
        "s" => 1,
        "" | "m" | "min" => 60,
        "h" => 3600,
        "d" => 86_400,
        _ => return Err(bad()),
    };
    value.checked_mul(factor).ok_or_else(bad)
}

/// `never` 是 0（不自动归档），其余同 [`seconds`]。
fn keep_seconds(raw: &str) -> OperationResult<u64> {
    if raw.trim().eq_ignore_ascii_case("never") {
        return Ok(0);
    }
    seconds(raw)
}

fn sent(sent: Result<Sent, String>, verb: &str) -> OperationResult<CommandReply> {
    let sent = sent.map_err(|why| OperationError::new(ErrorCode::Denied, why))?;
    let view = &sent.view;
    let what = match &view.subject {
        Some(subject) => subject.clone(),
        None => view.body.chars().take(40).collect(),
    };
    let again = if sent.repeated {
        "（之前已经发过）"
    } else {
        ""
    };
    Ok(CommandReply {
        text: format!(
            "{verb} {}（{}）：{what}{again}",
            view.to_name,
            view.kind.label()
        ),
        handle: Some(view.id.clone()),
    })
}

#[async_trait]
impl Action for Task {
    const NAME: &'static str = "task";
    const DESCRIPTION: &'static str = "在后台跑、之后会叫醒你的事。派完或登记完，这一轮就可以结束。\n\
        - start { title, prompt }：派一个看不到这段对话的后台任务；改代码的给 cwd 仓库目录和 worktree: true\n\
        - schedule { after | at | every | cron, prompt }：到点叫醒你一次，或定时重复；等一个条件用 { every: \"5m\", precheck: \"命令\", once: true }\n\
        - list { all? }：任务、定时、转后台的命令、别的 bot；{ id } 看一个的详情和进度\n\
        - send { id, prompt }：给派出去的任务再说一句\n\
        - wait { id, timeout_s? }：等一个转后台的命令或脚本结束，对话里最多 9 秒，不要反复等\n\
        - stop { id }：停下任务或后台命令，或去掉定时\n\
        - message { to, kind, text }：给别的 bot 发消息；{ reply, text } 答复发给你的那条";

    fn parameters() -> serde_json::Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "action": { "type": "string", "enum": ["start", "schedule", "list", "send", "wait", "stop", "message"] },
                "id": { "type": "string", "description": "短号，如 #k3x9qa，# 可省" },
                "all": { "type": "boolean", "description": "带上已结束、已归档的" },
                "title": { "type": "string", "description": "给人看的标题，不超过 30 字" },
                "prompt": { "type": "string", "description": "start / send：交给任务的话，它只看得见这段；schedule：到点时给自己的备注，或每次要做什么" },
                "model": { "type": "string", "description": "用哪个模型（配置里的名字）；省略用你的默认模型" },
                "effort": { "type": "string", "description": "推理档位，按所选模型支持的来" },
                "fork": { "type": "boolean", "description": "带着这段对话此刻的样子起步；不能同时给 model / effort" },
                "contract": { "type": "object", "description": "结果要符合的 JSON Schema；给了它，任务的最后一条回复就是符合它的 JSON" },
                "item": { "type": "string", "description": "关联的事项 ID" },
                "cwd": { "type": "string", "description": "在哪个目录里干活，改代码时指到 git 仓库；省略用你的工作目录" },
                "worktree": { "type": "boolean", "description": "在仓库的一份副本里干活，分支 komo/…" },
                "keep": { "type": "string", "description": "交回后留多久再自动归档，如 2h、3d；never 不归档" },
                "secrets": { "type": "array", "items": { "type": "string" }, "description": "准它用的保险库密钥，只能给你自己能用的" },
                "after": { "type": "string", "description": "多久之后，如 20m、2h；60 秒到 30 天" },
                "at": { "type": "string", "description": "带时区的时刻，如 2026-12-06T09:00:00+08:00" },
                "every": { "type": "string", "description": "间隔，如 1h、1d；不短于 10 分钟，带 precheck 时最短 1 分钟" },
                "cron": { "type": "string", "description": "五字段 cron 表达式" },
                "timezone": { "type": "string", "description": "重复的时区，如 Asia/Shanghai；省略是 UTC" },
                "precheck": { "type": "string", "description": "到点先跑的 shell 命令，退出码 0 才触发；最多 60 秒" },
                "once": { "type": "boolean", "description": "配合 precheck：第一次通过就叫醒你一次，然后结束" },
                "until": { "type": "string", "description": "重复的截止：时刻或 2h、1d" },
                "timeout_s": { "type": "integer", "minimum": 0, "description": "最多等几秒" },
                "to": { "type": "string", "description": "收件 bot 的名字或 id，list 里有" },
                "kind": { "type": "string", "enum": ["question", "handoff", "status"], "description": "question 问一句等答复；handoff 把事交给它；status 只告知，不唤醒它" },
                "reply": { "type": "string", "description": "要答复的消息 id" },
                "subject": { "type": "string", "description": "一行主题" },
                "text": { "type": "string", "description": "消息正文" },
                "again": { "type": "boolean", "description": "同样的内容真的要再来一次；默认同一轮里只算一次" }
            },
            "required": ["action"],
            "additionalProperties": false
        })
    }

    fn effect(&self) -> Effect {
        match self {
            Task::List { .. } | Task::Wait { .. } => Effect::Read,
            Task::Start(_) | Task::Schedule(_) | Task::Send { .. } | Task::Message { .. } => {
                Effect::Keyed
            }
            Task::Stop { .. } => Effect::Write,
        }
    }

    fn in_look_around(&self) -> bool {
        matches!(self, Task::List { .. })
    }

    async fn run(self, call: &Call) -> OperationResult<CommandReply> {
        let caller = call.who.clone();
        let request_key = call.key.clone();
        match self {
            Task::Start(start) => {
                // 要复制一份仓库、开一条分支。
                if start.worktree || start.cwd.is_some() {
                    guard::refuse_read_only(&call.ctx, "派写代码的任务")?;
                }
                let keep_secs = start.keep.as_deref().map(keep_seconds).transpose()?;
                let cwd = match &start.cwd {
                    None => None,
                    Some(raw) => Some(
                        tokio::fs::canonicalize(call.ctx.cwd.join(raw))
                            .await
                            .map_err(|error| {
                                OperationError::invalid(format!("cwd {raw} 打不开：{error}"))
                            })?
                            .to_string_lossy()
                            .into_owned(),
                    ),
                };
                let request = WorkerStartRequest {
                    caller,
                    request_key,
                    title: start.title,
                    prompt: start.prompt,
                    model: start.model,
                    effort: start.effort,
                    fork: start.fork,
                    contract: start.contract,
                    item: start.item,
                    worktree: start.worktree,
                    cwd,
                    keep_secs,
                    secrets: start.secrets,
                };
                call.app.workers().start(request).await
            }
            Task::Schedule(schedule) => {
                if let Some(precheck) = &schedule.precheck {
                    guard::check_precheck(&call.app, precheck, &call.ctx)?;
                }
                let after_secs = schedule.after.as_deref().map(seconds).transpose()?;
                // 原样写进到点的抬头，让被叫醒的那一轮知道当时登记的是什么。
                let command = format!(
                    "tools.task({})",
                    serde_json::to_string(&Task::Schedule(schedule.clone())).unwrap_or_default()
                );
                let request = AutomationCreateRequest {
                    caller: Some(caller),
                    request_key,
                    after_secs,
                    at: schedule.at,
                    every: schedule.every,
                    cron: schedule.cron,
                    timezone: schedule.timezone,
                    item: schedule.item,
                    title: schedule.title,
                    prompt: schedule.prompt,
                    precheck: schedule.precheck,
                    once: schedule.once,
                    until: schedule.until,
                    command,
                };
                call.app.automations().create(request).await
            }
            Task::List { id: None, all } => list(call, all).await.map(text),
            Task::List { id: Some(id), .. } => show(call, &id).await.map(text),
            Task::Send {
                id,
                prompt,
                model,
                effort,
                contract,
                item,
                ..
            } => {
                let request = WorkerSendRequest {
                    caller,
                    request_key,
                    prompt,
                    model,
                    effort,
                    contract,
                    item,
                };
                call.app.workers().send(&id, request).await
            }
            Task::Wait { id, timeout_s } => {
                let request = JobWaitRequest {
                    timeout_secs: timeout_s,
                };
                call.app.jobs().wait(&id, request).await
            }
            Task::Stop { id } => match find(call, &id).await? {
                Found::Worker(task) => {
                    let task = call.app.workers().stop(task.session.as_str()).await?;
                    Ok(text(render::task_stopped(&task)))
                }
                Found::Job(job) => {
                    let job = call.app.jobs().stop(&job.handle).await?;
                    Ok(text(format!("#{}「{}」已停下", job.handle, job.title)))
                }
                Found::Automation => {
                    call.app
                        .automations()
                        .remove(&id, Some(&caller.session), Some(&caller.run))
                        .await
                }
            },
            Task::Message {
                to: Some(to),
                reply: None,
                kind,
                text: body,
                subject,
                item,
                ..
            } => {
                let kind = kind.ok_or_else(|| {
                    OperationError::invalid("要给 kind：question、handoff 或 status")
                })?;
                let request = BotSendRequest {
                    caller,
                    request_key,
                    to,
                    kind,
                    item,
                    subject,
                    body,
                };
                sent(
                    bot_messages::send(call.app.bots(), request).await?,
                    "已发给",
                )
            }
            Task::Message {
                to: None,
                reply: Some(id),
                text: body,
                ..
            } => sent(
                bot_messages::reply(call.app.bots(), &caller, request_key.to_string(), &id, body)
                    .await?,
                "已答复",
            ),
            Task::Message { .. } => Err(OperationError::invalid(
                "发给别的 bot 写 to，答复收到的消息写 reply，两个给一个",
            )),
        }
    }
}

enum Found {
    Worker(TaskSummary),
    Job(JobSummary),
    Automation,
}

/// 短号是哪一种。对话与定时会话也在任务清单里，但不归这个工具管：说清它是什么，不去停它。
async fn find(call: &Call, id: &str) -> OperationResult<Found> {
    let raw = id.trim();
    let wanted = raw.trim_start_matches('#').to_ascii_lowercase();
    let query = TaskListQuery {
        all: true,
        ..Default::default()
    };
    let tasks = call.app.workers().list_tasks(query).await?.tasks;
    if let Some(task) = tasks
        .into_iter()
        .find(|task| task.session.as_str() == raw || task.handle == wanted)
    {
        return match render::not_a_worker(&task, &call.who.session) {
            Some(why) => Err(OperationError::invalid(why)),
            None => Ok(Found::Worker(task)),
        };
    }
    let jobs = call.app.jobs().list(true).await?.jobs;
    if let Some(job) = jobs.into_iter().find(|job| job.handle == wanted) {
        return Ok(Found::Job(job));
    }
    Ok(Found::Automation)
}

async fn show(call: &Call, id: &str) -> OperationResult<String> {
    match find(call, id).await? {
        Found::Worker(task) => {
            let status = call
                .app
                .workers()
                .status(&task.handle, Some(&call.who.session))
                .await?;
            Ok(status.text)
        }
        Found::Job(job) => Ok(render::job(&job, call.app.base.clock.now())),
        Found::Automation => {
            let automations = call.app.automations();
            let detail = automations.show(id).await?;
            let runs = automations.runs(id).await?.runs;
            Ok(render::automation(&detail, &runs))
        }
    }
}

async fn list(call: &Call, all: bool) -> OperationResult<String> {
    let me = &call.who.session;
    let query = TaskListQuery {
        all,
        ..Default::default()
    };
    let tasks = call.app.workers().list_tasks(query).await?.tasks;
    let by = dispatchers(call, &tasks).await;
    let now = call.app.base.clock.now();
    let jobs = call.app.jobs().list(all).await?.jobs;
    let automations = call.app.automations().list(all).await?.automations;
    let bot = bot_messages::bot_of_caller(call.app.bots(), &call.who).await?;
    let peers = bot_messages::peers(call.app.bots(), Some(&bot));

    let mut sections = vec![(
        "任务",
        tasks
            .iter()
            .filter(|task| render::is_worker(task))
            .map(|task| render::worker(task, me, &by))
            .collect::<Vec<_>>(),
    )];
    sections.push((
        "转后台的命令",
        jobs.iter().map(|job| render::job(job, now)).collect(),
    ));
    sections.push((
        "定时",
        automations.iter().map(render::automation_line).collect(),
    ));
    sections.push((
        "别的 bot",
        peers
            .iter()
            .filter(|peer| !peer.me)
            .map(render::peer)
            .collect(),
    ));
    let out: Vec<String> = sections
        .into_iter()
        .filter(|(_, lines)| !lines.is_empty())
        .map(|(title, lines)| format!("{title}\n{}", lines.join("\n")))
        .collect();
    if out.is_empty() {
        return Ok("没有在后台跑的事".into());
    }
    Ok(out.join("\n\n"))
}

/// 每个任务的派出方：清单里有的直接认，没有的（主对话、已归档的会话）查一次会话。
async fn dispatchers(call: &Call, tasks: &[TaskSummary]) -> HashMap<SessionId, Dispatcher> {
    let mut known: HashMap<SessionId, Dispatcher> = tasks
        .iter()
        .map(|task| {
            let by = Dispatcher {
                handle: task.handle.clone(),
                title: task.title.clone(),
                main: false,
            };
            (task.session.clone(), by)
        })
        .collect();
    let Ok(core) = call.app.core() else {
        return known;
    };
    for by in tasks.iter().filter_map(|task| task.dispatched_by.as_ref()) {
        if known.contains_key(by) {
            continue;
        }
        if let Ok(record) = core.session(by.as_str()).await {
            let found = Dispatcher {
                handle: task_handle(record.root_conversation),
                title: record.title.unwrap_or_default(),
                main: record.kind == SessionKind::Main,
            };
            known.insert(by.clone(), found);
        }
    }
    known
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_read_with_a_unit_and_default_to_minutes() {
        assert_eq!(seconds("20m").unwrap(), 1200);
        assert_eq!(seconds("90s").unwrap(), 90);
        assert_eq!(seconds("1d").unwrap(), 86_400);
        assert_eq!(seconds("15").unwrap(), 900);
        assert!(seconds("tomorrow").is_err());
        assert!(seconds("99999999999999999999d").is_err());
        assert_eq!(keep_seconds("never").unwrap(), 0);
        assert_eq!(keep_seconds("3d").unwrap(), 3 * 86_400);
        assert!(keep_seconds("forever").is_err());
    }
}
