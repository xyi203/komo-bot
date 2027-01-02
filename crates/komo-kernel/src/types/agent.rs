//! 助手（Agent）的身份与能力：长期定义，以及一次 Run 冻结下来的快照。
//!
//! 三者分得很清（`docs/bot.md` §四）：**Profile** 是操作者写在配置文件里的长期定义，
//! **Session** 绑定一个 Profile 并承载一段持续对话，**RunSnapshot** 是某一次执行受理时
//! 冻结的身份与能力——它必须**可恢复**：一条 Run 可能停一小时才续跑，而那时 Profile 与
//! 磁盘上的文件都可能已经改过，恢复出来的 Run 不能因此换一副面孔。

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::projection::ProjectionContext;
use crate::types::digest::ContentHash;
use crate::types::memory::MemoryScope;
use crate::types::model::{Effort, ModelConfig};
use crate::types::refs::PayloadRef;
use crate::types::surface::AgentSurface;

/// 一个助手跑 shell 命令时的文件系统沙箱档位（`docs/lean.md` §2.3）。
///
/// Linux 上用 `bwrap` 实施；macOS 不做写保护。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SandboxMode {
    /// 整棵树可写，仅数据目录只读挂载（默认）。
    #[default]
    Full,
    /// 根目录只读；工作目录与 `/tmp` 可写；`~/.ssh` 挂空目录。
    WorkspaceWrite,
    /// 根目录只读；只有 `/tmp` 可写。
    ReadOnly,
}

impl SandboxMode {
    pub fn is_full(&self) -> bool {
        matches!(self, SandboxMode::Full)
    }

    pub fn is_read_only(&self) -> bool {
        matches!(self, SandboxMode::ReadOnly)
    }
}

/// 一个助手怎么用记忆。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryMode {
    /// 共享操作者的记忆：召回 `memory_scope` 与个人记忆，提取由模型选作用域。
    #[default]
    Shared,
    /// 只读写自己的 `agent:<id>` 作用域，看不到也写不进操作者的记忆。
    Private,
    /// 不召回、不提取。
    Off,
}

impl MemoryMode {
    pub fn is_shared(&self) -> bool {
        matches!(self, MemoryMode::Shared)
    }
}

fn default_true() -> bool {
    true
}

fn is_true(value: &bool) -> bool {
    *value
}

fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "kebab-case")]
pub enum LookAroundFrequency {
    #[serde(rename = "4h")]
    FourHours,
    #[serde(rename = "2h")]
    TwoHours,
    TwiceDaily,
    /// 用户时区每天 9:00（默认）。
    #[default]
    Mornings,
    /// 用户时区的工作日 9:00、13:00、18:00（`weekdays_only` 对它不起作用）。
    WorkHours,
}

impl LookAroundFrequency {
    pub fn as_str(self) -> &'static str {
        match self {
            LookAroundFrequency::FourHours => "4h",
            LookAroundFrequency::TwoHours => "2h",
            LookAroundFrequency::TwiceDaily => "twice-daily",
            LookAroundFrequency::Mornings => "mornings",
            LookAroundFrequency::WorkHours => "work-hours",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "4h" | "every-4h" => Some(LookAroundFrequency::FourHours),
            "2h" | "every-2h" => Some(LookAroundFrequency::TwoHours),
            "twice-daily" => Some(LookAroundFrequency::TwiceDaily),
            "mornings" => Some(LookAroundFrequency::Mornings),
            "work-hours" => Some(LookAroundFrequency::WorkHours),
            _ => None,
        }
    }

    /// 是默认值（不写进 bot.toml）。
    pub fn is_default(&self) -> bool {
        *self == LookAroundFrequency::default()
    }

    pub fn cron_expr(self, weekdays_only: bool) -> &'static str {
        match (self, weekdays_only) {
            (LookAroundFrequency::FourHours, false) => "0 */4 * * *",
            (LookAroundFrequency::FourHours, true) => "0 */4 * * 1-5",
            (LookAroundFrequency::TwoHours, false) => "0 */2 * * *",
            (LookAroundFrequency::TwoHours, true) => "0 */2 * * 1-5",
            (LookAroundFrequency::TwiceDaily, false) => "0 9,18 * * *",
            (LookAroundFrequency::TwiceDaily, true) => "0 9,18 * * 1-5",
            (LookAroundFrequency::Mornings, false) => "0 9 * * *",
            (LookAroundFrequency::Mornings, true) => "0 9 * * 1-5",
            (LookAroundFrequency::WorkHours, _) => "0 9,13,18 * * 1-5",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LookAroundConfig {
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "LookAroundFrequency::is_default")]
    pub every: LookAroundFrequency,
    #[serde(default, skip_serializing_if = "is_false")]
    pub weekdays_only: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focus: Option<String>,
}

