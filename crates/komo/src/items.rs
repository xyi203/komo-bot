//! `komo item …`（旧名 `goal`，`docs/slim.md` §6.2）：clap 定义与分发。
//!
//! 谁在调由环境说：bash 工具的子进程带着 `KOMO_SESSION` 与 `KOMO_RUN`，CLI 原样带上，
//! Gateway 据此要求改承诺的操作（add、改完成标准、cancel）有这个 Run 里用户的原话（Agent 在 Run 里替用户
//! 改用户的东西，凭的只能是用户原话）；`done` 按完成标准结案，没有原话时带 `--checked` 核对说明即可；
//! `list` / `show` 带上会话，给别人用的 Agent 的会话被拒。

use clap::{Args, Subcommand};
use komo_client::KomoClient;
use komo_client::api::RequestKeys;
use komo_client::render;
use komo_kernel::protocol::http::{
    ItemActionRequest, ItemAddRequest, ItemAnswerRequest, ItemAskRequest, ItemListQuery,
    ItemNoteRequest,
};
use komo_kernel::types::ids::{ItemId, RunId, SessionId};
use komo_kernel::types::item::{ItemLink, ItemStatus, ItemVerb};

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

/// 要挂 / 摘的关联资源：worker、网址、文件，三选一。
#[derive(Args)]
pub struct LinkArg {
    /// worker 的短号（`komo worker start` 回执里的 `#xxxxxx`，`#` 可省）。
    #[arg(long, conflicts_with_all = ["url", "file"])]
    worker: Option<String>,
    /// 网址（PR、工单、看板……）。
    #[arg(long, conflicts_with_all = ["worker", "file"])]
    url: Option<String>,
    /// 文件路径（文档、日志……）。
    #[arg(long, conflicts_with_all = ["worker", "url"])]
    file: Option<String>,
}

impl LinkArg {
    fn into_link(self) -> Result<ItemLink, String> {
        let link = match (self.worker, self.url, self.file) {
            (Some(handle), None, None) => ItemLink::Worker {
                handle: handle.trim().trim_start_matches('#').to_owned(),
            },
            (None, Some(url), None) => ItemLink::Url { url },
            (None, None, Some(path)) => ItemLink::File { path },
            _ => return Err("要给 --worker / --url / --file 之一".into()),
        };
        link.check_shape()?;
        Ok(link)
    }
}

fn parse_status(raw: &str) -> Result<ItemStatus, String> {
    raw.parse()
}

