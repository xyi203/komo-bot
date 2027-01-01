//! 这个 conversation 是谁、用哪个模型、在哪个目录、预算多少（`AgentHooks::setup` 的前半）。
//!
//! 解析顺序（`docs/storage-durable-d5.md` §6）：**`komo.agent`**（conversation 自己的）→
//! **`komo.task`**（任务会话，沿 `parent` 回退到父的 `komo.agent`）→ **默认 Agent**。每次
//! 按**当前**配置快照解析（热重载）：Agent 从 `[agents]` 删掉了就退回默认 Agent（一条配置改动
//! 不该让输入失败，同旧 `freeze_run`），模型 alias 按当前 `model_catalog` 找。
//!
//! 模型的优先级：
//!
//! - 对话 conversation：`komo.agent.model`（sticky，`/model`、`submit` 带的、网页的模型胶囊选的）→
//!   Profile 的 alias → 主模型；`komo.agent.effort` 盖在上面。
//! - 任务会话：用户对这个会话的显式选择（它**自己的** `komo.agent`，网页模型胶囊选的）最优先；
//!   其次 `komo.task` 给的名字（`task` 工具带的 `model` / `effort`）；都没给 model 时，
//!   fresh 任务用 Agent 的默认模型，fork 任务沿用父此刻解析出的模型与 effort（缓存才命中）。
//! - 换模型时正在跑的那条 Run 接着用换之前的（`komo.agent.before`，按 Run 的首个输入认），
//!   下一轮起才换。
//! - 写进 document 的 alias 在当前配置里找不到（配置改过）= 没有可用的模型：`NoModel`，这一轮的
//!   输入以 `no_model` 收场并说清是哪个 alias——同旧 `submit` 对"当前分支的模型不在配置中"的
//!   拒绝；只有 *Profile* 指的 alias 写错时退回主模型（同旧 `agent_model`，一次笔误不该丢输入）。

use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;

use komo_kernel::durable::{ConversationId, SessionKind, Storage, SubmissionId};
use komo_kernel::protocol::config::ConfigSnapshot;
use komo_kernel::types::agent::AgentProfile;
use komo_kernel::types::ids::SessionId;
use komo_kernel::types::model::{CatalogModel, Effort, ModelConfig};
use komo_runtime::durable::harness::{HookError, RetryPolicy, RunBudget, TaskDoc, task_doc};
use komo_tools::tools::paths;

use super::windows::WindowCache;
use crate::base::Base;
use crate::chat::sessions::agent_doc::{self, AgentDoc};

/// 任务链最多往上找几层（`komo.task.parent`；任务里不能再派任务，所以正常只有一层）。
const MAX_DEPTH: usize = 8;

/// 一个 conversation 此刻的解析结果。
#[derive(Debug, Clone)]
pub struct Resolved {
    pub conversation: ConversationId,
    /// 工具输出与 blob 落在哪个 Session 目录。
    pub session: SessionId,
    /// sessions 行的类型；conversation 没登记 Session（只在测试里直接建的 conversation）时为空。
    pub kind: Option<SessionKind>,
    pub agent_id: String,
    pub profile: AgentProfile,
    /// 生效的 `komo.agent`：自己的，没有就是（任务会话）父的；都没有 = 默认 Agent。
    pub doc: Option<AgentDoc>,
    /// `doc` 是这个 conversation 自己的（不是从父那里回退来的）：只有自己的 model / effort 算数。
    pub own_doc: bool,
    /// 此刻在跑的 Run 的首个输入（只在 `doc.before` 有值时才读）：认它是不是换模型时那条。
    pub run_first: Option<SubmissionId>,
    /// 此刻在跑的 Run 已经换到备用模型。
    pub on_fallback: bool,
    /// 有 = 任务会话。
    pub task: Option<TaskDoc>,
    pub(super) parent: Option<Box<Resolved>>,
    pub workspace: PathBuf,
    pub budget: RunBudget,
    /// 提示缓存的路由键：Session ID；fork 任务用父的。
    pub cache_key: String,
}

