//! `komo worker …` 与 `komo monitor start`（`docs/lean.md` §2.2）：模型在脚本的 shell 里调的编排命令。
//!
//! 在 Run 里跑时 CLI 读 `KOMO_SESSION` / `KOMO_RUN` / `KOMO_CALL` 表明调用方（Gateway 核对
//! `KOMO_RUN` 是那个会话此刻的 Run；身份只防误用）。写操作的请求键是
//! `cli:{run}:{sha256(规范化请求体)}`：同一条命令重发（重试、重启后模型重跑）得到同一个回话，
//! 不产生第二遍效果；`--again` 把 `KOMO_CALL` 拼进键，强制新建。
//!
//! 输出两行：第一行回执给人读，第二行 `handle=…` 给脚本读。失败退出码非 0，错误正文写明为什么被拒
//! 和下一步怎么做。长文本（prompt）从 stdin 读。

use std::collections::HashMap;
use std::io::{IsTerminal, Read};
use std::path::PathBuf;

use clap::Subcommand;
use komo_client::KomoClient;
use komo_client::render::{self, Dispatcher};
use komo_kernel::durable::context_edit::{EditOp, EditRequest};
use komo_kernel::protocol::http::{
    AutomationCreateRequest, AutomationSummary, CallerIdentity, CommandReply, ContextEditRequest,
    LookAroundSetRequest, MonitorStartRequest, SuggestionAddRequest, TaskListResponse,
    WorkerSendRequest, WorkerStartRequest,
};
use komo_kernel::types::agent::LookAroundFrequency;
use komo_kernel::types::digest::ContentHash;
use komo_kernel::types::ids::{RequestKey, RunId, SessionId};
use komo_kernel::types::model::Effort;
use serde::Serialize;

use crate::commands::Outcome;

#[derive(Subcommand)]
pub enum WorkerCommand {
    /// 派一个看不到这段对话的后台 worker；prompt 从 stdin 读。做完会唤醒你，派完这一轮就可以结束。
    Start {
        /// 给人看的标题，建议不超过 30 字。
        #[arg(long)]
        title: String,
        /// 用哪个模型（配置里的 alias）；省略用你的默认模型。
        #[arg(long)]
        model: Option<String>,
        /// 推理档位，按所选模型支持的档位校验。
        #[arg(long)]
        effort: Option<String>,
        /// 带着这段对话此刻的样子起步（不能同时给 --model / --effort）。
        #[arg(long)]
        fork: bool,
        /// 结果契约：一份 JSON Schema 对象的文件；worker 的最后一条回复要给符合它的 JSON。
        #[arg(long, value_name = "FILE")]
        contract: Option<PathBuf>,
        /// 这个 worker 为哪个 Item 工作（必须是未结案的）；交回时往那个 Item 写一条 report 评论。
        #[arg(long)]
        item: Option<String>,
        /// 在它自己的 git worktree 里干活（工作目录得是 git 仓库；分支 komo/…，不自动清理）。
        #[arg(long)]
        worktree: bool,
        /// 交回后留多久再自动归档，例如 2h、3d；never = 不自动归档。省略按配置（默认 3 天）。
        #[arg(long)]
        keep: Option<String>,
        /// 同一条命令再派一个新的（默认重发同一条命令得到的是同一个 worker）。
        #[arg(long)]
        again: bool,
    },
    /// 给自己派出去的 worker 再说一句；话从 stdin 读。它正忙时并进它的下一步。
    Send {
        /// worker 的短号（`worker start` 回执里的 `#xxxxxx`，`#` 可省）。
        handle: String,
        #[arg(long)]
        model: Option<String>,
        #[arg(long)]
        effort: Option<String>,
        #[arg(long, value_name = "FILE")]
        contract: Option<PathBuf>,
        /// 核对这个 worker 绑定的 Item 没变：一个 worker 只为一个 Item 工作，换 Item 要新开一个。
        #[arg(long)]
        item: Option<String>,
        /// 同一句话再说一遍（默认重发同一条命令只算一次）。
        #[arg(long)]
        again: bool,
    },
    /// 一个 worker 此刻在做什么：跑了几轮、最近的输出，不打扰它。
    Status {
        /// worker 的短号。
        handle: String,
    },
    /// worker 清单：只列用 `komo worker start` 派出去的 worker，对话与定时会话不列。
    /// 每行标出派出方：你所在的会话派的标「你派的」，别的会话派的标「由 #短号「标题」派」。
    List {
        /// 带上已归档的。
        #[arg(long)]
        all: bool,
    },
    /// 停下一个 worker；之后晚到的监听事件不再起轮次。在 Run 里不能停自己所在的会话、对话或定时会话。
    Stop {
        /// worker 的短号（`#` 可省）或会话 id。
        id: String,
    },
    /// 归档一个 worker：从清单和侧栏收进「已归档」，内容都在，`worker unarchive` 拿回来。
    /// 还在跑的会被拒；加 --stop 先停下再归档。只管 worker：对话、定时会话、主对话不归它管。
    Archive {
        /// worker 的短号（`#` 可省）或会话 id。
        id: String,
        /// 还在跑就先停下（取消在跑的一轮、撤回排着的输入、停掉它的监听）再归档。
        #[arg(long)]
        stop: bool,
    },
    /// 把归档（或删除）了的 worker 拿回来：回到清单和侧栏，之后能再追问。
    Unarchive {
        /// worker 的短号（`#` 可省）或会话 id。
        id: String,
    },
    /// 删除一个 worker：在跑的先停下，再逻辑删除（内容不动，不是 purge）。之后任何清单都不列它，
    /// 只有 `worker list --all` 看得到，`worker unarchive` 仍能拿回来。
    Delete {
        /// worker 的短号（`#` 可省）或会话 id。
        id: String,
    },
}

/// 脚本里的 shell 带的身份：缺 `KOMO_SESSION` / `KOMO_RUN` 就是不在 Run 里。
pub struct Identity {
    session: SessionId,
    run: RunId,
    call: Option<String>,
}

