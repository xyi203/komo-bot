//! Worker 与后台作业子系统（`docs/crate.md` §3–§5、`docs/lean.md` §2.2、§6.5）：
//! 派出 worker、续话、查进度、停止（只认 Worker，不混入普通对话 / Cron）、
//! 任务清单投影、每轮回执与运行记录、后台作业清单 / 等待 / 停止、到期自动归档。
//!
//! 对外提供 [`Workers`] 与 [`Jobs`]（`App::workers()` / `App::jobs()`，装配在 `App::assemble`）；
//! 内部模块只在 crate 内可见。

pub(crate) mod background_runs;
pub mod item_check;
pub(crate) mod jobs;
pub(crate) mod task_list;
pub(crate) mod tasks;
pub(crate) mod workers;

use std::sync::Arc;
use std::time::Duration;

use komo_kernel::durable::legacy_ids::submission_of;
use komo_kernel::durable::{ConversationId, SessionKind};
use komo_kernel::protocol::background::{
    RunReceiptKind, RunReceiptsResponse, RunRecordsQuery, RunRecordsResponse,
};
use komo_kernel::protocol::http::{
    CallerIdentity, CommandReply, ErrorCode, JobListResponse, JobSummary, JobWaitRequest,
    TaskListQuery, TaskListResponse, TaskSummary, WorkerSendRequest, WorkerStartRequest,
};
use komo_kernel::types::delegate::{DelegateContract, SchemaMode};
use komo_kernel::types::handle::{parse_handle, short_handle};
use komo_kernel::types::ids::{ItemId, SessionId};
use komo_kernel::types::model::Effort;
use komo_runtime::durable::harness::CliCaller;
use komo_runtime::durable::harness::orchestration::jobs::{self as job_store, JobState};
use komo_runtime::durable::harness::orchestration::{Reply, task};
use komo_tools::tools::detach::DetachedWait;

use crate::base::Base;
use crate::chat::Chats;
use crate::chat::agent_env;
use crate::chat::session_ops::fill_goal_titles;
use crate::chat::sessions::{SessionError, SessionPageCursor};
use crate::durable::DurableCore;
use crate::error::{OperationError, OperationResult};

/// 任务清单单页上限：再大就按它给。
const MAX_PAGE: u32 = 500;
/// 对话会话里 `komo bg wait` 最多等几秒：同 `bash` 拒绝 10 秒以上 sleep 的限制，对话里不长时间阻塞。
const CONVERSATION_WAIT_SECS: u64 = 9;
/// worker 会话里最多等几秒（不超过 worker 脚本默认的让出时间）。
const WORKER_WAIT_SECS: u64 = 600;

/// 调用方 Run 的身份，加上它所在的会话是什么种类。
pub(crate) struct ResolvedCaller {
    pub(crate) who: CliCaller,
    pub(crate) kind: SessionKind,
}

/// 将 `KOMO_SESSION` / `KOMO_RUN` 解析成调用方 Run 身份。
pub(crate) async fn resolve_caller(
    core: &DurableCore,
    identity: &CallerIdentity,
) -> OperationResult<ResolvedCaller> {
    let session = core.session(identity.session.as_str()).await?;
    let run = submission_of(&identity.run).ok_or_else(|| {
        OperationError::invalid(format!(
            "KOMO_RUN `{}` 不是一个 Run 身份：这个命令只能在 komo 起的那一轮的 shell 里跑",
            identity.run
        ))
    })?;
    Ok(ResolvedCaller {
        who: CliCaller {
            // 会话此刻跑在哪个分支上，Run 的 `komo.live` 就在那个 conversation 里。
            conversation: session.current_branch,
            run,
        },
        kind: session.kind,
    })
}

/// Worker 子系统的操作门面。
pub struct Workers {
    pub(crate) base: Arc<Base>,
    pub(crate) chats: Arc<Chats>,
}

impl Workers {
    pub fn new(base: Arc<Base>, chats: Arc<Chats>) -> Self {
        Self { base, chats }
    }