impl Resolved {
    pub fn model(
        &self,
        windows: &WindowCache,
        config: &ConfigSnapshot,
    ) -> Result<ModelConfig, HookError> {
        // 用户对这个会话的显式选择（自己的 `komo.agent`；正在跑的那条 Run 用换之前的）。
        let (pick_model, pick_effort) = match &self.doc {
            Some(doc) if self.own_doc => doc.pick_for(self.run_first),
            _ => (None, None),
        };
        let mut model = match (&self.task, pick_model) {
            (Some(_), Some(alias)) => catalog_model(config, alias)?,
            (task, _) => self.default_model(windows, config, task.as_ref(), pick_model)?,
        };
        if let Some(effort) = self.task.as_ref().and_then(|task| task.effort.as_ref()) {
            model.effort = Some(effort.clone());
        }
        if let Some(effort) = pick_effort {
            model.effort = effort_of(effort);
        }
        if let Some(agent) = model.driver() {
            if self.profile.sandbox.is_read_only() && self.is_conversation() {
                return Err(HookError::NoModel(format!(
                    "只读的 Bot 不能用 {agent}：换个模型，或者在 Bot 设置里把权限改成「自动」"
                )));
            }
            if self.can_be_driven(config) {
                model.effort = None;
            } else {
                model = config.model.clone();
            }
        }
        // 配置没写窗口时用探到的；探测还没回来就是 None。
        model.context_window = windows.effective(&model);

        Ok(model)
    }

    /// 外部 agent 只驱动用户直接说话的对话（`docs/acp.md` §6）：定时的、派出去的任务没人盯着，沙箱任务的代码
    /// 副本它不能进，都还用普通模型。
    fn can_be_driven(&self, config: &ConfigSnapshot) -> bool {
        let boxed = config.execution.task_sandbox
            && komo_tools::jail::root_of(&config.start_only.data_dir, &self.workspace).is_some();
        self.is_conversation() && !self.is_look_around() && !boxed
    }

    /// 这一轮此刻用的模型，和还能换到的备用模型的名字（`[model.<alias>] fallback`）。这条 Run 已经
    /// 换过（`on_fallback`，`komo.live.run.fallback`）就是备用模型本身、按它自己的 effort 与窗口，
    /// 不再往下换。备用的配置中途删掉了就回到原来的模型。
    pub fn running_model(
        &self,
        windows: &WindowCache,
        config: &ConfigSnapshot,
    ) -> Result<(ModelConfig, Option<String>), HookError> {
        let primary = self.model(windows, config)?;
        let Some((name, mut fallback)) = fallback_of(config, &primary) else {
            return Ok((primary, None));
        };
        if !self.on_fallback {
            return Ok((primary, Some(name)));
        }
        fallback.context_window = windows.effective(&fallback);
        Ok((fallback, None))
    }

    /// 下一轮用的模型 alias（网页模型胶囊显示的）；外部 agent 驱动不了的会话显示实际顶上的那个。
    pub fn next_alias(&self, config: &ConfigSnapshot) -> String {
        let alias = self.picked_alias(config);
        let driven = config.model_catalog.completion(&alias);
        if driven.is_some_and(|model| model.driver().is_some()) && !self.can_be_driven(config) {
            return alias_of(config, &config.model).unwrap_or(alias);
        }
        alias
    }

    /// 会话自己的选择 → 任务给的 → fork 父的 → Agent 的（不在目录里就是默认 bot 的）。
    fn picked_alias(&self, config: &ConfigSnapshot) -> String {
        if let Some(alias) = self
            .doc
            .as_ref()
            .filter(|_| self.own_doc)
            .and_then(|doc| doc.model.clone())
        {
            return alias;
        }
        match &self.task {
            Some(TaskDoc {
                model: Some(alias), ..
            }) => return alias.clone(),
            Some(task) if task.fork => {
                if let Some(parent) = &self.parent {
                    return parent.next_alias(config);
                }
            }
            _ => {}
        }
        if config
            .model_catalog
            .completion(&self.profile.model)
            .is_some()
        {
            self.profile.model.clone()
        } else {
            config.agent.default_profile().model.clone()
        }
    }

