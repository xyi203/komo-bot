//! 启动期一次性幂等迁移：从 `[agents.<id>]` + `[models]` 迁到 `{data}/bots/<slug>/bot.toml` + `default_bot`，
//! 并清理 `[execution] max_cost_usd` / `daily_cost_usd`（`docs/lean.md` §9.8、§0）。

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use komo_kernel::types::agent::{AgentProfile, LookAroundConfig, MemoryMode, SandboxMode};
use komo_kernel::types::ids::uuid_v7_at;
use komo_kernel::types::model::Effort;
use serde::{Deserialize, Serialize};
use toml_edit::{DocumentMut, Item, value};

use super::bots::{load_bots, render_bot_toml, slug_from_name};
use super::error::ConfigError;
use super::file::{LookAroundSection, parse_memory_scope, resolve};
use super::holder::write_atomic;

/// 迁移持久化在 `{runtime_dir}/bot-migration.json`，保证 Phase 1（文件/配置）跑完后即使 Phase 2
/// （数据库 / Hindsight）中断，下次启动仍记得旧 id → uuid 的对应关系，且不会重复建备份。
pub const MIGRATION_STATE_FILE: &str = "bot-migration.json";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BotMigrationEntry {
    pub old_id: String,
    pub uuid: String,
    pub dir_name: String,
    #[serde(default)]
    pub moved_files: Vec<String>,
    #[serde(default)]
    pub db_done: bool,
    #[serde(default)]
    pub hindsight_done: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct BotMigrationState {
    pub backup_dir: Option<PathBuf>,
    pub runtime_dir: PathBuf,
    pub data_dir: PathBuf,
    #[serde(default)]
    pub bots: Vec<BotMigrationEntry>,
    #[serde(default)]
    pub removed_cost_caps: bool,
    #[serde(default)]
    pub config_rewritten: bool,
}

impl BotMigrationState {
    pub fn state_file_path(&self) -> PathBuf {
        self.runtime_dir.join(MIGRATION_STATE_FILE)
    }

    pub fn is_complete(&self) -> bool {
        self.bots
            .iter()
            .all(|entry| entry.db_done && entry.hindsight_done)
    }
}

#[derive(Debug, Default, Deserialize)]
struct LegacyConfigSlice {
    default_agent: Option<String>,
    default_bot: Option<String>,
    models: Option<LegacyModels>,
    #[serde(default)]
    agents: BTreeMap<String, LegacyAgentSection>,
    #[serde(default)]
    paths: LegacyPaths,
    #[serde(default)]
    model: BTreeMap<String, LegacyModelType>,
}

#[derive(Debug, Default, Deserialize)]
struct LegacyModels {
    default: Option<String>,
    main: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct LegacyPaths {
    data_dir: Option<PathBuf>,
    runtime_dir: Option<PathBuf>,
}

#[derive(Debug, Default, Deserialize)]
struct LegacyModelType {
    #[serde(rename = "type")]
    model_type: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct LegacyAgentSection {
    avatar: Option<String>,
    instructions: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    tools: Option<Vec<String>>,
    skills: Option<Vec<String>>,
    workspace: Option<PathBuf>,
    memory_scope: Option<String>,
    #[serde(default)]
    memory: MemoryMode,
    project_files: Option<bool>,
    #[serde(default)]
    sandbox: SandboxMode,
    #[serde(default)]
    look_around: Option<LookAroundSection>,
    tidy_up: Option<bool>,
    #[allow(dead_code)]
    max_cost_usd: Option<f64>,
    #[allow(dead_code)]
    daily_cost_usd: Option<f64>,
}

fn io_err(path: &Path, message: impl Into<String>) -> ConfigError {
    ConfigError::Io {
        path: path.to_path_buf(),
        message: message.into(),
    }
}

/// Phase 1：在 `ConfigHolder::load` 之前运行（已在实例锁内）。
///
/// 返回 `Some(state)` 表示存在需要或正在进行的迁移（Phase 2 需改库与 Hindsight 并写日志）；
/// 返回 `None` 表示已是纯新结构且没有挂起的收尾项。
pub fn prepare_bot_migration(
    home: &Path,
    now: Timestamp,
) -> Result<Option<BotMigrationState>, ConfigError> {
    let config_path = home.join("config.toml");
    if !config_path.is_file() {
        return Ok(None);
    }
    let config_text =
        std::fs::read_to_string(&config_path).map_err(|e| io_err(&config_path, e.to_string()))?;

    let legacy: LegacyConfigSlice =
        toml::from_str(&config_text).map_err(|e| ConfigError::Parse {
            file: config_path.clone(),
            message: e.to_string(),
        })?;
    let mut doc: DocumentMut =
        config_text
            .parse()
            .map_err(|e: toml_edit::TomlError| ConfigError::Parse {
                file: config_path.clone(),
                message: e.to_string(),
            })?;

    let data_dir = legacy
        .paths
        .data_dir
        .clone()
        .map(|p| resolve(home, p))
        .unwrap_or_else(|| home.to_path_buf());
    let runtime_dir = legacy
        .paths
        .runtime_dir
        .clone()
        .map(|p| resolve(home, p))
        .unwrap_or_else(|| data_dir.join("runtime"));
    let state_path = runtime_dir.join(MIGRATION_STATE_FILE);

    let existing_state = load_migration_state(&state_path)?;
    let legacy_agent_dirs = scan_legacy_agent_dirs(&data_dir.join("agents"));
    let bots_with_instructions = scan_bots_with_instructions(&data_dir.join("bots"))?;
    let doc_has_agents = doc.contains_key("agents");
    let doc_has_default_agent = doc.contains_key("default_agent");
    let doc_has_models = doc.contains_key("models");
    let doc_has_cost_caps = doc
        .get("execution")
        .and_then(Item::as_table_like)
        .is_some_and(|t| t.contains_key("max_cost_usd") || t.contains_key("daily_cost_usd"));

    let needs_file_migration = !legacy.agents.is_empty()
        || doc_has_agents
        || doc_has_default_agent
        || doc_has_models
        || doc_has_cost_caps
        || !legacy_agent_dirs.is_empty()
        || !bots_with_instructions.is_empty();

    if !needs_file_migration {
        return Ok(existing_state.filter(|state| !state.is_complete()));
    }

    // 1. 改写前先备份 config.toml / .env / durable.db* / aux.db*（以及待清 instructions 的 bot.toml / SOUL.md）。
    let backup_dir = backup_before_migration(home, &data_dir, &bots_with_instructions, now)?;

    // 2. 收拢所有需要迁入 bots/<slug>/ 的旧 agent id。
    let bots_dir = data_dir.join("bots");
    std::fs::create_dir_all(&bots_dir).map_err(|e| io_err(&bots_dir, e.to_string()))?;
    let (existing_bots, _, _) = load_bots(&bots_dir, &data_dir)?;
    let existing_by_name: BTreeMap<String, (String, String)> = existing_bots
        .values()
        .map(|p| (p.name.clone(), (p.id.clone(), p.dir_name.clone())))
        .collect();
    let prior_by_old_id: BTreeMap<String, BotMigrationEntry> = existing_state
        .as_ref()
        .map(|s| {
            s.bots
                .iter()
                .map(|b| (b.old_id.clone(), b.clone()))
                .collect()
        })
        .unwrap_or_default();

    let mut old_ids = BTreeSet::new();
    for id in legacy.agents.keys() {
        old_ids.insert(id.clone());
    }
    for id in &legacy_agent_dirs {
        old_ids.insert(id.clone());
    }
    if old_ids.is_empty()
        && existing_bots.is_empty()
        && let Some(def) = legacy
            .default_agent
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    {
        old_ids.insert(def.to_owned());
    }

    let first_completion = legacy
        .model
        .iter()
        .find(|(_, m)| m.model_type.as_deref() != Some("embedding"))
        .map(|(alias, _)| alias.clone());
    let global_default_model = legacy
        .models
        .as_ref()
        .and_then(|m| m.default.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or(first_completion)
        .unwrap_or_default();
    let global_main_model = legacy
        .models
        .as_ref()
        .and_then(|m| m.main.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| global_default_model.clone());
    let default_agent_id = legacy
        .default_agent
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let mut entries = Vec::new();
    for old_id in &old_ids {
        let prior = prior_by_old_id.get(old_id);
        let (uuid, slug) = if let Some(prev) = prior {
            (prev.uuid.clone(), prev.dir_name.clone())
        } else if let Some((id, dir)) = existing_by_name.get(old_id) {
            (id.clone(), dir.clone())
        } else {
            let uuid = uuid_v7_at(now).to_string();
            let slug = slug_from_name(old_id, &bots_dir);
            (uuid, slug)
        };

        let bot_dir = bots_dir.join(&slug);
        std::fs::create_dir_all(&bot_dir).map_err(|e| io_err(&bot_dir, e.to_string()))?;

        let bot_toml = bot_dir.join("bot.toml");
        if !bot_toml.exists() {
            let section = legacy.agents.get(old_id);
            let fallback_model = if default_agent_id.as_ref() == Some(old_id) {
                &global_main_model
            } else {
                &global_default_model
            };
            let profile = build_migrated_profile(
                old_id,
                &uuid,
                &slug,
                section,
                fallback_model,
                home,
                &data_dir,
                &config_path,
            )?;
            let text = render_bot_toml(&profile);
            write_atomic(&bot_toml, &text, None).map_err(|e| io_err(&bot_toml, e.to_string()))?;
        }

        let mut moved_files = prior.map(|p| p.moved_files.clone()).unwrap_or_default();
        let legacy_dir = data_dir.join("agents").join(old_id);
        if legacy_dir.is_dir() {
            move_legacy_agent_files(&legacy_dir, &bot_dir, &mut moved_files)?;
            let _ = std::fs::remove_dir(&legacy_dir);
        }
        if let Some(raw_instructions) = legacy
            .agents
            .get(old_id)
            .and_then(|s| s.instructions.as_deref())
        {
            fold_instructions_into_soul(
                &bot_dir.join("SOUL.md"),
                raw_instructions,
                &mut moved_files,
            )?;
        }

        entries.push(BotMigrationEntry {
            old_id: old_id.clone(),
            uuid,
            dir_name: slug,
            moved_files,
            db_done: prior.is_some_and(|p| p.db_done),
            hindsight_done: prior.is_some_and(|p| p.hindsight_done),
        });
    }
    let agents_root = data_dir.join("agents");
    if agents_root.is_dir() {
        let _ = std::fs::remove_dir(&agents_root);
    }

    // 2b. 若已有 `bots/*/bot.toml` 残留 `instructions`（比如上一版迁过但还没删这个键），并进 SOUL.md 并从 bot.toml 删除。
    for (dir_name, bot_toml_path) in &bots_with_instructions {
        let mut moved_files = Vec::new();
        if let Some(bot_id) = strip_instructions_from_bot_toml(bot_toml_path, &mut moved_files)?
            && !entries.iter().any(|e| e.uuid == bot_id)
        {
            entries.push(BotMigrationEntry {
                old_id: bot_id.clone(),
                uuid: bot_id,
                dir_name: dir_name.clone(),
                moved_files,
                db_done: true,
                hindsight_done: true,
            });
        }
    }

    // 3. 清理 config.toml，写入 default_bot。
    let old_to_uuid: BTreeMap<&str, &str> = entries
        .iter()
        .map(|e| (e.old_id.as_str(), e.uuid.as_str()))
        .collect();
    let existing_default_bot = legacy
        .default_bot
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| old_to_uuid.get(s).copied().unwrap_or(s).to_owned());

    let default_bot = existing_default_bot
        .or_else(|| {
            default_agent_id
                .as_deref()
                .and_then(|id| old_to_uuid.get(id).copied())
                .map(str::to_owned)
        })
        .or_else(|| old_to_uuid.get("assistant").copied().map(str::to_owned))
        .or_else(|| entries.first().map(|e| e.uuid.clone()))
        .or_else(|| existing_bots.keys().next().cloned());

    let mut removed_cost_caps = false;
    doc.remove("default_agent");
    doc.remove("agents");
    doc.remove("models");
    if let Some(exec) = doc.get_mut("execution").and_then(Item::as_table_like_mut) {
        if exec.remove("max_cost_usd").is_some() {
            removed_cost_caps = true;
        }
        if exec.remove("daily_cost_usd").is_some() {
            removed_cost_caps = true;
        }
    }
    if let Some(default_bot) = default_bot {
        set_top_level_default_bot(&mut doc, &default_bot);
    }

    let next_config = doc.to_string();
    let config_rewritten = next_config != config_text;
    if config_rewritten {
        write_atomic(&config_path, &next_config, None)
            .map_err(|e| io_err(&config_path, e.to_string()))?;
    }

    let state = BotMigrationState {
        backup_dir: Some(backup_dir),
        runtime_dir,
        data_dir,
        bots: entries,
        removed_cost_caps,
        config_rewritten,
    };
    save_migration_state(&state)?;
    Ok(Some(state))
}

/// 持久化迁移进度（供 Gateway Phase 2 写回 `db_done` / `hindsight_done`）。
pub fn save_migration_state(state: &BotMigrationState) -> Result<(), ConfigError> {
    let path = state.state_file_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| io_err(parent, e.to_string()))?;
    }
    let json = serde_json::to_string_pretty(state)
        .map_err(|e| io_err(&path, format!("序列化迁移状态失败：{e}")))?;
    write_atomic(&path, &format!("{json}\n"), None).map_err(|e| io_err(&path, e.to_string()))
}

/// 迁移全部完成后移除进度文件，之后启动直接零改动跳过。
pub fn clear_migration_state(state: &BotMigrationState) -> Result<(), ConfigError> {
    let path = state.state_file_path();
    match std::fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(io_err(&path, e.to_string())),
    }
}