    /// 仅返回 Worker（`SessionKind::Task`）清单，并补上关联目标的标题。
    pub async fn list(
        &self,
        all: bool,
        goal: Option<&ItemId>,
    ) -> OperationResult<Vec<TaskSummary>> {
        let core = self.base.core()?;
        let (mut tasks, _) = core
            .worker_tasks(&self.chats.state.faults, all, goal)
            .await?;
        fill_goal_titles(&self.chats, &mut tasks).await?;
        Ok(tasks)
    }

    /// `GET /v1/tasks` 任务清单投影（含分页与目标过滤），并补上关联目标的标题。
    pub async fn list_tasks(&self, query: TaskListQuery) -> OperationResult<TaskListResponse> {
        list_tasks(self, query).await
    }

    /// `POST /v1/tasks`：Run 里的命令行派一个 worker（`komo worker start`）。
    pub async fn start(&self, request: WorkerStartRequest) -> OperationResult<CommandReply> {
        let core = self.base.core()?;
        let caller = resolve_caller(core, &request.caller).await?;
        // Cron 触发的 Run 没有对端也没有看客：交回 Cron 会话的那条结果，回复投不到任何人。
        if caller.kind == SessionKind::Cron {
            return Err(OperationError::new(
                ErrorCode::Denied,
                "Cron 任务本来就在后台跑，不能再派 worker：自己把这件事做完",
            ));
        }
        if request.prompt.trim().is_empty() {
            return Err(OperationError::invalid(
                "prompt 不能是空的：worker 只看得见它，从 stdin 写进来（`komo worker start --title T <<'EOF' …`）",
            ));
        }
        let title = request.title.trim().to_owned();
        if title.is_empty() {
            return Err(OperationError::invalid(
                "新派 worker 要给 --title：它是 worker 在回执与结果里的名字",
            ));
        }
        if request.fork && (request.model.is_some() || request.effort.is_some()) {
            return Err(OperationError::invalid(
                "fork 沿用你的模型与档位（换了就复用不了你的提示缓存）：去掉 --model / --effort，或者不用 --fork",
            ));
        }
        let model = request
            .model
            .as_deref()
            .map(str::trim)
            .map(str::to_owned)
            .filter(|model| !model.is_empty());
        if let Some(model) = &model {
            check_model(&self.base, model, request.effort.as_ref())?;
        }
        let contract = contract_of(request.contract)?;
        let item = match request
            .item
            .as_deref()
            .filter(|item| !item.trim().is_empty())
        {
            Some(raw) => Some(item_check::open_item(self, raw).await?.id.to_string()),
            None => None,
        };
        let worktree = if request.worktree {
            Some(
                create_worktree(
                    &self.base,
                    core,
                    caller.who.conversation,
                    request.request_key.as_str(),
                )
                .await?,
            )
        } else {
            None
        };
        let note = model_note(
            &self.chats,
            core,
            caller.who.conversation,
            model.as_deref(),
            request.effort.as_ref(),
            request.fork,
        )
        .await;
        let reply = core
            .harness
            .worker_start(
                &core.engine,
                &caller.who,
                task::Request {
                    prompt: request.prompt,
                    title: Some(title.clone()),
                    task_id: None,
                    model,
                    effort: request.effort,
                    contract,
                    fork: request.fork,
                    item,
                    workdir: worktree
                        .as_ref()
                        .map(|(path, _)| path.to_string_lossy().into_owned()),
                    keep_secs: request.keep_secs,
                },
                request.request_key.as_str().to_owned(),
            )
            .await
            .map_err(SessionError::from)?;
        let mut reply = command_reply(reply)?;
        if let Some(note) = note {
            reply.text.push_str(&note);
        }
        if let Some((path, branch)) = worktree {
            reply
                .text
                .push_str(&format!("（独立工作区 {}，分支 {branch}）", path.display()));
        }
        // 这一轮回复下面出一行「派出 worker：…」，交回后原地变交回卡（`docs/redesign-product.md` §4.2）。
        if let Some(handle) = &reply.handle {
            background_runs::remember(
                self,
                Some(&request.caller),
                request.request_key.as_str(),
                RunReceiptKind::Worker,
                handle,
                &title,
                "",
            )
            .await;
        }
        Ok(reply)
    }

