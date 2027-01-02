//! `{data}/bots/<slug>/bot.toml` 的读写、slug 生成与稀疏序列化（`docs/lean.md` §9.8）。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use komo_kernel::types::agent::{
    AgentConfig, AgentProfile, DEFAULT_BOT_MESSAGES_PER_DAY, LookAroundConfig, MemoryMode,
    PeerConfig, SandboxMode,
};
use komo_kernel::types::ids::uuid_v7_at;
use komo_kernel::types::model::Effort;
use serde::Deserialize;
use toml_edit::{Array, DocumentMut, Item, Table, value};

use super::edit::{EditError, LookAroundPatch};
use super::error::ConfigError;
use super::file::{LookAroundSection, parse_memory_scope, resolve};

/// 一个 bot 在网页/CLI 上能改的字段；`None` = 不动，`Some("")` = 清除并回到默认值
/// （`name` 与 `model` 必填，给空串会报错）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BotPatch {
    pub name: Option<String>,
    pub avatar: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub sandbox: Option<String>,
    pub pinned: Option<bool>,
    /// 「别的 bot 怎么看它」；`Some("")` = 删掉。
    pub card: Option<String>,
    pub accept_bot_messages: Option<bool>,
    pub bot_messages_per_day: Option<u32>,
    /// 整份名单；空的 = 删掉这一项。
    pub own_apps: Option<Vec<String>>,
    pub apps_off: Option<Vec<String>>,
    pub skills_off: Option<Vec<String>>,
}

/// `{data}/bots/<slug>/bot.toml` 的磁盘结构。只有 `id`、`name`、`model` 必写，其余缺省即内置默认。
#[derive(Debug, Deserialize)]
pub(super) struct BotFile {
    pub id: String,
    pub name: String,
    pub avatar: Option<String>,
    /// 在左栏置顶；缺省时只有默认 bot 置顶。
    pub pinned: Option<bool>,
    pub model: String,
    pub effort: Option<String>,
    pub tools: Option<Vec<String>>,
    pub skills: Option<Vec<String>>,
    /// 它自己单独连的应用。
    #[serde(default)]
    pub own_apps: Vec<String>,
    /// 不给它用的应用与 skill；缺省都能用。
    #[serde(default)]
    pub apps_off: Vec<String>,
    #[serde(default)]
    pub skills_off: Vec<String>,
    pub workspace: Option<PathBuf>,
    pub memory_scope: Option<String>,
    #[serde(default)]
    pub memory: MemoryMode,
    pub project_files: Option<bool>,
    #[serde(default)]
    pub sandbox: SandboxMode,
    #[serde(default)]
    pub look_around: Option<LookAroundSection>,
    pub tidy_up: Option<bool>,
    /// 「别的 bot 怎么看它」一行（`docs/redesign-bots.md` §3.1）。
    pub card: Option<String>,
    /// 接受其他 bot 的消息；缺省开。
    pub accept_bot_messages: Option<bool>,
    /// 每天最多发给别的 bot 几条；缺省 30。
    pub bot_messages_per_day: Option<u32>,
}

impl BotFile {
    pub(super) fn into_profile(
        self,
        dir_name: &str,
        base: &Path,
        source: &Path,
    ) -> Result<AgentProfile, ConfigError> {
        let memory_scope = match self.memory_scope.as_deref() {
            Some(raw) => Some(parse_memory_scope(raw, source)?),
            None => None,
        };
        Ok(AgentProfile {
            id: self.id.trim().to_owned(),
            name: self.name.trim().to_owned(),
            dir_name: dir_name.to_owned(),
            avatar: self
                .avatar
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty()),
            pinned: self.pinned,
            model: self.model.trim().to_owned(),
            effort: self
                .effort
                .map(|s| Effort::new(s))
                .filter(|e| !e.as_str().is_empty()),
            tools: self.tools,
            skills: self.skills,
            own_apps: self.own_apps,
            apps_off: self.apps_off,
            skills_off: self.skills_off,
            workspace: self.workspace.map(|path| resolve(base, path)),
            memory_scope,
            memory: self.memory,
            project_files: self.project_files.unwrap_or(true),
            sandbox: self.sandbox,
            look_around: self
                .look_around
                .map(LookAroundSection::into_config)
                .unwrap_or_default(),
            tidy_up: self.tidy_up.unwrap_or(true),
            peers: PeerConfig {
                card: self
                    .card
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty()),
                accept: self.accept_bot_messages.unwrap_or(true),
                per_day: self
                    .bot_messages_per_day
                    .unwrap_or(DEFAULT_BOT_MESSAGES_PER_DAY),
            },
        })
    }
}