fn from_env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

impl Identity {
    pub fn from_env() -> Option<Identity> {
        Some(Identity {
            session: SessionId::from_raw(from_env("KOMO_SESSION")?),
            run: RunId::from_raw(from_env("KOMO_RUN")?),
            call: from_env("KOMO_CALL"),
        })
    }

    pub(crate) fn require(what: &str) -> Result<Identity, String> {
        Identity::from_env().ok_or_else(|| {
            format!(
                "{what} 只能在 komo 起的那一轮的 shell 里跑（要有 KOMO_SESSION / KOMO_RUN）；\
                 终端里想看状态用 `komo worker list` / `komo monitor list`"
            )
        })
    }

    /// 在 Run 里就带上身份（改设置的命令据此拒掉别的 bot 起的轮次），终端里是 `None`。
    pub fn ambient_caller() -> Option<CallerIdentity> {
        Identity::from_env().map(|me| me.caller())
    }

    pub(crate) fn caller(&self) -> CallerIdentity {
        CallerIdentity {
            session: self.session.clone(),
            run: self.run.clone(),
            call: self.call.clone(),
        }
    }

    /// `cli:{run}:{sha256(请求体)}`；`--again` 拼上 `KOMO_CALL`。
    pub(crate) fn key(&self, body: &impl Serialize, again: bool) -> Result<RequestKey, String> {
        let digest = ContentHash::of_json(body).map_err(|e| e.to_string())?;
        let key = match (again, &self.call) {
            (true, Some(call)) => format!("cli:{}:{call}:{digest}", self.run),
            _ => format!("cli:{}:{digest}", self.run),
        };
        Ok(RequestKey::new(key))
    }
}

/// 回执两行：人读的一行，机读的 `handle=…`。
fn render(reply: &CommandReply) -> String {
    match &reply.handle {
        Some(handle) => format!("{}\nhandle={handle}", reply.text),
        None => reply.text.clone(),
    }
}

pub(crate) fn read_prompt(what: &str) -> Result<String, String> {
    let mut stdin = std::io::stdin();
    if stdin.is_terminal() {
        return Err(format!(
            "{what} 的内容从 stdin 读：例如 `komo {what} … <<'EOF'` 后面接多行文字再写 EOF"
        ));
    }
    let mut text = String::new();
    stdin
        .read_to_string(&mut text)
        .map_err(|e| format!("读 stdin 失败：{e}"))?;
    Ok(text.trim_end().to_owned())
}

fn read_contract(path: Option<&PathBuf>) -> Result<Option<serde_json::Value>, String> {
    let Some(path) = path else { return Ok(None) };
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("读不了 --contract {}：{e}", path.display()))?;
    serde_json::from_str(&text)
        .map(Some)
        .map_err(|e| format!("--contract {} 不是合法 JSON：{e}", path.display()))
}

fn effort(raw: Option<String>) -> Option<Effort> {
    raw.map(Effort::new)
}

/// 这条命令是不是要在 Run 里跑（决定连接方式：Run 里只连本机，不启动 Gateway）。
pub fn needs_run(command: &WorkerCommand) -> bool {
    matches!(
        command,
        WorkerCommand::Start { .. } | WorkerCommand::Send { .. }
    )
}

