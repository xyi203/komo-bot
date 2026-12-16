//! 目标与领域（`docs/goals.md` §3、§4）：值类型与状态机。
//!
//! 两种事项一张表，`kind` 区分：目标（goal）有结果、会结束；领域（area）没有终点、要维持
//! 标准。状态怎么走、哪些字段随之改、什么时候升版，全在 [`transition`] 这一个纯函数里，
//! 仓储与 Gateway 只负责读写与证据。
//!
//! ```text
//! goal:  active ⇄ waiting
//!           ⇅        ↘
//!         parked  →  done / dropped  →（reopen）active
//! area:  active → retired →（reopen）active
//! ```
//!
//! 超期不是状态，是读出来的（[`Item::is_overdue`]）：截止日期过了不自动结案（§2）。

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
// 渲染函数（`komo-agent`，不依赖 jiff）要在签名里写出日期类型。
use jiff::Timestamp;
pub use jiff::civil::Date;

use super::ids::{CronJobId, ItemId, SessionId};
use super::memory::Evidence;

/// `YYYY-MM-DD`：截止日期在线上与库里的写法（只有日期，不带时刻）。
///
/// 不用 jiff 自带的 `Date` serde：它走 Temporal 解析器，还收 `20261101`、带时刻的串等写法，
/// 这里只认一种。
pub mod iso_date {
    use serde::{Deserialize, Deserializer, Serializer};

    use super::{Date, parse_due};

    pub fn serialize<S: Serializer>(date: &Date, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(&date.strftime("%Y-%m-%d"))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Date, D::Error> {
        let raw = <std::borrow::Cow<'de, str>>::deserialize(deserializer)?;
        parse_due(&raw).map_err(serde::de::Error::custom)
    }

    pub mod option {
        use serde::{Deserialize, Deserializer, Serializer};

        use super::super::Date;

        pub fn serialize<S: Serializer>(
            date: &Option<Date>,
            serializer: S,
        ) -> Result<S::Ok, S::Error> {
            match date {
                Some(date) => super::serialize(date, serializer),
                None => serializer.serialize_none(),
            }
        }

        pub fn deserialize<'de, D: Deserializer<'de>>(
            deserializer: D,
        ) -> Result<Option<Date>, D::Error> {
            #[derive(Deserialize)]
            struct Wrapped(#[serde(with = "super")] Date);
            Ok(Option::<Wrapped>::deserialize(deserializer)?.map(|Wrapped(date)| date))
        }
    }
}

/// 标题的上限（字符数，§3）：一句能独立看懂的话。
pub const MAX_TITLE_CHARS: usize = 80;

/// 解析 `YYYY-MM-DD`。
pub fn parse_due(raw: &str) -> Result<Date, String> {
    let raw = raw.trim();
    let invalid = || format!("截止日期要写成 YYYY-MM-DD，收到：{raw}");
    // strptime 的 `%Y` 收任意位数、`%m`/`%d` 收一位数；线上与库里只有一种写法，先卡形状。
    let shaped = raw.len() == 10
        && raw.bytes().enumerate().all(|(i, b)| {
            if i == 4 || i == 7 {
                b == b'-'
            } else {
                b.is_ascii_digit()
            }
        });
    if !shaped {
        return Err(invalid());
    }
    Date::strptime("%Y-%m-%d", raw).map_err(|_| invalid())
}

/// 事项的种类。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(rename = "MatterKind"))]
#[serde(rename_all = "snake_case")]
pub enum ItemKind {
    /// 目标：有结果、会结束，可带截止日期。
    Goal,
    /// 领域：没有终点、要维持标准的职责。
    Area,
}

impl ItemKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ItemKind::Goal => "goal",
            ItemKind::Area => "area",
        }
    }

    /// 给人看的叫法。
    pub fn label(self) -> &'static str {
        match self {
            ItemKind::Goal => "目标",
            ItemKind::Area => "领域",
        }
    }
}

impl fmt::Display for ItemKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ItemKind {
    type Err = String;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        match raw.trim() {
            "goal" => Ok(ItemKind::Goal),
            "area" => Ok(ItemKind::Area),
            other => Err(format!("kind 要写成 goal / area，收到：{other}")),
        }
    }
}

/// 事项的状态。goal 用前五个，area 用 `active` 与 `retired`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(rename = "MatterState"))]
#[serde(rename_all = "snake_case")]
pub enum ItemState {
    Active,
    /// 只给 goal：在等别人，`waiting_for` 写着等谁、等什么。
    Waiting,
    /// 只给 goal：搁置（GTD 的将来 / 也许）。
    Parked,
    Done,
    Dropped,
    /// 只给 area：不再管。
    Retired,
}

impl ItemState {
    pub fn as_str(self) -> &'static str {
        match self {
            ItemState::Active => "active",
            ItemState::Waiting => "waiting",
            ItemState::Parked => "parked",
            ItemState::Done => "done",
            ItemState::Dropped => "dropped",
            ItemState::Retired => "retired",
        }
    }

    /// 结案了：`done` / `dropped` / `retired`。
    pub fn is_closed(self) -> bool {
        matches!(
            self,
            ItemState::Done | ItemState::Dropped | ItemState::Retired
        )
    }
}

impl fmt::Display for ItemState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ItemState {
    type Err = String;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        match raw.trim() {
            "active" => Ok(ItemState::Active),
            "waiting" => Ok(ItemState::Waiting),
            "parked" => Ok(ItemState::Parked),
            "done" => Ok(ItemState::Done),
            "dropped" => Ok(ItemState::Dropped),
            "retired" => Ok(ItemState::Retired),
            other => Err(format!("不认识的事项状态：{other}")),
        }
    }
}

/// 事项挂着的一个触发器（`docs/goals.md` §8）：Cron Job，或某个会话里的 monitor。
///
/// 只是引用：触发器自己的生命周期不归事项管（结案不删它）。
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(rename = "MatterTrigger"))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ItemTrigger {
    Cron {
        job: CronJobId,
    },
    /// monitor 由「挂它的会话 + 句柄」识别（`docs/monitor.md` §5：句柄 `#id` 只在挂它的会话里
    /// 找得到）。`monitor` 存去掉 `#` 的那串。
    Monitor {
        session: SessionId,
        monitor: String,
    },
    /// 一次性 automation（定时唤醒）：由「登记它的会话 + 句柄」识别，同 monitor。`wake` 存去掉 `#` 的短号。
    Wake {
        session: SessionId,
        wake: String,
    },
    /// 一个 worker：`handle` 是 `komo worker start` 回执里的短号（去掉 `#`）。
    Task {
        handle: String,
    },
}

/// monitor 句柄的长度上限：实际是个短号，宽一点只为不误伤。
const MAX_MONITOR_ID_CHARS: usize = 64;

impl ItemTrigger {
    pub fn cron(job: CronJobId) -> Self {
        ItemTrigger::Cron { job }
    }

