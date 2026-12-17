//! Item（`docs/slim.md` §6）：值类型与状态机。
//!
//! 模型只需要知道「有什么事要追踪、做到哪了」：标题、说明、完成标准、状态、负责人、评论（存在运行时的
//! 文档里）与关联资源（worker、url、文件）。定时叫醒是 Automation 的事（`automations.item_id`），不在这里。
//!
//! ```text
//! planned ⇄ in_progress ⇄ waiting          needs_you：`ask` 自动进入，用户答复回 in_progress
//!      ↘         ↓          ↙
//!          done / canceled  ──（set --status）→ 重开
//! ```
//!
//! 状态怎么走、哪些字段随之改、什么时候升版，全在 [`transition`] 这一个纯函数里，仓储与 Gateway
//! 只负责读写与证据。

use std::fmt;
use std::str::FromStr;

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use super::ids::{ItemId, SessionId};
use super::memory::Evidence;

/// 标题的上限（字符数，§3）：一句能独立看懂的话。
pub const MAX_TITLE_CHARS: usize = 80;

/// Item 的状态（`docs/slim.md` §6.1）。派出 worker 不等于 waiting：worker 在跑时仍是 `in_progress`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(rename = "MatterStatus"))]
#[serde(rename_all = "snake_case")]
pub enum ItemStatus {
    /// 计划做，还没开始。
    Planned,
    InProgress,
    /// 等外部条件（CI、部署、别人回复）；进入时要带一句说明，记成一条评论。
    Waiting,
    /// 等用户决定：`ask` 提问时自动进入，用户答复后回到 `in_progress`。
    NeedsYou,
    Done,
    Canceled,
}

impl ItemStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            ItemStatus::Planned => "planned",
            ItemStatus::InProgress => "in_progress",
            ItemStatus::Waiting => "waiting",
            ItemStatus::NeedsYou => "needs_you",
            ItemStatus::Done => "done",
            ItemStatus::Canceled => "canceled",
        }
    }

    /// 结案了：`done` / `canceled`。
    pub fn is_closed(self) -> bool {
        matches!(self, ItemStatus::Done | ItemStatus::Canceled)
    }
}

impl fmt::Display for ItemStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ItemStatus {
    type Err = String;

    /// 同时认新旧值（存量行里是旧值）：`active → in_progress`、`parked → planned`、
    /// `dropped` / `retired → canceled`。序列化只出新值。
    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        match raw.trim() {
            "planned" | "parked" => Ok(ItemStatus::Planned),
            "in_progress" | "in-progress" | "active" => Ok(ItemStatus::InProgress),
            "waiting" => Ok(ItemStatus::Waiting),
            "needs_you" | "needs-you" => Ok(ItemStatus::NeedsYou),
            "done" => Ok(ItemStatus::Done),
            "canceled" | "cancelled" | "dropped" | "retired" => Ok(ItemStatus::Canceled),
            other => Err(format!(
                "不认识的事项状态：{other}（planned / in_progress / waiting / needs_you / done / canceled）"
            )),
        }
    }
}

/// Item 的关联资源（`docs/slim.md` §6.1 的 `links`）：worker、网址、文件。只是引用，生命周期不归 Item 管。
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(rename = "MatterLink"))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ItemLink {
    /// 一个 worker：`handle` 是 `komo worker start` 回执里的短号（去掉 `#`）。
    Worker {
        handle: String,
    },
    Url {
        url: String,
    },
    File {
        path: String,
    },
}

/// 句柄 / 网址 / 路径的长度上限：宽一点只为不误伤。
const MAX_LINK_CHARS: usize = 1000;

impl ItemLink {
    /// 形状合格：非空、一行、不超长；worker 句柄只含字母数字与 `-` `_`。是否存在由调用方核对。
    pub fn check_shape(&self) -> Result<(), String> {
        let (what, raw) = match self {
            ItemLink::Worker { handle } => ("worker 句柄", handle),
            ItemLink::Url { url } => ("网址", url),
            ItemLink::File { path } => ("文件路径", path),
        };
        if raw.trim().is_empty()
            || raw.contains(['\n', '\r'])
            || raw.chars().count() > MAX_LINK_CHARS
        {
            return Err(format!("{what}不合格：{raw:?}"));
        }
        if let ItemLink::Worker { handle } = self
            && !handle
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            return Err(format!("{what}不合格：{handle:?}"));
        }
        Ok(())
    }
}

impl fmt::Display for ItemLink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ItemLink::Worker { handle } => write!(f, "worker #{handle}"),
            ItemLink::Url { url } => write!(f, "{url}"),
            ItemLink::File { path } => write!(f, "文件 {path}"),
        }
    }
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

