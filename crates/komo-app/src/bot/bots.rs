//! bot 列表与设置（`docs/lean.md` §9.7：主页 = bot）。一个 bot 就是一个 Agent（`[agents.<id>]`），**没有新的存储**：
//! 列表读配置、各 bot 的主会话（没有就建）、介入与 `item comment --ask` 的归属、automation 里最近的一次；设置读写 config.toml
//! 与 `{bot_dir}`（`SOUL.md`、`MEMORY.md`）。
//!
//! 归属规则：介入与提问落在哪个 bot 由发起它们的会话定（[`DurableCore::bot_of`]）；事项属于操作者本人、
//! 不分 bot（`http::items` 开头）；重复 automation 归建它的 bot（`CronJob.bot`），没记的、建它的 bot 已经删除的算默认 bot。

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

use crate::config::{
    BotPatch, EditError, Sources, bot_toml_path, check_name_free, create_bot_toml,
    edit_bot_toml_file, patch_bot_toml_text, write_atomic,
};
use jiff::Timestamp;
use komo_kernel::protocol::config::ConfigSnapshot;
use komo_kernel::protocol::config::own_app_name;
use komo_kernel::protocol::http::{
    BotActivity, BotCreateRequest, BotDetail, BotListResponse, BotRow, BotStatus, BotUpdateRequest,
    ErrorCode, TaskListResponse, TaskState,
};
use komo_kernel::protocol::orchestrate::AutomationSummary;
use komo_kernel::types::agent::{AgentProfile, MemoryMode, SandboxMode};
use komo_kernel::types::bot_doc::{DocAuthor, DocChange};
use komo_kernel::types::ids::SessionId;
use komo_kernel::types::model::Effort;
use komo_runtime::durable::harness::Harness;

use super::Bots;
use crate::chat::sessions::{SessionError, bot_of_session, time_of};
use crate::durable::DurableCore;
use crate::error::{OperationError, OperationResult};

pub(crate) fn sandbox_word(mode: SandboxMode) -> &'static str {
    match mode {
        SandboxMode::Full => "full",
        SandboxMode::WorkspaceWrite => "workspace-write",
        SandboxMode::ReadOnly => "read-only",
    }
}

fn memory_word(mode: MemoryMode) -> &'static str {
    match mode {
        MemoryMode::Shared => "shared",
        MemoryMode::Private => "private",
        MemoryMode::Off => "off",
    }
}

fn status_of(needs_you: u32, asks: u32, running: bool) -> BotStatus {
    if needs_you > 0 {
        BotStatus::NeedsYou
    } else if asks > 0 {
        BotStatus::Asking
    } else if running {
        BotStatus::Running
    } else {
        BotStatus::Idle
    }
}

/// 还排着的 automation，按 bot 分好（暂停的也在，没有下一次；已触发、已取消、结束的不在里面）。
async fn automations_by_bot(
    bots: &Bots,
    default: &str,
) -> OperationResult<HashMap<String, Vec<AutomationSummary>>> {
    let mut out: HashMap<String, Vec<AutomationSummary>> = HashMap::new();
    for summary in crate::automation::summaries(&bots.automations, false).await? {
        if !matches!(summary.state.as_str(), "pending" | "active" | "paused") {
            continue;
        }
        // 归属在清单行里已经算好（`automations::owner`）。
        let bot = summary.bot.clone().unwrap_or_else(|| default.to_owned());
        out.entry(bot).or_default().push(summary);
    }
    Ok(out)
}

/// 各 bot 下一次 automation 的时刻。
fn next_of(by_bot: &HashMap<String, Vec<AutomationSummary>>) -> HashMap<String, Timestamp> {
    by_bot
        .iter()
        .filter_map(|(bot, list)| {
            list.iter()
                .filter_map(|summary| summary.next)
                .min()
                .map(|at| (bot.clone(), at))
        })
        .collect()
}

