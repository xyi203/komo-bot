//! 每条操作命令的实现：拿一个客户端、调一个接口、用 `render` 印出来。
//!
//! 「CLI 通过 HTTP 发命令」（§13.1）——所以这里没有任何业务判断，除了两条**不经
//! Gateway** 的（`skills *`、`gateway start|stop|status`，§3）。

use std::path::Path;

use komo_client::KomoClient;
use komo_client::api::RequestKeys;
use komo_client::render;
use komo_gateway::config::{LoadOptions, load_config};
use komo_gateway::skills::{OfferContext, SkillRegistry, one_line};
use komo_kernel::protocol::http::{
    CancelRunRequest, InterventionAnswerRequest, InterventionListQuery, InterventionVerdict,
    JobListQuery, JobListResponse, MemoryEditOp, MemoryEditRequest, MemoryForgetRequest,
    MemoryMigrateRequest, MemoryReadRequest, MemoryRecallRequest, MemoryRetainRequest,
    ProviderMemoryQuery, SessionListQuery, SessionSearchQuery, TidyUpSetRequest,
};
use komo_kernel::types::ids::{RunId, SessionId};
use komo_kernel::types::memory::MEMORY_QUERY_MARKER;

pub type Outcome = Result<String, String>;

fn failed(error: impl std::fmt::Display) -> String {
    error.to_string()
}

// ---------------------------------------------------------------- 会话与运行

/// `komo session list`：默认一页 50 条，还有下一页时末尾印出接着列的命令；`limit = 0` 不分页。
pub async fn session_list(
    client: &KomoClient,
    all: bool,
    limit: u32,
    cursor: Option<String>,
) -> Outcome {
    let response = client
        .list_sessions(&SessionListQuery {
            all,
            limit: (limit > 0).then_some(limit),
            cursor: cursor.filter(|_| limit > 0),
        })
        .await
        .map_err(failed)?;
    let mut out = render::session_list(&response, jiff::Timestamp::now());
    if let Some(next) = &response.next_cursor {
        out.push_str(&format!(
            "\n\n还有更多：komo session list{}{} --cursor {next}（--limit 0 一次列完）",
            if all { " --all" } else { "" },
            if limit == 50 {
                String::new()
            } else {
                format!(" --limit {limit}")
            },
        ));
    }
    Ok(out)
}

/// `komo session search`：跨会话找回（只读，roadmap-muse S3）。
pub async fn session_search(client: &KomoClient, query: &str, limit: Option<u32>) -> Outcome {
    let response = client
        .search_sessions(&SessionSearchQuery {
            q: query.to_owned(),
            limit,
        })
        .await
        .map_err(failed)?;
    Ok(render::session_search(&response))
}

/// `komo bg list`：后台作业清单（转后台的命令与让出的脚本，只读）。
pub async fn bg_list(client: &KomoClient, all: bool) -> Outcome {
    let response = client
        .list_jobs(&JobListQuery { all })
        .await
        .map_err(failed)?;
    Ok(render::job_list(&response, jiff::Timestamp::now()))
}

/// `komo vault list`：在 Run 里只列这个会话能用的。
pub async fn vault_list(client: &KomoClient) -> Outcome {
    let session = env_value("KOMO_SESSION").map(SessionId::from_raw);
    let vault = client.vault(session.as_ref()).await.map_err(failed)?;
    Ok(render::vault(&vault))
}

/// `komo bg stop`：停一个后台作业（等进程组退出后才返回），回显停下之后的那一行。
pub async fn bg_stop(client: &KomoClient, handle: &str) -> Outcome {
    let job = client.stop_job(handle).await.map_err(failed)?;
    Ok(render::job_list(
        &JobListResponse { jobs: vec![job] },
        jiff::Timestamp::now(),
    ))
}

/// `komo bg wait`：等转后台的命令或脚本结束，打出服务端答的那段话。
pub async fn bg_wait(client: &KomoClient, handle: &str, timeout: Option<u64>) -> Outcome {
    let reply = client.wait_job(handle, timeout).await.map_err(failed)?;
    Ok(reply.text)
}