fn load_migration_state(path: &Path) -> Result<Option<BotMigrationState>, ConfigError> {
    if !path.is_file() {
        return Ok(None);
    }
    let text = std::fs::read_to_string(path).map_err(|e| io_err(path, e.to_string()))?;
    let parsed: BotMigrationState =
        serde_json::from_str(&text).map_err(|e| io_err(path, format!("解析迁移状态失败：{e}")))?;
    Ok(Some(parsed))
}

fn scan_legacy_agent_dirs(agents_dir: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(agents_dir) else {
        return Vec::new();
    };
    let mut dirs: Vec<String> = entries
        .filter_map(|e| e.ok())
        .filter(|e| e.path().is_dir())
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|name| !name.starts_with('.'))
        .collect();
    dirs.sort();
    dirs
}

#[allow(clippy::too_many_arguments)]
fn build_migrated_profile(
    old_id: &str,
    uuid: &str,
    slug: &str,
    section: Option<&LegacyAgentSection>,
    fallback_model: &str,
    home: &Path,
    data_dir: &Path,
    config_path: &Path,
) -> Result<AgentProfile, ConfigError> {
    let Some(section) = section else {
        return Ok(AgentProfile {
            id: uuid.to_owned(),
            name: old_id.to_owned(),
            dir_name: slug.to_owned(),
            avatar: None,
            pinned: None,
            model: fallback_model.to_owned(),
            effort: None,
            tools: None,
            skills: None,
            own_apps: Vec::new(),
            apps_off: Vec::new(),
            skills_off: Vec::new(),
            workspace: None,
            memory_scope: None,
            memory: MemoryMode::Shared,
            project_files: true,
            sandbox: SandboxMode::Full,
            look_around: LookAroundConfig::default(),
            tidy_up: true,
            peers: Default::default(),
        });
    };

    let model = section
        .model
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback_model)
        .to_owned();
    let memory_scope = match section.memory_scope.as_deref() {
        Some(raw) => Some(parse_memory_scope(raw, config_path)?),
        None => None,
    };
    let workspace = section.workspace.as_ref().map(|p| {
        if p.is_relative() && data_dir != home {
            resolve(home, p.clone())
        } else {
            p.clone()
        }
    });
    Ok(AgentProfile {
        id: uuid.to_owned(),
        name: old_id.to_owned(),
        dir_name: slug.to_owned(),
        pinned: None,
        avatar: section
            .avatar
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
        model,
        effort: section
            .effort
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(Effort::new),
        tools: section.tools.clone(),
        skills: section.skills.clone(),
        own_apps: Vec::new(),
        apps_off: Vec::new(),
        skills_off: Vec::new(),
        workspace,
        memory_scope,
        memory: section.memory,
        project_files: section.project_files.unwrap_or(true),
        sandbox: section.sandbox,
        look_around: section
            .look_around
            .as_ref()
            .map(|la| LookAroundSection {
                enabled: la.enabled,
                every: la.every,
                weekdays_only: la.weekdays_only,
                focus: la.focus.clone(),
            })
            .map(LookAroundSection::into_config)
            .unwrap_or_default(),
        tidy_up: section.tidy_up.unwrap_or(true),
        peers: Default::default(),
    })
}