/// 各 bot 名下等用户的条数：没点的卡片，加未答的 `item comment --ask`。提问的会话归哪个 bot（读不出会话的算默认 bot）。
async fn asks_by_bot(
    bots: &Bots,
    core: &DurableCore,
    default: &str,
) -> OperationResult<HashMap<String, u32>> {
    let items = bots
        .base
        .items
        .list(false)
        .await
        .map_err(crate::item_manager::failure)?;
    let asks = crate::item::asks(core, &items).await?;
    let mut out: HashMap<String, u32> = HashMap::new();
    for ask in asks {
        let bot = bot_of_session(
            core,
            ask.question.session.as_ref().map(SessionId::as_str),
            default,
        )
        .await;
        *out.entry(bot).or_default() += 1;
    }
    for card in bots.cards.open().await? {
        let bot = bot_of_session(core, Some(card.session.as_str()), default).await;
        *out.entry(bot).or_default() += 1;
    }
    Ok(out)
}

/// 一个 bot 的一行。`signals` 是整张表一次算好的归属与时刻。
struct Signals {
    needs_you: HashMap<String, u32>,
    asks: HashMap<String, u32>,
    next: HashMap<String, Timestamp>,
}

async fn row(
    core: &DurableCore,
    profile: &AgentProfile,
    default: &str,
    signals: &Signals,
) -> Result<BotRow, SessionError> {
    let (main, _) = core.main_session(&profile.id).await?;
    let live = Harness::live(&*core.storage, main.current_branch).await?;
    let needs_you = signals.needs_you.get(&profile.id).copied().unwrap_or(0);
    let asks = signals.asks.get(&profile.id).copied().unwrap_or(0);
    let running = live.run.is_some();
    Ok(BotRow {
        id: profile.id.clone(),
        name: profile.name.clone(),
        avatar: profile.avatar.clone(),
        default: profile.id == default,
        pinned: Some(profile.pinned.unwrap_or(profile.id == default)),
        model: profile.model.clone(),
        effort: profile.effort.as_ref().map(|e| e.as_str().to_owned()),
        sandbox: sandbox_word(profile.sandbox).to_owned(),
        session: SessionId::from_raw(main.id.clone()),
        status: status_of(needs_you, asks, running),
        needs_you,
        asks,
        running,
        last_message: core.last_words(&main).await?,
        last_message_at: time_of(main.last_message_ms()),
        next_automation_at: signals.next.get(&profile.id).copied(),
    })
}

/// 需要用户的在前（介入、提问），其余按最近活动，再按名字与 id。
fn order(a: &BotRow, b: &BotRow) -> std::cmp::Ordering {
    let needs = |row: &BotRow| matches!(row.status, BotStatus::NeedsYou | BotStatus::Asking);
    needs(b)
        .cmp(&needs(a))
        .then(b.last_message_at.cmp(&a.last_message_at))
        .then(a.name.cmp(&b.name))
        .then(a.id.cmp(&b.id))
}

pub(crate) async fn list(bots: &Bots) -> OperationResult<BotListResponse> {
    let core = bots.base.core()?;
    let snapshot = bots.base.snapshot();
    let default = snapshot.agent.default_bot.clone();
    let signals = Signals {
        needs_you: core
            .interventions_by_bot(&bots.chats.state.faults, &default)
            .await?,
        asks: asks_by_bot(bots, core, &default).await?,
        next: next_of(&automations_by_bot(bots, &default).await?),
    };
    let mut rows = Vec::new();
    for profile in snapshot.agent.agents.values() {
        rows.push(row(core, profile, &default, &signals).await?);
    }
    rows.sort_by(order);
    let waiting_count = rows.iter().map(|bot| bot.needs_you + bot.asks).sum();
    Ok(BotListResponse {
        bots: rows,
        waiting_count,
    })
}