    /// 解析 `SESSION_ID:MONITOR_ID`（`MONITOR_ID` 可带 `#`）。只查形状，不查它还在不在跑。
    pub fn parse_monitor(raw: &str) -> Result<Self, String> {
        let bad = || format!("monitor 要写成 SESSION_ID:MONITOR_ID，收到：{}", raw.trim());
        let (session, monitor) = raw.trim().split_once(':').ok_or_else(bad)?;
        let trigger = ItemTrigger::Monitor {
            session: SessionId::from_raw(session.trim()),
            monitor: monitor.trim().trim_start_matches('#').to_string(),
        };
        trigger.check_shape().map(|()| trigger)
    }

    /// 形状合格：id 非空、只含字母数字与 `-` `_`。Cron 的存在性由调用方对着 cron 仓储查。
    pub fn check_shape(&self) -> Result<(), String> {
        fn id_like(what: &str, raw: &str, max: usize) -> Result<(), String> {
            let ok = !raw.is_empty()
                && raw.chars().count() <= max
                && raw
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
            if ok {
                Ok(())
            } else {
                Err(format!("{what}不合格：{raw:?}"))
            }
        }
        match self {
            ItemTrigger::Cron { job } => id_like("Cron Job ID", job.as_str(), 64),
            ItemTrigger::Monitor { session, monitor } => {
                id_like("会话 ID", session.as_str(), 64)?;
                id_like("monitor ID", monitor, MAX_MONITOR_ID_CHARS)
            }
            ItemTrigger::Wake { session, wake } => {
                id_like("会话 ID", session.as_str(), 64)?;
                id_like("automation 句柄", wake, MAX_MONITOR_ID_CHARS)
            }
            ItemTrigger::Task { handle } => id_like("worker 句柄", handle, MAX_MONITOR_ID_CHARS),
        }
    }
}

impl fmt::Display for ItemTrigger {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ItemTrigger::Cron { job } => write!(f, "cron {job}"),
            ItemTrigger::Monitor { session, monitor } => {
                write!(f, "monitor {session}:#{monitor}")
            }
            ItemTrigger::Wake { wake, .. } => write!(f, "automation #{wake}"),
            ItemTrigger::Task { handle } => write!(f, "worker #{handle}"),
        }
    }
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

/// 事项历史里的一条：建出来、换状态（`matters` 之外另一张只追加的表，`ItemRepo::put` 同一次写入里记）。
/// 只记状态这一维：标题、下一步之类的改动不进历史（它们的现值就在事项上）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(rename = "MatterEvent"))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct ItemEvent {
    pub kind: ItemEventKind,
    #[cfg_attr(feature = "ts", ts(type = "string"))]
    pub at: Timestamp,
    /// 换状态前的状态；`created` 没有。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<ItemState>,
    pub to: ItemState,
    /// 谁做的：这次写入新带的证据所在的会话（Agent 在某段会话里改的）；网页上操作、或没带证据的没有。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionId>,
    /// 读时补上：`session` 归哪个 bot（bot id）。存储里不写。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot: Option<String>,
    /// 读时由事项本身推出来的（加历史表之前的存量：建出时刻、结案时刻），不是当时记下的。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>"))]
    pub derived: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(rename = "MatterEventKind"))]
#[serde(rename_all = "snake_case")]
pub enum ItemEventKind {
    Created,
    State,
}

impl ItemEventKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ItemEventKind::Created => "created",
            ItemEventKind::State => "state",
        }
    }
}

impl FromStr for ItemEventKind {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "created" => Ok(ItemEventKind::Created),
            "state" => Ok(ItemEventKind::State),
            other => Err(format!("未知的事项历史种类 {other}")),
        }
    }
}

/// 一个目标或领域（§3）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(rename = "Matter"))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct Item {
    pub id: ItemId,
    /// 短号（网页的 `#29`）：全部事项一个序列，按创建先后递增，从 1 起；存量在 Gateway 启动时按创建时刻回填。
    /// 事项属于用户、不分 bot（§2），所以不按 bot 各编一套。`0` = 还没分配（刚构造、还没进库）。
    /// 只由 `ItemRepo::put` 新建时写，之后不变；不进注入行、不升版。
    #[serde(default, skip_serializing_if = "is_zero")]
    #[cfg_attr(feature = "ts", ts(as = "Option<u32>"))]
    pub number: u32,
    /// 任何会进注入行的字段变了都升一版（注入按 `id@revision` 去重与失效，P1b）。
    pub revision: u32,
    pub kind: ItemKind,
    pub title: String,
    pub state: ItemState,
    /// 只给 goal：下一步。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next: Option<String>,
    /// 只给 goal：在等谁、等什么；`waiting` 时必有，离开 `waiting` 时清空。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting_for: Option<String>,
    /// 只给 goal：截止日期。
    #[serde(
        default,
        with = "iso_date::option",
        skip_serializing_if = "Option::is_none"
    )]
    #[cfg_attr(feature = "ts", ts(type = "string"))]
    pub due: Option<Date>,
    /// 只给 area：要维持的标准。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub standard: Option<String>,
    /// 只给 goal：完成标准——怎样算做完（`docs/lean.md` §7.2）。`item add` 必填；加这一列之前建的目标没有。
    /// 进注入行，变了升版。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub done_means: Option<String>,
    /// 说明：这件事是什么、到点（定时）要做什么的底稿。目标与领域都能写；不进注入行。
    /// 定时配置不在这里：它是目标上的另一块（`CronJob`，id 同目标 id），改它不升版（见 `CronRepo`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// 改承诺的那几次操作的用户原话证据，追加不改（§4「谁能改什么」）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<Evidence>>"))]
    pub evidence: Vec<Evidence>,
    /// 挂着的触发器（§8），按挂上的先后；变了升版。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<ItemTrigger>>"))]
    pub triggers: Vec<ItemTrigger>,
    /// 本次 `wait` 实际等待的唤醒源；离开 `waiting` 或被 `unlink` 摘掉时清空。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting_wake: Option<ItemTrigger>,
    #[cfg_attr(feature = "ts", ts(type = "string"))]
    pub created_at: Timestamp,
    #[cfg_attr(feature = "ts", ts(type = "string"))]
    pub updated_at: Timestamp,
    /// 进 `done` / `dropped` / `retired` 时写，重开时清空。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(type = "string"))]
    pub closed_at: Option<Timestamp>,
    /// 负责人（`docs/redesign-bots.md` §4）：某个 bot 的 id；`None` = 用户（存量事项全部是用户）。
    /// 不进注入行、改它不升版（同绑定的支线），只由 `ItemRepo::set_assignee` 写。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assignee: Option<String>,
}

impl Item {
    /// 超期（§3）：未结案的 goal、`due` 早于 `today`（Gateway 本地时区的今天）。
    pub fn is_overdue(&self, today: Date) -> bool {
        self.kind == ItemKind::Goal
            && !self.state.is_closed()
            && self.due.is_some_and(|due| due < today)
    }
}