fn move_legacy_agent_files(
    legacy_dir: &Path,
    bot_dir: &Path,
    moved_files: &mut Vec<String>,
) -> Result<(), ConfigError> {
    for name in ["SOUL.md", "MEMORY.md", "memory"] {
        let src = legacy_dir.join(name);
        if !src.exists() {
            continue;
        }
        let dst = bot_dir.join(name);
        move_path_recursive(&src, &dst, name, moved_files)?;
    }
    Ok(())
}

fn move_path_recursive(
    src: &Path,
    dst: &Path,
    rel: &str,
    moved_files: &mut Vec<String>,
) -> Result<(), ConfigError> {
    if src.is_dir() {
        std::fs::create_dir_all(dst).map_err(|e| io_err(dst, e.to_string()))?;
        let mut children: Vec<_> = std::fs::read_dir(src)
            .map_err(|e| io_err(src, e.to_string()))?
            .filter_map(|e| e.ok())
            .collect();
        children.sort_by_key(|e| e.file_name());
        for child in children {
            let name = child.file_name();
            let child_rel = format!("{rel}/{}", name.to_string_lossy());
            move_path_recursive(&child.path(), &dst.join(name), &child_rel, moved_files)?;
        }
        let _ = std::fs::remove_dir(src);
        return Ok(());
    }

    if dst.exists() {
        // 目标已有同名文件时保留目标，避免二次重跑覆盖新内容。
        return Ok(());
    }
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent).map_err(|e| io_err(parent, e.to_string()))?;
    }
    if std::fs::rename(src, dst).is_err() {
        std::fs::copy(src, dst).map_err(|e| io_err(dst, e.to_string()))?;
        std::fs::remove_file(src).map_err(|e| io_err(src, e.to_string()))?;
    }
    if !moved_files.iter().any(|existing| existing == rel) {
        moved_files.push(rel.to_owned());
    }
    Ok(())
}