/// 一个 bot 的一行（新建后回给网页，它直接跳进去）。
pub(crate) async fn one(bots: &Bots, id: &str) -> OperationResult<BotRow> {
    let core = bots.base.core()?;
    let snapshot = bots.base.snapshot();
    let default = snapshot.agent.default_bot.clone();
    let profile = profile_of(bots, id)?;
    let signals = Signals {
        needs_you: core
            .interventions_by_bot(&bots.chats.state.faults, &default)
            .await?,
        asks: asks_by_bot(bots, core, &default).await?,
        next: next_of(&automations_by_bot(bots, &default).await?),
    };
    Ok(row(core, &profile, &default, &signals).await?)
}

pub(crate) fn profile_of(bots: &Bots, id: &str) -> OperationResult<AgentProfile> {
    bots.base
        .snapshot()
        .agent
        .get(id)
        .cloned()
        .ok_or_else(|| OperationError::not_found(format!("bot `{id}`")))
}

/// 持 config 编辑锁执行 bot 配置改写并触发热重载；装不上就把 `bot.toml` 写回原样。
pub(crate) async fn run_bot_edit<T>(
    bots: &Bots,
    action: impl FnOnce(&str, &ConfigSnapshot) -> Result<T, EditError>,
) -> OperationResult<T> {
    let holder = &bots.base.config;
    let _writing = holder.edit_lock().lock().await;
    let snapshot = holder.current();
    let before = bot_texts(holder.sources());
    let result =
        action(&snapshot.start_only.data_dir.to_string_lossy(), &snapshot).map_err(edit_failure)?;
    if let Err(error) = bots.base.reloader.reload().await {
        put_back(holder.sources(), &before);
        return Err(error);
    }
    Ok(result)
}

fn bot_texts(sources: &Sources) -> BTreeMap<PathBuf, String> {
    let read = |path: PathBuf| Some((path.clone(), std::fs::read_to_string(path).ok()?));
    sources.bot_files().into_iter().filter_map(read).collect()
}

/// 新建的那个整个拿掉，改过的写回去。
fn put_back(sources: &Sources, before: &BTreeMap<PathBuf, String>) {
    for (path, text) in bot_texts(sources) {
        let undone = match before.get(&path) {
            None => path.parent().map_or(Ok(()), std::fs::remove_dir_all),
            Some(old) if *old != text => write_atomic(&path, old, None),
            Some(_) => Ok(()),
        };
        if let Err(error) = undone {
            tracing::error!(%error, path = %path.display(), "没装上的 bot 配置没能写回原样");
        }
    }
}

fn edit_failure(error: EditError) -> OperationError {
    match &error {
        EditError::Invalid(message) => OperationError::invalid(message.clone()),
        EditError::NotFound(what) => OperationError::not_found(what),
        EditError::InUse(message) => OperationError::new(ErrorCode::Conflict, message.clone()),
        EditError::Unreadable(_) => OperationError::config_invalid(error.to_string(), Vec::new()),
    }
}

fn check_model(bots: &Bots, model: Option<&str>) -> OperationResult<Option<String>> {
    let Some(alias) = model.map(str::trim).filter(|alias| !alias.is_empty()) else {
        return Ok(None);
    };
    bots.base.completion_model(alias)?;
    Ok(Some(alias.to_owned()))
}

fn check_effort(bots: &Bots, model_alias: &str, effort: Option<&str>) -> OperationResult<()> {
    let Some(raw) = effort.map(str::trim).filter(|v| !v.is_empty()) else {
        return Ok(());
    };
    let mut model = bots.base.completion_model(model_alias)?;
    model.effort = Some(Effort::new(raw));
    bots.base
        .caps
        .check(&model)
        .map_err(|problem| OperationError::invalid(problem.to_string()))
}