/// 校验并规范化 bot 显示名字（允许中文与空格，不允许空串、控制字符或超长）。
pub fn check_bot_name(raw: &str) -> Result<String, EditError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(EditError::Invalid("bot 名字不能为空".into()));
    }
    if trimmed.chars().count() > 60 {
        return Err(EditError::Invalid("bot 名字不超过 60 个字符".into()));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(EditError::Invalid("bot 名字里不能有换行或控制字符".into()));
    }
    Ok(trimmed.to_owned())
}

/// 别的 bot 已经叫这个名字（不分大小写）就拒绝：点名、发消息都靠名字认。`except` 是正在改名的那个。
pub fn check_name_free(
    agents: &AgentConfig,
    name: &str,
    except: Option<&str>,
) -> Result<(), EditError> {
    let wanted = name.trim().to_lowercase();
    let taken = agents.agents.values().any(|bot| {
        let same = |used: &str| used.trim().to_lowercase() == wanted;
        Some(bot.id.as_str()) != except && (same(&bot.name) || same(agents.display_name(bot)))
    });
    if taken {
        let name = name.trim();
        return Err(EditError::InUse(format!(
            "已经有叫「{name}」的 bot，换个名字"
        )));
    }
    Ok(())
}

/// 由显示名字生成 `{data}/bots/<slug>/` 下的唯一英文目录名；重名加 `-2`、`-3` 后缀。
pub fn slug_from_name(name: &str, bots_dir: &Path) -> String {
    let mut base = String::new();
    let mut prev_dash = true;
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            base.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash {
            base.push('-');
            prev_dash = true;
        }
    }
    let trimmed = base.trim_matches('-');
    let stem = if trimmed.is_empty() { "bot" } else { trimmed };
    if !bots_dir.join(stem).exists() {
        return stem.to_owned();
    }
    for n in 2u32.. {
        let candidate = format!("{stem}-{n}");
        if !bots_dir.join(&candidate).exists() {
            return candidate;
        }
    }
    unreachable!("u32 序号用不完")
}

/// 扫描 `{data}/bots/*/bot.toml`。每个文件按目录名与 `id` 装进 `BTreeMap`，重复 `id` 直接报错。
pub(super) fn load_bots(
    bots_dir: &Path,
    base: &Path,
) -> Result<(BTreeMap<String, AgentProfile>, Vec<PathBuf>, Vec<String>), ConfigError> {
    let mut profiles = BTreeMap::new();
    let mut paths = Vec::new();
    let mut unknown = Vec::new();
    let Ok(entries) = std::fs::read_dir(bots_dir) else {
        return Ok((profiles, paths, unknown));
    };
    let mut dirs: Vec<(String, PathBuf)> = entries
        .filter_map(|entry| entry.ok())
        .filter_map(|entry| {
            let path = entry.path();
            if !path.is_dir() {
                return None;
            }
            let name = entry.file_name().to_str()?.to_owned();
            if name.starts_with('.') {
                return None;
            }
            Some((name, path))
        })
        .collect();
    dirs.sort_by(|a, b| a.0.cmp(&b.0));

    for (dir_name, dir_path) in dirs {
        let file_path = dir_path.join("bot.toml");
        if !file_path.exists() {
            continue;
        }
        let text = std::fs::read_to_string(&file_path).map_err(|e| ConfigError::Io {
            path: file_path.clone(),
            message: e.to_string(),
        })?;
        let parse_error = |e: toml::de::Error| ConfigError::Parse {
            file: file_path.clone(),
            message: e.to_string(),
        };
        let deserializer = toml::Deserializer::parse(&text).map_err(parse_error)?;
        let mut file_unknown = Vec::new();
        let parsed: BotFile =
            serde_ignored::deserialize(deserializer, |key| file_unknown.push(key.to_string()))
                .map_err(parse_error)?;
        let profile = parsed.into_profile(&dir_name, base, &file_path)?;
        if let Some(existing) = profiles.get(&profile.id) {
            let existing: &AgentProfile = existing;
            return Err(ConfigError::Parse {
                file: file_path.clone(),
                message: format!(
                    "bot id `{}` 与 `bots/{}/bot.toml` 重复",
                    profile.id, existing.dir_name
                ),
            });
        }
        for key in file_unknown {
            unknown.push(format!("bots.{dir_name}.{key}"));
        }
        paths.push(file_path);
        profiles.insert(profile.id.clone(), profile);
    }

    Ok((profiles, paths, unknown))
}