impl Default for LookAroundConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            every: LookAroundFrequency::Mornings,
            weekdays_only: false,
            focus: None,
        }
    }
}

impl LookAroundConfig {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    pub fn cron_expr(&self) -> &'static str {
        self.every.cron_expr(self.weekdays_only)
    }
}

/// 每个 bot 每天最多发几条消息给别的 bot 的默认值（`docs/redesign-bots.md` §3.3）。
pub const DEFAULT_BOT_MESSAGES_PER_DAY: u32 = 30;

fn default_per_day() -> u32 {
    DEFAULT_BOT_MESSAGES_PER_DAY
}

fn is_default_per_day(value: &u32) -> bool {
    *value == DEFAULT_BOT_MESSAGES_PER_DAY
}

/// 和别的 bot 来往（`docs/redesign-bots.md` §3）：别的 bot 怎么看它、收不收别的 bot 的消息、每天最多发几条。
/// `bot.toml` 里是顶层的 `card`、`accept_bot_messages`、`bot_messages_per_day`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerConfig {
    /// 「别的 bot 怎么看它」一行（`task.list` 列出，别的 bot 据此挑人）；没填时取 `SOUL.md` 第一句。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card: Option<String>,
    /// 接受其他 bot 的消息；关了别的 bot 发来直接报错。默认开。
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub accept: bool,
    /// 每天最多发给别的 bot 几条（`reply` 不算）。
    #[serde(
        default = "default_per_day",
        skip_serializing_if = "is_default_per_day"
    )]
    pub per_day: u32,
}

impl Default for PeerConfig {
    fn default() -> Self {
        Self {
            card: None,
            accept: true,
            per_day: DEFAULT_BOT_MESSAGES_PER_DAY,
        }
    }
}

impl PeerConfig {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// 一个助手的长期定义。
///
/// **不含运行现场**：没有"当前会话"、没有正在跑的调用、没有取消令牌。并发跑两个助手时，
/// 任何"进程里存一份 current_agent 让大家去读"的做法都会串用。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentProfile {
    /// Bot 的固定 UUIDv7。所有持久引用（会话、automation、建议、记忆作用域）都认这个 id。
    pub id: String,
    /// 可编辑的显示名字（允许中文与空格）；改名不改 `id` 也不改目录。
    #[serde(default)]
    pub name: String,
    /// 数据目录 `bots/<dir_name>/` 下的目录名；建 bot 时由名字生成英文 slug，改名后不变。
    #[serde(skip)]
    pub dir_name: String,
    /// 可选头像标识 / 路径。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar: Option<String>,
    /// 在左栏置顶。`None` = 没设过：默认 bot 置顶，其余不置顶。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned: Option<bool>,
    /// 模型 alias（进 `model_catalog` 解析；每个 bot 必填，没有全局默认模型）。
    #[serde(default)]
    pub model: String,
    /// 推理强度覆盖；`None` = 用所选模型的默认设置。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<Effort>,
    /// 这次能给模型看的工具。`None` = 目录里装着的那几个（默认面）；`Some(vec![])` =
    /// 一个都不给——**空数组是"不给"，不是"全部"**，两者写在配置文件里的意思完全不同。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools: Option<Vec<String>>,
    /// 允许出现的 Skill（名字或来源）。`None` = 全部来源。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skills: Option<Vec<String>>,
    /// 这个 bot 单独连的应用（`[mcp.servers]` 里的名字，`docs/mcp.md` §2.11）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub own_apps: Vec<String>,
    /// 这个 bot 不能用的应用（`[mcp.servers]` 里的名字）。不在这里的都能用，新加的也是。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub apps_off: Vec<String>,
    /// 这个 bot 看不到的 skill（名字）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skills_off: Vec<String>,
    /// 工作目录。`None` = `[paths] workspaces_dir`；相对路径按数据目录解析。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<PathBuf>,
    /// 记忆作用域：只召回这个作用域（外加显式共享的用户资料）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_scope: Option<MemoryScope>,
    /// 记忆模式。`private` 与 `memory_scope` 互斥（私有就是 `agent:<id>`）。
    #[serde(default, skip_serializing_if = "MemoryMode::is_shared")]
    pub memory: MemoryMode,
    /// false = 不发现、不加载 AGENTS.md / CLAUDE.md 这类项目文件。
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub project_files: bool,
    /// 沙箱档位：`full`（默认）/ `workspace-write` / `read-only`。
    #[serde(default, skip_serializing_if = "SandboxMode::is_full")]
    pub sandbox: SandboxMode,
    #[serde(default, skip_serializing_if = "LookAroundConfig::is_default")]
    pub look_around: LookAroundConfig,
    /// 每天一次整理 `MEMORY.md`（Tidy-up，`docs/lean.md` §7.9）。默认开；连续失败 10 次自动关。
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub tidy_up: bool,
    /// 和别的 bot 来往的设置（`docs/redesign-bots.md` §3）。
    #[serde(default, skip_serializing_if = "PeerConfig::is_default")]
    pub peers: PeerConfig,
}