/// 新建 bot：只填名字即可（省略 model 时继承 default_bot 的 model），建 `bots/<slug>/bot.toml` 并分配 uuid。
/// 带 `template` 时建好再写模板的 `SOUL.md`；模板不存在报错。
pub(crate) async fn create(bots: &Bots, request: BotCreateRequest) -> OperationResult<BotRow> {
    let template = match request.template.as_deref().map(str::trim) {
        Some(id) if !id.is_empty() => Some(
            super::starter::template(id)
                .ok_or_else(|| OperationError::invalid(format!("没有叫 `{id}` 的模板")))?,
        ),
        _ => None,
    };
    let model = match check_model(bots, request.model.as_deref())? {
        Some(alias) => alias,
        None => {
            let snapshot = bots.base.snapshot();
            let candidate = snapshot.agent.default_profile().model.clone();
            if snapshot.model_catalog.completion(&candidate).is_some() {
                candidate
            } else {
                snapshot
                    .model_catalog
                    .completions()
                    .find(|(_, model)| model.completion().is_some_and(|m| m.driver().is_none()))
                    .map(|(alias, _)| alias.to_owned())
                    .ok_or_else(|| OperationError::invalid("请先至少配置一个可用模型"))?
            }
        }
    };
    check_effort(bots, &model, request.effort.as_deref())?;
    let patch = BotPatch {
        name: Some(request.name.clone()),
        avatar: request.avatar,
        model: Some(model.clone()),
        effort: request.effort,
        sandbox: request.sandbox,
        ..BotPatch::default()
    };
    let now = bots.base.clock.now();
    let created = run_bot_edit(bots, |data_dir, snapshot| {
        check_name_free(&snapshot.agent, &request.name, None)?;
        let bots_dir = std::path::Path::new(data_dir).join("bots");
        create_bot_toml(&bots_dir, now, &patch, &model)
    })
    .await?;
    if let Some(template) = template {
        bots.base
            .bot_files(&created.id)
            .write_soul(
                &template.soul,
                None,
                DocChange::new(DocAuthor::Owner, format!("从模板「{}」开始", template.name)),
                now,
            )
            .await
            .map_err(|error| OperationError::invalid(format!("写模板的 SOUL.md 失败：{error}")))?;
    }
    one(bots, &created.id).await
}

/// 改名字、头像、用途、模型、effort、沙箱档位。改名不改 uuid 也不改目录。
pub(crate) async fn update(
    bots: &Bots,
    id: &str,
    request: BotUpdateRequest,
) -> OperationResult<BotDetail> {
    let profile = profile_of(bots, id)?;
    if let Some(model) = request.model.as_deref() {
        if model.trim().is_empty() {
            return Err(OperationError::invalid("bot 的模型不能为空"));
        }
        check_model(bots, Some(model))?;
    }
    let effective_model = request
        .model
        .as_deref()
        .map(str::trim)
        .filter(|m| !m.is_empty())
        .unwrap_or(&profile.model);
    check_effort(bots, effective_model, request.effort.as_deref())?;
    if let Some(apps) = &request.own_apps {
        check_own_apps(bots, &profile, apps)?;
    }

    let patch = BotPatch {
        name: request.name,
        avatar: request.avatar,
        model: request.model,
        effort: request.effort,
        sandbox: request.sandbox,
        pinned: request.pinned,
        card: request.card,
        accept_bot_messages: request.accept_bot_messages,
        bot_messages_per_day: request.bot_messages_per_day,
        own_apps: request.own_apps.clone(),
        apps_off: request.apps_off,
        skills_off: request.skills_off,
    };
    let id_owned = id.to_owned();
    run_bot_edit(bots, |_, snapshot| {
        let current = snapshot
            .agent
            .get(&id_owned)
            .ok_or_else(|| EditError::NotFound(format!("bot `{id_owned}`")))?;
        if let Some(name) = patch.name.as_deref()
            && name.trim() != current.name
        {
            check_name_free(&snapshot.agent, name, Some(&id_owned))?;
        }
        let path = bot_toml_path(&snapshot.start_only.data_dir, current);
        edit_bot_toml_file(&path, |text| patch_bot_toml_text(text, &patch))
    })
    .await?;
    if let Some(kept) = &request.own_apps {
        let dropped = profile.own_apps.iter().filter(|app| !kept.contains(app));
        sign_out(bots, id, dropped)?;
    }
    detail(bots, id).await
}