#[derive(Subcommand)]
pub enum GoalCommand {
    /// 新建一个 Item（缺省 in_progress）。到点、定时叫醒用 `komo automation create --item ID`，不在这里。
    Add {
        /// 一句能独立看懂的话，≤ 80 字。
        #[arg(long)]
        title: String,
        /// 完成标准：怎样算做完（可选）。
        #[arg(long)]
        done_means: Option<String>,
        /// 说明：这件事是什么。
        #[arg(long)]
        description: Option<String>,
        /// 起始状态：planned / in_progress / waiting。
        #[arg(long, value_parser = parse_status)]
        status: Option<ItemStatus>,
        /// 负责人：bot 的名字或 id；缺省是用户。
        #[arg(long)]
        assignee: Option<String>,
    },
    /// 改标题、说明、完成标准、状态。
    ///
    /// 状态：planned 计划做、in_progress 在做（派了 worker 也是它）、waiting 等外部条件（要带 --note 写等什么，
    /// 记成一条评论）。needs_you 由 `comment --ask` 自动进入；done / canceled 用 `done` / `cancel`。
    /// 对已结案的 Item 给 --status 就是重开。
    Set {
        #[command(flatten)]
        target: Target,
        #[arg(long)]
        title: Option<String>,
        /// 说明；给空串清空。
        #[arg(long)]
        description: Option<String>,
        /// 完成标准（不能清空）。
        #[arg(long)]
        done_means: Option<String>,
        #[arg(long, value_parser = parse_status)]
        status: Option<ItemStatus>,
        /// --status waiting 时必填：在等什么。
        #[arg(long)]
        note: Option<String>,
    },
    /// 记一条评论（正文从 stdin 读）；或用 --ask 向用户提问：一行问题加 2–5 个选项（可标推荐项），
    /// Item 进入 needs_you，答复会唤醒你，问完这一轮就可以结束。
    ///
    /// 只能在 komo 起的那一轮的 shell 里问；同一个 Item 同时只有一个未答的问题。
    Comment {
        /// 事项 ID。
        id: String,
        /// 向用户提问的问题，一行。给了它就不读 stdin。
        #[arg(long, value_name = "问题")]
        ask: Option<String>,
        /// 选项，可重复，2–5 个（--ask 时必填）。
        #[arg(long = "option", requires = "ask")]
        options: Vec<String>,
        /// 推荐项：写某个选项的原文。
        #[arg(long, requires = "ask")]
        recommend: Option<String>,
        /// 向用户要一个密钥：写它在保险库里的名字（如 GITHUB_TOKEN），不给选项。用户在网页的卡片里直接存进
        /// 保险库，你拿到的只是「存好了」或「先不给」。
        #[arg(long, value_name = "NAME", requires = "ask", conflicts_with_all = ["options", "recommend"])]
        secret: Option<String>,
        /// 撤掉这条还没答的问题（如 q1），换成这一条。
        #[arg(long, value_name = "QUESTION", requires = "ask")]
        replace: Option<String>,
    },
    /// 完成：对着完成标准核对过再结案。
    ///
    /// 这一轮里有用户的话就引它作证据；没有（被 automation、worker 交回叫醒的那一轮）
    /// 要带 --checked 写清核对了什么。后台 worker 不能结案，交回主会话。
    Done {
        #[command(flatten)]
        target: Target,
        /// 还有 worker 在为它跑时，确认仍要完成。
        #[arg(long)]
        force: bool,
        /// 对着完成标准核对了什么（一行），记成 Agent 的核对证据，例如 --checked '推到 main，CI run 49083338527 通过'。
        /// 这一轮里没有用户的话时必须带。
        #[arg(long, value_name = "说明")]
        checked: Option<String>,
    },
    /// 取消。
    Cancel {
        #[command(flatten)]
        target: Target,
    },
    /// 挂（或用 --remove 摘）一个关联资源：worker、网址、文件。已结案的不能挂。
    Link {
        #[command(flatten)]
        target: Target,
        #[command(flatten)]
        link: LinkArg,
        /// 摘掉而不是挂上。
        #[arg(long)]
        remove: bool,
    },
    /// 换负责人：bot 的名字或 id，或 user（转给 bot 会给它发一条 handoff 唤醒它）。
    Reassign {
        /// 事项 ID。
        id: String,
        /// bot 的名字或 id，或 user。
        assignee: String,
    },
    /// 答复一个问题（只有用户这一侧能调，komo 起的那一轮里被拒）；唤醒提问的会话。
    Answer {
        /// 事项 ID。
        id: String,
        /// 问题的句柄（`komo item show` 里的 `#q2`）。
        question: String,
        /// 选项原文，或者另写的一段话。
        answer: String,
    },
    /// 清单：一条一行；默认只列未结案的。
    List {
        /// 带上已完成、已取消的。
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
    let blank = ItemActionRequest::default;
    match action {
        GoalCommand::Add {
            title,
            done_means,
            description,
            status,
            assignee,
        } => {
            add(
                client,
                ItemAddRequest {
                    title,
                    done_means,
                    description,
                    status,
                    assignee,
                    session: None,
                    run: None,
                    request_key: None,
                },
            )
            .await
        }
        GoalCommand::Set {
            target,
            title,
            description,
            done_means,
            status,
            note,
        } => {
            let request = ItemActionRequest {
                title,
                description,
                done_means,
                status,
                note,
                ..blank()
            };
            act(client, target, ItemVerb::Set, request).await
        }
        GoalCommand::Comment {
            id,
            ask: Some(question),
            options,
            recommend,
            secret,
            replace,
        } => ask(client, &id, question, options, recommend, secret, replace).await,
        GoalCommand::Comment { id, .. } => note(client, &id).await,
        GoalCommand::Done {
            target,
            force,
            checked,
        } => {
            let request = ItemActionRequest {
                force,
                checked,
                ..blank()
            };
            act(client, target, ItemVerb::Done, request).await
        }
        GoalCommand::Cancel { target } => act(client, target, ItemVerb::Cancel, blank()).await,
        GoalCommand::Link {
            target,
            link,
            remove,
        } => {
            let request = ItemActionRequest {
                link: Some(link.into_link()?),
                remove,
                ..blank()
            };
            act(client, target, ItemVerb::Link, request).await
        }
        GoalCommand::Reassign { id, assignee } => reassign(client, &id, assignee).await,
        GoalCommand::Answer {
            id,
            question,
            answer,
        } => answer_question(client, &id, question, answer).await,
        GoalCommand::List { all } => list(client, all).await,
        GoalCommand::Show { id } => show(client, &id).await,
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
            "{what} 的内容从 stdin 读：例如 `komo item comment ID <<'EOF'` 后面接文字再写 EOF"
        ));
    }
    let mut text = String::new();
    stdin
        .read_to_string(&mut text)
        .map_err(|e| format!("读 stdin 失败：{e}"))?;
    Ok(text.trim_end().to_owned())
}