/// 召回块里展示着某个事项的哪一版（`id@revision`，`docs/goals.md` §5）。与记忆的
/// [`MemoryUse`](super::turn::MemoryUse) 分开存：两种 id 不会撞，但去重与失效各查各的仓储。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemUse {
    // 线上与存盘的键不动：代码里叫 `item`，序列化仍是 `matter`。
    #[serde(rename = "matter")]
    pub item: ItemId,
    pub revision: u32,
}

impl Item {
    /// 这一版此刻该不该进召回块（§5）：goal 的 `active` / `waiting`，area 的 `active`。
    pub fn is_injectable(&self) -> bool {
        match self.kind {
            ItemKind::Goal => matches!(self.state, ItemState::Active | ItemState::Waiting),
            ItemKind::Area => self.state == ItemState::Active,
        }
    }

    pub fn as_use(&self) -> ItemUse {
        ItemUse {
            item: self.id.clone(),
            revision: self.revision,
        }
    }
}

/// 新建一个事项要的东西。文字已由调用方规整（去空白、查长度与凭证）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewItem {
    pub kind: ItemKind,
    pub title: String,
    pub next: Option<String>,
    pub due: Option<Date>,
    pub standard: Option<String>,
    /// 只给 goal。
    pub done_means: Option<String>,
}

impl NewItem {
    /// 造出 `active`、revision 1 的那一条。种类不对的字段（领域带截止日期、目标带标准）报错。
    pub fn build(self, id: ItemId, now: Timestamp) -> Result<Item, ItemError> {
        match self.kind {
            ItemKind::Goal if self.standard.is_some() => {
                return Err(ItemError::Invalid("标准只给领域；目标用下一步".into()));
            }
            ItemKind::Area if self.next.is_some() => {
                return Err(ItemError::Invalid("下一步只给目标；领域用标准".into()));
            }
            ItemKind::Area if self.due.is_some() => {
                return Err(ItemError::Invalid("截止日期只给目标：领域没有终点".into()));
            }
            ItemKind::Area if self.done_means.is_some() => {
                return Err(ItemError::Invalid("完成标准只给目标：领域用标准".into()));
            }
            _ => {}
        }
        Ok(Item {
            id,
            number: 0,
            revision: 1,
            kind: self.kind,
            title: self.title,
            state: ItemState::Active,
            next: self.next,
            waiting_for: None,
            due: self.due,
            standard: self.standard,
            done_means: self.done_means,
            description: None,
            evidence: Vec::new(),
            triggers: Vec::new(),
            waiting_wake: None,
            created_at: now,
            updated_at: now,
            closed_at: None,
            assignee: None,
        })
    }
}

/// `POST /v1/matters/{id}/{action}` 的 action：§4 那张表的动词。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemVerb {
    Next,
    Wait,
    Resume,
    Park,
    Done,
    Drop,
    Retire,
    Reopen,
    Edit,
    /// 挂触发器（§8）：推进类，不要用户原话。
    Link,
    Unlink,
    /// 设置或修改定时（给出的字段才改）。**不走状态机**：定时是目标上的另一块，不升版。
    Schedule,
    /// 去掉定时；历史触发记录保留。
    Unschedule,
    /// 立刻触发一次定时（不冒充计划触发）。
    Run,
}

impl ItemVerb {
    pub const ALL: [ItemVerb; 14] = [
        ItemVerb::Next,
        ItemVerb::Wait,
        ItemVerb::Resume,
        ItemVerb::Park,
        ItemVerb::Done,
        ItemVerb::Drop,
        ItemVerb::Retire,
        ItemVerb::Reopen,
        ItemVerb::Edit,
        ItemVerb::Link,
        ItemVerb::Unlink,
        ItemVerb::Schedule,
        ItemVerb::Unschedule,
        ItemVerb::Run,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            ItemVerb::Next => "next",
            ItemVerb::Wait => "wait",
            ItemVerb::Resume => "resume",
            ItemVerb::Park => "park",
            ItemVerb::Done => "done",
            ItemVerb::Drop => "drop",
            ItemVerb::Retire => "retire",
            ItemVerb::Reopen => "reopen",
            ItemVerb::Edit => "edit",
            ItemVerb::Link => "link",
            ItemVerb::Unlink => "unlink",
            ItemVerb::Schedule => "schedule",
            ItemVerb::Unschedule => "unschedule",
            ItemVerb::Run => "run",
        }
    }

    /// 改的是"用户要做 / 要管什么"（§4「谁能改什么」）：在 Run 里要有用户原话作证据。
    /// next / wait / resume / link / unlink 是推进的进度，Agent 自己的工作，不要求原话。
    /// done 也不在其中：完成标准是 add 时用户用原话定的，达到标准后结案是推进；没有用户原话时
    /// 要带一句核对说明（`--checked`），见 `komo_items::ItemManager::done_evidence`。
    pub fn is_commitment(self) -> bool {
        !matches!(
            self,
            ItemVerb::Next
                | ItemVerb::Wait
                | ItemVerb::Resume
                | ItemVerb::Done
                | ItemVerb::Link
                | ItemVerb::Unlink
                | ItemVerb::Run
        )
    }

    /// 定时三个动词：不经 [`transition`]，由 Gateway 对着定时仓储做。
    pub fn is_schedule(self) -> bool {
        matches!(
            self,
            ItemVerb::Schedule | ItemVerb::Unschedule | ItemVerb::Run
        )
    }
}

impl fmt::Display for ItemVerb {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ItemVerb {
    type Err = String;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        ItemVerb::ALL
            .into_iter()
            .find(|verb| verb.as_str() == raw.trim())
            .ok_or_else(|| {
                format!(
                    "不认识的操作 `{}`：支持 {}",
                    raw.trim(),
                    ItemVerb::ALL.map(ItemVerb::as_str).join(" / ")
                )
            })
    }
}

/// 一次改动，字段已规整。`None` 在可空字段上是"不改"，`Some(None)` 是"清空"。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ItemChange {
    /// 改下一步；`None` = 清空。
    Next(Option<String>),
    /// 转 `waiting`（或改等的东西）；`wake` 是要等的那个唤醒，挂进触发器（有没有效由调用方先核对）。
    Wait {
        waiting_for: String,
        wake: Option<ItemTrigger>,
    },
    /// 回 `active`，顺带可改下一步。
    Resume {
        next: Option<String>,
    },
    Park,
    Done,
    Drop,
    Retire,
    Reopen,
    Edit {
        title: Option<String>,
        due: Option<Option<Date>>,
        standard: Option<Option<String>>,
        done_means: Option<String>,
        description: Option<Option<String>>,
    },
    /// 挂一个触发器；已挂着的是空操作。
    Link(ItemTrigger),
    /// 摘一个；没挂着的报错。
    Unlink(ItemTrigger),
}