    /// 没有会话级模型选择（或对话会话有）时原来的那条路。
    fn default_model(
        &self,
        windows: &WindowCache,
        config: &ConfigSnapshot,
        task: Option<&TaskDoc>,
        pick_model: Option<&str>,
    ) -> Result<ModelConfig, HookError> {
        Ok(match task {
            Some(TaskDoc {
                model: Some(alias), ..
            }) => catalog_model(config, alias)?,
            Some(task) if task.fork => self
                .parent
                .as_ref()
                .expect("fork parent")
                .model(windows, config)?,
            // fresh 任务：Agent 的默认模型。
            Some(_) => worker_model(config, &self.profile),
            // 对话：sticky 的 `komo.agent.model`，没有就 Profile 的。
            None => match pick_model {
                Some(alias) => {
                    let mut m = catalog_model(config, alias)?;
                    if let Some(effort) = &self.profile.effort {
                        m.effort = Some(effort.clone());
                    }
                    m
                }
                None => profile_model(config, &self.profile),
            },
        })
    }

    pub fn is_task(&self) -> bool {
        self.task.is_some()
    }

    pub fn is_fork(&self) -> bool {
        self.task.as_ref().is_some_and(|task| task.fork)
    }

    pub fn is_look_around(&self) -> bool {
        self.doc
            .as_ref()
            .and_then(|doc| doc.source.as_deref())
            .is_some_and(crate::builtin_jobs::is_look_around_source)
    }

    /// 对话会话里直接受理的输入（不是任务会话、也不是 cron）：`bash` 才转后台、禁长 sleep。
    pub fn is_conversation(&self) -> bool {
        if let Some(kind) = self.kind {
            return self.task.is_none() && matches!(kind, SessionKind::Main | SessionKind::Normal);
        }
        // 没登记 Session 的 conversation：按 `komo.agent.source` 认 cron。
        self.task.is_none()
            && !self
                .doc
                .as_ref()
                .and_then(|doc| doc.source.as_deref())
                .is_some_and(|source| source.starts_with("cron:"))
    }
}

type Boxed<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// 解析 `conversation`。**只读已提交状态**（读不经过提交线）。
pub fn resolve<'a>(
    base: &'a Base,
    storage: &'a dyn Storage,
    conversation: ConversationId,
    config: &'a ConfigSnapshot,
) -> Boxed<'a, Result<Resolved, HookError>> {
    Box::pin(resolve_at(base, storage, conversation, config, 0))
}