/// `komo task stop`：停下一个任务（会话 id 或短号）。
pub async fn task_stop(client: &KomoClient, id: &str) -> Outcome {
    let task = client.stop_task(id).await.map_err(failed)?;
    Ok(render::task_stopped(&task))
}

/// `komo session delete`：**逻辑删除**（§8.10）。
///
/// 它不碰内容，也不"等一会儿再说"：数据库那一行进 `closing`（`--now` 直接进
/// `deleted`），未完成的 Run 照 §8.4 走完或停在等待。要真的删内容得 `purge`。
pub async fn session_delete(client: &KomoClient, session: &str, now: bool) -> Outcome {
    let session = SessionId::from_raw(session);
    let response = client.delete_session(&session, now).await.map_err(failed)?;
    let mut line = format!(
        "{} 现在是 {}（{}）",
        response.session,
        response.state.as_str(),
        render::stamp(response.changed_at)
    );
    if !response.cancelled.is_empty() {
        line.push_str(&format!(
            "；已取消 {} 条未完成的 Run：{}",
            response.cancelled.len(),
            response
                .cancelled
                .iter()
                .map(RunId::as_str)
                .collect::<Vec<_>>()
                .join("、")
        ));
    }
    line.push_str("。内容一个字节都没动——回收要显式 `komo session purge`。");
    for notice in &response.notices {
        line.push_str(&format!("\n{notice}"));
    }
    Ok(line)
}

/// `komo session purge`：**回收内容**（§8.10）。引用没处置完时服务端 409 并列出
/// 要先处理什么——这里把那句话原样交给操作者，不假装成功。
pub async fn session_purge(client: &KomoClient, session: &str) -> Outcome {
    let session = SessionId::from_raw(session);
    match client.purge_session(&session).await {
        Ok(response) => Ok(format!(
            "{} 已回收（{}）；删掉 {} 字节，墓碑行还在",
            response.session,
            response.state.as_str(),
            response.removed_bytes
        )),
        Err(error) => Err(failed(error)),
    }
}

/// `komo session export`（D6）：pi v3 树形 JSONL。不给 `-o` 就写 stdout（`println!` 补末行的换行）；
/// 给了就写文件，只回一句摘要，免得它混进可管道的输出。
pub async fn session_export(
    client: &KomoClient,
    session: &str,
    output: Option<&std::path::Path>,
) -> Outcome {
    let session = SessionId::from_raw(session);
    let body = client.export_session(&session).await.map_err(failed)?;
    match output {
        None => Ok(body.trim_end_matches('\n').to_owned()),
        Some(path) => {
            std::fs::write(path, &body)
                .map_err(|error| format!("写 {} 失败：{error}", path.display()))?;
            Ok(format!(
                "{session} 已导出到 {}（{} 条记录，首行是 header）",
                path.display(),
                body.lines().count()
            ))
        }
    }
}

pub async fn run_inspect(client: &KomoClient, run: &str) -> Outcome {
    let run = RunId::from_raw(run);
    let detail = client.run(&run).await.map_err(failed)?;
    Ok(render::run_inspect(&detail, jiff::Timestamp::now()))
}

pub async fn run_cancel(client: &KomoClient, run: &str) -> Outcome {
    let run = RunId::from_raw(run);
    let response = client
        .cancel_run(
            &run,
            &CancelRunRequest {
                request_key: Some(RequestKeys::fresh(jiff::Timestamp::now())),
            },
        )
        .await
        .map_err(failed)?;
    Ok(format!(
        "{} 现在是 {}",
        response.run,
        response.state.as_str()
    ))
}

// ---------------------------------------------------------------- Intervention（§7.5）

/// `komo intervention list`：**两类一张表**（结果不明 / 阻塞）。
///
/// 它取代了 `komo approval list`——那个清单空着而会话卡住，正是这套东西要消灭的现象。
pub async fn intervention_list(client: &KomoClient, session: Option<&str>) -> Outcome {
    let response = client
        .interventions(&InterventionListQuery {
            session: session.map(SessionId::from_raw),
            ..Default::default()
        })
        .await
        .map_err(failed)?;
    Ok(render::interventions(&response))
}

pub async fn intervention_show(client: &KomoClient, handle: &str) -> Outcome {
    let detail = client.intervention(handle).await.map_err(failed)?;
    Ok(render::intervention_detail(&detail))
}