    /// `POST /v1/tasks/{id}/inputs`：给自己派出去的 worker 再说一句（`komo worker send`）。
    pub async fn send(
        &self,
        handle: &str,
        request: WorkerSendRequest,
    ) -> OperationResult<CommandReply> {
        let core = self.base.core()?;
        let caller = resolve_caller(core, &request.caller).await?;
        if request.prompt.trim().is_empty() {
            return Err(OperationError::invalid(
                "prompt 不能是空的：从 stdin 写要告诉 worker 的话；只想看进度用 `komo worker status`",
            ));
        }
        let model = request
            .model
            .as_deref()
            .map(str::trim)
            .map(str::to_owned)
            .filter(|model| !model.is_empty());
        if let Some(model) = &model {
            check_model(&self.base, model, request.effort.as_ref())?;
        }
        let contract = contract_of(request.contract)?;
        let item = match request
            .item
            .as_deref()
            .filter(|item| !item.trim().is_empty())
        {
            Some(raw) => Some(item_check::open_item(self, raw).await?.id.to_string()),
            None => None,
        };
        if let Some(item_id) = item.as_deref() {
            item_check::check_worker_send_item(self, caller.who.conversation, handle, item_id)
                .await?;
        }
        let reply = core
            .harness
            .worker_send(
                &core.engine,
                &caller.who,
                handle.trim().trim_start_matches('#'),
                task::Request {
                    prompt: request.prompt,
                    title: None,
                    task_id: Some(handle.trim().trim_start_matches('#').to_owned()),
                    model,
                    effort: request.effort,
                    contract,
                    fork: false,
                    item,
                    workdir: None,
                    keep_secs: None,
                },
                request.request_key.as_str().to_owned(),
            )
            .await
            .map_err(SessionError::from)?;
        command_reply(reply)
    }

    /// `GET /v1/tasks/{id}`：一个 worker 此刻在做什么（`komo worker status`）；带 `session` 只认自己派出去的。
    pub async fn status(
        &self,
        handle: &str,
        session: Option<&SessionId>,
    ) -> OperationResult<CommandReply> {
        let core = self.base.core()?;
        let parent = match session {
            Some(session) => Some(core.session(session.as_str()).await?.current_branch),
            None => None,
        };
        let reply = core
            .harness
            .worker_status(&core.engine, parent, handle.trim().trim_start_matches('#'))
            .await
            .map_err(SessionError::from)?;
        command_reply(reply)
    }

    /// `POST /v1/tasks/{id}/stop`：停下一个 Worker（只认 `SessionKind::Task`，不混入普通对话 / Cron）。
    ///
    /// `id` 是 Worker 的会话 id 或短号（`k3x9qa` / `#k3x9qa`）。撤回排队的输入、停掉名下的
    /// 后台作业、取消当前一轮，之后晚到的事件不再起轮次。幂等：已停的再停一次照样返回它现在的摘要。
    pub async fn stop(&self, id: &str) -> OperationResult<TaskSummary> {
        let core = self.base.core()?;
        let find = || async {
            let wanted = id.trim().trim_start_matches('#').to_ascii_lowercase();
            let (workers, _) = core
                .worker_tasks(&self.chats.state.faults, true, None)
                .await?;
            Ok::<_, SessionError>(
                workers
                    .into_iter()
                    .find(|task| task.session.as_str() == id || task.handle == wanted),
            )
        };
        let Some(task) = find().await? else {
            return Err(SessionError::NotFound(format!("worker {id}")).into());
        };
        let session = core.session(task.session.as_str()).await?;
        core.stop_task(session.root_conversation).await?;
        let mut tasks: Vec<TaskSummary> = find().await?.into_iter().collect();
        fill_goal_titles(&self.chats, &mut tasks).await?;
        tasks
            .pop()
            .ok_or_else(|| SessionError::NotFound(format!("worker {id}")).into())
    }