impl AgentProfile {
    /// 一个带基础名字与默认配置的 Profile（模型在真实配置里必填，这里留空给单元测试占位）。
    pub fn new(id: impl Into<String>) -> Self {
        let id = id.into();
        AgentProfile {
            dir_name: id.clone(),
            name: id.clone(),
            id,
            avatar: None,
            pinned: None,
            model: String::new(),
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
        }
    }

    pub fn bot_dir(&self, data_dir: &std::path::Path) -> PathBuf {
        let dir = if self.dir_name.is_empty() {
            &self.id
        } else {
            &self.dir_name
        };
        data_dir.join("bots").join(dir)
    }

    /// 这次运行的能力面。
    ///
    /// `catalog` 是**全局工具目录**（网关启动时装进来的那些名字）。`tools` 里写了目录里
    /// 没有的名字时，它不是"以后再说"，而是**不算数**——能力面只留真的存在的那些；调用
    /// 方要把被丢掉的名字报出来，而不是静默采纳一份写错的配置。
    pub fn surface(&self, catalog: &[String]) -> (AgentSurface, Vec<String>) {
        match &self.tools {
            None => (AgentSurface::new(catalog.iter().cloned()), Vec::new()),
            Some(wanted) => {
                let mut kept = Vec::new();
                let mut unknown = Vec::new();
                for name in wanted {
                    if catalog.iter().any(|known| known == name) {
                        kept.push(name.clone());
                    } else {
                        unknown.push(name.clone());
                    }
                }
                (AgentSurface::new(kept), unknown)
            }
        }
    }

    /// 这份 Profile 的内容指纹。它进 [`RunSnapshot`]，用来回答"这一条 Run 当时用的是哪一版
    /// 定义"——改过 Profile 与没改过，事后看得出区别。
    pub fn revision(&self) -> ContentHash {
        ContentHash::of_json(self).expect("AgentProfile 的每个字段都可序列化")
    }
}