fn env_value(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

/// `komo intervention answer <handle> <结论>`（§7.5）。一次答一条。
///
/// **结论在发请求之前按口语校验**：写错一个词就让服务端去猜种类，只会得到一句
/// "这个结论对这一条不适用"。这里先看词表，再让服务端按权威判定（种类不符时它照样
/// 会拒，那是最后一道）。
pub async fn intervention_answer(client: &KomoClient, handle: &str, verdict: &str) -> Outcome {
    let verdict = InterventionVerdict::parse(verdict)
        .ok_or_else(|| format!("不认识这个结论：{verdict}；能写的是 approve / reject / abandon"))?;
    let response = client
        .answer_intervention(
            handle,
            &InterventionAnswerRequest {
                verdict,
                request_key: Some(RequestKeys::named("cli-answer", handle)),
                // 在 Run 里带上身份，Gateway 据此拒绝：答复只能由用户给出。
                session: env_value("KOMO_SESSION").map(SessionId::from_raw),
                run: env_value("KOMO_RUN").map(RunId::from_raw),
            },
        )
        .await
        .map_err(failed)?;
    Ok(format!(
        "{} {}{}{}",
        response.handle,
        answer_word(response.verdict),
        if response.already_answered {
            "（这次什么都没改，返回的是之前那个结论）"
        } else {
            ""
        },
        match &response.run_state {
            Some(state) => format!("；这条 Run 现在是 {}", state.as_str()),
            None => String::new(),
        }
    ))
}

/// 结论词在人读的那一面是中文，在命令里是线格式词。
fn answer_word(verdict: InterventionVerdict) -> &'static str {
    match verdict {
        InterventionVerdict::Satisfied => "已记下：核对后目标已满足",
        InterventionVerdict::NotPerformed => "已记下：确定没有执行",
        InterventionVerdict::Resolve => "已记下：前提已处理，重新核对",
        InterventionVerdict::Abandon => "已放弃这条 Run",
    }
}

// ---------------------------------------------------------------- Memory

/// 在 Run 里跑（bash 子进程带着 `KOMO_SESSION` 与 `KOMO_RUN`）：Gateway 据此按这个会话的 Agent 定放行哪些
/// 作用域。终端里没有，就是操作者。**命令行上没有 scope 参数**：作用域只由会话决定（`docs/lean.md` §5.5）。
fn caller() -> (Option<SessionId>, Option<RunId>) {
    let var = |name: &str| std::env::var(name).ok().filter(|value| !value.is_empty());
    match (var("KOMO_SESSION"), var("KOMO_RUN")) {
        (Some(session), Some(run)) => (
            Some(SessionId::from_raw(session)),
            Some(RunId::from_raw(run)),
        ),
        _ => (None, None),
    }
}

/// `komo memory recall`：在 Run 里输出首行写宿主标记，retain 据此不把查到的已有记忆当新证据。
pub async fn memory_recall(client: &KomoClient, query: String, limit: Option<u32>) -> Outcome {
    let (session, run) = caller();
    let in_run = session.is_some();
    let response = client
        .memory_recall(&MemoryRecallRequest {
            query,
            limit,
            session,
            run,
            agent: None,
        })
        .await
        .map_err(failed)?;
    let body = render::memory_recall(&response);
    if in_run {
        return Ok(format!("{MEMORY_QUERY_MARKER}\n{body}"));
    }
    Ok(body)
}

/// `komo memory retain`：正文来自参数，没有就读 stdin。
pub async fn memory_retain(client: &KomoClient, text: Option<String>) -> Outcome {
    let text = match text {
        Some(text) => text,
        None => {
            use std::io::{IsTerminal, Read};
            if std::io::stdin().is_terminal() {
                return Err("要记什么：写在参数里，或从 stdin 传入".into());
            }
            let mut buffer = String::new();
            std::io::stdin()
                .read_to_string(&mut buffer)
                .map_err(|error| format!("读不了 stdin：{error}"))?;
            buffer
        }
    };
    let (session, run) = caller();
    let response = client
        .memory_retain(&MemoryRetainRequest { text, session, run })
        .await
        .map_err(failed)?;
    Ok(render::memory_retained(&response))
}