/// 把 `AgentProfile` 渲染成最短 `bot.toml`：只写 `id`、`name`、`model`、`avatar`（如有），
/// 以及和内置默认值不同的字段。
pub fn render_bot_toml(profile: &AgentProfile) -> String {
    let mut doc = DocumentMut::new();
    doc["id"] = value(profile.id.as_str());
    doc["name"] = value(profile.name.as_str());
    doc["model"] = value(profile.model.as_str());
    if let Some(avatar) = profile
        .avatar
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        doc["avatar"] = value(avatar);
    }
    if let Some(effort) = profile
        .effort
        .as_ref()
        .map(|e| e.as_str())
        .filter(|s| !s.is_empty())
    {
        doc["effort"] = value(effort);
    }
    if let Some(tools) = &profile.tools {
        let array: Array = tools.iter().map(String::as_str).collect();
        doc["tools"] = value(array);
    }
    if let Some(skills) = &profile.skills {
        let array: Array = skills.iter().map(String::as_str).collect();
        doc["skills"] = value(array);
    }
    set_names(doc.as_table_mut(), "own_apps", &profile.own_apps);
    set_names(doc.as_table_mut(), "apps_off", &profile.apps_off);
    set_names(doc.as_table_mut(), "skills_off", &profile.skills_off);
    if let Some(workspace) = &profile.workspace {
        doc["workspace"] = value(workspace.to_string_lossy().into_owned());
    }
    if let Some(scope) = &profile.memory_scope {
        doc["memory_scope"] = value(scope.to_string());
    }
    if !profile.memory.is_shared() {
        let word = match profile.memory {
            MemoryMode::Shared => "shared",
            MemoryMode::Private => "private",
            MemoryMode::Off => "off",
        };
        doc["memory"] = value(word);
    }
    if !profile.project_files {
        doc["project_files"] = value(false);
    }
    if !profile.sandbox.is_full() {
        let word = match profile.sandbox {
            SandboxMode::Full => "full",
            SandboxMode::WorkspaceWrite => "workspace-write",
            SandboxMode::ReadOnly => "read-only",
        };
        doc["sandbox"] = value(word);
    }
    if let Some(pinned) = profile.pinned {
        doc["pinned"] = value(pinned);
    }
    if !profile.tidy_up {
        doc["tidy_up"] = value(false);
    }
    if let Some(card) = profile
        .peers
        .card
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        doc["card"] = value(card);
    }
    if !profile.peers.accept {
        doc["accept_bot_messages"] = value(false);
    }
    if profile.peers.per_day != DEFAULT_BOT_MESSAGES_PER_DAY {
        doc["bot_messages_per_day"] = value(i64::from(profile.peers.per_day));
    }
    if !profile.look_around.is_default() {
        let la = &profile.look_around;
        let def = LookAroundConfig::default();
        let mut table = Table::new();
        if la.enabled != def.enabled {
            table["enabled"] = value(la.enabled);
        }
        if la.every != def.every {
            table["every"] = value(la.every.as_str());
        }
        if la.weekdays_only != def.weekdays_only {
            table["weekdays_only"] = value(la.weekdays_only);
        }
        if let Some(focus) = la.focus.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            table["focus"] = value(focus);
        }
        if !table.is_empty() {
            doc["look_around"] = Item::Table(table);
        }
    }
    doc.to_string()
}