/// 一次 Run 冻结下来的身份与能力（`docs/bot.md` §4.3）。
///
/// 两个约束写在字段里：
///
/// - **可恢复**：`instructions` 存的是**内容引用**（`payloads/` 里的正文），不是文件路径
///   ——停着的这段时间里那个文件可能已经被改过，恢复出来的 Run 不能换一副面孔；
/// - **固定配置不等于冻结一切**：这里冻结的是身份与能力，停用状态等仍然在执行时读
///   当前配置。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunSnapshot {
    pub agent_id: String,
    /// 受理时那份 [`AgentProfile`] 的内容指纹。
    pub profile_revision: ContentHash,
    pub model: ModelConfig,
    /// 解析过的真实工作目录。
    pub workspace: PathBuf,
    /// 这次允许调用的工具。
    pub surface: AgentSurface,
    /// 身份指令正文的引用（`payloads/`）。`None` = 这份 Profile 没有额外指令。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instructions_ref: Option<PayloadRef>,
    /// 项目规范文件（[`ProjectFile`] 的 JSON 数组）的引用（`payloads/`）。与指令同一个
    /// 理由存内容不存路径：Run 停着的时候 `AGENTS.md` 可能被改过。`None` = 受理时工作
    /// 目录往上一个都没找到，或者这一格出现之前受理的 Run。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_files_ref: Option<PayloadRef>,
    /// 同一会话里，`project_files_ref` 沿用上一条主 Run 那一份：系统提示每轮重读规范，
    /// 文件一改就让 provider 的前缀缓存从系统提示起整段作废。受理时现场找到的与沿用的
    /// 不一样，现场那一版（[`ProjectFile`] 的 JSON 数组，可以是空数组 = 都删了）存在这里，
    /// 回放时补在这条 Run 的任务后面。`None` = 没变，或者这一格出现之前受理的 Run。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_files_update_ref: Option<PayloadRef>,
    /// 系统提示里那块 skills 目录（渲染好的正文）的引用（`payloads/`）。冻结的是**文本**：
    /// 续跑那一段要与受理时逐字相同，不然 provider 的前缀缓存从系统提示起整段作废；注册表
    /// 之后被重载，从下一条 Run 起生效。`None` = 没有目录（没有 skill 露面、没挂能读文件的
    /// 工具），或者这一格出现之前受理的 Run。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skills_ref: Option<PayloadRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_scope: Option<MemoryScope>,
    /// 受理时的记忆模式：续跑的片段与提取都按它，不看之后改过的 Profile。旧快照 = `Shared`。
    #[serde(default, skip_serializing_if = "MemoryMode::is_shared")]
    pub memory_mode: MemoryMode,
    /// 工具结果怎么投影给模型（`[execution]` 的预算与衰减，§8.3）。冻结在这里，刚跑完与
    /// 回放才按同一份渲染，热重载改不到已经受理的 Run。`None` = 这一格出现之前受理的 Run。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projection: Option<ProjectionContext>,
    /// 操作者在 TUI 里用 `!` 直接执行的命令（`SubmitRunRequest::shell`）。有值时这条 Run
    /// 不经模型，由 `CommandDriver` 固定发这一个 `bash` 调用。冻结在这里，恢复出来的
    /// Run 也认得出自己是命令直跑。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direct_command: Option<String>,
    /// `task` 派给这条 Run 的结果契约（`docs/komo_bot.md` §4）。与 `direct_command` 一样不是
    /// 身份，冻结在这里是因为两头都要在重启之后读到它：装配时补在任务后面，交回派它的
    /// 会话之前按它复验最后回复。`None` = 没有契约，或者这一格出现之前受理的 Run。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contract: Option<crate::types::delegate::DelegateContract>,
    /// fork 任务会话的第一条 Run（`docs/background-tasks.md` §2b）：它从哪个会话的哪次调用
    /// 分出来、冻结的前缀在哪。同一个任务会话之后的 Run 不带它，身份照抄这一条。`None` =
    /// 不是 fork，或者这一格出现之前受理的 Run。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fork: Option<ForkOrigin>,
}

/// fork 任务从哪里分出来（`docs/background-tasks.md` §2b）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForkOrigin {
    /// 派它的会话。它的 id 也是 fork 请求的提示缓存键：与父会话同一个键，前缀相同的请求才
    /// 路由到同一份缓存。
    pub parent_session: crate::types::ids::SessionId,
    pub parent_run: crate::types::ids::RunId,
    /// 派它的那次 `task` 调用。
    pub call: crate::types::ids::ToolCallId,
    /// 冻结的前缀（系统提示 + 消息序列的 JSON），存在**任务会话自己的**
    /// `payloads/` 里：父会话删掉之后它照样读得到。
    pub prefix: PayloadRef,
}

/// 一份项目规范文件（`AGENTS.md` / `CLAUDE.md`）：受理时从工作目录往上找到的，正文原样。
///
/// `path` 只给模型看是哪一层目录的规范，所以存成字符串，不必是合法的 UTF-8 路径。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectFile {
    pub path: String,
    pub content: String,
}

/// 配置里的一整套 bot 定义（来自 `{data}/bots/<slug>/bot.toml` + `config.toml` 的 `default_bot`）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentConfig {
    /// 没有明确归属的入口用哪个 bot。必须是 `agents` 里的一个 UUID。
    pub default_bot: String,
    pub agents: BTreeMap<String, AgentProfile>,
}