/// 事项历史里的一条：建出来、换状态（`matters` 之外另一张只追加的表，`ItemRepo::put` 同一次写入里记）。
/// 只记状态这一维：标题、说明之类的改动不进历史（它们的现值就在事项上）。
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
    pub from: Option<ItemStatus>,
    pub to: ItemStatus,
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

/// 一个 Item。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(rename = "Matter"))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct Item {
    pub id: ItemId,
    /// 短号（网页的 `#29`）：全部事项一个序列，按创建先后递增，从 1 起；存量在 Gateway 启动时按创建时刻回填。
    /// 事项属于用户、不分 bot，所以不按 bot 各编一套。`0` = 还没分配（刚构造、还没进库）。
    /// 只由 `ItemRepo::put` 新建时写，之后不变；不进注入行、不升版。
    #[serde(default, skip_serializing_if = "is_zero")]
    #[cfg_attr(feature = "ts", ts(as = "Option<u32>"))]
    pub number: u32,
    /// 任何会进注入行的字段（标题、状态、完成标准）变了都升一版（注入按 `id@revision` 去重与失效）。
    pub revision: u32,
    pub title: String,
    pub status: ItemStatus,
    /// 完成标准——怎样算做完（可选）。进注入行，变了升版。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub done_means: Option<String>,
    /// 说明：这件事是什么。不进注入行。存量里的下一步 / 等待 / 截止 / 标准在读取时折进这里。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// 改承诺的那几次操作的用户原话证据，追加不改（「谁能改什么」）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<Evidence>>"))]
    pub evidence: Vec<Evidence>,
    /// 关联资源，按挂上的先后。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<ItemLink>>"))]
    pub links: Vec<ItemLink>,
    #[cfg_attr(feature = "ts", ts(type = "string"))]
    pub created_at: Timestamp,
    #[cfg_attr(feature = "ts", ts(type = "string"))]
    pub updated_at: Timestamp,
    /// 进 `done` / `canceled` 时写，重开时清空。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(type = "string"))]
    pub closed_at: Option<Timestamp>,
    /// 负责人：某个 bot 的 id；`None` = 用户。不进注入行、改它不升版，只由 `ItemRepo::set_assignee` 写。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assignee: Option<String>,
}

/// 召回块里展示着某个事项的哪一版（`id@revision`）。与记忆的
/// [`MemoryUse`](super::turn::MemoryUse) 分开存：两种 id 不会撞，但去重与失效各查各的仓储。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemUse {
    // 线上与存盘的键不动：代码里叫 `item`，序列化仍是 `matter`。
    #[serde(rename = "matter")]
    pub item: ItemId,
    pub revision: u32,
}

impl Item {
    /// 这一版此刻该不该进召回块：没结案的都进。
    pub fn is_injectable(&self) -> bool {
        !self.status.is_closed()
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
    pub title: String,
    pub done_means: Option<String>,
    pub description: Option<String>,
    /// 起始状态：`planned` / `in_progress` / `waiting`。
    pub status: ItemStatus,
    pub assignee: Option<String>,
}

impl NewItem {
    /// 造出 revision 1 的那一条。起始状态不能是结案或 `needs_you`（提问才进）。
    pub fn build(self, id: ItemId, now: Timestamp) -> Result<Item, ItemError> {
        if matches!(
            self.status,
            ItemStatus::NeedsYou | ItemStatus::Done | ItemStatus::Canceled
        ) {
            return Err(ItemError::Invalid(format!(
                "新建的 Item 不能直接是 {}：起点用 planned / in_progress / waiting",
                self.status
            )));
        }
        Ok(Item {
            id,
            number: 0,
            revision: 1,
            title: self.title,
            status: self.status,
            done_means: self.done_means,
            description: self.description,
            evidence: Vec::new(),
            links: Vec::new(),
            created_at: now,
            updated_at: now,
            closed_at: None,
            assignee: self.assignee,
        })
    }
}

/// `POST /v1/matters/{id}/{action}` 的 action：`komo item` 的动词。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemVerb {
    /// 改标题、说明、完成标准、状态（`item set`）；改已结案项的状态即重开。
    Set,
    Done,
    Cancel,
    /// 挂 / 摘关联资源（`item link [--remove]`）：推进类，不要用户原话。
    Link,
}