fn scan_bots_with_instructions(bots_dir: &Path) -> Result<Vec<(String, PathBuf)>, ConfigError> {
    let Ok(entries) = std::fs::read_dir(bots_dir) else {
        return Ok(Vec::new());
    };
    let mut hits = Vec::new();
    for entry in entries.filter_map(|e| e.ok()) {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let Some(name) = entry.file_name().into_string().ok() else {
            continue;
        };
        if name.starts_with('.') {
            continue;
        }
        let bot_toml = dir.join("bot.toml");
        if !bot_toml.is_file() {
            continue;
        }
        let text =
            std::fs::read_to_string(&bot_toml).map_err(|e| io_err(&bot_toml, e.to_string()))?;
        let doc: DocumentMut =
            text.parse()
                .map_err(|e: toml_edit::TomlError| ConfigError::Parse {
                    file: bot_toml.clone(),
                    message: e.to_string(),
                })?;
        if doc.contains_key("instructions") {
            hits.push((name, bot_toml));
        }
    }
    hits.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(hits)
}

fn fold_instructions_into_soul(
    soul_path: &Path,
    raw_instructions: &str,
    moved_files: &mut Vec<String>,
) -> Result<(), ConfigError> {
    let trimmed = raw_instructions.trim();
    if trimmed.is_empty() {
        return Ok(());
    }
    let marker = "<!-- 来自原 instructions -->";
    let marker_block = format!("{marker}\n{trimmed}");
    let existing = if soul_path.is_file() {
        std::fs::read_to_string(soul_path).map_err(|e| io_err(soul_path, e.to_string()))?
    } else {
        String::new()
    };
    let next = if existing.trim().is_empty() {
        format!("{trimmed}\n")
    } else if existing.trim() == trimmed || existing.contains(&marker_block) {
        return Ok(());
    } else {
        let sep = if existing.ends_with("\n\n") {
            ""
        } else if existing.ends_with('\n') {
            "\n"
        } else {
            "\n\n"
        };
        format!("{existing}{sep}{marker_block}\n")
    };
    if let Some(parent) = soul_path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| io_err(parent, e.to_string()))?;
    }
    write_atomic(soul_path, &next, None).map_err(|e| io_err(soul_path, e.to_string()))?;
    if !moved_files.iter().any(|f| f == "SOUL.md") {
        moved_files.push("SOUL.md".to_owned());
    }
    Ok(())
}