impl ItemChange {
    pub fn verb(&self) -> ItemVerb {
        match self {
            ItemChange::Next(_) => ItemVerb::Next,
            ItemChange::Wait { .. } => ItemVerb::Wait,
            ItemChange::Resume { .. } => ItemVerb::Resume,
            ItemChange::Park => ItemVerb::Park,
            ItemChange::Done => ItemVerb::Done,
            ItemChange::Drop => ItemVerb::Drop,
            ItemChange::Retire => ItemVerb::Retire,
            ItemChange::Reopen => ItemVerb::Reopen,
            ItemChange::Edit { .. } => ItemVerb::Edit,
            ItemChange::Link(_) => ItemVerb::Link,
            ItemChange::Unlink(_) => ItemVerb::Unlink,
        }
    }
}

/// 状态机拒绝的改动。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ItemError {
    #[error("{kind_label} {id} 没有 {verb} 这个操作（{verb} 只给{other}）")]
    WrongKind {
        id: ItemId,
        kind_label: &'static str,
        verb: ItemVerb,
        other: &'static str,
    },
    #[error("{kind_label} {id} 现在是 {state}，不能 {verb}（允许的起点：{allowed}）")]
    NotAllowed {
        id: ItemId,
        kind_label: &'static str,
        state: ItemState,
        verb: ItemVerb,
        allowed: String,
    },
    #[error("{0}")]
    Invalid(String),
}

/// 一个动词在一种事项上：允许的起点，以及要去的状态（`None` = 不改状态）。
fn rule(kind: ItemKind, verb: ItemVerb) -> Option<(&'static [ItemState], Option<ItemState>)> {
    use ItemState::*;
    Some(match (kind, verb) {
        (ItemKind::Goal, ItemVerb::Next) => (&[Active, Waiting], None),
        (ItemKind::Goal, ItemVerb::Wait) => (&[Active, Waiting], Some(Waiting)),
        (ItemKind::Goal, ItemVerb::Resume) => (&[Waiting, Parked], Some(Active)),
        (ItemKind::Goal, ItemVerb::Park) => (&[Active, Waiting], Some(Parked)),
        (ItemKind::Goal, ItemVerb::Done) => (&[Active, Waiting, Parked], Some(Done)),
        (ItemKind::Goal, ItemVerb::Drop) => (&[Active, Waiting, Parked], Some(Dropped)),
        (ItemKind::Goal, ItemVerb::Reopen) => (&[Done, Dropped], Some(Active)),
        (ItemKind::Goal, ItemVerb::Edit) => (&[Active, Waiting, Parked], None),
        (ItemKind::Goal, ItemVerb::Link | ItemVerb::Unlink) => (&[Active, Waiting, Parked], None),
        (ItemKind::Area, ItemVerb::Edit) => (&[Active], None),
        (ItemKind::Area, ItemVerb::Link | ItemVerb::Unlink) => (&[Active], None),
        (ItemKind::Area, ItemVerb::Retire) => (&[Active], Some(Retired)),
        (ItemKind::Area, ItemVerb::Reopen) => (&[Retired], Some(Active)),
        _ => return None,
    })
}

/// 把一次改动施加到一个事项上（§4）。
///
/// - 种类不对的动词（对领域 `park`）、状态不允许的起点（对 `done` 的目标 `next`）报错，
///   错误里写着当前状态。
/// - 已经在目标状态上（对 `parked` 再 `park`）不算起点不对：状态这一半是空操作，其余字段照改。
/// - 什么都没变返回 `None`：不升版、不动 `updated_at`。
/// - link / unlink 改的是 `triggers`：已挂着的再 link 是空操作，没挂着的 unlink 报错；只许未结案的。
/// - 变了就升一版。离开 `waiting` 清空 `waiting_for`；进结案写 `closed_at`，重开清空。
pub fn transition(
    item: &Item,
    change: &ItemChange,
    now: Timestamp,
) -> Result<Option<Item>, ItemError> {
    let verb = change.verb();
    let Some((allowed, target)) = rule(item.kind, verb) else {
        let other = match item.kind {
            ItemKind::Goal => ItemKind::Area.label(),
            ItemKind::Area => ItemKind::Goal.label(),
        };
        return Err(ItemError::WrongKind {
            id: item.id.clone(),
            kind_label: item.kind.label(),
            verb,
            other,
        });
    };
    let already_there = target == Some(item.state);
    if !already_there && !allowed.contains(&item.state) {
        return Err(ItemError::NotAllowed {
            id: item.id.clone(),
            kind_label: item.kind.label(),
            state: item.state,
            verb,
            allowed: allowed
                .iter()
                .map(|state| state.as_str())
                .collect::<Vec<_>>()
                .join(" / "),
        });
    }

    let mut next = item.clone();
    if let Some(target) = target {
        next.state = target;
    }
    match change {
        ItemChange::Next(text) => next.next = text.clone(),
        ItemChange::Wait { waiting_for, wake } => {
            next.waiting_for = Some(waiting_for.clone());
            if let Some(wake) = wake {
                wake.check_shape().map_err(ItemError::Invalid)?;
                if !next.triggers.contains(wake) {
                    next.triggers.push(wake.clone());
                }
            }
            next.waiting_wake = wake.clone();
        }
        ItemChange::Resume { next: Some(text) } => next.next = Some(text.clone()),
        ItemChange::Edit {
            title,
            due,
            standard,
            done_means,
            description,
        } => {
            if title.is_none()
                && due.is_none()
                && standard.is_none()
                && done_means.is_none()
                && description.is_none()
            {
                return Err(ItemError::Invalid(
                    "edit 至少要改一样：标题、截止日期、标准、完成标准或说明".into(),
                ));
            }
            match item.kind {
                ItemKind::Goal if standard.is_some() => {
                    return Err(ItemError::Invalid("标准只给领域；目标用下一步".into()));
                }
                ItemKind::Area if done_means.is_some() => {
                    return Err(ItemError::Invalid("完成标准只给目标：领域用标准".into()));
                }
                ItemKind::Area if due.is_some() => {
                    return Err(ItemError::Invalid("截止日期只给目标：领域没有终点".into()));
                }
                _ => {}
            }
            if let Some(title) = title {
                next.title = title.clone();
            }
            if let Some(due) = due {
                next.due = *due;
            }
            if let Some(standard) = standard {
                next.standard = standard.clone();
            }
            if let Some(done_means) = done_means {
                next.done_means = Some(done_means.clone());
            }
            if let Some(description) = description {
                next.description = description.clone();
            }
        }
        ItemChange::Link(trigger) => {
            trigger.check_shape().map_err(ItemError::Invalid)?;
            if !next.triggers.contains(trigger) {
                next.triggers.push(trigger.clone());
            }
        }
        ItemChange::Unlink(trigger) => {
            let before = next.triggers.len();
            next.triggers.retain(|have| have != trigger);
            if next.triggers.len() == before {
                return Err(ItemError::Invalid(format!(
                    "{} {} 没挂着 {trigger}",
                    item.kind.label(),
                    item.id
                )));
            }
            if next.waiting_wake.as_ref() == Some(trigger) {
                next.waiting_wake = None;
            }
        }
        ItemChange::Resume { next: None }
        | ItemChange::Park
        | ItemChange::Done
        | ItemChange::Drop
        | ItemChange::Retire
        | ItemChange::Reopen => {}
    }

    if next.state != ItemState::Waiting {
        next.waiting_for = None;
        next.waiting_wake = None;
    }
    if !next.state.is_closed() {
        next.closed_at = None;
    } else if !item.state.is_closed() {
        next.closed_at = Some(now);
    }

    if next == *item {
        return Ok(None);
    }
    next.revision = item.revision + 1;
    next.updated_at = now;
    Ok(Some(next))
}

