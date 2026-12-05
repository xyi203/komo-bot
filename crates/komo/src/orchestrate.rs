//! `komo worker …` 与 `komo monitor start`（`docs/lean.md` §2.2）：模型在脚本的 shell 里调的编排命令。
//!
//! 在 Run 里跑时 CLI 读 `KOMO_SESSION` / `KOMO_RUN` / `KOMO_CALL` 表明调用方（Gateway 核对
//! `KOMO_RUN` 是那个会话此刻的 Run；身份只防误用）。写操作的请求键是
//! `cli:{run}:{sha256(规范化请求体)}`：同一条命令重发（重试、重启后模型重跑）得到同一个回话，
//! 不产生第二遍效果；`--again` 把 `KOMO_CALL` 拼进键，强制新建。
//!
//! 输出两行：第一行回执给人读，第二行 `handle=…` 给脚本读。失败退出码非 0，错误正文写明为什么被拒
//! 和下一步怎么做。长文本（prompt）从 stdin 读。

use std::io::{IsTerminal, Read};
use std::path::PathBuf;

use clap::Subcommand;
use komo_client::KomoClient;
use komo_kernel::protocol::http::{
    CallerIdentity, CommandReply, MonitorStartRequest, WorkerSendRequest, WorkerStartRequest,
};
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
        /// 同一句话再说一遍（默认重发同一条命令只算一次）。
        #[arg(long)]
        again: bool,
    },
    /// 一个 worker 此刻在做什么：跑了几轮、最近的输出，不打扰它。
    Status {
        /// worker 的短号。
        handle: String,
    },
    /// worker 清单。
    List {
        /// 带上已归档的。
        #[arg(long)]
        all: bool,
    },
    /// 停下一个 worker；之后晚到的监听事件不再起轮次。
    Stop {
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

    fn require(what: &str) -> Result<Identity, String> {
        Identity::from_env().ok_or_else(|| {
            format!(
                "{what} 只能在 komo 起的那一轮的 shell 里跑（要有 KOMO_SESSION / KOMO_RUN）；\
                 终端里想看状态用 `komo worker list` / `komo monitor list`"
            )
        })
    }

    fn caller(&self) -> CallerIdentity {
        CallerIdentity {
            session: self.session.clone(),
            run: self.run.clone(),
            call: self.call.clone(),
        }
    }

    /// `cli:{run}:{sha256(请求体)}`；`--again` 拼上 `KOMO_CALL`。
    fn key(&self, body: &impl Serialize, again: bool) -> Result<RequestKey, String> {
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

fn read_prompt(what: &str) -> Result<String, String> {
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
            again,
        } => {
            let who = Identity::require("komo worker start")?;
            let prompt = read_prompt("worker start")?;
            let contract = read_contract(contract.as_ref())?;
            let effort = effort(effort_arg);
            let key = who.key(
                &serde_json::json!({
                    "title": title, "prompt": prompt, "model": model,
                    "effort": effort, "fork": fork, "contract": contract,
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
            again,
        } => {
            let who = Identity::require("komo worker send")?;
            let prompt = read_prompt("worker send")?;
            let contract = read_contract(contract.as_ref())?;
            let effort = effort(effort_arg);
            let key = who.key(
                &serde_json::json!({
                    "handle": handle.trim_start_matches('#'), "prompt": prompt,
                    "model": model, "effort": effort, "contract": contract,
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
            let response = client.list_workers(all).await.map_err(|e| e.to_string())?;
            Ok(komo_client::render::worker_list(&response))
        }
        WorkerCommand::Stop { id } => crate::commands::task_stop(client, &id).await,
    }
}

/// `komo monitor start` 的参数（挂在 main.rs 的 `MonitorCommand::Start` 上）。
pub struct MonitorStart {
    pub title: String,
    pub timeout: Option<String>,
    pub resume_after_restart: bool,
    pub on_exit: bool,
    pub again: bool,
    pub script: Vec<String>,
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

pub async fn monitor_start(client: &KomoClient, args: MonitorStart) -> Outcome {
    let who = Identity::require("komo monitor start")?;
    let command = args.script.join(" ");
    let timeout_minutes = args.timeout.as_deref().map(minutes).transpose()?;
    let cwd = std::env::current_dir()
        .ok()
        .map(|dir| dir.to_string_lossy().into_owned());
    let key = who.key(
        &serde_json::json!({
            "title": args.title, "command": command, "cwd": cwd,
            "timeout_minutes": timeout_minutes,
            "resume_after_restart": args.resume_after_restart, "on_exit": args.on_exit,
        }),
        args.again,
    )?;
    let reply = client
        .monitor_start(&MonitorStartRequest {
            caller: who.caller(),
            request_key: key,
            title: args.title,
            command,
            cwd,
            timeout_minutes,
            resume_after_restart: args.resume_after_restart,
            on_exit: args.on_exit,
        })
        .await
        .map_err(|e| e.to_string())?;
    Ok(render(&reply))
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
}