fn strip_instructions_from_bot_toml(
    bot_toml_path: &Path,
    moved_files: &mut Vec<String>,
) -> Result<Option<String>, ConfigError> {
    let text =
        std::fs::read_to_string(bot_toml_path).map_err(|e| io_err(bot_toml_path, e.to_string()))?;
    let mut doc: DocumentMut =
        text.parse()
            .map_err(|e: toml_edit::TomlError| ConfigError::Parse {
                file: bot_toml_path.to_path_buf(),
                message: e.to_string(),
            })?;
    let bot_id = doc.get("id").and_then(Item::as_str).map(str::to_owned);
    let instructions = doc
        .get("instructions")
        .and_then(Item::as_str)
        .map(str::to_owned);
    doc.remove("instructions");
    if let Some(raw) = instructions.as_deref()
        && let Some(bot_dir) = bot_toml_path.parent()
    {
        fold_instructions_into_soul(&bot_dir.join("SOUL.md"), raw, moved_files)?;
    }
    let next = doc.to_string();
    write_atomic(bot_toml_path, &next, None).map_err(|e| io_err(bot_toml_path, e.to_string()))?;
    Ok(bot_id)
}

fn backup_before_migration(
    home: &Path,
    data_dir: &Path,
    bots_with_instructions: &[(String, PathBuf)],
    now: Timestamp,
) -> Result<PathBuf, ConfigError> {
    let backups_root = data_dir.join("backups");
    std::fs::create_dir_all(&backups_root).map_err(|e| io_err(&backups_root, e.to_string()))?;
    let stem = format!("bot-uuid-{}", now.as_second());
    let mut backup_dir = backups_root.join(&stem);
    if backup_dir.exists() {
        for n in 2u32.. {
            let candidate = backups_root.join(format!("{stem}-{n}"));
            if !candidate.exists() {
                backup_dir = candidate;
                break;
            }
        }
    }
    std::fs::create_dir_all(&backup_dir).map_err(|e| io_err(&backup_dir, e.to_string()))?;

    for name in ["config.toml", ".env"] {
        let src = home.join(name);
        if src.is_file() {
            let dst = backup_dir.join(name);
            std::fs::copy(&src, &dst).map_err(|e| io_err(&dst, e.to_string()))?;
        }
    }
    for (dir_name, bot_toml) in bots_with_instructions {
        let bot_backup_dir = backup_dir.join("bots").join(dir_name);
        std::fs::create_dir_all(&bot_backup_dir)
            .map_err(|e| io_err(&bot_backup_dir, e.to_string()))?;
        if bot_toml.is_file() {
            let dst = bot_backup_dir.join("bot.toml");
            std::fs::copy(bot_toml, &dst).map_err(|e| io_err(&dst, e.to_string()))?;
        }
        if let Some(soul) = bot_toml.parent().map(|d| d.join("SOUL.md"))
            && soul.is_file()
        {
            let dst = bot_backup_dir.join("SOUL.md");
            std::fs::copy(&soul, &dst).map_err(|e| io_err(&dst, e.to_string()))?;
        }
    }
    let mut db_dirs = vec![home.to_path_buf()];
    if data_dir != home {
        db_dirs.push(data_dir.to_path_buf());
    }
    for dir in db_dirs {
        for name in [
            "durable.db",
            "durable.db-wal",
            "durable.db-shm",
            "aux.db",
            "aux.db-wal",
            "aux.db-shm",
        ] {
            let src = dir.join(name);
            if src.is_file() {
                let dst = backup_dir.join(name);
                if !dst.exists() {
                    std::fs::copy(&src, &dst).map_err(|e| io_err(&dst, e.to_string()))?;
                }
            }
        }
    }
    Ok(backup_dir)
}