/// `komo memory forget`：MEMORY.md 里对上的一行（可以不带「- 日期 」）移到 archive。
pub async fn memory_forget(
    client: &KomoClient,
    fact: String,
    shared: bool,
    agent: Option<String>,
) -> Outcome {
    let (session, run) = caller();
    let reply = client
        .memory_forget(&MemoryForgetRequest {
            fact,
            shared,
            session,
            run,
            agent,
        })
        .await
        .map_err(failed)?;
    Ok(reply.text)
}

/// 正文来自参数，没有就读 stdin（`what` 是缺正文时的提示）。
fn text_or_stdin(text: Option<String>, what: &str) -> Result<String, String> {
    if let Some(text) = text {
        return Ok(text);
    }
    use std::io::{IsTerminal, Read};
    if std::io::stdin().is_terminal() {
        return Err(format!("{what}：写在参数里，或从 stdin 传入"));
    }
    let mut buffer = String::new();
    std::io::stdin()
        .read_to_string(&mut buffer)
        .map_err(|error| format!("读不了 stdin：{error}"))?;
    Ok(buffer)
}

async fn memory_edit(
    client: &KomoClient,
    op: MemoryEditOp,
    shared: bool,
    agent: Option<String>,
) -> Outcome {
    let (session, run) = caller();
    let reply = client
        .memory_edit(&MemoryEditRequest {
            op,
            shared,
            session,
            run,
            agent,
        })
        .await
        .map_err(failed)?;
    Ok(reply.text)
}

/// `komo memory add`：加一行到 MEMORY.md 顶部。
pub async fn memory_add(
    client: &KomoClient,
    text: Option<String>,
    shared: bool,
    until: Option<String>,
    agent: Option<String>,
) -> Outcome {
    let text = text_or_stdin(text, "要记哪一行")?;
    let mut text = text.trim().to_owned();
    if let Some(until) = until.map(|u| u.trim().to_owned()).filter(|u| !u.is_empty()) {
        text = format!("{text} · until: {until}");
    }
    memory_edit(client, MemoryEditOp::Add { text }, shared, agent).await
}

/// `komo memory apply`：stdin 每行一个 JSON 行操作，一次做完。
pub async fn memory_apply(client: &KomoClient, shared: bool, agent: Option<String>) -> Outcome {
    let input = text_or_stdin(None, "行操作从 stdin 传入，每行一个 JSON")?;
    let ops = parse_apply(&input)?;
    memory_edit(client, MemoryEditOp::Apply { ops }, shared, agent).await
}