#[cfg(test)]
mod tests {
    use super::*;

    const T0: Timestamp = jiff::Timestamp::constant(1793260800, 0) /* 2026-10-29T08:00:00Z */;
    const T1: Timestamp = jiff::Timestamp::constant(1793264400, 0) /* 2026-10-29T09:00:00Z */;

    fn goal(state: ItemState) -> Item {
        let mut item = NewItem {
            kind: ItemKind::Goal,
            title: "这周把 owl 的发布观察做完".into(),
            next: Some("看 AB 组的 5xx".into()),
            due: Some(jiff::civil::date(2026, 11, 1)),
            standard: None,
            done_means: Some("线上 5xx < 0.1% 持续 1h".into()),
        }
        .build(ItemId::from_raw("g-1"), T0)
        .unwrap();
        item.state = state;
        if state == ItemState::Waiting {
            item.waiting_for = Some("SRE 审批".into());
        }
        if state.is_closed() {
            item.closed_at = Some(T0);
        }
        item
    }

    fn area(state: ItemState) -> Item {
        let mut item = NewItem {
            kind: ItemKind::Area,
            title: "告警值班轮换".into(),
            next: None,
            due: None,
            standard: Some("每周一前完成".into()),
            done_means: None,
        }
        .build(ItemId::from_raw("a-1"), T0)
        .unwrap();
        item.state = state;
        if state.is_closed() {
            item.closed_at = Some(T0);
        }
        item
    }

    fn cron(job: &str) -> ItemTrigger {
        ItemTrigger::cron(CronJobId::from_raw(job))
    }

    fn change_for(verb: ItemVerb) -> ItemChange {
        match verb {
            ItemVerb::Next => ItemChange::Next(Some("新的下一步".into())),
            ItemVerb::Wait => ItemChange::Wait {
                waiting_for: "等回复".into(),
                wake: None,
            },
            ItemVerb::Resume => ItemChange::Resume { next: None },
            ItemVerb::Park => ItemChange::Park,
            ItemVerb::Done => ItemChange::Done,
            ItemVerb::Drop => ItemChange::Drop,
            ItemVerb::Retire => ItemChange::Retire,
            ItemVerb::Reopen => ItemChange::Reopen,
            ItemVerb::Edit => ItemChange::Edit {
                title: Some("改过的标题".into()),
                due: None,
                standard: None,
                done_means: None,
                description: None,
            },
            ItemVerb::Link => ItemChange::Link(cron("job-1")),
            ItemVerb::Unlink => ItemChange::Unlink(cron("job-1")),
            ItemVerb::Schedule | ItemVerb::Unschedule | ItemVerb::Run => {
                unreachable!("定时三个动词不走状态机")
            }
        }
    }

    const GOAL_STATES: [ItemState; 5] = [
        ItemState::Active,
        ItemState::Waiting,
        ItemState::Parked,
        ItemState::Done,
        ItemState::Dropped,
    ];

    /// §4 那张表逐格：每个目标动词 × 每个目标状态，允许的走通、到对的状态，不允许的报错
    /// 并写出当前状态。已在目标状态上的是空操作。
    #[test]
    fn every_goal_transition_follows_the_table() {
        use ItemState::*;
        let table: &[(ItemVerb, &[ItemState], Option<ItemState>)] = &[
            (ItemVerb::Next, &[Active, Waiting], None),
            (ItemVerb::Wait, &[Active, Waiting], Some(Waiting)),
            (ItemVerb::Resume, &[Waiting, Parked], Some(Active)),
            (ItemVerb::Park, &[Active, Waiting], Some(Parked)),
            (ItemVerb::Done, &[Active, Waiting, Parked], Some(Done)),
            (ItemVerb::Drop, &[Active, Waiting, Parked], Some(Dropped)),
            (ItemVerb::Reopen, &[Done, Dropped], Some(Active)),
            (ItemVerb::Edit, &[Active, Waiting, Parked], None),
        ];
        for (verb, allowed, target) in table {
            for state in GOAL_STATES {
                let before = goal(state);
                let result = transition(&before, &change_for(*verb), T1);
                if *target == Some(state) {
                    // 已经在那儿：状态这一半是空操作（wait 例外：改了等的东西）。
                    let after = result.unwrap_or_else(|e| panic!("{verb} 于 {state}：{e}"));
                    if *verb == ItemVerb::Wait {
                        assert_eq!(after.unwrap().waiting_for.as_deref(), Some("等回复"));
                    } else {
                        assert_eq!(after, None, "{verb} 于 {state} 应是空操作");
                    }
                } else if allowed.contains(&state) {
                    let after = result
                        .unwrap_or_else(|e| panic!("{verb} 于 {state}：{e}"))
                        .unwrap_or_else(|| panic!("{verb} 于 {state} 应有改动"));
                    assert_eq!(after.state, target.unwrap_or(state), "{verb} 于 {state}");
                    assert_eq!(after.revision, 2);
                    assert_eq!(after.updated_at, T1);
                } else {
                    let error = result.expect_err(&format!("{verb} 于 {state} 应被拒"));
                    assert!(
                        matches!(error, ItemError::NotAllowed { state: s, .. } if s == state),
                        "{error}"
                    );
                    assert!(error.to_string().contains(state.as_str()), "{error}");
                }
            }
        }
    }

    #[test]
    fn every_area_transition_follows_the_table() {
        use ItemState::*;
        let edit = change_for(ItemVerb::Edit);
        assert_eq!(
            transition(&area(Active), &edit, T1).unwrap().unwrap().title,
            "改过的标题"
        );
        assert!(matches!(
            transition(&area(Retired), &edit, T1),
            Err(ItemError::NotAllowed { state: Retired, .. })
        ));
        let retired = transition(&area(Active), &ItemChange::Retire, T1)
            .unwrap()
            .unwrap();
        assert_eq!(retired.state, Retired);
        assert_eq!(retired.closed_at, Some(T1));
        assert_eq!(
            transition(&area(Retired), &ItemChange::Retire, T1),
            Ok(None)
        );
        let reopened = transition(&area(Retired), &ItemChange::Reopen, T1)
            .unwrap()
            .unwrap();
        assert_eq!(reopened.state, Active);
        assert_eq!(reopened.closed_at, None);
        assert_eq!(transition(&area(Active), &ItemChange::Reopen, T1), Ok(None));
    }