    /// `GET /v1/run-records`：看不见的后台会话，最新的在前。
    pub async fn run_records(&self, query: RunRecordsQuery) -> OperationResult<RunRecordsResponse> {
        Ok(background_runs::run_records(self, query).await?)
    }

    /// `GET /v1/sessions/{id}/receipts`：这个会话各轮的回执（派出 worker、建定时），按时间先后。
    pub async fn receipts(&self, session: &str) -> OperationResult<RunReceiptsResponse> {
        self.base.core()?.session(session).await?;
        Ok(background_runs::receipts(self, session).await?)
    }
}

/// 后台作业（`komo bg`，`docs/slim.md` §5）的操作门面。
pub struct Jobs {
    pub(crate) base: Arc<Base>,
}

impl Jobs {
    pub fn new(base: Arc<Base>) -> Self {
        Self { base }
    }

    /// 还在跑的在前（按开始时刻），`all` 时已结束的接在后面。
    pub async fn list(&self, all: bool) -> OperationResult<JobListResponse> {
        let core = self.base.core()?;
        Ok(JobListResponse {
            jobs: jobs::summaries(core, all).await?,
        })
    }

    /// `POST /v1/bg/{handle}/wait`：等转后台的命令或脚本结束（`komo bg wait`）。
    /// 对话会话最多等 9 秒，worker 会话最多等 600 秒。
    pub async fn wait(
        &self,
        handle: &str,
        request: JobWaitRequest,
    ) -> OperationResult<CommandReply> {
        let core = self.base.core()?;
        let records = job_store::list(&*core.storage)
            .await
            .map_err(SessionError::from)?;
        let found: Vec<_> = parse_handle(handle)
            .into_iter()
            .filter_map(|id| records.iter().find(|record| record.id == id))
            .collect();
        let [record] = found.as_slice() else {
            return Err(SessionError::NotFound(format!(
                "后台作业 #{}",
                handle.trim_start_matches('#')
            ))
            .into());
        };
        let short = short_handle(record.id);
        let snapshot = self.base.snapshot();
        let conversation =
            match agent_env::resolve(&self.base, &*core.storage, record.conversation, &snapshot)
                .await
            {
                Ok(resolved) => resolved.is_conversation(),
                Err(_) => true,
            };
        let cap = if conversation {
            CONVERSATION_WAIT_SECS
        } else {
            WORKER_WAIT_SECS
        };
        let asked = request.timeout_secs.unwrap_or(cap);
        let secs = asked.min(cap);
        let capped = (asked > cap)
            .then(|| format!("（对话会话里最多等 {cap} 秒）"))
            .unwrap_or_default();
        let outcome = match core.harness.deps().orchestration.detacher() {
            Some(detacher) => detacher.wait(record.id, Duration::from_secs(secs)).await,
            None => DetachedWait::Gone,
        };
        let text = match outcome {
            DetachedWait::Done {
                text,
                earlier: false,
            } => format!("{text}\n\n（结果已在这里交回，不会再作为消息交回）"),
            DetachedWait::Done {
                text,
                earlier: true,
            } => {
                format!("{text}\n\n（等之前它就已经结束，这份结果当时也已作为消息交回）")
            }
            DetachedWait::Running => format!(
                "#{short} 等了 {secs} 秒还在跑{capped}；结束时结果照常作为消息交回。不用反复等，接着做别的或结束这一轮。"
            ),
            DetachedWait::Gone => match &record.state {
                JobState::Ended { reason, .. } => {
                    format!("#{short} 已经结束（{reason}），结果当时已交回；这里没留正文。")
                }
                _ => format!(
                    "#{short} 现在这一代 Gateway 没有在管它，等不了；要停用 komo bg stop {short}。"
                ),
            },
        };
        Ok(CommandReply {
            text,
            handle: Some(short),
        })
    }