/// 新加的要在配置里、而且是网页登录的：填密钥的换不了账号。
fn check_own_apps(bots: &Bots, profile: &AgentProfile, apps: &[String]) -> OperationResult<()> {
    let snapshot = bots.base.snapshot();
    for app in apps.iter().filter(|app| !profile.own_apps.contains(app)) {
        match snapshot.mcp.get(app) {
            Some(server) if server.own.is_none() && server.signs_in() => {}
            Some(_) => {
                return Err(OperationError::invalid(format!(
                    "{app} 不是在网页上登录的应用，不能单独连"
                )));
            }
            None => return Err(OperationError::not_found(format!("应用 `{app}`"))),
        }
    }
    Ok(())
}

/// 删掉它自己连的这几个应用存着的登录。
fn sign_out<'a>(
    bots: &Bots,
    id: &str,
    apps: impl Iterator<Item = &'a String>,
) -> OperationResult<()> {
    let snapshot = bots.base.snapshot();
    for app in apps {
        komo_tools::mcp_auth::forget(&snapshot.start_only.data_dir, &own_app_name(app, id))
            .map_err(|error| {
                OperationError::new(ErrorCode::Internal, format!("删 {app} 的登录失败：{error}"))
            })?;
    }
    Ok(())
}

/// 软删。默认 bot、名下还有在跑工作的 bot 回 Conflict。
pub(crate) async fn delete(bots: &Bots, id: &str) -> OperationResult<()> {
    let sessions = sessions_to_close(bots, id).await?;
    let own_apps = profile_of(bots, id)?.own_apps;
    let now = bots.base.clock.now();
    let id_owned = id.to_owned();
    run_bot_edit(bots, |_, snapshot| {
        if snapshot.agent.default_bot == id_owned {
            return Err(EditError::InUse("默认 bot 不能删".into()));
        }
        let current = snapshot
            .agent
            .get(&id_owned)
            .ok_or_else(|| EditError::NotFound(format!("bot `{id_owned}`")))?;
        let dir = current.bot_dir(&snapshot.start_only.data_dir);
        let slug = dir.file_name().unwrap_or_default().to_string_lossy();
        let target = dir.with_file_name(format!(".deleted-{slug}-{}", now.as_second()));
        std::fs::rename(&dir, &target)
            .map_err(|e| EditError::Invalid(format!("移走 bot 目录失败：{e}")))
    })
    .await?;
    sign_out(bots, id, own_apps.iter())?;
    let core = bots.base.core()?;
    for session in sessions {
        core.delete_session(&session, false).await?;
    }
    Ok(())
}

/// 删 bot 前的检查：存在、不是默认 bot、名下活着的会话都没有还在跑的工作。返回这些会话的 id，
/// 目录移走之后逐个逻辑删除。
pub(crate) async fn sessions_to_close(bots: &Bots, id: &str) -> OperationResult<Vec<String>> {
    profile_of(bots, id)?;
    if bots.base.snapshot().agent.default_bot == id {
        return Err(OperationError::new(ErrorCode::Conflict, "默认 bot 不能删"));
    }
    let core = bots.base.core()?;
    let sessions = core.live_sessions_of(id).await?;
    for session in &sessions {
        if !core.work_remaining(&session.id).await?.is_empty() {
            let title = session.title.as_deref().unwrap_or(&session.id);
            return Err(OperationError::new(
                ErrorCode::Conflict,
                format!("会话「{title}」还有在跑的工作，等它结束或先停掉再删"),
            ));
        }
    }
    Ok(sessions.into_iter().map(|session| session.id).collect())
}