    /// 目标的动词不给领域，领域的不给目标。
    #[test]
    fn a_verb_of_the_other_kind_is_refused() {
        for verb in [
            ItemVerb::Next,
            ItemVerb::Wait,
            ItemVerb::Resume,
            ItemVerb::Park,
            ItemVerb::Done,
            ItemVerb::Drop,
        ] {
            assert!(matches!(
                transition(&area(ItemState::Active), &change_for(verb), T1),
                Err(ItemError::WrongKind { .. })
            ));
        }
        assert!(matches!(
            transition(&goal(ItemState::Active), &ItemChange::Retire, T1),
            Err(ItemError::WrongKind { .. })
        ));
    }

    /// 离开 waiting 清空 waiting_for；进结案写 closed_at，重开清空。
    #[test]
    fn leaving_waiting_clears_what_it_waited_for_and_closing_stamps_closed_at() {
        let waiting = goal(ItemState::Waiting);
        for change in [
            ItemChange::Resume { next: None },
            ItemChange::Park,
            ItemChange::Done,
            ItemChange::Drop,
        ] {
            let after = transition(&waiting, &change, T1).unwrap().unwrap();
            assert_eq!(after.waiting_for, None, "{:?}", change);
        }
        let done = transition(&waiting, &ItemChange::Done, T1)
            .unwrap()
            .unwrap();
        assert_eq!(done.closed_at, Some(T1));
        let reopened = transition(&done, &ItemChange::Reopen, T1).unwrap().unwrap();
        assert_eq!(reopened.closed_at, None);
        assert_eq!(reopened.state, ItemState::Active);
        // 结案后再结案同一种：空操作，closed_at 不被改写。
        assert_eq!(
            transition(&goal(ItemState::Done), &ItemChange::Done, T1),
            Ok(None)
        );
    }

    /// `Wait` 只把本次唤醒写入 `waiting_wake` 并保留历史 `triggers`；离场与 `Unlink` 同步清空。
    #[test]
    fn wait_sets_waiting_wake_without_dropping_history_and_leaving_or_unlinking_clears_it() {
        let old_cron = ItemTrigger::Cron {
            job: crate::types::ids::CronJobId::from_raw("job-1"),
        };
        let old_mon = ItemTrigger::Monitor {
            session: SessionId::from_raw("s1"),
            monitor: "m0".into(),
        };
        let new_wake = ItemTrigger::Monitor {
            session: SessionId::from_raw("s1"),
            monitor: "m1".into(),
        };
        let mut base = goal(ItemState::Active);
        base.triggers = vec![old_cron.clone(), old_mon.clone()];

        let waiting = transition(
            &base,
            &ItemChange::Wait {
                waiting_for: "等 CI".into(),
                wake: Some(new_wake.clone()),
            },
            T1,
        )
        .unwrap()
        .unwrap();
        assert_eq!(waiting.waiting_wake, Some(new_wake.clone()));
        assert_eq!(
            waiting.triggers,
            vec![old_cron.clone(), old_mon.clone(), new_wake.clone()]
        );

        // 摘掉历史触发器不动 `waiting_wake`；摘掉 `waiting_wake` 本身则清空它。
        let kept = transition(&waiting, &ItemChange::Unlink(old_mon), T1)
            .unwrap()
            .unwrap();
        assert_eq!(kept.waiting_wake, Some(new_wake.clone()));
        let cleared = transition(&kept, &ItemChange::Unlink(new_wake), T1)
            .unwrap()
            .unwrap();
        assert_eq!(cleared.waiting_wake, None);

        // 离开 Waiting 同样清空 `waiting_wake`。
        for change in [
            ItemChange::Resume { next: None },
            ItemChange::Park,
            ItemChange::Done,
            ItemChange::Drop,
        ] {
            let after = transition(&waiting, &change, T1).unwrap().unwrap();
            assert_eq!(after.waiting_wake, None, "{change:?}");
        }
        let closed = transition(&waiting, &ItemChange::Done, T1)
            .unwrap()
            .unwrap();
        let reopened = transition(&closed, &ItemChange::Reopen, T1)
            .unwrap()
            .unwrap();
        assert_eq!(reopened.waiting_wake, None);
    }

    /// resume 带 --next 时一并改下一步；在 active 上带 --next 只改下一步。
    #[test]
    fn resume_can_carry_a_new_next_step() {
        let after = transition(
            &goal(ItemState::Parked),
            &ItemChange::Resume {
                next: Some("约 SRE 过一遍".into()),
            },
            T1,
        )
        .unwrap()
        .unwrap();
        assert_eq!(after.state, ItemState::Active);
        assert_eq!(after.next.as_deref(), Some("约 SRE 过一遍"));
        let same = transition(
            &goal(ItemState::Active),
            &ItemChange::Resume {
                next: Some("看 AB 组的 5xx".into()),
            },
            T1,
        );
        assert_eq!(same, Ok(None), "下一步没变就什么都没变");
    }

    /// 什么都没变：不升版、不动 updated_at。
    #[test]
    fn an_unchanged_result_is_a_no_op() {
        let active = goal(ItemState::Active);
        assert_eq!(
            transition(
                &active,
                &ItemChange::Next(Some("看 AB 组的 5xx".into())),
                T1
            ),
            Ok(None)
        );
        assert_eq!(
            transition(&goal(ItemState::Parked), &ItemChange::Park, T1),
            Ok(None)
        );
        let cleared = transition(&active, &ItemChange::Next(None), T1)
            .unwrap()
            .unwrap();
        assert_eq!(cleared.next, None);
        assert_eq!(cleared.revision, 2);
    }

    /// 种类不对的字段：新建与 edit 都拒。edit 什么都不带也拒。
    #[test]
    fn kind_specific_fields_are_refused_on_the_wrong_kind() {
        let bad_area = NewItem {
            kind: ItemKind::Area,
            title: "家里的设备".into(),
            next: None,
            due: Some(jiff::civil::date(2026, 11, 1)),
            standard: None,
            done_means: None,
        };
        assert!(matches!(
            bad_area.build(ItemId::from_raw("a"), T0),
            Err(ItemError::Invalid(_))
        ));
        let bad_goal = NewItem {
            kind: ItemKind::Goal,
            title: "发布观察".into(),
            next: None,
            due: None,
            standard: Some("每周".into()),
            done_means: None,
        };
        assert!(bad_goal.build(ItemId::from_raw("g"), T0).is_err());
        assert!(matches!(
            transition(
                &area(ItemState::Active),
                &ItemChange::Edit {
                    title: None,
                    due: Some(None),
                    standard: None,
                    done_means: None,
                    description: None
                },
                T1
            ),
            Err(ItemError::Invalid(_))
        ));
        assert!(matches!(
            transition(
                &goal(ItemState::Active),
                &ItemChange::Edit {
                    title: None,
                    due: None,
                    standard: Some(Some("x".into())),
                    done_means: None,
                    description: None
                },
                T1
            ),
            Err(ItemError::Invalid(_))
        ));
        assert!(matches!(
            transition(
                &goal(ItemState::Active),
                &ItemChange::Edit {
                    title: None,
                    due: None,
                    standard: None,
                    done_means: None,
                    description: None
                },
                T1
            ),
            Err(ItemError::Invalid(_))
        ));
        // 清掉截止日期。
        let no_due = transition(
            &goal(ItemState::Active),
            &ItemChange::Edit {
                title: None,
                due: Some(None),
                standard: None,
                done_means: None,
                description: None,
            },
            T1,
        )
        .unwrap()
        .unwrap();
        assert_eq!(no_due.due, None);
    }