    /// `POST /v1/bg/{handle}/stop`：停一个后台作业（短号，带不带 `#` 都行）。
    /// 已结束的再停是空操作，照样答它现在的样子。
    pub async fn stop(&self, handle: &str) -> OperationResult<JobSummary> {
        let core = self.base.core()?;
        let records = job_store::list(&*core.storage)
            .await
            .map_err(SessionError::from)?;
        let mut found: Vec<_> = parse_handle(handle)
            .into_iter()
            .filter(|id| records.iter().any(|record| record.id == *id))
            .collect();
        if found.len() != 1 {
            return Err(SessionError::NotFound(format!(
                "后台作业 #{}",
                handle.trim_start_matches('#')
            ))
            .into());
        }
        let id = found.remove(0);
        core.stop_job(id, "操作者停下").await?;
        let wanted = short_handle(id);
        jobs::summaries(core, true)
            .await?
            .into_iter()
            .find(|summary| summary.handle == wanted)
            .ok_or_else(|| SessionError::NotFound(format!("后台作业 #{wanted}")).into())
    }
}

/// 列出任务并补上关联目标的标题。
pub(crate) async fn list_tasks(
    workers: &Workers,
    query: TaskListQuery,
) -> OperationResult<TaskListResponse> {
    let core = workers.base.core()?;
    let limit = match query.limit {
        Some(0) => return Err(SessionError::Invalid("limit 至少是 1".into()).into()),
        limit => limit.map(|limit| limit.min(MAX_PAGE) as usize),
    };
    let after = query
        .cursor
        .as_deref()
        .filter(|_| limit.is_some())
        .map(SessionPageCursor::decode)
        .transpose()?;
    if query
        .goal
        .as_ref()
        .is_some_and(|goal| goal.as_str().is_empty())
    {
        return Err(SessionError::Invalid("goal 不能是空的".into()).into());
    }
    let page = core
        .task_page_for_goal(
            &workers.chats.state.faults,
            query.all,
            query.goal.as_ref(),
            limit,
            after.as_ref(),
        )
        .await?;
    let mut tasks = page.tasks;
    fill_goal_titles(&workers.chats, &mut tasks).await?;
    Ok(TaskListResponse {
        tasks,
        next_cursor: page.next.map(|next| next.encode()),
    })
}

/// runtime 给的拒绝变成操作失败；成功变成回话（第一行文字、第二行句柄）。
fn command_reply(reply: Reply) -> OperationResult<CommandReply> {
    if reply.is_error {
        return Err(OperationError::new(ErrorCode::Denied, reply.text));
    }
    let handle = komo_runtime::durable::harness::handle_of(&reply);
    Ok(CommandReply {
        text: reply.text,
        handle,
    })
}

fn contract_of(schema: Option<serde_json::Value>) -> OperationResult<Option<DelegateContract>> {
    match schema {
        None => Ok(None),
        Some(schema) if schema.is_object() => Ok(Some(DelegateContract {
            schema,
            mode: SchemaMode::Permissive,
        })),
        Some(_) => Err(OperationError::invalid(
            "contract 要是一个 JSON Schema 对象",
        )),
    }
}

/// `model` 认不认识、`effort` 在那个模型上立不立得住。只给 `effort` 时放过：选定的模型要到派出时
/// 才知道，由 `OrchestrationHooks::check_effort` 接着查。
fn check_model(base: &Base, model: &str, effort: Option<&Effort>) -> OperationResult<()> {
    let config = base.snapshot();
    let Some(resolved) = config.model_catalog.completion(model) else {
        let aliases: Vec<String> = config
            .model_catalog
            .completions()
            .map(|(alias, _)| alias.to_string())
            .collect();
        return Err(OperationError::invalid(format!(
            "model `{model}` 不是可选的模型；可选值：{}",
            aliases.join("、")
        )));
    };
    if let Some(effort) = effort {
        let mut probe = resolved.clone();
        probe.effort = Some(effort.clone());
        base.caps
            .check(&probe)
            .map_err(|problem| OperationError::invalid(format!("effort 立不住：{problem}")))?;
    }
    Ok(())
}