fn set_top_level_default_bot(doc: &mut DocumentMut, uuid: &str) {
    let table = doc.as_table_mut();
    // 保证 default_bot 写在所有 `[section]` 之前：若直接插在表尾，TOML 会把它算进前一个 `[table]`。
    table.remove("default_bot");
    let min_pos = table
        .iter()
        .filter_map(|(_, item)| match item {
            Item::Table(t) => t.position(),
            Item::ArrayOfTables(a) => a.iter().filter_map(|t| t.position()).min(),
            _ => None,
        })
        .min()
        .unwrap_or(0);
    let mut next_entries: Vec<(String, Item)> = Vec::with_capacity(table.len() + 1);
    let mut inserted = false;
    for (k, v) in table.iter() {
        let is_table = matches!(v, Item::Table(_) | Item::ArrayOfTables(_));
        if !inserted && is_table && table.key(k).is_some() {
            next_entries.push(("default_bot".to_owned(), value(uuid)));
            inserted = true;
        }
        next_entries.push((k.to_owned(), v.clone()));
    }
    if !inserted {
        next_entries.push(("default_bot".to_owned(), value(uuid)));
    }
    let _ = min_pos;
    table.clear();
    for (k, v) in next_entries {
        table.insert(&k, v);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{LoadOptions, load_config};

    fn write_file(path: &Path, text: &str) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, text).unwrap();
    }

    #[test]
    fn migrates_legacy_agents_models_cost_caps_and_files_idempotently() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();

        write_file(&home.join(".env"), "TEST_API_KEY=\"secret\"\n");
        write_file(
            &home.join("config.toml"),
            r#"default_agent = "assistant"

[gateway]
listen = "127.0.0.1:7777"

[models]
default = "sonnet"
main = "opus"

[model.opus]
model = "claude-opus"
api_backend = "anthropic_messages"
base_url = "https://example.invalid/v1"
api_key_env = "TEST_API_KEY"

[model.sonnet]
model = "claude-sonnet"
api_backend = "anthropic_messages"
base_url = "https://example.invalid/v1"
api_key_env = "TEST_API_KEY"

[execution]
call_timeout_secs = 90
max_cost_usd = 5.0
daily_cost_usd = 12.0

[agents.assistant]
instructions = "Help me daily"

[agents.research]
model = "sonnet"
instructions = "Read papers"
sandbox = "read-only"
tidy_up = false

[agents.research.look_around]
enabled = true
every = "twice-daily"
weekdays_only = true
focus = "arxiv"
"#,
        );
        write_file(&home.join("durable.db"), "fake-durable");
        write_file(&home.join("aux.db"), "fake-aux");
        write_file(&home.join("agents/assistant/SOUL.md"), "I am assistant");
        write_file(&home.join("agents/assistant/MEMORY.md"), "- remembers user");
        write_file(
            &home.join("agents/assistant/memory/.tidy-up.json"),
            "{\"date\":\"2026-12-01\"}",
        );
        write_file(
            &home.join("agents/research/memory/notes.md"),
            "# Research Notes\n",
        );

        let state = prepare_bot_migration(home, Timestamp::UNIX_EPOCH)
            .unwrap()
            .expect("should perform migration");

        assert!(state.config_rewritten);
        assert!(state.removed_cost_caps);
        let backup = state.backup_dir.as_ref().unwrap();
        assert!(backup.join("config.toml").is_file());
        assert!(backup.join(".env").is_file());
        assert!(backup.join("durable.db").is_file());
        assert!(backup.join("aux.db").is_file());

        // config.toml 清理干净且能直接通过 load_config。
        let rewritten = std::fs::read_to_string(home.join("config.toml")).unwrap();
        assert!(!rewritten.contains("default_agent"));
        assert!(!rewritten.contains("[agents"));
        assert!(!rewritten.contains("[models]"));
        assert!(!rewritten.contains("max_cost_usd"));
        assert!(!rewritten.contains("daily_cost_usd"));
        assert!(rewritten.contains("call_timeout_secs = 90"));

        let loaded = load_config(&LoadOptions::at(home)).unwrap();
        assert_eq!(loaded.snapshot.agent.agents.len(), 2);
        let assistant = state.bots.iter().find(|b| b.old_id == "assistant").unwrap();
        let research = state.bots.iter().find(|b| b.old_id == "research").unwrap();
        assert_eq!(loaded.snapshot.agent.default_bot, assistant.uuid);

        // assistant 继承了 [models].main，且只写了 id / name / model（无 instructions 或默认字段）。
        let assistant_toml =
            std::fs::read_to_string(home.join("bots").join(&assistant.dir_name).join("bot.toml"))
                .unwrap();
        assert!(assistant_toml.contains(&format!("id = \"{}\"", assistant.uuid)));
        assert!(assistant_toml.contains("name = \"assistant\""));
        assert!(assistant_toml.contains("model = \"opus\""));
        assert!(!assistant_toml.contains("instructions"));
        assert!(!assistant_toml.contains("sandbox"));
        assert!(!assistant_toml.contains("tidy_up"));
        assert!(!assistant_toml.contains("look_around"));

        // research 保留自定义项，但不包含 instructions。
        let research_toml =
            std::fs::read_to_string(home.join("bots").join(&research.dir_name).join("bot.toml"))
                .unwrap();
        assert!(research_toml.contains("model = \"sonnet\""));
        assert!(!research_toml.contains("instructions"));
        assert!(research_toml.contains("sandbox = \"read-only\""));
        assert!(research_toml.contains("tidy_up = false"));
        assert!(research_toml.contains("[look_around]"));
        assert!(research_toml.contains("every = \"twice-daily\""));

        // 文件搬进新目录，旧 agents/ 已清理，instructions 并进 SOUL.md（已有内容的追加在注释行之后，空/缺的直接写）。
        assert!(!home.join("agents").exists());
        assert_eq!(
            std::fs::read_to_string(home.join("bots").join(&assistant.dir_name).join("SOUL.md"))
                .unwrap(),
            "I am assistant\n\n<!-- 来自原 instructions -->\nHelp me daily\n"
        );
        assert_eq!(
            std::fs::read_to_string(home.join("bots").join(&research.dir_name).join("SOUL.md"))
                .unwrap(),
            "Read papers\n"
        );
        assert_eq!(
            std::fs::read_to_string(
                home.join("bots")
                    .join(&assistant.dir_name)
                    .join("memory/.tidy-up.json")
            )
            .unwrap(),
            "{\"date\":\"2026-12-01\"}"
        );
        assert_eq!(
            std::fs::read_to_string(
                home.join("bots")
                    .join(&research.dir_name)
                    .join("memory/notes.md")
            )
            .unwrap(),
            "# Research Notes\n"
        );

        // 模拟 Phase 2 完成后再跑 prepare_bot_migration：不再动文件、不再建备份。
        let mut finished = state.clone();
        for bot in &mut finished.bots {
            bot.db_done = true;
            bot.hindsight_done = true;
        }
        save_migration_state(&finished).unwrap();
        clear_migration_state(&finished).unwrap();

        let second = prepare_bot_migration(home, Timestamp::UNIX_EPOCH).unwrap();
        assert!(second.is_none());
        let backup_count = std::fs::read_dir(home.join("backups")).unwrap().count();
        assert_eq!(backup_count, 1, "幂等重跑不能多建备份");
        assert_eq!(
            std::fs::read_to_string(home.join("bots").join(&assistant.dir_name).join("SOUL.md"))
                .unwrap(),
            "I am assistant\n\n<!-- 来自原 instructions -->\nHelp me daily\n",
            "重复迁移不能把 instructions 追加第二次"
        );
    }

    #[test]
    fn migrates_leftover_instructions_from_existing_bot_toml_into_soul_idempotently() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let bot_id = "019a0000-0000-7000-8000-000000000001";
        write_file(&home.join(".env"), "TEST_API_KEY=\"secret\"\n");
        write_file(
            &home.join("config.toml"),
            &format!(
                r#"default_bot = "{bot_id}"

[model.opus]
model = "claude-opus"
api_backend = "anthropic_messages"
base_url = "https://example.invalid/v1"
api_key_env = "TEST_API_KEY"
"#
            ),
        );
        write_file(
            &home.join("bots/assistant/bot.toml"),
            &format!(
                "id = \"{bot_id}\"\nname = \"assistant\"\nmodel = \"opus\"\ninstructions = \"你是个人助手\"\n"
            ),
        );

        let state = prepare_bot_migration(home, Timestamp::UNIX_EPOCH)
            .unwrap()
            .expect("should migrate bot.toml instructions");
        assert_eq!(state.bots.len(), 1);
        assert_eq!(
            std::fs::read_to_string(home.join("bots/assistant/SOUL.md")).unwrap(),
            "你是个人助手\n"
        );
        let cleaned = std::fs::read_to_string(home.join("bots/assistant/bot.toml")).unwrap();
        assert!(!cleaned.contains("instructions"), "{cleaned}");

        // 幂等重跑无变化。
        clear_migration_state(&state).unwrap();
        assert!(
            prepare_bot_migration(home, Timestamp::UNIX_EPOCH)
                .unwrap()
                .is_none()
        );
        assert_eq!(
            std::fs::read_to_string(home.join("bots/assistant/SOUL.md")).unwrap(),
            "你是个人助手\n"
        );
    }
}