pub fn bot_toml_path(data_dir: &Path, profile: &AgentProfile) -> PathBuf {
    profile.bot_dir(data_dir).join("bot.toml")
}

fn sandbox_word(raw: &str) -> Result<&'static str, EditError> {
    match raw.trim() {
        "" | "full" => Ok("full"),
        "workspace-write" => Ok("workspace-write"),
        "read-only" => Ok("read-only"),
        other => Err(EditError::Invalid(format!(
            "沙箱档位 `{other}` 不认识：full、workspace-write 或 read-only"
        ))),
    }
}

fn sandbox_mode(raw: &str) -> Result<SandboxMode, EditError> {
    match sandbox_word(raw)? {
        "full" => Ok(SandboxMode::Full),
        "workspace-write" => Ok(SandboxMode::WorkspaceWrite),
        "read-only" => Ok(SandboxMode::ReadOnly),
        _ => unreachable!(),
    }
}

/// 在 `{data}/bots/<slug>/bot.toml` 新建一个 bot：自动分配 UUIDv7 与英文目录名。
pub fn create_bot_toml(
    bots_dir: &Path,
    now: Timestamp,
    patch: &BotPatch,
    fallback_model: &str,
) -> Result<AgentProfile, EditError> {
    let name = patch
        .name
        .as_deref()
        .ok_or_else(|| EditError::Invalid("bot 名字不能为空".into()))?;
    let name = check_bot_name(name)?;
    let model = patch
        .model
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            let trimmed = fallback_model.trim();
            (!trimmed.is_empty()).then_some(trimmed)
        })
        .ok_or_else(|| EditError::Invalid("请先至少配置一个可用模型".into()))?
        .to_owned();
    std::fs::create_dir_all(bots_dir)
        .map_err(|e| EditError::Invalid(format!("建 bots 目录失败：{e}")))?;
    let dir_name = slug_from_name(&name, bots_dir);
    let bot_dir = bots_dir.join(&dir_name);
    std::fs::create_dir_all(&bot_dir)
        .map_err(|e| EditError::Invalid(format!("建 bot 目录失败：{e}")))?;

    let id = uuid_v7_at(now).to_string();
    let sandbox = match &patch.sandbox {
        Some(raw) => sandbox_mode(raw)?,
        None => SandboxMode::Full,
    };
    let profile = AgentProfile {
        id,
        name,
        dir_name,
        pinned: patch.pinned,
        avatar: patch
            .avatar
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
        model,
        effort: patch
            .effort
            .as_deref()
            .map(Effort::new)
            .filter(|e| !e.as_str().is_empty()),
        tools: None,
        skills: None,
        own_apps: Vec::new(),
        apps_off: Vec::new(),
        skills_off: Vec::new(),
        workspace: None,
        memory_scope: None,
        memory: MemoryMode::Shared,
        project_files: true,
        sandbox,
        look_around: LookAroundConfig::default(),
        tidy_up: true,
        peers: PeerConfig::default(),
    };
    let text = render_bot_toml(&profile);
    super::holder::write_atomic(&bot_dir.join("bot.toml"), &text, None)
        .map_err(|e| EditError::Invalid(format!("写 bot.toml 失败：{e}")))?;
    Ok(profile)
}