pub(crate) async fn detail(bots: &Bots, id: &str) -> OperationResult<BotDetail> {
    let core = bots.base.core()?;
    let profile = profile_of(bots, id)?;
    let default = bots.base.snapshot().agent.default_bot.clone();
    let (main, _) = core.main_session(&profile.id).await?;
    Ok(BotDetail {
        id: profile.id.clone(),
        name: profile.name.clone(),
        avatar: profile.avatar.clone(),
        default: profile.id == default,
        session: SessionId::from_raw(main.id),
        model: profile.model.clone(),
        effort: profile.effort.as_ref().map(|e| e.as_str().to_owned()),
        sandbox: sandbox_word(profile.sandbox).to_owned(),
        memory: memory_word(profile.memory).to_owned(),
        tidy_up: profile.tidy_up,
        look_around_enabled: profile.look_around.enabled,
        look_around_every: profile.look_around.every,
        look_around_weekdays_only: profile.look_around.weekdays_only,
        look_around_focus: profile.look_around.focus.clone(),
        card: profile.peers.card.clone(),
        accept_bot_messages: profile.peers.accept,
        bot_messages_per_day: profile.peers.per_day,
        own_apps: profile.own_apps.clone(),
        apps_off: profile.apps_off.clone(),
        skills_off: profile.skills_off.clone(),
    })
}

/// 一个 bot 的活动：它提的问题、停住的运行、派出的 worker、还排着的 automation。
pub(crate) async fn activity(bots: &Bots, id: &str) -> OperationResult<BotActivity> {
    let core = bots.base.core()?;
    profile_of(bots, id)?;
    let default = bots.base.snapshot().agent.default_bot.clone();

    // Needs you：提问的会话归这个 bot（读不出会话的算默认 bot）。
    let items = bots
        .base
        .items
        .list(false)
        .await
        .map_err(crate::item_manager::failure)?;
    let all_asks = crate::item::asks(core, &items).await?;
    let mut asks = Vec::new();
    for ask in all_asks {
        if bot_of_session(
            core,
            ask.question.session.as_ref().map(SessionId::as_str),
            &default,
        )
        .await
            == id
        {
            asks.push(ask);
        }
    }

    let mut cards = Vec::new();
    for card in bots.cards.open().await? {
        if bot_of_session(core, Some(card.session.as_str()), &default).await == id {
            cards.push(card);
        }
    }

    let (tasks, all_interventions) = core
        .worker_tasks(&bots.chats.state.faults, false, None)
        .await?;
    let mut interventions = Vec::new();
    for summary in all_interventions {
        if bot_of_session(core, Some(summary.session.as_str()), &default).await == id {
            interventions.push(summary);
        }
    }

    let mut workers = Vec::new();
    for task in tasks {
        if bot_of_session(core, Some(task.session.as_str()), &default).await == id {
            workers.push(task);
        }
    }
    // 在跑的在前，其余保持最近的在前；面板里不放太长。
    workers.sort_by_key(|task| task.state != komo_kernel::protocol::http::TaskState::Running);
    workers.truncate(WORKERS_SHOWN);
    // 侧栏 worker 行的预览：留下的这几个才去读最后一句（读不出就缺省，不让整个面板失败）。
    for task in &mut workers {
        if let Ok(Some(record)) = core.storage.session(task.session.as_str()).await {
            task.last_message = core
                .last_words(&record)
                .await
                .ok()
                .filter(|words| !words.is_empty());
        }
    }

    let mut automations = automations_by_bot(bots, &default)
        .await?
        .remove(id)
        .unwrap_or_default();
    automations.sort_by_key(|summary| (summary.next.is_none(), summary.next));
    let archived = core
        .archived_count_of(id, &default, usize::MAX, ARCHIVED_SHOWN)
        .await?;
    Ok(BotActivity {
        asks,
        cards,
        interventions,
        workers,
        automations,
        archived: Some(archived),
    })
}