impl ItemVerb {
    pub const ALL: [ItemVerb; 4] = [
        ItemVerb::Set,
        ItemVerb::Done,
        ItemVerb::Cancel,
        ItemVerb::Link,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            ItemVerb::Set => "set",
            ItemVerb::Done => "done",
            ItemVerb::Cancel => "cancel",
            ItemVerb::Link => "link",
        }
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
    Set {
        title: Option<String>,
        description: Option<Option<String>>,
        done_means: Option<String>,
        status: Option<ItemStatus>,
    },
    Done,
    Cancel,
    /// 挂（`remove = false`；已挂着的是空操作）或摘（没挂着的报错）一个关联资源。
    Link {
        link: ItemLink,
        remove: bool,
    },
    /// 提问：进 `needs_you`（Gateway 在 `ask` 成功后调，不是模型能直接说的动词）。
    Asked,
    /// 用户答复：`needs_you` 回 `in_progress`；不在 `needs_you` 是空操作。
    Answered,
}

impl ItemChange {
    pub fn verb(&self) -> ItemVerb {
        match self {
            ItemChange::Set { .. } | ItemChange::Asked | ItemChange::Answered => ItemVerb::Set,
            ItemChange::Done => ItemVerb::Done,
            ItemChange::Cancel => ItemVerb::Cancel,
            ItemChange::Link { .. } => ItemVerb::Link,
        }
    }

    /// 改的是"用户要做什么"（`docs/slim.md` §6.2）：add、改完成标准、cancel。Agent 在 Run 里这样改要有这个
    /// Run 里的用户原话；改标题、说明、状态与 link 是推进，Agent 自己的工作；done 另有口径
    /// （`komo_items::ItemManager::done_evidence`）。
    pub fn is_commitment(&self) -> bool {
        match self {
            ItemChange::Cancel => true,
            ItemChange::Set { done_means, .. } => done_means.is_some(),
            _ => false,
        }
    }
}

/// 状态机拒绝的改动。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ItemError {
    #[error("Item {id} 现在是 {state}，不能 {verb}（允许的起点：{allowed}）")]
    NotAllowed {
        id: ItemId,
        state: ItemStatus,
        verb: ItemVerb,
        allowed: String,
    },
    #[error("{0}")]
    Invalid(String),
}

const OPEN: &str = "planned / in_progress / waiting / needs_you";