/// 在 `bot.toml` 原文上打补丁：保留注释；任何键改回内置默认就从文档里删掉。
pub fn patch_bot_toml_text(toml_text: &str, patch: &BotPatch) -> Result<String, EditError> {
    let mut doc = toml_text
        .parse::<DocumentMut>()
        .map_err(|e| EditError::Unreadable(e.to_string()))?;
    let table = doc.as_table_mut();
    if let Some(raw_name) = &patch.name {
        let name = check_bot_name(raw_name)?;
        table.insert("name", value(name));
    }
    if let Some(avatar) = &patch.avatar {
        let trimmed = avatar.trim();
        if trimmed.is_empty() {
            table.remove("avatar");
        } else {
            table.insert("avatar", value(trimmed));
        }
    }
    if let Some(model) = &patch.model {
        let trimmed = model.trim();
        if trimmed.is_empty() {
            return Err(EditError::Invalid("bot 的 model 不能为空".into()));
        }
        table.insert("model", value(trimmed));
    }
    if let Some(effort) = &patch.effort {
        let normalized = Effort::new(effort);
        if normalized.as_str().is_empty() {
            table.remove("effort");
        } else {
            table.insert("effort", value(normalized.as_str()));
        }
    }
    if let Some(sandbox) = &patch.sandbox {
        match sandbox_word(sandbox)? {
            "full" => {
                table.remove("sandbox");
            }
            word => {
                table.insert("sandbox", value(word));
            }
        }
    }
    // 默认值随它是不是默认 bot 而变，所以设过就写明
    if let Some(pinned) = patch.pinned {
        table.insert("pinned", value(pinned));
    }
    if let Some(card) = &patch.card {
        let card = check_card(card)?;
        if card.is_empty() {
            table.remove("card");
        } else {
            table.insert("card", value(card));
        }
    }
    if let Some(accept) = patch.accept_bot_messages {
        if accept {
            table.remove("accept_bot_messages");
        } else {
            table.insert("accept_bot_messages", value(false));
        }
    }
    if let Some(per_day) = patch.bot_messages_per_day {
        if !(1..=MAX_BOT_MESSAGES_PER_DAY).contains(&per_day) {
            return Err(EditError::Invalid(format!(
                "每天发给别的 bot 的条数要在 1 到 {MAX_BOT_MESSAGES_PER_DAY} 之间"
            )));
        }
        if per_day == DEFAULT_BOT_MESSAGES_PER_DAY {
            table.remove("bot_messages_per_day");
        } else {
            table.insert("bot_messages_per_day", value(i64::from(per_day)));
        }
    }
    if let Some(names) = &patch.own_apps {
        set_names(table, "own_apps", names);
    }
    if let Some(names) = &patch.apps_off {
        set_names(table, "apps_off", names);
    }
    if let Some(names) = &patch.skills_off {
        set_names(table, "skills_off", names);
    }
    Ok(doc.to_string())
}

/// 写一份名单：去掉空的和重复的；一个都不剩就不写这一项。
fn set_names(table: &mut toml_edit::Table, key: &str, names: &[String]) {
    let names: std::collections::BTreeSet<&str> = names
        .iter()
        .map(|name| name.trim())
        .filter(|name| !name.is_empty())
        .collect();
    if names.is_empty() {
        table.remove(key);
    } else {
        table.insert(key, value(names.into_iter().collect::<Array>()));
    }
}

/// 每天条数上限能设的最大值。
pub const MAX_BOT_MESSAGES_PER_DAY: u32 = 500;

/// 「别的 bot 怎么看它」：一行、不超过 120 字；空串表示清掉。
fn check_card(raw: &str) -> Result<String, EditError> {
    let trimmed = raw.trim();
    if trimmed.chars().count() > 120 {
        return Err(EditError::Invalid(
            "「别的 bot 怎么看它」写一行，不超过 120 字".into(),
        ));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(EditError::Invalid(
            "「别的 bot 怎么看它」里不能有换行或控制字符".into(),
        ));
    }
    Ok(trimmed.to_owned())
}

/// 在 `bot.toml` 原文上开关 Tidy-up：开 = 删掉键（默认开），关 = 写 `tidy_up = false`。
pub fn set_bot_tidy_up_text(toml_text: &str, enabled: bool) -> Result<String, EditError> {
    let mut doc = toml_text
        .parse::<DocumentMut>()
        .map_err(|e| EditError::Unreadable(e.to_string()))?;
    let table = doc.as_table_mut();
    if enabled {
        table.remove("tidy_up");
    } else {
        table.insert("tidy_up", value(false));
    }
    Ok(doc.to_string())
}