fn resolve_at<'a>(
    base: &'a Base,
    storage: &'a dyn Storage,
    conversation: ConversationId,
    config: &'a ConfigSnapshot,
    depth: usize,
) -> Boxed<'a, Result<Resolved, HookError>> {
    Box::pin(async move {
        if depth > MAX_DEPTH {
            return Err(HookError::Failed(format!(
                "conversation {conversation} 的任务链超过 {MAX_DEPTH} 层，解析不出它的 Agent"
            )));
        }
        let own = agent_doc::read(storage, conversation)
            .await
            .map_err(|e| HookError::Failed(format!("读 komo.agent 失败：{e}")))?;
        let task = task_doc(storage, conversation)
            .await
            .map_err(|e| HookError::Failed(format!("读 komo.task 失败：{e}")))?;
        let parent = match &task {
            Some(task) => Some(Box::new(
                resolve_at(base, storage, task.parent, config, depth + 1).await?,
            )),
            None => None,
        };
        let own_doc = own.is_some();
        let run = agent_doc::live_run(storage, conversation)
            .await
            .map_err(|e| HookError::Failed(format!("读 komo.live 失败：{e}")))?;
        let on_fallback = run.as_ref().is_some_and(|run| run.fallback);
        let run_first = own
            .as_ref()
            .and_then(|doc| doc.before.as_ref())
            .and_then(|_| run?.inputs.first().copied());
        let doc = own.or_else(|| parent.as_ref().and_then(|parent| parent.doc.clone()));

        let default_agent = config.agent.default_bot.as_str();
        let wanted = doc.as_ref().map_or(default_agent, |doc| doc.agent.as_str());
        let profile = match config.agent.get(wanted) {
            Some(profile) => profile.clone(),
            None => {
                // 配置里已经没有这个 Agent 了：退回默认 Agent（§八：旧归属归入默认 Agent）。
                let fallback = config.agent.default_profile();
                tracing::warn!(
                    agent = %wanted,
                    fallback = %fallback.id,
                    %conversation,
                    "这个 conversation 绑的 Agent 已经不在配置里，按默认 Agent 跑"
                );
                fallback.clone()
            }
        };

        // 工作目录：`komo.agent.workdir`（操作者对这一段对话的显式选择）优先，其次 Profile 的
        // `workspace`，最后 `[paths] workspaces_dir`。解析成真实路径（符号链接这一刻解掉）。
        let workspace = task
            .as_ref()
            .and_then(|task| task.workdir.clone())
            .or_else(|| doc.as_ref().and_then(|doc| doc.workdir.clone()))
            .map(PathBuf::from)
            .or_else(|| profile.workspace.clone())
            .unwrap_or_else(|| config.paths.workspaces_dir.clone());
        let workspace = paths::real_root(&workspace);

        // 对话的类型保留读取（task 与否决定会话与缓存键），但模型不再按对话类型分 `[models] main`。
        let own_session = task.is_some();
        let (session, kind) = session_of(storage, conversation, own_session).await?;

        let cache_key = match (&task, &parent) {
            (Some(task), Some(parent)) if task.fork => parent.session.to_string(),
            _ => session.to_string(),
        };

        // 总轮数：cron 会话的 `maxRounds` 在 `komo.agent` 里，没写用 `[execution] cron_max_rounds`；
        // 任务会话按全局。
        let max_rounds = match &task {
            Some(_) => base.max_rounds,
            None => doc
                .as_ref()
                .and_then(|doc| doc.max_rounds)
                .or(base.max_rounds)
                .or_else(|| {
                    let cap = config.execution.cron_max_rounds;
                    (kind == Some(SessionKind::Cron) && cap > 0).then_some(cap)
                }),
        };
        let budget = RunBudget {
            max_rounds,
            max_tokens: None,
            retry: RetryPolicy {
                max_attempts: base.max_retries,
                ..RetryPolicy::default()
            },
        };

        Ok(Resolved {
            conversation,
            session,
            kind,
            agent_id: profile.id.clone(),
            profile,
            doc,
            own_doc,
            run_first,
            on_fallback,
            task,
            parent,
            workspace,
            budget,
            cache_key,
        })
    })
}

/// conversation 属于哪个 Session（目录与类型）：读 `ConversationRecord.session` 与 sessions 行
/// （分支 fork 继承父的 session；任务子 conversation 在派出的提交里有自己的 sessions 行）。
///
/// 没登记 Session 的 conversation（只在测试里直接建）退回替身：对话沿 fork 的 `parent` 走到根，
/// 用 `c{根 ID}`；任务会话用它自己。
async fn session_of(
    storage: &dyn Storage,
    conversation: ConversationId,
    own_session: bool,
) -> Result<(SessionId, Option<SessionKind>), HookError> {
    let record = storage
        .conversation(conversation)
        .await
        .map_err(|e| HookError::Failed(format!("读 conversation {conversation} 失败：{e}")))?;
    if let Some(id) = record.and_then(|record| record.session) {
        let kind = storage
            .session(&id)
            .await
            .map_err(|e| HookError::Failed(format!("读 Session {id} 失败：{e}")))?
            .map(|session| session.kind);
        return Ok((SessionId::from_raw(id), kind));
    }
    let mut root = conversation;
    if !own_session {
        for _ in 0..64 {
            let record = storage
                .conversation(root)
                .await
                .map_err(|e| HookError::Failed(format!("读 conversation {root} 失败：{e}")))?;
            match record.and_then(|record| record.parent) {
                Some(point) => root = point.conversation,
                None => break,
            }
        }
    }
    Ok((SessionId::from_raw(format!("c{root}")), None))
}