/// 把一次改动施加到一个事项上。
///
/// - 状态不允许的起点（对 `done` 的项 `cancel`、对结案项 `link`）报错，错误里写着当前状态。
/// - 已经在目标状态上（对 `done` 的项再 `done`）是空操作；什么都没变返回 `None`：不升版、不动 `updated_at`。
/// - `set` 的 `status` 不收 `done` / `canceled`（用 `done` / `cancel`）与 `needs_you`（提问才进）；
///   对已结案项给 `status` 就是重开。
/// - 变了就升一版。进结案写 `closed_at`，离开清空。
pub fn transition(
    item: &Item,
    change: &ItemChange,
    now: Timestamp,
) -> Result<Option<Item>, ItemError> {
    let verb = change.verb();
    let not_allowed = |allowed: &str| ItemError::NotAllowed {
        id: item.id.clone(),
        state: item.status,
        verb,
        allowed: allowed.to_owned(),
    };
    let mut next = item.clone();
    match change {
        ItemChange::Set {
            title,
            description,
            done_means,
            status,
        } => {
            if title.is_none() && description.is_none() && done_means.is_none() && status.is_none()
            {
                return Err(ItemError::Invalid(
                    "set 至少要改一样：标题、说明、完成标准或状态".into(),
                ));
            }
            match status {
                Some(ItemStatus::Done | ItemStatus::Canceled) => {
                    return Err(ItemError::Invalid(
                        "结案用 `item done` / `item cancel`，不是 set --status".into(),
                    ));
                }
                Some(ItemStatus::NeedsYou) => {
                    return Err(ItemError::Invalid(
                        "needs_you 不能手动设：向用户提问用 `item comment --ask`，提问时自动进入"
                            .into(),
                    ));
                }
                _ => {}
            }
            if item.status.is_closed() && status.is_none() {
                return Err(not_allowed(OPEN));
            }
            if let Some(title) = title {
                next.title = title.clone();
            }
            if let Some(description) = description {
                next.description = description.clone();
            }
            if let Some(done_means) = done_means {
                next.done_means = Some(done_means.clone());
            }
            if let Some(status) = status {
                next.status = *status;
            }
        }
        ItemChange::Done => match item.status {
            ItemStatus::Canceled => return Err(not_allowed(OPEN)),
            _ => next.status = ItemStatus::Done,
        },
        ItemChange::Cancel => match item.status {
            ItemStatus::Done => return Err(not_allowed(OPEN)),
            _ => next.status = ItemStatus::Canceled,
        },
        ItemChange::Link { link, remove } => {
            link.check_shape().map_err(ItemError::Invalid)?;
            if item.status.is_closed() {
                return Err(not_allowed(OPEN));
            }
            if *remove {
                let before = next.links.len();
                next.links.retain(|have| have != link);
                if next.links.len() == before {
                    return Err(ItemError::Invalid(format!(
                        "Item {} 没挂着 {link}",
                        item.id
                    )));
                }
            } else if !next.links.contains(link) {
                next.links.push(link.clone());
            }
        }
        ItemChange::Asked => {
            if item.status.is_closed() {
                return Err(not_allowed(OPEN));
            }
            next.status = ItemStatus::NeedsYou;
        }
        ItemChange::Answered => {
            if item.status == ItemStatus::NeedsYou {
                next.status = ItemStatus::InProgress;
            }
        }
    }

    if !next.status.is_closed() {
        next.closed_at = None;
    } else if !item.status.is_closed() {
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

    fn item(status: ItemStatus) -> Item {
        let mut item = NewItem {
            title: "这周把 owl 的发布观察做完".into(),
            done_means: Some("线上 5xx < 0.1% 持续 1h".into()),
            description: None,
            status: ItemStatus::InProgress,
            assignee: None,
        }
        .build(ItemId::from_raw("i-1"), T0)
        .unwrap();
        item.status = status;
        if status.is_closed() {
            item.closed_at = Some(T0);
        }
        item
    }

    fn set_status(status: ItemStatus) -> ItemChange {
        ItemChange::Set {
            title: None,
            description: None,
            done_means: None,
            status: Some(status),
        }
    }

    const OPEN_STATES: [ItemStatus; 4] = [
        ItemStatus::Planned,
        ItemStatus::InProgress,
        ItemStatus::Waiting,
        ItemStatus::NeedsYou,
    ];

    #[test]
    fn legacy_status_words_read_as_the_new_ones() {
        for (old, new) in [
            ("active", ItemStatus::InProgress),
            ("parked", ItemStatus::Planned),
            ("waiting", ItemStatus::Waiting),
            ("done", ItemStatus::Done),
            ("dropped", ItemStatus::Canceled),
            ("retired", ItemStatus::Canceled),
            ("needs_you", ItemStatus::NeedsYou),
        ] {
            assert_eq!(old.parse::<ItemStatus>(), Ok(new), "{old}");
        }
        assert!("nonsense".parse::<ItemStatus>().is_err());
        // 序列化只出新值。
        assert_eq!(
            serde_json::to_value(ItemStatus::InProgress).unwrap(),
            "in_progress"
        );
    }

    #[test]
    fn set_moves_between_open_states_and_bumps_the_revision() {
        for from in OPEN_STATES {
            for to in [
                ItemStatus::Planned,
                ItemStatus::InProgress,
                ItemStatus::Waiting,
            ] {
                let result = transition(&item(from), &set_status(to), T1).unwrap();
                if from == to {
                    assert_eq!(result, None, "{from} → {to} 应是空操作");
                } else {
                    let after = result.unwrap();
                    assert_eq!(after.status, to);
                    assert_eq!(after.revision, 2);
                    assert_eq!(after.updated_at, T1);
                }
            }
        }
    }

    #[test]
    fn set_refuses_closing_and_hand_made_needs_you() {
        for status in [ItemStatus::Done, ItemStatus::Canceled, ItemStatus::NeedsYou] {
            assert!(matches!(
                transition(&item(ItemStatus::InProgress), &set_status(status), T1),
                Err(ItemError::Invalid(_))
            ));
        }
        assert!(matches!(
            transition(
                &item(ItemStatus::InProgress),
                &ItemChange::Set {
                    title: None,
                    description: None,
                    done_means: None,
                    status: None
                },
                T1
            ),
            Err(ItemError::Invalid(_))
        ));
    }

    #[test]
    fn setting_the_status_of_a_closed_item_reopens_it() {
        for closed in [ItemStatus::Done, ItemStatus::Canceled] {
            let reopened = transition(&item(closed), &set_status(ItemStatus::InProgress), T1)
                .unwrap()
                .unwrap();
            assert_eq!(reopened.status, ItemStatus::InProgress);
            assert_eq!(reopened.closed_at, None);
            // 不给状态就不能改结案项的别的字段。
            let retitle = ItemChange::Set {
                title: Some("新标题".into()),
                description: None,
                done_means: None,
                status: None,
            };
            assert!(matches!(
                transition(&item(closed), &retitle, T1),
                Err(ItemError::NotAllowed { state, .. }) if state == closed
            ));
        }
    }

    #[test]
    fn done_and_cancel_close_from_any_open_state_and_are_idempotent() {
        for from in OPEN_STATES {
            let done = transition(&item(from), &ItemChange::Done, T1)
                .unwrap()
                .unwrap();
            assert_eq!((done.status, done.closed_at), (ItemStatus::Done, Some(T1)));
            let canceled = transition(&item(from), &ItemChange::Cancel, T1)
                .unwrap()
                .unwrap();
            assert_eq!(canceled.status, ItemStatus::Canceled);
        }
        assert_eq!(
            transition(&item(ItemStatus::Done), &ItemChange::Done, T1),
            Ok(None)
        );
        assert_eq!(
            transition(&item(ItemStatus::Canceled), &ItemChange::Cancel, T1),
            Ok(None)
        );
        // 结了的不能反过来结：先重开。
        for (status, change) in [
            (ItemStatus::Done, ItemChange::Cancel),
            (ItemStatus::Canceled, ItemChange::Done),
        ] {
            let error = transition(&item(status), &change, T1).unwrap_err();
            assert!(matches!(error, ItemError::NotAllowed { .. }), "{error}");
            assert!(error.to_string().contains(status.as_str()), "{error}");
        }
    }

    #[test]
    fn ask_enters_needs_you_and_the_answer_goes_back_to_in_progress() {
        let asked = transition(&item(ItemStatus::Waiting), &ItemChange::Asked, T1)
            .unwrap()
            .unwrap();
        assert_eq!(asked.status, ItemStatus::NeedsYou);
        let answered = transition(&asked, &ItemChange::Answered, T1)
            .unwrap()
            .unwrap();
        assert_eq!(answered.status, ItemStatus::InProgress);
        assert_eq!(
            transition(&item(ItemStatus::Planned), &ItemChange::Answered, T1),
            Ok(None)
        );
        assert!(transition(&item(ItemStatus::Done), &ItemChange::Asked, T1).is_err());
    }

    #[test]
    fn linking_appends_in_order_a_repeat_is_a_no_op_and_closed_items_refuse() {
        let worker = ItemLink::Worker {
            handle: "3f2a".into(),
        };
        let url = ItemLink::Url {
            url: "https://example.com/pr/1".into(),
        };
        let link = |link: &ItemLink, remove| ItemChange::Link {
            link: link.clone(),
            remove,
        };
        let first = transition(&item(ItemStatus::InProgress), &link(&worker, false), T1)
            .unwrap()
            .unwrap();
        let second = transition(&first, &link(&url, false), T1).unwrap().unwrap();
        assert_eq!(second.links, vec![worker.clone(), url.clone()]);
        assert_eq!(second.revision, 3);
        assert_eq!(transition(&second, &link(&url, false), T1), Ok(None));
        let removed = transition(&second, &link(&worker, true), T1)
            .unwrap()
            .unwrap();
        assert_eq!(removed.links, vec![url.clone()]);
        assert!(matches!(
            transition(&removed, &link(&worker, true), T1),
            Err(ItemError::Invalid(_))
        ));
        assert!(matches!(
            transition(&item(ItemStatus::Done), &link(&url, false), T1),
            Err(ItemError::NotAllowed { .. })
        ));
        assert!(
            ItemLink::Worker {
                handle: "3f 2a".into()
            }
            .check_shape()
            .is_err()
        );
        assert!(ItemLink::Url { url: "".into() }.check_shape().is_err());
    }

    #[test]
    fn only_cancel_and_a_new_done_means_are_commitments() {
        assert!(ItemChange::Cancel.is_commitment());
        assert!(
            ItemChange::Set {
                title: None,
                description: None,
                done_means: Some("新标准".into()),
                status: None
            }
            .is_commitment()
        );
        assert!(!ItemChange::Done.is_commitment());
        assert!(!set_status(ItemStatus::Waiting).is_commitment());
        assert!(
            !ItemChange::Link {
                link: ItemLink::File { path: "a".into() },
                remove: false
            }
            .is_commitment()
        );
    }

    #[test]
    fn a_new_item_cannot_start_closed_or_needs_you() {
        for status in [ItemStatus::Done, ItemStatus::Canceled, ItemStatus::NeedsYou] {
            let built = NewItem {
                title: "t".into(),
                done_means: None,
                description: None,
                status,
                assignee: None,
            }
            .build(ItemId::from_raw("i-2"), T0);
            assert!(built.is_err(), "{status}");
        }
    }

    #[test]
    fn closed_items_are_not_injectable() {
        assert!(item(ItemStatus::Planned).is_injectable());
        assert!(item(ItemStatus::NeedsYou).is_injectable());
        assert!(!item(ItemStatus::Done).is_injectable());
    }
}