    /// 超期：未结案的目标、截止日期早于今天。当天不算；结案的、领域都不算。
    #[test]
    fn overdue_is_read_from_the_due_date_and_today() {
        let today = jiff::civil::date(2026, 11, 2);
        assert!(goal(ItemState::Active).is_overdue(today));
        assert!(goal(ItemState::Waiting).is_overdue(today));
        assert!(goal(ItemState::Parked).is_overdue(today));
        assert!(!goal(ItemState::Active).is_overdue(jiff::civil::date(2026, 11, 1)));
        assert!(!goal(ItemState::Done).is_overdue(today));
        assert!(!goal(ItemState::Dropped).is_overdue(today));
        let mut no_due = goal(ItemState::Active);
        no_due.due = None;
        assert!(!no_due.is_overdue(today));
        assert!(!area(ItemState::Active).is_overdue(today));
    }

    /// 截止日期在线上是 `YYYY-MM-DD`；整条往返不丢字段。
    /// 代码里的字段叫 `item`，线上与存盘的键仍是旧名 `matter`（`ItemUse`、召回块的 `Injection`）。
    #[test]
    fn the_wire_keys_keep_their_old_matter_names() {
        let used = ItemUse {
            item: ItemId::from_raw("i-1"),
            revision: 2,
        };
        assert_eq!(
            serde_json::to_value(&used).unwrap(),
            serde_json::json!({ "matter": "i-1", "revision": 2 })
        );
        let injection = crate::types::memory::Injection {
            item_uses: vec![used],
            ..Default::default()
        };
        let json = serde_json::to_value(&injection).unwrap();
        assert!(json.get("matter_uses").is_some(), "{json}");
        assert!(json.get("item_uses").is_none(), "{json}");
    }

    #[test]
    fn an_item_round_trips_through_json_with_an_iso_due_date() {
        let item = goal(ItemState::Waiting);
        let json = serde_json::to_value(&item).unwrap();
        assert_eq!(json["due"], "2026-11-01");
        assert_eq!(json["kind"], "goal");
        assert_eq!(json["state"], "waiting");
        let back: Item = serde_json::from_value(json).unwrap();
        assert_eq!(back, item);
        assert_eq!(
            parse_due(" 2026-11-01 "),
            Ok(jiff::civil::date(2026, 11, 1))
        );
        assert!(parse_due("11/01").is_err());
    }

    #[test]
    fn verbs_parse_and_split_into_commitment_and_progress() {
        for verb in ItemVerb::ALL {
            assert_eq!(verb.as_str().parse::<ItemVerb>(), Ok(verb));
        }
        let progress: Vec<ItemVerb> = ItemVerb::ALL
            .into_iter()
            .filter(|verb| !verb.is_commitment())
            .collect();
        assert_eq!(
            progress,
            vec![
                ItemVerb::Next,
                ItemVerb::Wait,
                ItemVerb::Resume,
                ItemVerb::Done,
                ItemVerb::Link,
                ItemVerb::Unlink,
                ItemVerb::Run
            ]
        );
        // 改用户要什么的那几个仍要原话；done 按完成标准结案，另有规矩（原话或核对说明）。
        for verb in [
            ItemVerb::Park,
            ItemVerb::Drop,
            ItemVerb::Retire,
            ItemVerb::Reopen,
            ItemVerb::Edit,
            ItemVerb::Schedule,
            ItemVerb::Unschedule,
        ] {
            assert!(verb.is_commitment(), "{verb}");
        }
        assert!("frobnicate".parse::<ItemVerb>().is_err());
    }

    /// 挂触发器：先挂的在前，重复挂是空操作（不升版），挂上与摘掉都升一版。
    #[test]
    fn linking_appends_in_order_and_a_repeat_is_a_no_op() {
        let monitor = ItemTrigger::parse_monitor("sess-1:#3f2a").unwrap();
        let first = transition(
            &goal(ItemState::Waiting),
            &ItemChange::Link(monitor.clone()),
            T1,
        )
        .unwrap()
        .unwrap();
        assert_eq!(first.triggers, vec![monitor.clone()]);
        assert_eq!(first.revision, 2);
        let second = transition(&first, &ItemChange::Link(cron("job-1")), T1)
            .unwrap()
            .unwrap();
        assert_eq!(second.triggers, vec![monitor.clone(), cron("job-1")]);
        assert_eq!(
            transition(&second, &ItemChange::Link(cron("job-1")), T1),
            Ok(None)
        );
        let after = transition(&second, &ItemChange::Unlink(monitor), T1)
            .unwrap()
            .unwrap();
        assert_eq!(after.triggers, vec![cron("job-1")]);
        assert_eq!(after.revision, 4);
    }

    #[test]
    fn unlinking_a_trigger_that_is_not_linked_is_an_error() {
        let error = transition(
            &goal(ItemState::Active),
            &ItemChange::Unlink(cron("job-9")),
            T1,
        )
        .expect_err("没挂着的不能摘");
        assert!(matches!(error, ItemError::Invalid(_)), "{error}");
        assert!(error.to_string().contains("job-9"), "{error}");
    }

    /// 结案的事项不再挂、不再摘（已挂着的留着提醒，不自动删）；重开后可以。
    #[test]
    fn a_closed_item_refuses_link_and_unlink_but_keeps_what_was_linked() {
        let mut done = goal(ItemState::Done);
        done.triggers.push(cron("job-1"));
        for change in [
            ItemChange::Link(cron("job-2")),
            ItemChange::Unlink(cron("job-1")),
        ] {
            assert!(matches!(
                transition(&done, &change, T1),
                Err(ItemError::NotAllowed {
                    state: ItemState::Done,
                    ..
                })
            ));
        }
        let mut retired = area(ItemState::Retired);
        retired.triggers.push(cron("job-1"));
        assert!(matches!(
            transition(&retired, &ItemChange::Link(cron("job-2")), T1),
            Err(ItemError::NotAllowed { .. })
        ));
        let reopened = transition(&done, &ItemChange::Reopen, T1).unwrap().unwrap();
        assert_eq!(reopened.triggers, vec![cron("job-1")]);
        // 领域在管时也能挂。
        let linked = transition(
            &area(ItemState::Active),
            &ItemChange::Link(cron("job-1")),
            T1,
        )
        .unwrap()
        .unwrap();
        assert_eq!(linked.triggers, vec![cron("job-1")]);
    }