/// 配置里的 effort 字符串：`off` = 不带 effort。
pub(super) fn effort_of(text: &str) -> Option<Effort> {
    match text.trim() {
        "" | "off" => None,
        other => Some(Effort::new(other)),
    }
}

/// document 里写的 alias：必须在当前 `model_catalog` 里，找不到就是没有可用的模型。
pub(crate) fn catalog_model(
    config: &ConfigSnapshot,
    alias: &str,
) -> Result<ModelConfig, HookError> {
    config
        .model_catalog
        .completion(alias)
        .cloned()
        .ok_or_else(|| {
            let aliases = config
                .model_catalog
                .completions()
                .map(|(alias, _)| alias)
                .collect::<Vec<_>>()
                .join("、");
            HookError::NoModel(format!(
                "模型 `{alias}` 不在当前配置的 model_catalog 里；可选值：{aliases}"
            ))
        })
}

/// Profile 指的那个模型 alias，解析不出来就用主模型（同旧 `agent_model`）。
///
/// **不因为一个写错的 alias 让输入失败**：那会把一次配置笔误变成一条丢掉的输入。解析不出来时
/// 说清楚是哪个 alias，然后按主模型跑。
fn profile_model(config: &ConfigSnapshot, profile: &AgentProfile) -> ModelConfig {
    let mut model = match config.model_catalog.completion(&profile.model) {
        Some(model) => model.clone(),
        None => {
            tracing::warn!(
                file = %crate::bot_files::bot_dir_of(config, &profile.id).join("bot.toml").display(),
                agent = %profile.id,
                alias = %profile.model,
                "`bot.toml` 指的模型 alias 不在 model_catalog 里，这一次用默认 bot 的模型"
            );
            config.model.clone()
        }
    };
    if let Some(effort) = &profile.effort {
        model.effort = Some(effort.clone());
    }
    model
}

/// 派出去的任务默认用的模型：同上，只是外部 agent 换成主模型。
pub(crate) fn worker_model(config: &ConfigSnapshot, profile: &AgentProfile) -> ModelConfig {
    let model = profile_model(config, profile);
    match model.driver() {
        Some(_) => config.model.clone(),
        None => model,
    }
}

/// 这个 Job 的完整模型配置在当前 `model_catalog` 里叫什么（`komo.agent.model` 只认 alias）。
///
/// 按 provider / base_url / model / 凭证来源比，不比 effort 与窗口（那两样是 alias 之外的覆盖 / 探测值）。
pub(crate) fn alias_of(config: &ConfigSnapshot, model: &ModelConfig) -> Option<String> {
    same_model(config, model)
        .next()
        .map(|(alias, _)| alias.to_string())
}

fn same_model<'a>(
    config: &'a ConfigSnapshot,
    model: &'a ModelConfig,
) -> impl Iterator<Item = (&'a str, &'a CatalogModel)> {
    config.model_catalog.completions().filter(|(_, entry)| {
        let candidate = entry.common();
        candidate.provider == model.provider
            && candidate.base_url == model.base_url
            && candidate.model == model.model
            && candidate.api_key_env == model.api_key_env
            && candidate.auth == model.auth
    })
}

/// `model` 在目录里配的备用模型：显示名与完整配置。同一个上游模型有几个 alias 时，认写了
/// `fallback` 的那个。
fn fallback_of(config: &ConfigSnapshot, model: &ModelConfig) -> Option<(String, ModelConfig)> {
    let alias = same_model(config, model).find_map(|(_, entry)| entry.fallback())?;
    let entry = config.model_catalog.get(alias)?;
    Some((entry.name().to_string(), entry.completion()?.clone()))
}