/// 在 `bot.toml` 原文上修改 `[look_around]`；每一项改回默认就删键，整节空了把 `[look_around]` 也删掉。
pub fn set_bot_look_around_text(
    toml_text: &str,
    patch: &LookAroundPatch,
) -> Result<String, EditError> {
    let mut doc = toml_text
        .parse::<DocumentMut>()
        .map_err(|e| EditError::Unreadable(e.to_string()))?;
    let root = doc.as_table_mut();
    if !root.contains_key("look_around") {
        let mut t = Table::new();
        t.set_implicit(false);
        root.insert("look_around", Item::Table(t));
    }
    let Some(look) = root
        .get_mut("look_around")
        .and_then(Item::as_table_like_mut)
    else {
        return Err(EditError::Invalid(
            "bot.toml 里的 [look_around] 不是表，先在文件里改".into(),
        ));
    };
    if let Some(enabled) = patch.enabled {
        if enabled {
            look.remove("enabled");
        } else {
            look.insert("enabled", value(false));
        }
    }
    if let Some(every) = patch.every {
        if every.is_default() {
            look.remove("every");
        } else {
            look.insert("every", value(every.as_str()));
        }
    }
    if let Some(weekdays_only) = patch.weekdays_only {
        if weekdays_only {
            look.insert("weekdays_only", value(true));
        } else {
            look.remove("weekdays_only");
        }
    }
    if let Some(focus) = &patch.focus {
        let trimmed = focus.trim();
        if trimmed.is_empty() {
            look.remove("focus");
        } else {
            look.insert("focus", value(trimmed));
        }
    }
    if look.is_empty() {
        root.remove("look_around");
    }
    Ok(doc.to_string())
}