/// 这个 bot 名下已归档的 worker（`TaskState::Archived`，删除了的不列），最近的在前，最多
/// [`ARCHIVED_SHOWN`] 个；每行带最后一句（读不出就缺省）。
pub(crate) async fn archived_workers(bots: &Bots, id: &str) -> OperationResult<TaskListResponse> {
    let core = bots.base.core()?;
    profile_of(bots, id)?;
    let default = bots.base.snapshot().agent.default_bot.clone();
    let mut tasks = Vec::new();
    let (workers, _) = core
        .worker_tasks(&bots.chats.state.faults, true, None)
        .await?;
    for task in workers {
        if task.state != TaskState::Archived {
            continue;
        }
        if bot_of_session(core, Some(task.session.as_str()), &default).await == id {
            tasks.push(task);
            if tasks.len() >= ARCHIVED_SHOWN {
                break;
            }
        }
    }
    for task in &mut tasks {
        if let Ok(Some(record)) = core.storage.session(task.session.as_str()).await {
            task.last_message = core
                .last_words(&record)
                .await
                .ok()
                .filter(|words| !words.is_empty());
        }
    }
    Ok(TaskListResponse {
        tasks,
        next_cursor: None,
    })
}

const ARCHIVED_SHOWN: usize = 50;
const WORKERS_SHOWN: usize = 12;

#[cfg(test)]
mod tests {
    use super::*;

    /// 别处的配置坏着时改 Bot 也装不上：要告诉用户，文件不留半截。
    #[tokio::test]
    async fn an_edit_that_cannot_be_installed_leaves_the_files_as_they_were() {
        use crate::test_support::harness::Home;
        use crate::test_support::{DEFAULT_BOT_ID, FakeLlm};
        let home = Home::new();
        let gw = home.start(FakeLlm::new(vec![])).await;
        let sources = gw.state().config.sources().clone();
        let good = std::fs::read_to_string(&sources.config).unwrap();
        std::fs::write(&sources.config, "[model").unwrap();
        let before = bot_texts(&sources);

        let bots = gw.state().bots();
        let rename = BotUpdateRequest {
            name: Some("新名字".into()),
            ..Default::default()
        };
        assert!(bots.update(DEFAULT_BOT_ID, rename.clone()).await.is_err());
        let create = serde_json::from_value(serde_json::json!({ "name": "另一个" })).unwrap();
        assert!(super::create(&bots, create).await.is_err());
        assert_eq!(bot_texts(&sources), before);

        std::fs::write(&sources.config, good).unwrap();
        bots.update(DEFAULT_BOT_ID, rename).await.unwrap();
        assert_ne!(bot_texts(&sources), before);
        gw.stop().await;
    }

    fn bot(id: &str, status: BotStatus, at: i64) -> BotRow {
        BotRow {
            id: id.into(),
            name: id.into(),
            avatar: None,
            default: false,
            pinned: None,
            model: "main".into(),
            effort: None,
            sandbox: "full".into(),
            session: SessionId::from_raw(format!("s-{id}")),
            status,
            needs_you: 0,
            asks: 0,
            running: false,
            last_message: String::new(),
            last_message_at: time_of(at),
            next_automation_at: None,
        }
    }

    #[test]
    fn status_reads_needs_you_before_asking_before_running() {
        assert_eq!(status_of(1, 1, true), BotStatus::NeedsYou);
        assert_eq!(status_of(0, 2, true), BotStatus::Asking);
        assert_eq!(status_of(0, 0, true), BotStatus::Running);
        assert_eq!(status_of(0, 0, false), BotStatus::Idle);
    }

    #[test]
    fn the_ones_that_need_you_come_first_then_the_most_recent() {
        let mut bots = vec![
            bot("quiet-new", BotStatus::Idle, 3_000),
            bot("asking-old", BotStatus::Asking, 1_000),
            bot("busy", BotStatus::Running, 2_000),
            bot("stuck-older", BotStatus::NeedsYou, 500),
        ];
        bots.sort_by(order);
        let names: Vec<&str> = bots.iter().map(|bot| bot.id.as_str()).collect();
        assert_eq!(names, ["asking-old", "stuck-older", "quiet-new", "busy"]);
    }
}
