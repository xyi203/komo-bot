//! 记忆的三个入口与一次迁移（`docs/lean.md` §5.4、§5.5、§5.7）：HTTP 与 CLI 共用。
//!
//! 作用域**只由会话决定**：请求里没有 scope 字段（多给一个字段是 400），带 `session` + `run` 的调用方按这个
//! 会话的 Agent 定放行哪些作用域，不带的是操作者、查全部。这只防误用，不是安全边界——身份来自环境变量，
//! 脚本里的 shell 可以去掉它（`docs/lean.md` 相对原方案的更正 3）。

use komo_items::looks_like_secret;
use komo_kernel::protocol::http::{
    ErrorCode, MemoryMigrateRequest, MemoryMigrateResponse, MemoryRecallHit, MemoryRecallRequest,
    MemoryRecallResponse, MemoryRetainRequest, MemoryRetainResponse, ProviderMemory,
    ProviderMemoryList, ProviderMemoryQuery,
};
use komo_kernel::types::agent::MemoryMode;
use komo_kernel::types::digest::ContentHash;
use komo_kernel::types::ids::SessionId;
use komo_kernel::types::memory::MemoryScope;

use super::MemoryService;
use super::backend::{Backend, BackendError, Fact, Retain, Scopes};
use super::retain::retain_scope;
use crate::service::durable::hooks;
use crate::service::error::{OperationError, OperationResult};
use crate::service::state::GatewayState;

/// 召回默认几条、最多几条。
const RECALL_DEFAULT: u32 = 8;
const RECALL_MAX: u32 = 50;
/// 清单一页默认几条、最多几条。
const LIST_DEFAULT: u32 = 50;
const LIST_MAX: u32 = 200;
/// 手动记一段话的长度上限（字符）。
pub const RETAIN_MAX_CHARS: usize = 2000;

fn unavailable(error: BackendError) -> OperationError {
    OperationError::new(ErrorCode::MemoryUnavailable, error.to_string())
}

impl MemoryService {
    fn require(&self) -> OperationResult<&dyn Backend> {
        self.backend().ok_or_else(|| {
            OperationError::new(
                ErrorCode::MemoryUnavailable,
                "没配记忆服务：config.toml 里写 [memory.hindsight] url = \"http://…:8888\"，改完重启 Gateway",
            )
        })
    }
}

/// 调用方是谁：操作者，或某个会话里的 Run。
enum Caller {
    Operator,
    Run { session: SessionId },
}

fn caller(
    session: Option<SessionId>,
    run: Option<&komo_kernel::types::ids::RunId>,
) -> OperationResult<Caller> {
    match (session, run) {
        (None, None) => Ok(Caller::Operator),
        (Some(session), Some(_)) => Ok(Caller::Run { session }),
        _ => Err(OperationError::invalid(
            "session 与 run 要么都给（Agent 在 Run 里调），要么都不给（操作者自己调）",
        )),
    }
}

/// 一个会话的 Agent：记忆模式、id。`memory = off` 的会话不能用记忆。
async fn session_agent(
    state: &GatewayState,
    session: &SessionId,
) -> OperationResult<(MemoryMode, String)> {
    let core = state.core()?;
    let record = core.session(session.as_str()).await?;
    let snapshot = state.snapshot();
    let resolved = hooks::resolve(state, &*core.storage, record.current_branch, &snapshot)
        .await
        .map_err(|error| OperationError::invalid(error.to_string()))?;
    if resolved.profile.memory == MemoryMode::Off {
        return Err(OperationError::invalid(format!(
            "这个会话的 Agent（{}）的记忆是关着的（memory = off），不能用记忆",
            resolved.agent_id
        )));
    }
    Ok((resolved.profile.memory, resolved.agent_id))
}