pub async fn worker(client: &KomoClient, command: WorkerCommand) -> Outcome {
    match command {
        WorkerCommand::Start {
            title,
            model,
            effort: effort_arg,
            fork,
            contract,
            item,
            worktree,
            keep,
            again,
        } => {
            let who = Identity::require("komo worker start")?;
            let keep_secs = keep.as_deref().map(keep_seconds).transpose()?;
            let prompt = read_prompt("worker start")?;
            let contract = read_contract(contract.as_ref())?;
            let effort = effort(effort_arg);
            let key = who.key(
                &serde_json::json!({
                    "title": title, "prompt": prompt, "model": model,
                    "effort": effort, "fork": fork, "contract": contract,
                    "item": item, "worktree": worktree, "keep": keep_secs,
                }),
                again,
            )?;
            let reply = client
                .worker_start(&WorkerStartRequest {
                    caller: who.caller(),
                    request_key: key,
                    title,
                    prompt,
                    model,
                    effort,
                    fork,
                    contract,
                    item,
                    worktree,
                    keep_secs,
                })
                .await
                .map_err(|e| e.to_string())?;
            Ok(render(&reply))
        }
        WorkerCommand::Send {
            handle,
            model,
            effort: effort_arg,
            contract,
            item,
            again,
        } => {
            let who = Identity::require("komo worker send")?;
            let prompt = read_prompt("worker send")?;
            let contract = read_contract(contract.as_ref())?;
            let effort = effort(effort_arg);
            let key = who.key(
                &serde_json::json!({
                    "handle": handle.trim_start_matches('#'), "prompt": prompt,
                    "model": model, "effort": effort, "contract": contract, "item": item,
                }),
                again,
            )?;
            let reply = client
                .worker_send(
                    &handle,
                    &WorkerSendRequest {
                        caller: who.caller(),
                        request_key: key,
                        prompt,
                        model,
                        effort,
                        contract,
                        item,
                    },
                )
                .await
                .map_err(|e| e.to_string())?;
            Ok(render(&reply))
        }
        WorkerCommand::Status { handle } => {
            let session = Identity::from_env().map(|who| who.session);
            let reply = client
                .worker_status(&handle, session.as_ref())
                .await
                .map_err(|e| e.to_string())?;
            Ok(reply.text)
        }
        WorkerCommand::List { all } => {
            let me = from_env("KOMO_SESSION").map(SessionId::from_raw);
            let response = client.list_workers(all).await.map_err(|e| e.to_string())?;
            let dispatchers = dispatchers(client, &response, me.as_ref()).await;
            Ok(render::worker_list(&response, me.as_ref(), &dispatchers))
        }
        WorkerCommand::Stop { id } => {
            // `/v1/tasks/{id}/stop` 是操作者的接口，什么会话都停。Run 里的模型常把自己所在的对话误当成
            // 别人派的 worker，所以在 Run 里先核对：自己、对话、定时会话都不停（终端里照旧）。
            if let Some(me) = from_env("KOMO_SESSION").map(SessionId::from_raw) {
                let wanted = id.trim().trim_start_matches('#').to_ascii_lowercase();
                let tasks = client
                    .list_workers(true)
                    .await
                    .map_err(|e| e.to_string())?
                    .tasks;
                if let Some(why) = tasks
                    .iter()
                    .find(|task| task.session.as_str() == id.trim() || task.handle == wanted)
                    .and_then(|task| render::not_a_worker(task, &me))
                {
                    return Err(format!("停不了：{why}"));
                }
            }
            crate::commands::task_stop(client, &id).await
        }
        WorkerCommand::Archive { id, stop } => {
            let task = find_worker(client, &id, "归档不了").await?;
            let response = client
                .archive_session(&task.session, stop)
                .await
                .map_err(|e| format!("归档不了：{e}"))?;
            let mut text = if response.cancelled.is_empty() {
                format!(
                    "#{} 已归档；`komo worker unarchive #{}` 拿回来",
                    task.handle, task.handle
                )
            } else {
                format!(
                    "#{} 已停下并归档（取消了 {} 条没跑完的 Run）；`komo worker unarchive #{}` 拿回来",
                    task.handle,
                    response.cancelled.len(),
                    task.handle
                )
            };
            for notice in &response.notices {
                text.push('\n');
                text.push_str(notice);
            }
            Ok(text)
        }
        WorkerCommand::Unarchive { id } => {
            let task = find_worker(client, &id, "拿不回来").await?;
            client
                .restore_session(&task.session)
                .await
                .map_err(|e| format!("拿不回来：{e}"))?;
            Ok(format!("#{} 已取消归档，回到 worker 清单", task.handle))
        }
        WorkerCommand::Delete { id } => {
            let task = find_worker(client, &id, "删不了").await?;
            let response = client
                .remove_session(&task.session)
                .await
                .map_err(|e| format!("删不了：{e}"))?;
            let mut text = format!(
                "#{} 已删除（内容还在：`komo worker list --all` 看得到，`komo worker unarchive #{}` 拿回来）",
                task.handle, task.handle
            );
            if !response.cancelled.is_empty() {
                text.push_str(&format!(
                    "；取消了 {} 条没跑完的 Run",
                    response.cancelled.len()
                ));
            }
            for notice in &response.notices {
                text.push('\n');
                text.push_str(notice);
            }
            Ok(text)
        }
    }
}

/// `worker archive|unarchive|delete` 的目标：短号（`#` 可省）或会话 id，在含已归档的清单里找。
/// 不是 worker 时照 `worker stop` 的口径说清它是什么（`why` 是报错开头，如「归档不了」）；
/// 清单里没有的（主对话不进任务清单）再按会话 id 查一次，认出主对话。
async fn find_worker(
    client: &KomoClient,
    id: &str,
    why: &str,
) -> Result<komo_kernel::protocol::http::TaskSummary, String> {
    let me = from_env("KOMO_SESSION").map(SessionId::from_raw);
    let raw = id.trim();
    let wanted = raw.trim_start_matches('#').to_ascii_lowercase();
    let tasks = client
        .list_workers(true)
        .await
        .map_err(|e| e.to_string())?
        .tasks;
    if let Some(task) = tasks
        .into_iter()
        .find(|task| task.session.as_str() == raw || task.handle == wanted)
    {
        if let Some(reason) = render::not_a_worker_for(&task, me.as_ref()) {
            return Err(format!("{why}：{reason}"));
        }
        return Ok(task);
    }
    if !raw.is_empty()
        && let Ok(detail) = client.session(&SessionId::from_raw(raw)).await
    {
        let label = match detail.summary.task.as_deref() {
            Some(handle) => format!("#{}", handle.trim_start_matches('#')),
            None => raw.to_owned(),
        };
        return Err(match detail.summary.kind.as_str() {
            "main" => format!("{why}：{label} 是主对话，不是 worker"),
            _ => format!("{why}：{raw} 不是 worker"),
        });
    }
    Err(format!(
        "{why}：找不到 worker #{wanted}；`komo worker list --all` 看全部的短号"
    ))
}

/// 清单里每个 worker 的派出方：先从清单本身认（对话、定时会话、别的 worker 都在里面），认不出的
/// （主对话、没列出来的已归档会话）逐个查会话补上；查不到就不补，那一行只写会话 id。
async fn dispatchers(
    client: &KomoClient,
    response: &TaskListResponse,
    me: Option<&SessionId>,
) -> HashMap<SessionId, Dispatcher> {
    let mut known = render::dispatchers_in(response);
    let mut missing: Vec<SessionId> = Vec::new();
    for by in response
        .tasks
        .iter()
        .filter(|task| render::is_worker(task))
        .filter_map(|task| task.dispatched_by.as_ref())
    {
        if Some(by) != me && !known.contains_key(by) && !missing.contains(by) {
            missing.push(by.clone());
        }
    }
    for by in missing {
        if let Ok(detail) = client.session(&by).await {
            let summary = detail.summary;
            known.insert(
                by,
                Dispatcher {
                    handle: summary.task,
                    title: summary.title,
                    main: summary.kind == "main",
                },
            );
        }
    }
    known
}