/// CLI / 外部入参解析 bot（uuid、uuid 前缀、名字）时的错误。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ResolveBotError {
    #[error("没有叫 {query:?} 或以此为 id 前缀的 bot")]
    NotFound { query: String },
    #[error("有多个叫 {query:?} 的 bot，请改写 uuid：{}", ids.join(", "))]
    AmbiguousName { query: String, ids: Vec<String> },
    #[error("前缀 {query:?} 匹配多个 bot，请写长一点：{}", ids.join(", "))]
    AmbiguousPrefix { query: String, ids: Vec<String> },
}

/// 默认 bot 没起过名字时叫这个（网页的 `bot-name.ts` 同一套规则）。
pub const DEFAULT_BOT_NAME: &str = "Komo Bot";

impl AgentConfig {
    /// 给人看、也给 bot 自己认的名字：默认 bot 还是占位名（`assistant`、`komo`）时是 [`DEFAULT_BOT_NAME`]。
    pub fn display_name<'a>(&self, profile: &'a AgentProfile) -> &'a str {
        let unnamed = ["assistant", "komo"]
            .iter()
            .any(|name| profile.name.trim().eq_ignore_ascii_case(name));
        if unnamed && profile.id == self.default_bot {
            DEFAULT_BOT_NAME
        } else {
            &profile.name
        }
    }

    pub fn get(&self, id: &str) -> Option<&AgentProfile> {
        self.agents.get(id)
    }

    /// 这一份配置里的默认 bot。校验过了就一定在。
    pub fn default_profile(&self) -> &AgentProfile {
        self.agents
            .get(&self.default_bot)
            .expect("default_bot 指向一个声明过的 bot；校验保证")
    }

    /// 按固定顺序尝试匹配：完整 uuid -> 精确名字（重名报错要求写 uuid） -> uuid 前缀。
    pub fn resolve_ref(&self, query: &str) -> Result<&AgentProfile, ResolveBotError> {
        if let Some(exact) = self.agents.get(query) {
            return Ok(exact);
        }
        let by_name: Vec<&AgentProfile> = self
            .agents
            .values()
            .filter(|profile| profile.name == query || self.display_name(profile) == query)
            .collect();
        match by_name.len() {
            1 => return Ok(by_name[0]),
            n if n > 1 => {
                return Err(ResolveBotError::AmbiguousName {
                    query: query.to_owned(),
                    ids: by_name.into_iter().map(|p| p.id.clone()).collect(),
                });
            }
            _ => {}
        }
        let lower = query.to_ascii_lowercase();
        let by_prefix: Vec<&AgentProfile> = self
            .agents
            .values()
            .filter(|profile| profile.id.to_ascii_lowercase().starts_with(&lower))
            .collect();
        match by_prefix.len() {
            1 => Ok(by_prefix[0]),
            n if n > 1 => Err(ResolveBotError::AmbiguousPrefix {
                query: query.to_owned(),
                ids: by_prefix.into_iter().map(|p| p.id.clone()).collect(),
            }),
            _ => Err(ResolveBotError::NotFound {
                query: query.to_owned(),
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn catalog() -> Vec<String> {
        ["read", "rg", "write"]
            .iter()
            .map(|s| s.to_string())
            .collect()
    }

    #[test]
    fn a_surface_is_the_catalog_when_no_tools_are_listed() {
        let profile = AgentProfile::new("assistant");
        let (surface, unknown) = profile.surface(&catalog());
        assert_eq!(surface.names(), ["read", "rg", "write"]);
        assert!(unknown.is_empty());
    }

    #[test]
    fn an_empty_tool_list_means_no_tools_at_all() {
        let profile = AgentProfile {
            tools: Some(Vec::new()),
            ..AgentProfile::new("reader")
        };
        let (surface, unknown) = profile.surface(&catalog());
        assert!(surface.names().is_empty(), "{:?}", surface.names());
        assert!(unknown.is_empty());
    }

    #[test]
    fn a_tool_that_is_not_installed_is_reported_not_adopted() {
        let profile = AgentProfile {
            tools: Some(vec!["read".into(), "teleport".into()]),
            ..AgentProfile::new("reader")
        };
        let (surface, unknown) = profile.surface(&catalog());
        assert_eq!(surface.names(), ["read"]);
        assert_eq!(unknown, ["teleport"]);
    }

    #[test]
    fn the_revision_follows_the_content() {
        let mut profile = AgentProfile::new("assistant");
        let before = profile.revision();
        assert_eq!(profile.revision(), before, "内容没变，指纹不变");
        profile.model = "opus".into();
        assert_ne!(profile.revision(), before, "改了模型就是另一版");
    }

    /// `project_files_ref` / `skills_ref` / `contract` 是后加的格：没有时不落键（这些格出现之前的快照
    /// JSON 不变），没有这些键的旧快照读得回来、这些格是 `None`。
    #[test]
    fn a_snapshot_without_project_files_keeps_its_old_shape() {
        let snapshot = RunSnapshot {
            agent_id: "assistant".into(),
            profile_revision: AgentProfile::new("assistant").revision(),
            model: crate::test_support::sample_model(),
            workspace: PathBuf::from("/w"),
            surface: AgentSurface::new(["read"]),
            instructions_ref: None,
            project_files_ref: None,
            project_files_update_ref: None,
            skills_ref: None,
            memory_scope: None,
            memory_mode: MemoryMode::Shared,
            projection: None,
            direct_command: None,
            contract: None,
            fork: None,
        };
        let json = serde_json::to_value(&snapshot).unwrap();
        assert!(json.get("project_files_ref").is_none(), "{json}");
        assert!(json.get("contract").is_none(), "{json}");
        assert!(json.get("project_files_update_ref").is_none(), "{json}");
        assert!(json.get("skills_ref").is_none(), "{json}");
        let back: RunSnapshot = serde_json::from_value(json).unwrap();
        assert_eq!(back, snapshot);
    }

    #[test]
    fn a_profile_without_memory_keys_shares_memory_and_loads_project_files() {
        let profile: AgentProfile =
            serde_json::from_str(r#"{"id":"assistant","name":"assistant"}"#).unwrap();
        assert_eq!(profile.memory, MemoryMode::Shared);
        assert!(profile.project_files);
        let json = serde_json::to_value(&profile).unwrap();
        assert!(json.get("memory").is_none() && json.get("project_files").is_none());
        assert_eq!(
            profile.revision(),
            AgentProfile::new("assistant").revision()
        );

        let closed: AgentProfile = serde_json::from_str(
            r#"{"id":"g","name":"g","memory":"private","project_files":false}"#,
        )
        .unwrap();
        assert_eq!(closed.memory, MemoryMode::Private);
        assert!(!closed.project_files);
        assert_ne!(closed.revision(), AgentProfile::new("g").revision());
    }

    #[test]
    fn an_old_snapshot_reads_back_with_shared_memory() {
        let mut snapshot = serde_json::to_value(RunSnapshot {
            agent_id: "assistant".into(),
            profile_revision: AgentProfile::new("assistant").revision(),
            model: crate::test_support::sample_model(),
            workspace: PathBuf::from("/w"),
            surface: AgentSurface::new(["read"]),
            instructions_ref: None,
            project_files_ref: None,
            project_files_update_ref: None,
            skills_ref: None,
            memory_scope: None,
            memory_mode: MemoryMode::Private,
            projection: None,
            direct_command: None,
            contract: None,
            fork: None,
        })
        .unwrap();
        assert_eq!(snapshot["memory_mode"], "private");
        snapshot.as_object_mut().unwrap().remove("memory_mode");
        let back: RunSnapshot = serde_json::from_value(snapshot).unwrap();
        assert_eq!(back.memory_mode, MemoryMode::Shared);
    }

    #[test]
    fn the_default_profile_must_be_declared() {
        let config = AgentConfig {
            default_bot: "assistant".into(),
            agents: BTreeMap::from([("assistant".into(), AgentProfile::new("assistant"))]),
        };
        assert_eq!(config.default_profile().id, "assistant");
        assert!(config.get("coder").is_none());
    }

    /// 只有默认 bot 的占位名换成 Komo Bot；按原名和显示的名字都找得到它。
    #[test]
    fn only_an_unnamed_default_bot_is_shown_as_komo_bot() {
        let config = |default: &str| AgentConfig {
            default_bot: "1".into(),
            agents: [("1", default), ("2", "assistant")]
                .map(|(id, name)| {
                    (
                        id.to_owned(),
                        AgentProfile {
                            name: name.into(),
                            ..AgentProfile::new(id)
                        },
                    )
                })
                .into(),
        };
        for placeholder in ["assistant", "Komo"] {
            let config = config(placeholder);
            assert_eq!(
                config.display_name(config.default_profile()),
                DEFAULT_BOT_NAME
            );
            assert_eq!(config.display_name(&config.agents["2"]), "assistant");
            assert_eq!(config.resolve_ref(DEFAULT_BOT_NAME).unwrap().id, "1");
        }
        let named = config("小管家");
        assert_eq!(named.display_name(named.default_profile()), "小管家");
    }

    #[test]
    fn resolve_ref_accepts_uuid_name_and_prefix_and_rejects_duplicate_names() {
        let a = AgentProfile {
            id: "019a0000-0000-7000-8000-000000000001".into(),
            name: "小助手".into(),
            ..AgentProfile::new("019a0000-0000-7000-8000-000000000001")
        };
        let b = AgentProfile {
            id: "019a0000-0000-7000-8000-000000000002".into(),
            name: "测试 Bot".into(),
            ..AgentProfile::new("019a0000-0000-7000-8000-000000000002")
        };
        let c = AgentProfile {
            id: "019b0000-0000-7000-8000-000000000003".into(),
            name: "测试 Bot".into(),
            ..AgentProfile::new("019b0000-0000-7000-8000-000000000003")
        };
        let cfg = AgentConfig {
            default_bot: a.id.clone(),
            agents: BTreeMap::from([
                (a.id.clone(), a.clone()),
                (b.id.clone(), b.clone()),
                (c.id.clone(), c.clone()),
            ]),
        };
        assert_eq!(cfg.resolve_ref(&a.id).unwrap().id, a.id);
        assert_eq!(cfg.resolve_ref("小助手").unwrap().id, a.id);
        assert_eq!(cfg.resolve_ref("019b0000").unwrap().id, c.id);
        assert!(matches!(
            cfg.resolve_ref("测试 Bot"),
            Err(ResolveBotError::AmbiguousName { .. })
        ));
        assert!(matches!(
            cfg.resolve_ref("019a0000"),
            Err(ResolveBotError::AmbiguousPrefix { .. })
        ));
        assert!(matches!(
            cfg.resolve_ref("missing"),
            Err(ResolveBotError::NotFound { .. })
        ));
    }

    #[test]
    fn a_profile_defaults_to_full_sandbox_and_roundtrips_other_modes() {
        let profile: AgentProfile =
            serde_json::from_str(r#"{"id":"assistant","name":"assistant"}"#).unwrap();
        assert_eq!(profile.sandbox, SandboxMode::Full);
        let json = serde_json::to_value(&profile).unwrap();
        assert!(json.get("sandbox").is_none());
        assert_eq!(
            profile.revision(),
            AgentProfile::new("assistant").revision()
        );

        let writer: AgentProfile =
            serde_json::from_str(r#"{"id":"w","name":"w","sandbox":"workspace-write"}"#).unwrap();
        assert_eq!(writer.sandbox, SandboxMode::WorkspaceWrite);
        assert_ne!(writer.revision(), AgentProfile::new("w").revision());

        let reader: AgentProfile =
            serde_json::from_str(r#"{"id":"r","name":"r","sandbox":"read-only"}"#).unwrap();
        assert_eq!(reader.sandbox, SandboxMode::ReadOnly);
        assert!(reader.sandbox.is_read_only());
        assert_ne!(reader.revision(), writer.revision());
    }

    #[test]
    fn look_around_defaults_to_enabled_every_morning_and_roundtrips() {
        let profile: AgentProfile =
            serde_json::from_str(r#"{"id":"assistant","name":"assistant"}"#).unwrap();
        assert!(profile.look_around.enabled);
        assert_eq!(profile.look_around.every, LookAroundFrequency::Mornings);
        assert!(!profile.look_around.weekdays_only);
        assert!(profile.look_around.focus.is_none());
        assert_eq!(profile.look_around.cron_expr(), "0 9 * * *");
        assert_eq!(
            profile.revision(),
            AgentProfile::new("assistant").revision()
        );

        let custom: AgentProfile = serde_json::from_str(
            r#"{"id":"assistant","name":"assistant","look_around":{"enabled":false,"every":"mornings","weekdays_only":true,"focus":"CI failures"}}"#,
        )
        .unwrap();
        assert!(!custom.look_around.enabled);
        assert_eq!(custom.look_around.every, LookAroundFrequency::Mornings);
        assert!(custom.look_around.weekdays_only);
        assert_eq!(custom.look_around.focus.as_deref(), Some("CI failures"));
        assert_eq!(custom.look_around.cron_expr(), "0 9 * * 1-5");
        assert_ne!(custom.revision(), profile.revision());
    }
}