pub(crate) async fn recall(
    state: &GatewayState,
    request: MemoryRecallRequest,
) -> OperationResult<MemoryRecallResponse> {
    let backend = state.memory_service.require()?;
    let query = request.query.trim();
    if query.is_empty() {
        return Err(OperationError::invalid("要查什么：写一句话"));
    }
    let scopes = match caller(request.session.clone(), request.run.as_ref())? {
        Caller::Operator => match request.agent.as_deref() {
            None => Scopes::All,
            // 网页上按 bot 搜：只看这个 bot 自己召回得到的作用域
            Some(agent) => {
                let snapshot = state.snapshot();
                let profile = snapshot
                    .agent
                    .resolve_ref(agent)
                    .map_err(|err| OperationError::invalid(err.to_string()))?;
                Scopes::Only(hooks::profile_recall_scopes(profile).ok_or_else(|| {
                    OperationError::invalid(format!(
                        "这个 bot（{}）的记忆是关着的（memory = off），不能用记忆",
                        profile.name
                    ))
                })?)
            }
        },
        Caller::Run { .. } if request.agent.is_some() => {
            return Err(OperationError::invalid(
                "在 Run 里调用时 Agent 由会话决定，不要再给 agent",
            ));
        }
        Caller::Run { session } => {
            let core = state.core()?;
            let record = core.session(session.as_str()).await?;
            let snapshot = state.snapshot();
            let resolved = hooks::resolve(state, &*core.storage, record.current_branch, &snapshot)
                .await
                .map_err(|error| OperationError::invalid(error.to_string()))?;
            Scopes::Only(hooks::recall_scopes(&resolved).ok_or_else(|| {
                OperationError::invalid(format!(
                    "这个会话的 Agent（{}）的记忆是关着的（memory = off），不能用记忆",
                    resolved.agent_id
                ))
            })?)
        }
    };
    let limit = request.limit.unwrap_or(RECALL_DEFAULT).clamp(1, RECALL_MAX);
    let hits = backend
        .recall(query, &scopes, limit)
        .await
        .map_err(unavailable)?;
    Ok(MemoryRecallResponse {
        hits: hits.into_iter().map(hit).collect(),
    })
}

fn hit(fact: Fact) -> MemoryRecallHit {
    MemoryRecallHit {
        id: fact.id,
        text: fact.text,
        score: fact.score,
        kind: fact.kind,
        scope: fact.scope,
        at: fact.at,
    }
}

pub(crate) async fn retain(
    state: &GatewayState,
    request: MemoryRetainRequest,
) -> OperationResult<MemoryRetainResponse> {
    let backend = state.memory_service.require()?;
    let text = request.text.trim();
    if text.is_empty() {
        return Err(OperationError::invalid("要记什么：写一句话或一段话"));
    }
    let chars = text.chars().count();
    if chars > RETAIN_MAX_CHARS {
        return Err(OperationError::invalid(format!(
            "{chars} 字，超过 {RETAIN_MAX_CHARS}：拆成几段，每段说一件事"
        )));
    }
    if looks_like_secret(text) {
        return Err(OperationError::invalid("看起来含密钥，去掉后再记"));
    }
    let hash = ContentHash::of_str(text);
    let (scope, run_label, context, metadata) =
        match caller(request.session.clone(), request.run.as_ref())? {
            Caller::Operator => (
                MemoryScope::Personal,
                "cli".to_owned(),
                "操作者用 komo memory retain 记下".to_owned(),
                Vec::new(),
            ),
            Caller::Run { session } => {
                let (mode, agent_id) = session_agent(state, &session).await?;
                let run = request
                    .run
                    .as_ref()
                    .map(ToString::to_string)
                    .unwrap_or_default();
                (
                    retain_scope(&state.config, mode, &agent_id).unwrap_or(MemoryScope::Personal),
                    run.clone(),
                    format!("由 Agent 在 Run {run} 主动记下"),
                    vec![("session".to_owned(), session.to_string())],
                )
            }
        };
    let key = format!("manual:{run_label}:{}", hash.as_str());
    backend
        .retain(&Retain {
            key: key.clone(),
            text,
            scope,
            tags: Vec::new(),
            context,
            at: state.clock.now(),
            metadata,
        })
        .await
        .map_err(unavailable)?;
    Ok(MemoryRetainResponse { key })
}

/// `komo memory forget --fact`：`MEMORY.md` 里逐字匹配的行移到 `memory/archive.md`。文件在 `{bot_dir}`
/// （`docs/lean.md` §7.9），不经 Hindsight，所以没配记忆服务、`memory = off` 的 Agent 也能用。
pub(crate) async fn forget(
    state: &GatewayState,
    request: komo_kernel::protocol::http::MemoryForgetRequest,
) -> OperationResult<String> {
    let snapshot = state.snapshot();
    let agent = match caller(request.session.clone(), request.run.as_ref())? {
        Caller::Run { session } => {
            if request.agent.is_some() {
                return Err(OperationError::invalid(
                    "在 Run 里调用时 Agent 由会话决定，不要再给 --agent",
                ));
            }
            let core = state.core()?;
            let record = core.session(session.as_str()).await?;
            forgetting_agent(state, &*core.storage, record.current_branch, &snapshot).await?
        }
        Caller::Operator => {
            match request
                .agent
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(wanted) => snapshot
                    .agent
                    .resolve_ref(wanted)
                    .map_err(|err| OperationError::invalid(err.to_string()))?
                    .id
                    .clone(),
                None => snapshot.agent.default_bot.clone(),
            }
        }
    };
    let files = crate::bot_files::BotFiles::new(crate::bot_files::bot_dir_of(&snapshot, &agent));
    let date = crate::service::durable::background::tidy_up::today(state);
    match files.forget(&request.fact, date) {
        Ok(_) => Ok("已移到 memory/archive.md".to_owned()),
        Err(error) => Err(OperationError::invalid(error.to_string())),
    }
}