/// `komo monitor start` 的参数（挂在 main.rs 的 `MonitorCommand::Start` 上）。
#[derive(clap::Args, Default)]
pub struct MonitorStart {
    /// 给人看的标题，建议不超过 30 字。
    #[arg(long)]
    pub title: String,
    /// 最长跑多久：30m、2h（省略 = 30 分钟）。
    #[arg(long)]
    pub timeout: Option<String>,
    /// 脚本只读、重跑无副作用：Gateway 重启后按原句柄自动重挂。
    #[arg(long)]
    pub resume_after_restart: bool,
    /// 只在进程退出时唤醒一次，带退出码和输出末尾。
    #[arg(long)]
    pub on_exit: bool,
    /// 构建也按 stdout 合批唤醒。
    #[arg(long, conflicts_with = "on_exit")]
    pub stream: bool,
    /// 仅在执行失败时唤醒。
    #[arg(long, conflicts_with_all = ["stream", "on_exit", "silent", "item"])]
    pub on_failure: bool,
    /// 只记录执行结果，不唤醒。
    #[arg(long, conflicts_with_all = ["stream", "on_exit", "item"])]
    pub silent: bool,
    /// 把这个监听挂到哪个 Item 上（记进它的触发器，之后 `komo item wait --wake monitor:#…` 用它）。
    #[arg(long)]
    pub item: Option<String>,
    /// 同一条命令再挂一个新的（默认重发同一条命令得到的是同一个监听）。
    #[arg(long)]
    pub again: bool,
    /// 脚本。
    #[arg(last = true, required = true)]
    pub script: Vec<String>,
    #[arg(skip)]
    pub wait: bool,
    #[arg(skip)]
    pub expected_revision: Option<u32>,
}

/// `30m` / `2h` / `45`（分钟）。
fn minutes(raw: &str) -> Result<u64, String> {
    let raw = raw.trim();
    let (digits, unit) = match raw.char_indices().find(|(_, c)| !c.is_ascii_digit()) {
        Some((at, _)) => raw.split_at(at),
        None => (raw, "m"),
    };
    let value: u64 = digits
        .parse()
        .map_err(|_| format!("--timeout `{raw}` 看不懂：写 30m、2h 这样的"))?;
    match unit {
        "m" | "min" => Ok(value),
        "h" => Ok(value * 60),
        "d" => Ok(value * 24 * 60),
        _ => Err(format!("--timeout `{raw}` 看不懂：写 30m、2h 这样的")),
    }
}

/// `komo monitor start -- …` 的参数拼成交给 `bash -c` 的一条命令。
///
/// 只有一个参数时它本身就是一条 shell 命令（`-- 'tail -f x | grep y'`），原样用；多个参数时
/// 每个都是 shell 已经拆好的一个词，逐个按单引号转义再拼，引号、空格、`$` 原样到达
/// （直接 `join(" ")` 会把 `bash -c 'a && b'` 拼成 `bash -c a && b`）。
fn shell_command(script: &[String]) -> String {
    match script {
        [one] => one.clone(),
        words => words
            .iter()
            .map(|word| shell_quote(word))
            .collect::<Vec<_>>()
            .join(" "),
    }
}

fn shell_quote(word: &str) -> String {
    let plain = !word.is_empty()
        && word
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-./:=@%+,".contains(&b));
    if plain {
        word.to_owned()
    } else {
        format!("'{}'", word.replace('\'', r"'\''"))
    }
}

fn monitor_on_exit(command: &str, on_exit: bool, stream: bool) -> bool {
    on_exit || (!stream && komo_tools::tools::process::direct_build(command))
}

pub async fn monitor_start(client: &KomoClient, args: MonitorStart) -> Outcome {
    use komo_kernel::types::monitor::MonitorDelivery;
    let who = Identity::require(if args.wait {
        "komo item wait"
    } else {
        "komo monitor start"
    })?;
    let command = shell_command(&args.script);
    let delivery = if args.on_failure {
        Some(MonitorDelivery::Failure)
    } else if args.silent {
        Some(MonitorDelivery::Silent)
    } else {
        None
    };
    let on_exit = delivery.is_none() && monitor_on_exit(&command, args.on_exit, args.stream);
    let wait_for = args.wait.then(|| args.title.clone());
    let timeout_minutes = args.timeout.as_deref().map(minutes).transpose()?;
    let cwd = std::env::current_dir()
        .ok()
        .map(|dir| dir.to_string_lossy().into_owned());
    let mut body = serde_json::json!({
        "title": args.title, "command": command, "cwd": cwd,
        "timeout_minutes": timeout_minutes,
        "resume_after_restart": args.resume_after_restart, "on_exit": on_exit,
        "item": args.item,
    });
    if let Some(delivery) = delivery {
        body["delivery"] = serde_json::json!(delivery);
    }
    if args.wait {
        body["wait"] = true.into();
    }
    let key = who.key(&body, args.again)?;
    let reply = client
        .monitor_start(&MonitorStartRequest {
            caller: who.caller(),
            request_key: key,
            title: args.title,
            command,
            cwd,
            timeout_minutes,
            resume_after_restart: args.resume_after_restart,
            on_exit,
            delivery,
            wait_for,
            expected_revision: args.expected_revision,
            item: args.item,
        })
        .await
        .map_err(|e| e.to_string())?;
    Ok(render(&reply))
}

// ------------------------------------------------------------------- context

/// `komo context …`（`docs/lean.md` §2.2、§4.7）：看和精简自己的上下文。
#[derive(Subcommand)]
pub enum ContextCommand {
    /// 读取任务工作记忆。换任务时清空。仅 --fork 继承，worker 交回时附带笔记。
    Working {
        /// 从 stdin 全量覆盖，最多 4096 字节。JSON 示例 {"goal":"修复","constraints":[],"facts":[{"entry":12,"quote":"ok"}],"decisions":[],"todo":[],"next":"复测"}。facts 仅接受本会话成功工具结果的逐字引用，编号见 show。
        #[arg(long, conflicts_with = "clear")]
        write: bool,
        /// 清空当前任务笔记。
        #[arg(long)]
        clear: bool,
    },
    /// 列出你现在的上下文里能动的条目：`#编号 类型 token 一行摘要`，受保护的（首条输入、最近 2 轮）有标记。
    Show {
        /// 只列这个编号及以后的。
        #[arg(long, value_name = "N")]
        from: Option<u64>,
    },
    /// 删掉 #12 到 #30（写成 12-30，单条写 12）；下一轮生效。工具调用和它的结果必须一起删。
    Drop {
        /// 范围，`show` 里的编号。
        range: String,
    },
    /// 用一段摘要替换 #12 到 #30（写成 12-30，单条写 12）；摘要从 stdin 读，写清之后还要用的事实。
    Replace {
        /// 范围，`show` 里的编号。
        range: String,
    },
}