async fn note(client: &KomoClient, id: &str) -> Outcome {
    let body = read_body("item comment")?;
    let request = ItemNoteRequest {
        request_key: command_key(&(id, &body))?,
        body,
        session: session(),
        run: run(),
    };
    let reply = client
        .item_note(&ItemId::from_raw(id), &request)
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
    secret: Option<String>,
    replace: Option<String>,
) -> Outcome {
    let asked = (id, &question, &options, &recommend, &replace);
    let request = ItemAskRequest {
        // 不要密钥的问题，请求键和加它之前一样：升级前后重发仍是同一条。
        request_key: match &secret {
            None => command_key(&asked)?,
            Some(secret) => command_key(&(asked, secret))?,
        },
        secret,
        question,
        options,
        recommend,
        replace,
        session: session(),
        run: run(),
    };
    let reply = client
        .item_ask(&ItemId::from_raw(id), &request)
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
    // 带上 Run 里的身份，Gateway 据此拒绝：答复只能由用户给出。
    let request = ItemAnswerRequest {
        request_key: fresh_key(),
        question,
        answer,
        session: session(),
        run: run(),
    };
    let reply = client
        .item_answer(&ItemId::from_raw(id), &request)
        .await
        .map_err(|e| e.to_string())?;
    Ok(render::note_reply(&reply))
}

async fn add(client: &KomoClient, mut request: ItemAddRequest) -> Outcome {
    request.session = session();
    request.run = run();
    request.request_key = fresh_key();
    let detail = client.item_add(&request).await.map_err(|e| e.to_string())?;
    Ok(render::item_changed(&detail))
}

async fn act(
    client: &KomoClient,
    target: Target,
    verb: ItemVerb,
    mut request: ItemActionRequest,
) -> Outcome {
    request.expected_revision = target.revision;
    request.session = session();
    request.run = run();
    request.request_key = fresh_key();
    let detail = client
        .item_act(&ItemId::from_raw(target.id), verb, &request)
        .await
        .map_err(|e| e.to_string())?;
    Ok(render::item_changed(&detail))
}

async fn reassign(client: &KomoClient, id: &str, assignee: String) -> Outcome {
    let who = if assignee.trim().eq_ignore_ascii_case("user") {
        "owner".to_owned()
    } else {
        assignee
    };
    client
        .item_assign(
            &ItemId::from_raw(id),
            &komo_kernel::protocol::http::ItemAssignRequest {
                assignee: who,
                note: None,
            },
        )
        .await
        .map_err(|e| e.to_string())?;
    show(client, id).await
}

async fn list(client: &KomoClient, all: bool) -> Outcome {
    let response = client
        .items(&ItemListQuery {
            all,
            session: session(),
        })
        .await
        .map_err(|e| e.to_string())?;
    Ok(render::item_list(&response))
}

async fn show(client: &KomoClient, id: &str) -> Outcome {
    let detail = client
        .item(&ItemId::from_raw(id), session().as_ref())
        .await
        .map_err(|e| e.to_string())?;
    Ok(render::item_show(&detail))
}