/// worker 调 `komo memory forget` 的拒绝文本（`docs/lean.md` §7.9：记忆只由 bot 自己写）。
pub(crate) const WORKER_FORGET_DENIED: &str = "记忆归 bot，worker 不能改；要记的写进交回结果。";

/// 在 Run 里调 forget 的会话归哪个 Agent；worker（任务会话，含 fork）一律拒绝。
pub(crate) async fn forgetting_agent(
    state: &GatewayState,
    storage: &dyn komo_kernel::durable::Storage,
    conversation: komo_kernel::durable::ConversationId,
    snapshot: &komo_kernel::protocol::config::ConfigSnapshot,
) -> OperationResult<String> {
    let resolved = hooks::resolve(state, storage, conversation, snapshot)
        .await
        .map_err(|error| OperationError::invalid(error.to_string()))?;
    if resolved.is_task() || resolved.is_look_around() {
        return Err(OperationError::invalid(WORKER_FORGET_DENIED));
    }
    Ok(resolved.agent_id)
}

/// 记忆页的清单：没配记忆服务回一个空的，问不通也是 200、原因写在 `error`。
pub(crate) async fn list(state: &GatewayState, query: ProviderMemoryQuery) -> ProviderMemoryList {
    let Some(backend) = state.memory_service.backend() else {
        return ProviderMemoryList::default();
    };
    let limit = query.limit.unwrap_or(LIST_DEFAULT).clamp(1, LIST_MAX);
    let configured = state.snapshot().start_only.hindsight.clone();
    let mut out = ProviderMemoryList {
        provider: Some(backend.name().to_owned()),
        url: configured.as_ref().map(|config| config.url.clone()),
        console_url: configured
            .as_ref()
            .and_then(|config| console_url(&config.url)),
        ..ProviderMemoryList::default()
    };
    match backend
        .list(
            query.query.as_deref().unwrap_or_default(),
            limit,
            query.offset.unwrap_or(0),
        )
        .await
    {
        Ok(page) => {
            out.total = page.total;
            out.items = page
                .items
                .into_iter()
                .map(|fact| ProviderMemory {
                    id: fact.id,
                    text: fact.text,
                    kind: fact.kind,
                    scope: fact.scope,
                    at: fact.at,
                })
                .collect();
        }
        Err(error) => out.error = Some(error.to_string()),
    }
    out
}

/// Hindsight 自带控制台的地址：同一台机器，端口 9999（部署里 8888 是 API、9999 是控制台）。
fn console_url(api_url: &str) -> Option<String> {
    let mut url = reqwest::Url::parse(api_url).ok()?;
    url.set_port(Some(CONSOLE_PORT)).ok()?;
    Some(url.as_str().trim_end_matches('/').to_owned())
}

/// Hindsight 容器暴露的控制台端口。
const CONSOLE_PORT: u16 = 9999;

pub(crate) async fn migrate(
    state: &GatewayState,
    request: MemoryMigrateRequest,
) -> OperationResult<MemoryMigrateResponse> {
    let backend = state.memory_service.require()?;
    super::migrate::run(&state.db, backend, request.dry_run)
        .await
        .map_err(OperationError::from)
}

#[cfg(test)]
mod tests {
    use super::console_url;

    #[test]
    fn the_console_is_the_same_host_on_port_9999() {
        assert_eq!(
            console_url("http://192.168.50.3:8888").as_deref(),
            Some("http://192.168.50.3:9999")
        );
        assert_eq!(
            console_url("https://hindsight.example.com").as_deref(),
            Some("https://hindsight.example.com:9999")
        );
        assert_eq!(console_url("不是地址"), None);
    }
}