/// `12-30` / `12`（含两端）。
fn range_of(raw: &str) -> Result<(u64, u64), String> {
    let bad = || {
        format!("范围 `{raw}` 看不懂：写成 12-30（含两端），或单条 12；编号来自 komo context show")
    };
    let number = |part: &str| {
        part.trim()
            .trim_start_matches('#')
            .parse::<u64>()
            .map_err(|_| bad())
    };
    match raw.split_once('-') {
        Some((from, to)) => Ok((number(from)?, number(to)?)),
        None => number(raw).map(|id| (id, id)),
    }
}

pub async fn context(client: &KomoClient, command: ContextCommand) -> Outcome {
    let who = Identity::require("komo context")?;
    let session = who.session.clone();
    match command {
        ContextCommand::Working { write, clear } => {
            if write || clear {
                let update = if write {
                    let memory = serde_json::from_str(&read_prompt("context working --write")?)
                        .map_err(|e| format!("工作记忆 JSON 无效：{e}"))?;
                    komo_kernel::protocol::http::WorkingUpdate::Write { memory }
                } else {
                    komo_kernel::protocol::http::WorkingUpdate::Clear
                };
                let request = komo_kernel::protocol::http::WorkingRequest {
                    caller: who.caller(),
                    update,
                };
                client
                    .update_working(&session, &request)
                    .await
                    .map_err(|e| e.to_string())?;
                Ok("工作记忆已更新".into())
            } else {
                let state = client.working(&session).await.map_err(|e| e.to_string())?;
                serde_json::to_string(&state).map_err(|e| e.to_string())
            }
        }
        ContextCommand::Show { from } => {
            let listing = client
                .context_listing(&session)
                .await
                .map_err(|e| e.to_string())?;
            Ok(komo_kernel::durable::context_edit::render_listing(
                &listing, from,
            ))
        }
        ContextCommand::Drop { range } => {
            let (from, to) = range_of(&range)?;
            edit(client, &who, EditOp::Drop, from, to).await
        }
        ContextCommand::Replace { range } => {
            let (from, to) = range_of(&range)?;
            let summary = read_prompt("context replace")?;
            edit(client, &who, EditOp::Replace { summary }, from, to).await
        }
    }
}

async fn edit(client: &KomoClient, who: &Identity, op: EditOp, from: u64, to: u64) -> Outcome {
    let edit = EditRequest { op, from, to };
    // 同一条命令重发（重试、重启后模型重跑脚本）是同一个键：不登记第二遍。
    let key = who.key(&edit, false)?;
    let reply = client
        .context_edit(
            &who.session,
            &ContextEditRequest {
                edit,
                caller: Some(who.caller()),
                request_key: Some(key),
            },
        )
        .await
        .map_err(|e| e.to_string())?;
    Ok(format!("{}\nhandle={}", reply.message, reply.id))
}

// ---------------------------------------------------------------- automation

#[derive(Subcommand)]
pub enum AutomationCommand {
    /// 登记一个 automation：一次性（--after / --at，到点叫醒你）或重复（--every / --cron，接 Cron）。
    ///
    /// 一次性的只能在 komo 起的那一轮的 shell 里登记；备注从 --note 或 stdin 读，到点写进叫醒你的抬头。
    /// 重复的存在独立的表里，--item 只是可选的关联（关联了的跟着那个 Item 的状态走）；每次触发做什么
    /// （提示词）从 --note 或 stdin 读。
    #[command(group(
        clap::ArgGroup::new("when")
            .required(true)
            .multiple(false)
            .args(["after", "at", "every", "cron"])
    ))]
    Create {
        /// 一次性：多久之后，例如 20m、2h（最短 60 秒，最远 30 天）。
        #[arg(long)]
        after: Option<String>,
        /// 一次性：绝对时刻（RFC 3339，带时区），例如 2026-12-06T09:00:00+08:00。
        #[arg(long)]
        at: Option<String>,
        /// 重复：间隔，例如 10m、1h、1d（不短于 10 分钟；带 --precheck 时最短 1 分钟）。
        #[arg(long)]
        every: Option<String>,
        /// 重复：五字段 cron 表达式。
        #[arg(long)]
        cron: Option<String>,
        /// 重复的时区（IANA 名，例如 Asia/Shanghai）；省略是 UTC。
        #[arg(long)]
        timezone: Option<String>,
        /// 关联的 Item（可选）：关联了的，Item 搁置 / 结案后不再响。
        #[arg(long)]
        item: Option<String>,
        /// 给人看的标题。
        #[arg(long)]
        title: Option<String>,
        /// 备注（一次性）/ 提示词（重复）；不给就读 stdin。
        #[arg(long)]
        note: Option<String>,
        /// 重复：到点先跑这条 shell 命令，退出码 0 才触发，别的退出码跳过这一次（原因记在 runs 里）；
        /// 最多跑 60 秒。手动 run 不问它。
        #[arg(long, value_name = "命令", conflicts_with_all = ["after", "at"])]
        precheck: Option<String>,
        /// 条件等待：配合 --precheck，预检第一次通过就叫醒登记它的会话一次，然后自动结束（「CI 跑完叫我」）。
        #[arg(long, requires = "precheck", conflicts_with_all = ["after", "at"])]
        once: bool,
        /// 重复：截止（RFC 3339 时刻或 2h、1d）。带 --once 的到截止还没触发过，就带「到截止时间仍未满足」
        /// 的抬头触发最后一次；不带 --once 的到点停止调度，不额外触发。
        #[arg(long, value_name = "时刻|时长", conflicts_with_all = ["after", "at"])]
        until: Option<String>,
        /// 同一条命令再登记一个新的（默认重发同一条命令只算一次）。
        #[arg(long)]
        again: bool,
    },
    /// 清单：一次性的与重复的放在一起；默认只列还有效的。
    List {
        /// 带上已经触发 / 取消 / 跑完的。
        #[arg(long)]
        all: bool,
    },
    /// 一个 automation 的详情：时间、备注或提示词、谁在哪个 Run 里登记的。
    Show {
        /// 一次性的短号，或重复的 Item id（可写唯一前缀）。
        id: String,
    },
    /// 去掉一个 automation（一次性的取消、重复的去掉定时）。
    Remove { id: String },
    /// 立刻触发一次重复的 automation（不冒充计划触发）。
    Run { id: String },
    /// 触发历史。
    Runs { id: String },
    /// 领域并进 automation 的核对（只读）：有定时的领域已经是 automation，没有定时的列出来让你决定。
    MigrateAreas,
}