/// `komo memory apply` 的输入：空行跳过，每行一个 `{"add": …}` / `{"replace": [原文, 新行]}` / `{"forget": …}`。
fn parse_apply(input: &str) -> Result<Vec<komo_kernel::protocol::http::MemoryLineOp>, String> {
    let ops = input
        .lines()
        .enumerate()
        .filter(|(_, line)| !line.trim().is_empty())
        .map(|(at, line)| {
            serde_json::from_str(line.trim()).map_err(|error| {
                format!(
                    "第 {} 行不是行操作（{error}）：写成 {{\"add\": \"…\"}}、{{\"replace\": [\"原文\", \"新的一行\"]}} 或 {{\"forget\": \"原文\"}}",
                    at + 1
                )
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    if ops.is_empty() {
        return Err("stdin 里没有行操作".into());
    }
    Ok(ops)
}

/// `komo memory replace`：对上的旧行（可以不带「- 日期 」）换成新行；新行没写日期由 Gateway 补今天。
pub async fn memory_replace(
    client: &KomoClient,
    old: String,
    new: Option<String>,
    shared: bool,
    agent: Option<String>,
) -> Outcome {
    let new = text_or_stdin(new, "换成哪一行")?;
    memory_edit(
        client,
        MemoryEditOp::Replace {
            old,
            new: new.trim().to_owned(),
        },
        shared,
        agent,
    )
    .await
}

/// `komo memory write <主题>`：整份写一份主题文档。
pub async fn memory_write(
    client: &KomoClient,
    topic: String,
    text: Option<String>,
    agent: Option<String>,
) -> Outcome {
    let text = text_or_stdin(text, "主题文档的正文")?;
    refuse_polluted(&text, "主题文档")?;
    memory_edit(client, MemoryEditOp::Write { topic, text }, false, agent).await
}

/// `komo soul edit`：整份换掉 SOUL.md。
pub async fn soul_edit(
    client: &KomoClient,
    text: Option<String>,
    agent: Option<String>,
) -> Outcome {
    let text = text_or_stdin(text, "SOUL.md 的新全文")?;
    refuse_polluted(&text, "SOUL.md")?;
    memory_edit(client, MemoryEditOp::Soul { text }, false, agent).await
}

/// 正文像不像被污染了：把 `komo memory read` / 只读投影原样读回来（开头是 komo 生成的说明行），
/// 或把工具输出的头（`[bash · …]`、`exit=0 stdout=…`、`[codemode · …]`）一起抄进来。像就回原因。
pub(crate) fn polluted(text: &str) -> Option<String> {
    if text.trim_start().starts_with("<!-- komo 生成") {
        return Some("开头是「<!-- komo 生成」说明行：这是读出来的投影 / 回显，不是正文；去掉说明行只留正文再写".into());
    }
    for (number, line) in text.lines().enumerate() {
        for head in ["[bash · ", "[codemode · ", "exit=0 stdout="] {
            if line.starts_with(head) {
                return Some(format!(
                    "第 {} 行以「{}」开头：这是工具输出的头，正文里混进了命令的回显；只留正文再写",
                    number + 1,
                    head.trim_end()
                ));
            }
        }
    }
    None
}

fn refuse_polluted(text: &str, what: &str) -> Result<(), String> {
    match polluted(text) {
        Some(reason) => Err(format!("没有写入 {what}：{reason}")),
        None => Ok(()),
    }
}

/// `komo memory read [<主题>] [--archive]`。
pub async fn memory_read(
    client: &KomoClient,
    topic: Option<String>,
    archive: bool,
    shared: bool,
    agent: Option<String>,
) -> Outcome {
    let (session, run) = caller();
    let reply = client
        .memory_read(&MemoryReadRequest {
            topic,
            archive,
            shared,
            session,
            run,
            agent,
        })
        .await
        .map_err(failed)?;
    Ok(reply.text)
}

/// `komo tidy-up set --on|--off`。
pub async fn tidy_up_set(client: &KomoClient, agent: Option<String>, enabled: bool) -> Outcome {
    let reply = client
        .tidy_up_set(&TidyUpSetRequest {
            agent,
            enabled,
            caller: crate::orchestrate::Identity::ambient_caller(),
        })
        .await
        .map_err(failed)?;
    Ok(reply.text)
}

/// `komo memory list`：Hindsight 存着的条目，一页。
pub async fn memory_list(
    client: &KomoClient,
    query: Option<String>,
    limit: Option<u32>,
    offset: Option<u32>,
) -> Outcome {
    let list = client
        .memory_provider(&ProviderMemoryQuery {
            query,
            limit,
            offset,
        })
        .await
        .map_err(failed)?;
    Ok(render::memory_provider_list(&list))
}

/// `komo memory migrate`：把内置记忆交给 Hindsight（一次性，可重跑）。
pub async fn memory_migrate(client: &KomoClient, dry_run: bool) -> Outcome {
    let response = client
        .memory_migrate(&MemoryMigrateRequest { dry_run })
        .await
        .map_err(failed)?;
    Ok(render::memory_migrated(&response, dry_run))
}

// ---------------------------------------------------------------- 配置与诊断

pub async fn config_check(client: &KomoClient) -> Outcome {
    let response = client.config_check().await.map_err(failed)?;
    Ok(render::config_check(&response))
}

/// Gateway 没在跑时直接校验磁盘上的那份：配置有错 Gateway 起不来，正是要查的时候。
pub fn config_check_offline(home: &Path) -> Outcome {
    use komo_gateway::config::{ConfigHolder, LoadOptions};
    let holder = ConfigHolder::load(&LoadOptions::at(home)).map_err(|error| error.to_string())?;
    let mut out = String::from("Gateway 没在跑，校验的是磁盘上的配置：没有错误");
    for issue in holder.warnings() {
        out.push_str(&format!("\n警告  {}: {}", issue.key, issue.message));
    }
    Ok(out)
}

/// Bot 的命令里不给：它不该点名就拿到 Komo 自己的密钥。
pub fn config_export_env(home: &Path) -> Outcome {
    if env_value("KOMO_SESSION").is_some() {
        return Err("Bot 的命令里不能导出 Komo 自己用的密钥".into());
    }
    komo_gateway::config::env_text(home)
}

pub async fn config_reload(client: &KomoClient) -> Outcome {
    match client.config_reload().await {
        Ok(response) => Ok(render::config_reload(&response)),
        // 「校验不过走错误体，旧快照原样保留」——`keys` 要印出来。
        Err(error) => Err(render::config_error(&error)),
    }
}

pub async fn mcp_reconnect(client: &KomoClient, servers: Vec<String>) -> Outcome {
    let response = client.mcp_reconnect(servers).await.map_err(failed)?;
    Ok(render::mcp_reconnect(&response))
}

/// 用系统默认浏览器打开链接；起不来返回 `false`（调用方照样把链接印出来）。
pub fn open_in_browser(url: &str) -> bool {
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    std::process::Command::new(opener)
        .arg(url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .is_ok()
}

pub async fn doctor(home: &Path, reconcile: bool) -> Outcome {
    let client = match crate::connect::connect(home).await {
        Ok(client) => client,
        Err(error) => return Err(format!("Gateway 没在跑：{error}")),
    };
    let health = client.health().await.map_err(failed)?;
    let config = client.config_check().await.ok();
    let mut out = render::doctor(&health, config.as_ref());
    if reconcile {
        // §8.9：对账只读观察 + 只写状态。印出这一趟判定了什么——"没事"也要看得见
        // 它看过了多少条，否则"没输出"和"没跑"分不开。
        let report = client.reconcile().await.map_err(failed)?;
        out.push_str(&format!(
            "\n对账（{}）：看了 {} 条未完成 Run；{} 条继续，{} 条停在等人，{} 条无主的 running 已回收；{} 个会话推进到 deleted，{} 个会话的内容已补齐回收",
            render::stamp(report.finished_at),
            report.checked,
            report.resumed,
            report.blocked,
            report.reclaimed,
            report.closed,
            report.purged
        ));
    }
    Ok(out)
}

// ---------------------------------------------------------------- 不经 Gateway

/// `komo init`：在数据目录生成最小 `config.toml` 与 `.env` 模板（§3）。逻辑在
/// `komo_config::init_home`；这里只把结果和下一步印出来。
pub fn init(home: &Path) -> Outcome {
    use komo_gateway::config::{InitError, init_home};

    let report = init_home(home).map_err(|error| match error {
        InitError::ConfigExists(_) => {
            format!("{error}\n（已有配置请直接编辑它，改完用 `komo config check` 校验）")
        }
        other => other.to_string(),
    })?;
    let key = komo_gateway::config::API_KEY_VARIABLE;
    let env_line = if report.env_created {
        format!("已创建 {}（权限 600）", report.env.display())
    } else {
        format!("{} 已存在，没有改动", report.env.display())
    };
    Ok(format!(
        "已生成 {}\n{env_line}\n\n下一步：运行 `komo`，在打开的网页里选模型服务、填 API key 就能开始聊。\n想直接改文件：密钥是 {} 里的 {key}，模型在 config.toml，改完用 `komo config check` 校验",
        report.config.display(),
        report.env.display(),
    ))
}

/// `komo auth codex status`：账号、邮箱、套餐、过期时间——**不打印 token**，
/// 不经 Gateway（§3、§13.3）。
pub fn auth_codex_status(home: &Path) -> Outcome {
    let path = komo_gateway::codex_auth::credentials_path(home);
    let status = komo_gateway::codex_auth::status(&path).map_err(failed)?;
    let mut line = format!("账号 {}", status.account_id);
    if let Some(email) = &status.email {
        line.push_str(&format!("  邮箱 {email}"));
    }
    if let Some(plan) = &status.plan {
        line.push_str(&format!("  套餐 {plan}"));
    }
    line.push_str(&format!("  过期 {}", render::stamp(status.expires_at)));
    Ok(line)
}

/// `komo auth mcp login <server>`：浏览器授权，凭证直接落盘，不经 Gateway（同
/// `komo auth codex login`）。
pub async fn auth_mcp_login(home: &Path, server: &str) -> Outcome {
    use komo_gateway::mcp_auth;
    use komo_kernel::protocol::config::McpTransport;
    let loaded = load_config(&LoadOptions::at(home)).map_err(failed)?;
    let (url, client, scopes) = match loaded.snapshot.mcp.get(server).map(|c| &c.transport) {
        Some(McpTransport::Http {
            url,
            oauth: true,
            oauth_client,
            oauth_scopes,
            ..
        }) => (url, oauth_client.as_ref(), oauth_scopes),
        Some(McpTransport::Outlook { .. }) => {
            return Err(format!(
                "{server} 在 Komo 网页的「设置 → 连接」里登录，不走命令行"
            ));
        }
        Some(_) => return Err(format!("[mcp.servers.{server}] 没写 oauth = true")),
        None => return Err(format!("config.toml 里没有 [mcp.servers.{server}]")),
    };
    let client = mcp_auth::RegisteredClient::resolve(client, &loaded.secrets).map_err(failed)?;
    let path = mcp_auth::credentials_path(home, server);
    let mut out = std::io::stderr();
    mcp_auth::login(url, &path, client.as_ref(), scopes, &mut out)
        .await
        .map_err(failed)?;
    Ok(format!(
        "{server} 登录成功，凭证已写入 {}；在跑的 Gateway 下一条消息时自动连上，不用重启",
        path.display()
    ))
}

/// `komo auth mcp status`：每个 `oauth = true` 的服务器一行，不打印 token。
pub fn auth_mcp_status(home: &Path) -> Outcome {
    use komo_kernel::protocol::config::McpTransport;
    let loaded = load_config(&LoadOptions::at(home)).map_err(failed)?;
    let mut lines = Vec::new();
    for (name, config) in &loaded.snapshot.mcp {
        if !matches!(config.transport, McpTransport::Http { oauth: true, .. }) {
            continue;
        }
        let path = komo_gateway::mcp_auth::credentials_path(home, name);
        let line = match komo_gateway::mcp_auth::status(&path).map_err(failed)? {
            None => format!("{name:<12} 未登录（komo auth mcp login {name}）"),
            Some(status) => {
                let expiry = status
                    .expires_at
                    .and_then(|secs| jiff::Timestamp::from_second(secs as i64).ok())
                    .map_or("未给过期时间".to_string(), |at| {
                        format!("过期 {}", render::stamp(at))
                    });
                let refresh = if status.refreshable {
                    "可自动刷新"
                } else {
                    "不能自动刷新，过期要重新登录"
                };
                format!("{name:<12} 已登录  {expiry}  {refresh}")
            }
        };
        lines.push(line);
    }
    if lines.is_empty() {
        return Ok("没有 oauth = true 的 MCP 服务器".into());
    }
    Ok(lines.join("\n"))
}

/// `komo skills ...`：只读文件系统，不经 Gateway（§5.6）。
pub fn skills(home: &Path, action: SkillsAction<'_>) -> Outcome {
    let loaded = load_config(&LoadOptions::at(home)).map_err(failed)?;
    // 与 Gateway 同一个搜索路径（`from_snapshot`：配置里的目录 + `~/.komo/skills` +
    // `~/.agents/skills`）。列表要是与系统提示里的目录行对不上，人就没法回答"我的 skill
    // 为什么没进提示"。
    let registry = SkillRegistry::from_snapshot(
        &loaded.snapshot,
        komo_gateway::config::user_home().ok().as_deref(),
    );
    let offer = offer_context();
    match action {
        SkillsAction::List => {
            let skills = registry.list();
            if skills.is_empty() {
                return Ok(
                    "没有 skills（放一个 SKILL.md 到 ~/.komo/skills/<name>/ 就有了）".into(),
                );
            }
            Ok(skills
                .iter()
                .map(|skill| {
                    // 门控不过 / 被 disable 的也在列表里——但要说清楚它**不进系统提示**，
                    // 否则"我明明写了它"与"模型看不见它"对不上。
                    let mark = if registry.is_disabled(&skill.name) {
                        "（已停用）"
                    } else if skill.offered(&offer) {
                        ""
                    } else {
                        "（不进提示：平台或工具不满足）"
                    };
                    format!("{}{}  {}", skill.name, mark, one_line(&skill.description))
                })
                .collect::<Vec<_>>()
                .join("\n"))
        }
        SkillsAction::Inspect(name) => registry
            .inspect(name)
            .map(|document| document.body)
            .ok_or_else(|| format!("没有叫 {name} 的 skill")),
        SkillsAction::Enable(name) => registry
            .enable(name)
            .map(|()| format!("{name} 已启用"))
            .map_err(failed),
        SkillsAction::Disable(name) => registry
            .disable(name)
            .map(|()| format!("{name} 已停用（只是从目录行里隐藏，文件没删）"))
            .map_err(failed),
    }
}

pub enum SkillsAction<'a> {
    List,
    Inspect(&'a str),
    Enable(&'a str),
    Disable(&'a str),
}

/// `komo skills` 的门控上下文：与 Gateway 的目录行同一个口径（本机平台 + 基础工具）。
pub fn offer_context() -> OfferContext {
    OfferContext::here(["read", "write", "edit", "bash", "codemode"])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `komo soul edit` / `komo memory write`：读回来的投影、混进工具输出头的正文不写，说清原因。
    #[test]
    fn polluted_text_is_refused_with_a_reason() {
        let echoed = "<!-- komo 生成：只读投影，改用 komo soul edit -->\n你是管家。";
        assert!(polluted(echoed).unwrap().contains("komo 生成"));
        for head in [
            "[bash · 完成 · 3ms · stdout 198 B]",
            "exit=0 stdout=198B stderr=0B",
            "[codemode · 完成 · 1.0s]",
        ] {
            let text = format!("你是管家。\n{head}\n说话随和。");
            let reason = polluted(&text).unwrap_or_else(|| panic!("{head}"));
            assert!(reason.contains("第 2 行"), "{reason}");
        }
        assert!(polluted("你是管家。\n命令里会出现 [bash · 这样的字，但不在行首。").is_none());
        assert!(polluted("你是管家。\n  exit=0 stdout= 缩进的不算").is_none());
        let refused = refuse_polluted(echoed, "SOUL.md").unwrap_err();
        assert!(refused.starts_with("没有写入 SOUL.md"), "{refused}");
    }

    /// `komo memory apply`：每行一个 JSON 行操作，空行跳过；写错的那行说清楚是第几行、该怎么写。
    #[test]
    fn apply_reads_one_line_op_per_line() {
        use komo_kernel::protocol::http::MemoryLineOp;
        let ops = parse_apply(
            "{\"add\": \"喜欢茶\"}\n\n{\"replace\": [\"- a\", \"b\"]}\n{\"forget\": \"- c\"}\n",
        )
        .unwrap();
        assert_eq!(
            ops,
            [
                MemoryLineOp::Add("喜欢茶".into()),
                MemoryLineOp::Replace("- a".into(), "b".into()),
                MemoryLineOp::Forget("- c".into()),
            ]
        );
        let error = parse_apply("{\"add\": \"x\"}\n{\"remove\": \"y\"}").unwrap_err();
        assert!(error.starts_with("第 2 行"), "{error}");
        assert!(parse_apply("\n").is_err());
    }

    /// `komo init`：印出生成了什么与下一步；再跑一次拒绝覆盖并说明怎么办。
    #[test]
    fn init_reports_the_next_steps_and_refuses_a_second_run() {
        let home = tempfile::tempdir().unwrap();
        let out = init(home.path()).unwrap();
        assert!(out.contains("config.toml"), "{out}");
        assert!(out.contains("权限 600"), "{out}");
        assert!(out.contains("KOMO_LLM_API_KEY"), "{out}");
        assert!(out.contains("komo config check"), "{out}");

        let error = init(home.path()).unwrap_err();
        assert!(error.contains("不覆盖"), "{error}");
        assert!(error.contains("komo config check"), "{error}");
    }
}