/// 回执里写明实际用的模型与 effort：`--model` / `--effort` 按次指定；不给就是发起派工的这个 Agent 自己的
/// 模型与 effort（配置里的，不另设 worker 默认）；`--fork` 沿用派它的会话此刻的。解析的规则与 worker 真正
/// 起跑时 `agent_env::resolve` 用的是同一套（`resolve` / `profile_model` / `catalog_model`）。
async fn model_note(
    chats: &Chats,
    core: &DurableCore,
    conversation: ConversationId,
    model: Option<&str>,
    effort: Option<&Effort>,
    fork: bool,
) -> Option<String> {
    let config = chats.base.snapshot();
    let parent = agent_env::resolve(&chats.base, &*core.storage, conversation, &config)
        .await
        .ok()?;
    let mut chosen = match (fork, model) {
        (true, _) => parent.model(&chats.windows, &config).ok()?,
        (false, Some(alias)) => agent_env::catalog_model(&config, alias).ok()?,
        (false, None) => agent_env::profile_model(&config, &parent.profile),
    };
    if let Some(effort) = effort {
        chosen.effort = Some(effort.clone());
    }
    let name = agent_env::alias_of(&config, &chosen).unwrap_or_else(|| chosen.model.clone());
    let effort = chosen
        .effort
        .as_ref()
        .map_or_else(|| "默认".to_owned(), ToString::to_string);
    Some(format!("（模型 {name}，effort {effort}）"))
}