/// `20m` / `2h` / `90s` / `1d` 换成秒；不带单位按分钟。
fn seconds(raw: &str) -> Result<u64, String> {
    let raw = raw.trim();
    let split = raw
        .char_indices()
        .find(|(_, c)| !c.is_ascii_digit())
        .map_or(raw.len(), |(at, _)| at);
    let (digits, unit) = raw.split_at(split);
    let value: u64 = digits
        .parse()
        .map_err(|_| format!("`{raw}` 看不懂：写 20m、2h、90s、1d 这样的"))?;
    let factor = match unit {
        "s" => 1,
        "" | "m" | "min" => 60,
        "h" => 3600,
        "d" => 86_400,
        _ => return Err(format!("`{raw}` 看不懂：写 20m、2h、90s、1d 这样的")),
    };
    Ok(value * factor)
}

/// `--keep`：`never` = 0（不自动归档），其余同 [`seconds`]。
fn keep_seconds(raw: &str) -> Result<u64, String> {
    if raw.trim().eq_ignore_ascii_case("never") {
        return Ok(0);
    }
    seconds(raw)
}

/// 备注 / 提示词：`--note`，没有就读 stdin（终端里不阻塞地等输入，当空）。
fn note_or_stdin(note: Option<String>) -> Result<String, String> {
    if let Some(note) = note {
        return Ok(note);
    }
    let mut stdin = std::io::stdin();
    if stdin.is_terminal() {
        return Ok(String::new());
    }
    let mut text = String::new();
    stdin
        .read_to_string(&mut text)
        .map_err(|e| format!("读 stdin 失败：{e}"))?;
    Ok(text.trim_end().to_owned())
}

/// 登记它的那条命令，原样写进到点的抬头。
fn command_line() -> String {
    let args: Vec<String> = std::env::args().skip(1).collect();
    format!("komo {}", args.join(" "))
}

fn automation_line(automation: &AutomationSummary) -> String {
    let tag = if automation.builtin { " [内置]" } else { "" };
    let mut line = format!(
        "#{} {}{} {} · 「{}」 · {}",
        automation.id,
        automation.kind,
        tag,
        automation.state,
        automation.title.replace(['\n', '\r', '\t'], " "),
        automation.schedule
    );
    if let Some(next) = automation.next {
        line.push_str(&format!(" · 下一次 {next}"));
    }
    if let Some(item) = &automation.item {
        line.push_str(&format!(" · Item {item}"));
    }
    line
}

pub async fn automation(client: &KomoClient, command: AutomationCommand) -> Outcome {
    let who = Identity::from_env();
    let caller = who.as_ref().map(Identity::caller);
    match command {
        AutomationCommand::Create {
            after,
            at,
            every,
            cron,
            timezone,
            item,
            title,
            note,
            precheck,
            once,
            until,
            again,
        } => {
            let after_secs = after.as_deref().map(seconds).transpose()?;
            let prompt = note_or_stdin(note)?;
            let command = command_line();
            let body = serde_json::json!({
                "after": after_secs, "at": at, "every": every, "cron": cron,
                "timezone": timezone, "item": item, "title": title, "prompt": prompt,
                "precheck": precheck, "once": once, "until": until,
            });
            let request_key = match &who {
                Some(who) => who.key(&body, again)?,
                None => komo_client::api::RequestKeys::fresh(jiff::Timestamp::now()),
            };
            let reply = client
                .automation_create(&AutomationCreateRequest {
                    caller,
                    request_key,
                    after_secs,
                    at,
                    every,
                    cron,
                    timezone,
                    item,
                    title,
                    prompt,
                    precheck,
                    once,
                    until,
                    command,
                })
                .await
                .map_err(|e| e.to_string())?;
            Ok(render(&reply))
        }
        AutomationCommand::List { all } => {
            let response = client
                .list_automations(all)
                .await
                .map_err(|e| e.to_string())?;
            if response.automations.is_empty() {
                return Ok("没有 automation".into());
            }
            Ok(response
                .automations
                .iter()
                .map(automation_line)
                .collect::<Vec<_>>()
                .join("\n"))
        }
        AutomationCommand::Show { id } => {
            let detail = client
                .automation_show(&id)
                .await
                .map_err(|e| e.to_string())?;
            let mut out = vec![automation_line(&detail.summary)];
            if let Some(origin) = &detail.origin {
                out.push(origin.clone());
            }
            if let Some(precheck) = &detail.precheck {
                out.push(format!("预检：{precheck}"));
            }
            if detail.trigger_once {
                out.push("条件等待：预检第一次通过就触发一次，然后结束".into());
            }
            if let Some(until) = detail.until {
                out.push(format!("截止：{until}"));
            }
            if !detail.prompt.trim().is_empty() {
                out.push(detail.prompt.clone());
            }
            Ok(out.join("\n"))
        }
        AutomationCommand::Remove { id } => {
            let reply = client
                .automation_remove(&id, caller.as_ref())
                .await
                .map_err(|e| e.to_string())?;
            Ok(render(&reply))
        }
        AutomationCommand::Run { id } => {
            let reply = client
                .automation_run(&id, caller.as_ref())
                .await
                .map_err(|e| e.to_string())?;
            Ok(render(&reply))
        }
        AutomationCommand::Runs { id } => {
            let response = client
                .automation_runs(&id)
                .await
                .map_err(|e| e.to_string())?;
            if response.runs.is_empty() {
                return Ok("还没有触发过".into());
            }
            Ok(response
                .runs
                .iter()
                .map(|run| {
                    let mut line = format!("{} {}", run.at, run.status);
                    if let Some(session) = &run.session {
                        line.push_str(&format!(" · 会话 {session}"));
                    }
                    if let Some(error) = &run.error {
                        line.push_str(&format!(" · {error}"));
                    }
                    line
                })
                .collect::<Vec<_>>()
                .join("\n"))
        }
        AutomationCommand::MigrateAreas => {
            let response = client.area_migration().await.map_err(|e| e.to_string())?;
            let mut out = Vec::new();
            for automation in &response.scheduled {
                out.push(format!("已是 automation：{}", automation_line(automation)));
            }
            for area in &response.unscheduled {
                out.push(format!("没有定时，要转成 Item 还是丢弃由你定：{area}"));
            }
            if out.is_empty() {
                out.push("没有领域".into());
            }
            Ok(out.join("\n"))
        }
    }
}