/// 按路径读改写 `bot.toml`（原子替换）。
pub fn edit_bot_toml_file(
    path: &Path,
    edit: impl FnOnce(&str) -> Result<String, EditError>,
) -> Result<(), EditError> {
    let current = std::fs::read_to_string(path)
        .map_err(|e| EditError::NotFound(format!("读 {} 失败：{e}", path.display())))?;
    let next = edit(&current)?;
    super::holder::write_atomic(path, &next, None)
        .map_err(|e| EditError::Invalid(format!("写 {} 失败：{e}", path.display())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use komo_kernel::types::agent::LookAroundFrequency;

    #[test]
    fn slug_generates_english_slugs_and_deduplicates_collisions() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(slug_from_name("Assistant", dir.path()), "assistant");
        assert_eq!(slug_from_name("Code Helper!", dir.path()), "code-helper");
        assert_eq!(slug_from_name("小助手", dir.path()), "bot");
        std::fs::create_dir_all(dir.path().join("bot")).unwrap();
        assert_eq!(slug_from_name("我的助手", dir.path()), "bot-2");
        std::fs::create_dir_all(dir.path().join("bot-2")).unwrap();
        assert_eq!(slug_from_name("另一个", dir.path()), "bot-3");
    }

    #[test]
    fn sparse_bot_toml_writes_only_non_default_keys_and_drops_reset_keys() {
        let profile = AgentProfile {
            id: "019a0000-0000-7000-8000-000000000001".into(),
            name: "测试 Bot".into(),
            dir_name: "bot".into(),
            avatar: None,
            pinned: None,
            model: "opus".into(),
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
            peers: PeerConfig::default(),
        };
        let minimal = render_bot_toml(&profile);
        assert_eq!(
            minimal,
            "id = \"019a0000-0000-7000-8000-000000000001\"\nname = \"测试 Bot\"\nmodel = \"opus\"\n"
        );

        let updated = patch_bot_toml_text(
            &minimal,
            &BotPatch {
                name: Some("改个新名字".into()),
                avatar: Some("🤖".into()),
                effort: Some("high".into()),
                sandbox: Some("read-only".into()),
                ..BotPatch::default()
            },
        )
        .unwrap();
        assert!(updated.contains("id = \"019a0000-0000-7000-8000-000000000001\""));
        assert!(updated.contains("name = \"改个新名字\""));
        assert!(updated.contains("avatar = \"🤖\""));
        assert!(updated.contains("effort = \"high\""));
        assert!(updated.contains("sandbox = \"read-only\""));

        let reset = patch_bot_toml_text(
            &updated,
            &BotPatch {
                avatar: Some(String::new()),
                effort: Some(String::new()),
                sandbox: Some("full".into()),
                ..BotPatch::default()
            },
        )
        .unwrap();
        assert!(!reset.contains("avatar"));
        assert!(!reset.contains("effort"));
        assert!(!reset.contains("sandbox"));
        assert!(reset.contains("id = \"019a0000-0000-7000-8000-000000000001\""));
        assert!(reset.contains("name = \"改个新名字\""));
    }

    #[test]
    fn pinning_is_written_either_way_because_the_default_depends_on_the_bot() {
        let base =
            "id = \"019a0000-0000-7000-8000-000000000001\"\nname = \"记账\"\nmodel = \"opus\"\n";
        for (pinned, line) in [(true, "pinned = true"), (false, "pinned = false")] {
            let patch = BotPatch {
                pinned: Some(pinned),
                ..BotPatch::default()
            };
            let set = patch_bot_toml_text(base, &patch).unwrap();
            assert!(set.contains(line), "{set}");
        }
    }

    #[test]
    fn peer_settings_in_bot_toml_drop_default_keys_and_reject_bad_values() {
        let base =
            "id = \"019a0000-0000-7000-8000-000000000001\"\nname = \"记账\"\nmodel = \"opus\"\n";
        let set = patch_bot_toml_text(
            base,
            &BotPatch {
                card: Some("  记账：信用卡、报销、月度开销 ".into()),
                accept_bot_messages: Some(false),
                bot_messages_per_day: Some(10),
                ..BotPatch::default()
            },
        )
        .unwrap();
        assert!(
            set.contains("card = \"记账：信用卡、报销、月度开销\""),
            "{set}"
        );
        assert!(set.contains("accept_bot_messages = false"), "{set}");
        assert!(set.contains("bot_messages_per_day = 10"), "{set}");

        let reset = patch_bot_toml_text(
            &set,
            &BotPatch {
                card: Some(String::new()),
                accept_bot_messages: Some(true),
                bot_messages_per_day: Some(DEFAULT_BOT_MESSAGES_PER_DAY),
                ..BotPatch::default()
            },
        )
        .unwrap();
        assert_eq!(reset, base);

        for bad in [0, MAX_BOT_MESSAGES_PER_DAY + 1] {
            let patch = BotPatch {
                bot_messages_per_day: Some(bad),
                ..BotPatch::default()
            };
            assert!(patch_bot_toml_text(base, &patch).is_err(), "{bad}");
        }
        let two_lines = BotPatch {
            card: Some("一行\n两行".into()),
            ..BotPatch::default()
        };
        assert!(patch_bot_toml_text(base, &two_lines).is_err());
    }

    #[test]
    fn look_around_and_tidy_up_in_bot_toml_drop_default_keys() {
        let base =
            "id = \"019a0000-0000-7000-8000-000000000001\"\nname = \"小助手\"\nmodel = \"opus\"\n";
        let off = set_bot_tidy_up_text(base, false).unwrap();
        assert!(off.contains("tidy_up = false"));
        let on = set_bot_tidy_up_text(&off, true).unwrap();
        assert!(!on.contains("tidy_up"));

        let la = set_bot_look_around_text(
            base,
            &LookAroundPatch {
                enabled: Some(false),
                every: Some(LookAroundFrequency::TwiceDaily),
                weekdays_only: Some(true),
                focus: Some("PR".into()),
            },
        )
        .unwrap();
        assert!(la.contains("[look_around]"));
        let reset = set_bot_look_around_text(
            &la,
            &LookAroundPatch {
                enabled: Some(true),
                every: Some(LookAroundFrequency::Mornings),
                weekdays_only: Some(false),
                focus: Some(String::new()),
            },
        )
        .unwrap();
        assert!(!reset.contains("look_around"));
    }
}