/// `--worktree`：在 worker 的工作目录（得是 git 仓库）旁建一个独立工作区，分支 `komo/<名>`。
/// 名字取请求键的摘要，重发同一条命令得到同一个目录（已经建好就沿用，不再 `git worktree add`）。
/// worker 会话删除时不自动清理：目录与分支留给用户处理（`docs/lean.md` §7.5）。
async fn create_worktree(
    base: &Base,
    core: &DurableCore,
    conversation: ConversationId,
    key: &str,
) -> OperationResult<(std::path::PathBuf, String)> {
    let config = base.snapshot();
    let workspace = agent_env::resolve(base, &*core.storage, conversation, &config)
        .await
        .map_err(|error| OperationError::invalid(error.to_string()))?
        .workspace;
    let git = |args: Vec<String>| {
        let workspace = workspace.clone();
        async move {
            tokio::process::Command::new("git")
                .arg("-C")
                .arg(&workspace)
                .args(args)
                .output()
                .await
        }
    };
    let not_git = || {
        OperationError::invalid(format!(
            "--worktree 要求 worker 的工作目录是 git 仓库：{} 不是。去掉 --worktree，或者先在那里 git init",
            workspace.display()
        ))
    };
    let top = git(vec!["rev-parse".into(), "--show-toplevel".into()])
        .await
        .map_err(|error| OperationError::invalid(format!("跑不了 git：{error}")))?;
    if !top.status.success() {
        return Err(not_git());
    }
    let digest = komo_kernel::types::digest::ContentHash::of_str(key).to_string();
    let hex: String = digest
        .rsplit(':')
        .next()
        .unwrap_or_default()
        .chars()
        .take(8)
        .collect();
    let name = format!("w-{hex}");
    let path = config.start_only.data_dir.join("worktrees").join(&name);
    let branch = format!("komo/{name}");
    if !path.exists() {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| {
                OperationError::invalid(format!("建不了 {}：{error}", parent.display()))
            })?;
        }
        let added = git(vec![
            "worktree".into(),
            "add".into(),
            "-b".into(),
            branch.clone(),
            path.to_string_lossy().into_owned(),
        ])
        .await
        .map_err(|error| OperationError::invalid(format!("跑不了 git：{error}")))?;
        if !added.status.success() {
            return Err(OperationError::invalid(format!(
                "git worktree add 失败：{}",
                String::from_utf8_lossy(&added.stderr).trim()
            )));
        }
    }
    Ok((path, branch))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    use crate::config::{ConfigHolder, LoadOptions};
    use komo_kernel::durable::SessionRecord;
    use komo_kernel::protocol::http::TaskState;
    use komo_kernel::traits::{Clock, LlmClient, TurnDriver};
    use komo_kernel::types::ids::RunId;
    use komo_kernel::types::turn::{LlmError, TurnRequest};
    use komo_llm::EffortCapabilities;
    use komo_runtime::durable::harness::live_address;
    use komo_store::Db;
    use komo_tools::mcp::McpHub;

    use crate::App;
    use crate::AppAssembly;
    use crate::chat::sessions::NewSession;
    use crate::durable::DurableCore;
    use crate::notify::NoopNotifier;
    use crate::runtime::assemble::{build_hooks, build_orchestration, new_slot, wire};
    use crate::test_support::{DEFAULT_ENV, FakeLlm, home_config, write_home};

    #[derive(Debug)]
    struct FixedClock;
    impl Clock for FixedClock {
        fn now(&self) -> jiff::Timestamp {
            jiff::Timestamp::from_millisecond(1_700_000_000_000).unwrap()
        }
    }

    #[derive(Debug)]
    struct NeverLlm;
    #[async_trait::async_trait]
    impl LlmClient for NeverLlm {
        async fn begin_turn(&self, _req: TurnRequest) -> Result<Box<dyn TurnDriver>, LlmError> {
            Err(LlmError::Rejected {
                status: 503,
                message: "unused".into(),
            })
        }
    }

    async fn test_app(dir: &std::path::Path) -> Arc<App> {
        write_home(dir, &home_config(), DEFAULT_ENV);
        let config = Arc::new(ConfigHolder::load(&LoadOptions::at(dir)).unwrap());
        let db = Db::connect(&dir.join(crate::AUX_DB_FILE)).await.unwrap();
        let clock: Arc<dyn Clock> = Arc::new(FixedClock);
        let detach_slot = komo_tools::tools::detach::DetachSlot::default();
        let slot = new_slot();
        let stream: Arc<dyn komo_llm::ModelStream> = FakeLlm::new(vec![]);
        let core = DurableCore::open(
            dir,
            Arc::clone(&clock),
            stream,
            build_hooks(&slot),
            build_orchestration(&slot),
            None,
        )
        .await
        .unwrap();
        let mcp = Arc::new(McpHub::start(&config.current().mcp, &config.secrets(), dir));
        let app = App::assemble(AppAssembly {
            home: dir.to_path_buf(),
            config,
            caps: EffortCapabilities::builtin(),
            db,
            durable: core,
            clock,
            instance_id: "test-worker".into(),
            llm: Some(Arc::new(NeverLlm)),
            memory_backend: None,
            shared_home: Some(dir.join("home")),
            tools: Vec::new(),
            codemode: None,
            mcp,
            notifier: Arc::new(NoopNotifier),
        })
        .await
        .unwrap();
        wire(&slot, &app, &detach_slot);
        app
    }

    #[test]
    fn contract_must_be_an_object_when_present() {
        assert!(contract_of(None).unwrap().is_none());
        let parsed = contract_of(Some(serde_json::json!({"type": "object"})))
            .unwrap()
            .unwrap();
        assert_eq!(parsed.mode, SchemaMode::Permissive);
        assert!(contract_of(Some(serde_json::json!(["not-an-object"]))).is_err());
    }

    #[tokio::test]
    async fn stop_only_accepts_workers_and_rejects_normal_and_cron_sessions() {
        let dir = tempfile::tempdir().unwrap();
        let app = test_app(dir.path()).await;
        let core = app.core().unwrap();

        let mut normal_req = NewSession::new("assistant");
        normal_req.kind = SessionKind::Normal;
        normal_req.title = Some("普通对话".into());
        let normal = core.create_session(normal_req).await.unwrap();

        let mut cron_req = NewSession::new("assistant");
        cron_req.kind = SessionKind::Cron;
        cron_req.title = Some("定时执行".into());
        let cron = core.create_session(cron_req).await.unwrap();

        let mut worker_req = NewSession::new("assistant");
        worker_req.kind = SessionKind::Task;
        worker_req.title = Some("后台worker".into());
        worker_req.parent_session = Some(normal.id.clone());
        let worker = core.create_session(worker_req).await.unwrap();
        let doc = komo_runtime::durable::harness::orchestration::TaskDoc {
            parent: normal.root_conversation,
            anchor: komo_kernel::durable::TaskId::new(1),
            title: "后台worker".into(),
            fork: false,
            model: None,
            effort: None,
            contracts: std::collections::BTreeMap::new(),
            last_run: None,
            continued: None,
            stopped: false,
            goals: Vec::new(),
            workdir: None,
            keep_secs: None,
            session: Some(worker.id.clone()),
        };
        let root = worker.root_conversation;
        core.engine
            .commit(move |tx| {
                Box::pin(async move {
                    komo_runtime::durable::harness::orchestration::store_task_doc(tx, root, &doc)
                        .await
                })
            })
            .await
            .unwrap();

        assert!(matches!(
            app.workers().stop(&normal.id).await,
            Err(err) if err.code() == ErrorCode::NotFound
        ));
        assert!(matches!(
            app.workers().stop(&cron.id).await,
            Err(err) if err.code() == ErrorCode::NotFound
        ));

        let stopped = app.workers().stop(&worker.id).await.unwrap();
        assert_eq!(stopped.session.as_str(), worker.id);
        assert_eq!(stopped.state, TaskState::Returned);
        assert_eq!(
            stopped.outcome,
            Some(komo_kernel::protocol::http::TaskOutcome::NotCompleted)
        );
    }

    /// 回执只算这段对话派出、又有回执行的那几条 worker：别的 worker 哪怕 document 坏了也碰不到。
    #[tokio::test]
    async fn receipts_only_read_the_workers_this_session_has_receipts_for() {
        let dir = tempfile::tempdir().unwrap();
        let app = test_app(dir.path()).await;
        let core = app.core().unwrap();

        let session = async |kind, parent: Option<&str>| {
            let mut req = NewSession::new("assistant");
            req.kind = kind;
            req.parent_session = parent.map(str::to_owned);
            core.create_session(req).await.unwrap()
        };
        let mine = session(SessionKind::Normal, None).await;
        let other = session(SessionKind::Normal, None).await;
        let worker = session(SessionKind::Task, Some(&mine.id)).await;
        let unlisted = session(SessionKind::Task, Some(&mine.id)).await;
        let foreign = session(SessionKind::Task, Some(&other.id)).await;
        let handle = |record: &SessionRecord| short_handle(record.root_conversation.get());

        let broken = [unlisted.current_branch, foreign.current_branch];
        core.engine
            .commit(move |tx| {
                Box::pin(async move {
                    for conversation in broken {
                        tx.put_document(live_address(conversation), 1, serde_json::json!("坏的"))
                            .await?;
                    }
                    Ok(())
                })
            })
            .await
            .unwrap();
        assert!(app.workers().list(true, None).await.is_err());

        let caller = CallerIdentity {
            session: SessionId::from_raw(mine.id.clone()),
            run: RunId::from_raw("run-1".to_owned()),
            call: None,
        };
        for (key, target) in [("k1", handle(&worker)), ("k2", handle(&foreign))] {
            let kind = RunReceiptKind::Worker;
            background_runs::remember(app.workers(), Some(&caller), key, kind, &target, "活", "")
                .await;
        }

        let receipts = app.workers().receipts(&mine.id).await.unwrap().receipts;
        let tasks: Vec<_> = receipts
            .iter()
            .map(|row| row.task.as_ref().map(|task| task.session.as_str()))
            .collect();
        assert_eq!(tasks.len(), 2);
        // 别人派出的短号对不上，只留文字。
        assert!(tasks.contains(&Some(worker.id.as_str())) && tasks.contains(&None));
    }
}