#[derive(Subcommand)]
pub enum LookAroundCommand {
    /// 设置某个 Agent 的「主动看看」：开关、频率（4h|2h|twice-daily|mornings|work-hours）、仅工作日、关注点。
    Set {
        /// 哪个 bot（uuid、uuid 前缀或名字）；省略用默认 bot。
        #[arg(long, alias = "bot")]
        agent: Option<String>,
        /// 开启主动看看。
        #[arg(long, conflicts_with = "off")]
        on: bool,
        /// 关闭主动看看。
        #[arg(long, conflicts_with = "on")]
        off: bool,
        /// 频率：4h / 2h / twice-daily / mornings / work-hours（默认：工作日 9、13、18 点）。
        #[arg(long, value_name = "4h|2h|twice-daily|mornings|work-hours")]
        every: Option<String>,
        /// 只在工作日（周一到周五）跑。
        #[arg(long, conflicts_with = "every_day")]
        weekdays_only: bool,
        /// 每天都跑（取消仅工作日）。
        #[arg(long, conflicts_with = "weekdays_only")]
        every_day: bool,
        /// 重点关注方向；传空串 `""` 清空。
        #[arg(long)]
        focus: Option<String>,
    },
}

pub async fn look_around(client: &KomoClient, command: LookAroundCommand) -> Outcome {
    match command {
        LookAroundCommand::Set {
            agent,
            on,
            off,
            every,
            weekdays_only,
            every_day,
            focus,
        } => {
            let enabled = if on {
                Some(true)
            } else if off {
                Some(false)
            } else {
                None
            };
            let every = match every {
                Some(raw) => Some(LookAroundFrequency::parse(&raw).ok_or_else(|| {
                    format!(
                        "--every `{raw}` 看不懂：只支持 4h、2h、twice-daily、mornings、work-hours"
                    )
                })?),
                None => None,
            };
            let weekdays_only = if weekdays_only {
                Some(true)
            } else if every_day {
                Some(false)
            } else {
                None
            };
            if enabled.is_none() && every.is_none() && weekdays_only.is_none() && focus.is_none() {
                return Err(
                    "至少给一项设置：--on / --off / --every / --weekdays-only / --every-day / --focus"
                        .into(),
                );
            }
            let reply = client
                .set_look_around(&LookAroundSetRequest {
                    agent,
                    enabled,
                    every,
                    weekdays_only,
                    focus,
                    caller: Identity::ambient_caller(),
                })
                .await
                .map_err(|e| e.to_string())?;
            Ok(render(&reply))
        }
    }
}

#[derive(Subcommand)]
pub enum SuggestCommand {
    /// 提一条建议（只在主动看看的 Run 里可用，每次最多 3 条）。
    Add {
        /// 做什么（短标题）。
        #[arg(long)]
        title: String,
        /// 为什么是现在（一句话）。
        #[arg(long)]
        why: String,
        /// 用户采纳时要发给 bot 的那句话（用用户自己的口吻）。
        #[arg(long)]
        ask: String,
        /// 关联链接（PR / issue / 帖子）。
        #[arg(long)]
        link: Option<String>,
        /// 关联的 Item id。
        #[arg(long)]
        item: Option<String>,
        /// 同一条命令强制再建一条（默认按请求键去重）。
        #[arg(long)]
        again: bool,
    },
    /// 列出建议。
    List {
        /// 按 bot 筛（uuid、uuid 前缀或名字）。
        #[arg(long, alias = "bot")]
        agent: Option<String>,
        /// 带上已采纳与已忽略的。
        #[arg(long)]
        all: bool,
    },
    /// 采纳一条建议，把 ask 当用户消息送进主会话。
    Accept {
        /// 建议的短号（`#s1` / `s1`）或 id。
        id: String,
    },
    /// 忽略一条建议（记为否掉，以后不再提）。
    Dismiss {
        /// 建议的短号（`#s1` / `s1`）或 id。
        id: String,
    },
}