    #[test]
    fn a_monitor_reference_is_parsed_and_checked_for_shape() {
        assert_eq!(
            ItemTrigger::parse_monitor(" sess-1:3f2a ").unwrap(),
            ItemTrigger::parse_monitor("sess-1:#3f2a").unwrap()
        );
        for bad in ["", "sess-1", "sess-1:", ":3f2a", "sess-1:3f 2a", "sess-1:#"] {
            assert!(ItemTrigger::parse_monitor(bad).is_err(), "{bad:?}");
        }
        assert_eq!(
            ItemTrigger::parse_monitor("sess-1:#3f2a")
                .unwrap()
                .to_string(),
            "monitor sess-1:#3f2a"
        );
    }

    #[test]
    fn triggers_round_trip_through_json_and_an_old_row_without_them_reads_empty() {
        let mut item = goal(ItemState::Active);
        assert!(
            serde_json::to_value(&item)
                .unwrap()
                .get("triggers")
                .is_none()
        );
        item.triggers = vec![cron("job-1"), ItemTrigger::parse_monitor("s:1a").unwrap()];
        let json = serde_json::to_value(&item).unwrap();
        assert_eq!(json["triggers"][0]["kind"], "cron");
        assert_eq!(json["triggers"][1]["monitor"], "1a");
        let back: Item = serde_json::from_value(json).unwrap();
        assert_eq!(back, item);
    }
}

/// 不变量（docs/invariants.md「事项」）：随机操作序列对 [`transition`] 施加，每一步之后检查
/// 种类与状态相容、`waiting_for` 只在 `waiting` 上、`closed_at` 与结案同进退、触发器不重、
/// 结案后只能重开、revision 每次变更恰好 +1、什么都没变不升版。
#[cfg(test)]
mod props {
    use proptest::prelude::*;

    use super::*;

    fn trigger() -> impl Strategy<Value = ItemTrigger> {
        prop_oneof![
            (0u8..3).prop_map(|n| ItemTrigger::cron(CronJobId::from_raw(format!("job-{n}")))),
            (0u8..3).prop_map(|n| ItemTrigger::Task {
                handle: format!("h{n}")
            }),
            Just(ItemTrigger::Task {
                handle: "bad handle".into()
            }),
            (0u8..2).prop_map(|n| ItemTrigger::Wake {
                session: SessionId::from_raw("s-1"),
                wake: format!("w{n}"),
            }),
        ]
    }

    fn text() -> impl Strategy<Value = String> {
        prop_oneof![Just("a".to_string()), Just("b".to_string())]
    }

    fn change() -> impl Strategy<Value = ItemChange> {
        prop_oneof![
            proptest::option::of(text()).prop_map(ItemChange::Next),
            (text(), proptest::option::of(trigger()))
                .prop_map(|(waiting_for, wake)| ItemChange::Wait { waiting_for, wake }),
            proptest::option::of(text()).prop_map(|next| ItemChange::Resume { next }),
            Just(ItemChange::Park),
            Just(ItemChange::Done),
            Just(ItemChange::Drop),
            Just(ItemChange::Retire),
            Just(ItemChange::Reopen),
            (
                proptest::option::of(text()),
                proptest::option::of(proptest::option::of(Just(jiff::civil::date(2026, 12, 1)))),
                proptest::option::of(proptest::option::of(text())),
                proptest::option::of(text()),
                proptest::option::of(proptest::option::of(text())),
            )
                .prop_map(|(title, due, standard, done_means, description)| {
                    ItemChange::Edit {
                        title,
                        due,
                        standard,
                        done_means,
                        description,
                    }
                }),
            trigger().prop_map(ItemChange::Link),
            trigger().prop_map(ItemChange::Unlink),
        ]
    }

    fn check(item: &Item) {
        match item.kind {
            ItemKind::Goal => {
                assert_ne!(item.state, ItemState::Retired, "{item:?}");
                assert!(item.standard.is_none(), "目标不带标准：{item:?}");
            }
            ItemKind::Area => {
                assert!(
                    matches!(item.state, ItemState::Active | ItemState::Retired),
                    "{item:?}"
                );
                assert!(
                    item.due.is_none() && item.next.is_none() && item.done_means.is_none(),
                    "领域不带目标的字段：{item:?}"
                );
            }
        }
        assert_eq!(
            item.state == ItemState::Waiting,
            item.waiting_for.is_some(),
            "waiting_for 只在 waiting 上：{item:?}"
        );
        assert_eq!(
            item.state.is_closed(),
            item.closed_at.is_some(),
            "closed_at 与结案同进退：{item:?}"
        );
        let unique: std::collections::BTreeSet<String> =
            item.triggers.iter().map(ToString::to_string).collect();
        assert_eq!(unique.len(), item.triggers.len(), "触发器不重：{item:?}");
        for trigger in &item.triggers {
            assert!(
                trigger.check_shape().is_ok(),
                "挂上的触发器形状合格：{trigger:?}"
            );
        }
    }

    fn new_item(area: bool) -> NewItem {
        if area {
            NewItem {
                kind: ItemKind::Area,
                title: "t".into(),
                next: None,
                due: None,
                standard: Some("s".into()),
                done_means: None,
            }
        } else {
            NewItem {
                kind: ItemKind::Goal,
                title: "t".into(),
                next: Some("n".into()),
                due: None,
                standard: None,
                done_means: Some("d".into()),
            }
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(2000))]

        #[test]
        fn random_change_sequences_keep_every_item_invariant(
            area in any::<bool>(),
            changes in proptest::collection::vec(change(), 0..24),
        ) {
            let t0 = Timestamp::constant(1793260800, 0);
            let mut item = new_item(area).build(ItemId::from_raw("g-1"), t0).unwrap();
            check(&item);
            for (step, change) in changes.iter().enumerate() {
                let now = t0 + jiff::SignedDuration::from_secs(60 * (step as i64 + 1));
                let was_closed = item.state.is_closed();
                if let Ok(Some(next)) = transition(&item, change, now) {
                    prop_assert_ne!(&next, &item);
                    prop_assert_eq!(next.revision, item.revision + 1);
                    prop_assert_eq!(next.updated_at, now);
                    prop_assert_eq!(&next.id, &item.id);
                    prop_assert_eq!(next.kind, item.kind);
                    prop_assert_eq!(next.created_at, item.created_at);
                    prop_assert_eq!(&next.evidence, &item.evidence);
                    if was_closed {
                        prop_assert!(
                            matches!(change, ItemChange::Reopen),
                            "结案后只能重开：{:?}",
                            change
                        );
                    }
                    if was_closed == next.state.is_closed() {
                        prop_assert_eq!(next.closed_at, item.closed_at, "没跨结案线 closed_at 不动");
                    }
                    check(&next);
                    item = next;
                }
            }
        }
    }
}