pub async fn suggest(client: &KomoClient, command: SuggestCommand) -> Outcome {
    match command {
        SuggestCommand::Add {
            title,
            why,
            ask,
            link,
            item,
            again,
        } => {
            let who = Identity::require("komo suggest add")?;
            let key = who.key(
                &serde_json::json!({
                    "title": title, "why": why, "ask": ask, "link": link, "item": item,
                }),
                again,
            )?;
            let reply = client
                .add_suggestion(&SuggestionAddRequest {
                    caller: who.caller(),
                    request_key: key,
                    title,
                    why,
                    ask,
                    link,
                    item,
                })
                .await
                .map_err(|e| e.to_string())?;
            Ok(render(&reply))
        }
        SuggestCommand::List { agent, all } => {
            let response = client
                .list_suggestions(agent.as_deref(), all)
                .await
                .map_err(|e| e.to_string())?;
            if response.suggestions.is_empty() {
                return Ok("没有建议".into());
            }
            Ok(response
                .suggestions
                .iter()
                .map(|s| {
                    let mut line = format!(
                        "#{} {} [{}] {} — {}",
                        s.handle,
                        s.status.as_str(),
                        s.agent,
                        s.title,
                        s.why
                    );
                    if let Some(item) = &s.item {
                        line.push_str(&format!(" · Item {item}"));
                    }
                    if let Some(link) = &s.link {
                        line.push_str(&format!(" · {link}"));
                    }
                    line
                })
                .collect::<Vec<_>>()
                .join("\n"))
        }
        SuggestCommand::Accept { id } => {
            let reply = client
                .accept_suggestion(&id)
                .await
                .map_err(|e| e.to_string())?;
            Ok(reply.text)
        }
        SuggestCommand::Dismiss { id } => {
            let reply = client
                .dismiss_suggestion(&id)
                .await
                .map_err(|e| e.to_string())?;
            Ok(reply.text)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timeouts_read_as_minutes_hours_or_bare_minutes() {
        assert_eq!(minutes("30m").unwrap(), 30);
        assert_eq!(minutes("2h").unwrap(), 120);
        assert_eq!(minutes("45").unwrap(), 45);
        assert!(minutes("soon").unwrap_err().contains("30m"));
    }

    #[test]
    fn durations_read_with_a_unit_and_default_to_minutes() {
        assert_eq!(seconds("20m").unwrap(), 1200);
        assert_eq!(seconds("90s").unwrap(), 90);
        assert_eq!(seconds("2h").unwrap(), 7200);
        assert_eq!(seconds("1d").unwrap(), 86_400);
        assert_eq!(seconds("15").unwrap(), 900);
        assert!(seconds("tomorrow").unwrap_err().contains("20m"));
    }

    #[test]
    fn keep_reads_a_duration_or_never() {
        assert_eq!(keep_seconds("3d").unwrap(), 3 * 86_400);
        assert_eq!(keep_seconds("never").unwrap(), 0);
        assert_eq!(keep_seconds("0").unwrap(), 0);
        assert!(keep_seconds("forever").is_err());
    }

    #[test]
    fn the_request_key_is_stable_per_body_and_again_makes_it_new() {
        let who = Identity {
            session: SessionId::from_raw("s"),
            run: RunId::from_raw("42"),
            call: Some("call-1".into()),
        };
        let body = serde_json::json!({ "title": "t", "prompt": "p" });
        let a = who.key(&body, false).unwrap();
        assert_eq!(a, who.key(&body, false).unwrap());
        assert!(a.as_str().starts_with("cli:42:"));
        let again = who.key(&body, true).unwrap();
        assert_ne!(a, again);
        assert!(again.as_str().starts_with("cli:42:call-1:"));
        let other = serde_json::json!({ "title": "t", "prompt": "q" });
        assert_ne!(a, who.key(&other, false).unwrap());
    }

    #[test]
    fn build_progress_only_wakes_the_model_when_requested() {
        assert!(monitor_on_exit("cargo test --workspace", false, false));
        assert!(!monitor_on_exit("cargo test --workspace", false, true));
        assert!(!monitor_on_exit("tail -f log", false, false));
        assert!(!monitor_on_exit("cargo test && tail -f log", false, false));
        assert!(monitor_on_exit("tail -f log", true, false));
    }

    /// `komo monitor start -- bash -c '…'`：shell 拆好的几个词拼回去之后，交给 `bash -c` 跑的
    /// 结果与直接执行这几个词一样——引号、空格、`$`、反斜杠和单引号都原样到达。
    #[test]
    fn monitor_words_reach_the_shell_unchanged() {
        let script: Vec<String> = [
            "bash",
            "-c",
            r#"printf '%s|' "$0" "$1" && echo "a  b" && echo '$HOME' && echo it\'s"#,
            "first arg",
            "it's $NOT_EXPANDED \\ \"q\"",
        ]
        .map(String::from)
        .to_vec();
        let joined = shell_command(&script);
        let via_shell = std::process::Command::new("bash")
            .arg("-c")
            .arg(&joined)
            .output()
            .expect("bash");
        let direct = std::process::Command::new(&script[0])
            .args(&script[1..])
            .output()
            .expect("bash");
        assert!(direct.status.success(), "{direct:?}");
        assert_eq!(
            String::from_utf8_lossy(&via_shell.stdout),
            String::from_utf8_lossy(&direct.stdout),
            "{joined}"
        );
        assert_eq!(via_shell.status.code(), direct.status.code());
    }

    /// 只有一个参数时它就是一条 shell 命令，原样交出去；普通的词不加引号。
    #[test]
    fn a_single_monitor_argument_is_the_command_itself() {
        let one = vec!["tail -f log | grep 'a b'".to_string()];
        assert_eq!(shell_command(&one), "tail -f log | grep 'a b'");
        let plain: Vec<String> = ["make", "-C", "src/a", "X=1"].map(String::from).to_vec();
        assert_eq!(shell_command(&plain), "make -C src/a X=1");
        let empty: Vec<String> = ["printf", ""].map(String::from).to_vec();
        assert_eq!(shell_command(&empty), "printf ''");
    }
}
