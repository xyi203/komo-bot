//! Cron：触发器、到期计算与调度表达式解析（§10）。
//!
//! **kernel 不查时区数据库。**IANA 名字到偏移的解析需要 tzdb（随操作系统更新的数据），
//! 那是上层的事；kernel 只用 jiff 的时刻、民用时间与固定偏移。所以 [`TimeZone`] 只存**名字**（写进 `cron_jobs`，是权威），而
//! 「这个本地时间在这个区里对应哪个瞬时」由调用方传进来的
//! [`ZoneResolver`](crate::traits::ZoneResolver) 回答。
//!
//! 这个 port 的形状就是 §10 那两条夏令时规则要求的形状：一个本地民用时间在一个区里
//! 可能对应**一个**瞬时、**两个**瞬时（时钟往回拨，同一日历时间出现两次，两次分别
//! 视为计划时间），或者**一个都没有**（时钟往前拨，这个本地时间不存在，跳过）。
//! [`ZoneResolution`] 把这三种分开，croner 的 `CronDateTime::resolve_civil` 正好也
//! 分这三种，中间不丢信息。
//!
//! croner 用 `default-features = false`：默认特性会拉进 chrono，而 kernel 只允许一套
//! 日期时间库（§13.4）。去掉 chrono 之后 croner 依然可用——它 4.0 起把搜索建在自己
//! 的民用时间类型上，日期库通过 [`croner::time::CronDateTime`] 接进去，下面的
//! [`Zoned`] 就是 `jiff::Timestamp` + 一个 `ZoneResolver` 的那个实现。

mod zone;

use croner::Cron;
use croner::parser::{CronParser, Seconds, Year};
use jiff::civil::{Date, DateTime, Time};
use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};

pub use zone::{FixedOffsetZone, TimeZone, ZoneError, ZoneResolution};
use zone::{LaterFold, Zoned, assume_offset, later_fold};

use crate::durable::ConversationId;
use crate::traits::ZoneResolver;
use crate::types::ids::{CronJobId, ItemId, RunId, SessionId};
use crate::types::model::{Effort, ModelConfig};

/// 什么让一个 Job 触发。
///
/// 它只会给出一个**时刻**或者不给：`next_run_at` 永远握着一个调度器找得到的槽位。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Trigger {
    /// 五字段 cron 表达式，按 `tz` 的本地时间匹配。
    Cron { expr: String, tz: TimeZone },
    /// 一次性：`@at YYYY-MM-DD HH:MM`，创建时就解析成了它的瞬时。
    At {
        #[cfg_attr(feature = "ts", ts(type = "string"))]
        at: Timestamp,
    },
}

/// 解析调度表达式或计算到期失败。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ScheduleError {
    #[error("调度表达式为空")]
    Empty,
    #[error("cron 表达式必须是五个字段（分 时 日 月 周），收到 {found} 个：{input}")]
    NotFiveFields { input: String, found: usize },
    #[error("cron 表达式不合法：{message}")]
    InvalidCron { message: String },
    #[error("`@at` 的时间要写成 `@at YYYY-MM-DD HH:MM`，收到：{input}")]
    InvalidAt { input: String },
    #[error("`@at {at}` 已经过去了")]
    AtInThePast { at: String },
    /// 时钟往前拨，这个本地时间在这个区里不存在。一次性触发当场拒绝——循环触发是跳过。
    #[error("{at} 在 {zone} 不存在（时钟在这里往前拨了）")]
    LocalTimeDoesNotExist { at: String, zone: String },
    #[error("只接受五字段 cron 表达式或 `@at YYYY-MM-DD HH:MM`，收到：{input}")]
    Unsupported { input: String },
    #[error(transparent)]
    Zone(#[from] ZoneError),
    /// croner 在给定范围内找不到匹配（例如 2 月 30 日）。
    #[error("找不到匹配的时刻：{0}")]
    NoOccurrence(String),
}

/// 把一个调度表达式字符串解析成 [`Trigger`]。
///
/// **只接受两种写法**（§10）：
///
/// - 五字段 cron 表达式，例如 `0 9 * * *`；秒和年都不接受——多一个字段就是另一种
///   语义，静默按六字段解释会让"每天 9 点"变成"每分钟的第 9 秒"。
/// - `@at YYYY-MM-DD HH:MM`，按 `zone` 解释，解析成它的瞬时。
///
/// `now` 是判断"这个 `@at` 是不是已经过去了"的基准——过去的一次性时间当场拒绝，趁
/// 打字的人还在。写了一个**不存在**的本地时间也当场拒绝；落在时钟往回拨的重复区间
/// 里则取较早的那个瞬时（两个都是真的，早的那个更接近人所说的"到时候"）。
pub fn parse_schedule(
    input: &str,
    zone: &TimeZone,
    now: Timestamp,
    zones: &dyn ZoneResolver,
) -> Result<Trigger, ScheduleError> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(ScheduleError::Empty);
    }

    if let Some(rest) = trimmed.strip_prefix("@at") {
        let at = parse_at(rest.trim(), zone, zones)?;
        if at <= now {
            return Err(ScheduleError::AtInThePast {
                at: rest.trim().to_string(),
            });
        }
        return Ok(Trigger::At { at });
    }

    if trimmed.starts_with('@') {
        // `@daily` 一类的别名不在两种写法里。
        return Err(ScheduleError::Unsupported {
            input: trimmed.to_string(),
        });
    }

    validate_cron(trimmed)?;
    // 表达式合法还不够：区名也得是这个 resolver 认识的，否则这个 Job 到点不会响，而
    // 发现它的时候人已经走了。
    zones.offset_at(zone.name(), now)?;
    Ok(Trigger::Cron {
        expr: trimmed.to_string(),
        tz: zone.clone(),
    })
}

/// 五字段语义验证：字段数对，且 croner 能解析。
pub fn validate_cron(expr: &str) -> Result<Cron, ScheduleError> {
    let fields = expr.split_whitespace().count();
    if fields != 5 {
        return Err(ScheduleError::NotFiveFields {
            input: expr.to_string(),
            found: fields,
        });
    }
    five_field_parser()
        .parse(expr)
        .map_err(|e| ScheduleError::InvalidCron {
            message: e.to_string(),
        })
}

fn five_field_parser() -> CronParser {
    CronParser::builder()
        .seconds(Seconds::Disallowed)
        .year(Year::Disallowed)
        .build()
}

fn parse_at(
    raw: &str,
    zone: &TimeZone,
    zones: &dyn ZoneResolver,
) -> Result<Timestamp, ScheduleError> {
    let invalid = || ScheduleError::InvalidAt {
        input: raw.to_string(),
    };
    let (date_part, time_part) = raw.split_once(' ').ok_or_else(invalid)?;
    let mut date = date_part.split('-');
    let (year, month, day) = (
        date.next().ok_or_else(invalid)?,
        date.next().ok_or_else(invalid)?,
        date.next().ok_or_else(invalid)?,
    );
    if date.next().is_some() {
        return Err(invalid());
    }
    let (hour, minute) = time_part.split_once(':').ok_or_else(invalid)?;
    if minute.contains(':') {
        return Err(invalid());
    }

    let year: i16 = year.parse().map_err(|_| invalid())?;
    let month: i8 = month.parse().map_err(|_| invalid())?;
    let day: i8 = day.parse().map_err(|_| invalid())?;
    let hour: i8 = hour.parse().map_err(|_| invalid())?;
    let minute: i8 = minute.parse().map_err(|_| invalid())?;

    let date = Date::new(year, month, day).map_err(|_| invalid())?;
    let time = Time::new(hour, minute, 0, 0).map_err(|_| invalid())?;
    let local: DateTime = date.to_datetime(time);

    match zones.resolve(zone.name(), local)? {
        ZoneResolution::Single(offset) => Ok(assume_offset(local, offset)?),
        // 两个瞬时都是真的；取较早的那个。
        ZoneResolution::Ambiguous(earlier, _) => Ok(assume_offset(local, earlier)?),
        ZoneResolution::Gap => Err(ScheduleError::LocalTimeDoesNotExist {
            at: raw.to_string(),
            zone: zone.name().to_string(),
        }),
    }
}

/// `after` **之后**（不含）的下一个到期时刻，用触发器自己的时区表达。
///
/// 一次性触发器在它自己的时刻之后就没有下一次了，返回 `Ok(None)`——这正是 §10 里
/// 「`@at` 是一次性，claim 时完成」所要的：没有下一槽就不会再被找到。
///
/// **§10 的两条夏令时规则在这里落地，它们都不是 croner 的默认策略**，所以是这里的两
/// 段代码而不是一个配置项：
///
/// - **不存在的本地时间跳过。**croner 对固定时刻的任务会把缺口里的那一槽抬到缺口之后
///   的第一个真实瞬时（它自己的测试就叫 `fixed_time_gap_search_uses_the_post_gap_instant`），
///   于是"每天 02:30"在春季切换那天变成 03:00 跑。§10 要的是那天不跑。被抬起来的结果
///   有一个准确的指纹：它的**墙上时间不再匹配表达式**，所以认出它、从它往后再找一次
///   就是了。
/// - **重复的本地时间两次分别算。**croner 对固定时刻的前向搜索会直接短路掉"走另一半"
///   那一步（源码注释：固定时刻的任务在后一半不跑）。§10 要的是两个 UTC 时刻各算一次，
///   所以时钟往回拨那天额外从**后一半的起点**再走一遍，取两个答案里近的那个。
pub fn next_occurrence(
    trigger: &Trigger,
    after: Timestamp,
    zones: &dyn ZoneResolver,
) -> Result<Option<Timestamp>, ScheduleError> {
    match trigger {
        Trigger::At { at } => Ok((*at > after).then_some(*at)),
        Trigger::Cron { expr, tz } => {
            let cron = validate_cron(expr)?;
            let mut best = search_from(&cron, after, false, tz.name(), zones)?;

            // 时钟往回拨的那天，后一半的那个瞬时前向走不到——croner 对固定时刻的任务
            // 只认较早的那个孪生瞬时（源码：「A fixed-time job runs once, at the earlier
            // of the two instants」）。§10 要两次都算，所以这里自己把后一半那次算出来。
            if let Some(fold) = later_fold(after, tz.name(), zones)?
                && let Some(twin) = repeated_twin(&cron, &fold, after, tz.name(), zones)?
            {
                best = Some(match best {
                    Some(found) if found <= twin => found,
                    _ => twin,
                });
            }
            Ok(best)
        }
    }
}

/// 重复那段墙上时间里，晚于 `after` 的第一个匹配表达式的墙上时刻的**后一半**那个瞬时。
///
/// 在**前一半**里搜（croner 对固定时刻的任务返回的正是较早的孪生瞬时），拿到墙上时间，
/// 再按后一半的偏移换算一次。`after` 在前一半里时，重复区间里任何一个匹配的墙上时刻的
/// 后一半瞬时都晚于它，从区间开头搜；`after` 已在后一半里时，从它的前一半孪生
/// （`after - shift`，同一墙上时间）之后搜。
fn repeated_twin(
    cron: &Cron,
    fold: &LaterFold,
    after: Timestamp,
    zone: &str,
    zones: &dyn ZoneResolver,
) -> Result<Option<Timestamp>, ScheduleError> {
    let wall_start = fold.wall_start();
    let first_earlier = fold.transition - fold.shift();
    let from = if after >= fold.transition {
        after - fold.shift()
    } else {
        first_earlier - SignedDuration::from_secs(1)
    };
    let Some(found) = search_from(cron, from, false, zone, zones)? else {
        return Ok(None);
    };

    let wall = fold.earlier_offset.to_datetime(found);
    if wall < wall_start || wall >= wall_start + fold.shift() {
        // 这一段里没有匹配的墙上时刻。
        return Ok(None);
    }
    let twin = assume_offset(wall, fold.later_offset)?;
    Ok((twin > after).then_some(twin))
}

/// 一次搜索，外加"跳过不存在的本地时间"。
fn search_from(
    cron: &Cron,
    from: Timestamp,
    inclusive: bool,
    zone: &str,
    zones: &dyn ZoneResolver,
) -> Result<Option<Timestamp>, ScheduleError> {
    /// 连着八次都落在缺口里是不可能的；到这个数说明别处错了，报错胜过默默返回 None。
    const MAX_GAP_SKIPS: u32 = 8;

    let mut cursor = from;
    let mut inclusive = inclusive;
    for _ in 0..MAX_GAP_SKIPS {
        let start = Zoned::at(cursor, zone, zones)?;
        let found = match cron.find_next_occurrence(&start, inclusive) {
            Ok(found) => found,
            Err(croner::errors::CronError::TimeSearchLimitExceeded) => return Ok(None),
            Err(e) => return Err(ScheduleError::NoOccurrence(e.to_string())),
        };
        // 被缺口抬起来的结果，墙上时间不再匹配表达式。
        if cron.is_time_matching(&found).unwrap_or(true) {
            return Ok(Some(found.instant()));
        }
        cursor = found.instant();
        inclusive = false;
    }
    Err(ScheduleError::NoOccurrence(format!(
        "连续 {MAX_GAP_SKIPS} 次落在不存在的本地时间上，{zone} 的时区数据可能有问题"
    )))
}

/// 这个时刻是不是触发器的一个计划时间。
///
/// 被缺口抬起来的那种瞬时在这里答 `false`——它的墙上时间不匹配表达式，而 §10 说那一槽
/// 是跳过的。
pub fn matches(
    trigger: &Trigger,
    at: Timestamp,
    zones: &dyn ZoneResolver,
) -> Result<bool, ScheduleError> {
    match trigger {
        Trigger::At { at: scheduled } => Ok(scheduled == &at),
        Trigger::Cron { expr, tz } => {
            let cron = validate_cron(expr)?;
            let moment = Zoned::at(at, tz.name(), zones)?;
            cron.is_time_matching(&moment)
                .map_err(|e| ScheduleError::NoOccurrence(e.to_string()))
        }
    }
}

/// 同一 Job 上一次还没结束时怎么办（§10）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum OverlapPolicy {
    /// 跳过本次并记录原因。默认——「含等待重试或结果核对」都算没结束。
    #[default]
    Skip,
    /// 照常再起一个。
    Allow,
}

/// 一次触发的结果要不要投给操作者（§10 的 `notify`）。
///
/// 它过滤的是**投递**，不是记录：`runs` 里那一条无论如何都写下来，"这个 Job 昨天怎么样
/// 了"永远答得出。而 `waiting` 那一档**不受它约束**——那是任务在**问**，不是在报告，
/// 一条没人看见的提问等于这个 Job 从此停在那里。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum NotifyPolicy {
    /// 每次都投。默认。
    #[default]
    Always,
    /// 只在出错时投。
    OnError,
    /// 从不投（结果去原 Session 看，§10 最后一条）。
    Never,
}

impl NotifyPolicy {
    /// 这一次触发的结果该不该投出去。
    ///
    /// `Waiting` 永远 `true`，理由见类型文档。
    pub fn delivers(self, status: FiringStatus) -> bool {
        match status {
            // 任务在问，不是在报告。
            FiringStatus::Waiting => true,
            FiringStatus::Error => self != NotifyPolicy::Never,
            _ => self == NotifyPolicy::Always,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            NotifyPolicy::Always => "always",
            NotifyPolicy::OnError => "on_error",
            NotifyPolicy::Never => "never",
        }
    }

    /// CLI / HTTP 上收到的写法。**不认识就报错**，不静默当默认——打错字的人还在。
    pub fn parse(raw: &str) -> Option<NotifyPolicy> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "always" => Some(NotifyPolicy::Always),
            "on_error" | "on-error" => Some(NotifyPolicy::OnError),
            "never" => Some(NotifyPolicy::Never),
            _ => None,
        }
    }
}

/// 一次触发跑成了什么样（§10「更新本次触发状态」）。
///
/// **跳过也是一种状态**：重叠跳过、这个计划时间已经有记录、错过太久——每一种都要在
/// `GET /v1/automations` 上看得见，否则一个天天被跳过的 Job 和一个天天跑成的 Job 长得一样。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum FiringStatus {
    /// 已经排进队列，还没有结果。
    #[default]
    Queued,
    Ok,
    Error,
    /// 停在需要操作者处理上——**既不是跑成也不是失败**。
    Waiting,
    /// 这一槽没有跑，原因记在 `error` 里。
    Skipped,
}

impl FiringStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            FiringStatus::Queued => "queued",
            FiringStatus::Ok => "ok",
            FiringStatus::Error => "error",
            FiringStatus::Waiting => "waiting",
            FiringStatus::Skipped => "skipped",
        }
    }
}

/// Job 的生命周期。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum JobStatus {
    Active,
    Paused,
    /// 一次性触发已经完成，行留着当可查询的记录。
    Done,
}

impl JobStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            JobStatus::Active => "active",
            JobStatus::Paused => "paused",
            JobStatus::Done => "done",
        }
    }

    pub fn parse(raw: &str) -> Option<JobStatus> {
        match raw {
            "active" => Some(JobStatus::Active),
            "paused" => Some(JobStatus::Paused),
            "done" => Some(JobStatus::Done),
            _ => None,
        }
    }
}

/// 一个目标上的定时（`matters` 的定时列；`id` 是目标 id，`name` 是目标标题，`docs/redesign.md` P8）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct CronJob {
    pub id: CronJobId,
    pub name: String,
    /// 定义版本。Job 定义改了就 +1（§10）。
    pub version: u64,
    pub trigger: Trigger,
    /// 与 `command` 二选一（CLI / HTTP 都校验）；命令 Job 这一列写空串——退役字段照写
    /// 空的惯例（§8.2）在这里反过来用：两种 Job 共用一张表，谁不用谁的那一列就是空。
    pub prompt: String,
    /// **命令直跑模式**（§10）：不经模型，触发时固定跑这一条 shell 命令，工作目录是
    /// `workdir`。`None` = 这是一条 prompt Job。与 `prompt` 二选一。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// 计划触发前先跑的 shell 命令：退出码 0 才起这一次，别的退出码跳过这一槽。只有重复的定时有；
    /// 手动触发不问它。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub precheck: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(type = "string"))]
    pub workdir: Option<std::path::PathBuf>,
    pub status: JobStatus,
    #[serde(default)]
    pub overlap: OverlapPolicy,
    /// 本 Job 的主模型覆盖。**按完整模型配置解析**，不影响记忆整理或向量模型（§10）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(type = "unknown"))]
    pub model: Option<ModelConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<Effort>,
    /// 触发时预载进首轮上下文的 SKILL.md（§5.6）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<String>>"))]
    pub skills: Vec<String>,
    /// 执行预算：最大轮数。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_rounds: Option<u32>,
    /// 触发结果要不要投给操作者（§10 的 `notify`）。
    #[serde(default)]
    pub notify: NotifyPolicy,
    /// 下一个槽位。`next_occurrence` 算出来的那个。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(type = "string"))]
    pub next_run_at: Option<Timestamp>,
    /// 触发 / 配置层面的问题。执行失败记在 firing 上，不记这里。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    /// 关联的事项（可选）：有就跟着那个事项走——搁置、结案、不再管的事项，定时不响。没有就是独立的
    /// automation。不进 TS 绑定（网页暂时用不到）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(skip))]
    pub item: Option<ItemId>,
    /// 条件等待（`--once`，`docs/slim.md` §4）：配合 `precheck`，第一次通过就触发一次，然后结束（`done`）。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(feature = "ts", ts(skip))]
    pub once: bool,
    /// 截止时刻（`--until`）。重复的到点停止调度；条件等待到点还没触发过，带「到截止时间仍未满足」的
    /// 抬头触发一次再结束。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(skip))]
    pub until: Option<Timestamp>,
    /// 条件等待触发时叫醒的会话（登记它的那个）；没有就像别的 Cron 一样起一个看不见的会话，结论投进主对话。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(skip))]
    pub wake: Option<ConversationId>,
    /// 建它的 bot（UUID）：触发出来的会话归它，结论投进它的主对话。没记的（2027-01 之前建的、用户在终端里建的）
    /// 和那个 bot 已经删掉的，归默认 bot。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(skip))]
    pub bot: Option<String>,
}

/// 调度器读到 Job 那一刻的调度状态，[`CronRepo::advance_from`](crate::traits::CronRepo::advance_from)
/// 拿它判断触发期间有没有人改过。版本管定义（改时间、改内容），启停与下一个槽位管只走
/// `advance` 不升版本的那些修改（暂停 / 恢复）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScheduleSeen {
    pub version: u64,
    pub status: JobStatus,
    pub next_run_at: Option<Timestamp>,
}

impl CronJob {
    /// 此刻的调度状态，见 [`ScheduleSeen`]。
    pub fn seen(&self) -> ScheduleSeen {
        ScheduleSeen {
            version: self.version,
            status: self.status,
            next_run_at: self.next_run_at,
        }
    }

    /// 在 `now` 这一刻该不该触发。
    pub fn is_due(&self, now: Timestamp) -> bool {
        self.status == JobStatus::Active && self.next_run_at.is_some_and(|slot| slot <= now)
    }

    /// 这个槽位错过得太久了吗——**超过这个 Job 自己的间隔**就不补跑（§10：停机期间
    /// 错过的触发不集中补跑）。
    ///
    /// 间隔是这个触发器自己的：每分钟的 Job 迟到两分钟就没有意义了，每月一次的 Job
    /// 迟到一天照跑。用"下一槽减这一槽"量它，而不是给一个全局的宽限期——后者对两端的
    /// Job 一定有一端是错的。
    ///
    /// 一次性触发 `@at` **永不过期**：人指定了一个时刻要它跑一次，机器关了三天不是
    /// 「这件事不用做了」的意思，而它跑完就 `Done`，也不存在补跑一串的问题。
    // TODO(decide: 文档没有给 `@at` 的迟到上限。这里取「不设限」，理由见上；真要设，
    // 应当是一个显式的 Job 字段而不是一个藏在这里的常数。)
    pub fn slot_missed_by_too_much(
        &self,
        slot: Timestamp,
        now: Timestamp,
        zones: &dyn ZoneResolver,
    ) -> bool {
        let Some(interval) = self.own_interval(slot, zones) else {
            return false;
        };
        now - slot > interval
    }

    /// 这个触发器自己的间隔：这一槽到下一槽。一次性触发没有间隔。
    pub fn own_interval(
        &self,
        slot: Timestamp,
        zones: &dyn ZoneResolver,
    ) -> Option<SignedDuration> {
        match &self.trigger {
            Trigger::At { .. } => None,
            Trigger::Cron { .. } => next_occurrence(&self.trigger, slot, zones)
                .ok()
                .flatten()
                .map(|next| next - slot),
        }
    }

    /// 重算下一个槽位。算不出来时把 `next_run_at` 清空并把原因写进 `last_error`——一个
    /// 区名解析不了的 Job 应当在清单里看得见，而不是安静地再也不响。
    ///
    /// 有 `until` 时：下一槽落在截止之后，条件等待把槽位改成截止时刻（到点带抬头触发最后一次），
    /// 别的重复 automation 到这里就结束（`done`），不额外触发。
    pub fn advance(
        &mut self,
        after: Timestamp,
        zones: &dyn ZoneResolver,
    ) -> Result<(), ScheduleError> {
        match next_occurrence(&self.trigger, after, zones) {
            Ok(slot) => {
                self.next_run_at = slot;
                self.last_error = None;
                self.apply_until();
                Ok(())
            }
            Err(error) => {
                self.next_run_at = None;
                self.last_error = Some(error.to_string());
                Err(error)
            }
        }
    }

    fn apply_until(&mut self) {
        let Some(until) = self.until else {
            return;
        };
        if self.next_run_at.is_some_and(|slot| slot <= until) {
            return;
        }
        if self.once {
            self.next_run_at = Some(until);
        } else {
            self.next_run_at = None;
            self.status = JobStatus::Done;
        }
    }

    /// 这一槽是不是截止时刻那一次（只有条件等待有）：触发时带「到截止时间仍未满足」的抬头。
    pub fn is_deadline_slot(&self, slot: Timestamp) -> bool {
        self.once && self.until.is_some_and(|until| slot >= until)
    }
}

/// 一次触发（`cron_firings`）。唯一键是 `job_id + scheduled_at_utc`——同一计划时间不
/// 重复创建运行（§10）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct CronFiring {
    pub job: CronJobId,
    pub job_version: u64,
    #[cfg_attr(feature = "ts", ts(type = "string"))]
    pub scheduled_at: Timestamp,
    /// 不可变的触发快照：据此可以补完尚未写入的触发输入（§8.5）。
    pub prompt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<RunId>,
    /// 这一次跑成了什么样。**跳过也是一种状态**，见 [`FiringStatus`]。
    #[serde(default)]
    pub status: FiringStatus,
    /// `Skipped` 的原因，或 `Error` 的错误。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl CronFiring {
    /// 一条只有触发本身、还没有 Session / Run 的记录。
    pub fn claimed(job: &CronJob, scheduled_at: Timestamp) -> CronFiring {
        CronFiring {
            job: job.id.clone(),
            job_version: job.version,
            scheduled_at,
            prompt: job.prompt.clone(),
            session: None,
            run: None,
            status: FiringStatus::Queued,
            error: None,
        }
    }

    /// 一条"这一槽没有跑"的记录。
    pub fn skipped(
        job: &CronJob,
        scheduled_at: Timestamp,
        reason: impl Into<String>,
    ) -> CronFiring {
        CronFiring {
            status: FiringStatus::Skipped,
            error: Some(reason.into()),
            ..CronFiring::claimed(job, scheduled_at)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::tz::Offset;

    fn shanghai() -> TimeZone {
        TimeZone::new("Asia/Shanghai")
    }

    /// 上海没有夏令时，固定 +8 就是它的全部真相。
    fn shanghai_zone() -> FixedOffsetZone {
        FixedOffsetZone::new(jiff::tz::offset(8))
    }

    const NOW: Timestamp = jiff::Timestamp::constant(1789459200, 0) /* 2026-09-15T08:00:00Z */;

    #[test]
    fn a_five_field_expression_parses() {
        let trigger = parse_schedule("0 9 * * *", &shanghai(), NOW, &shanghai_zone()).unwrap();
        assert_eq!(
            trigger,
            Trigger::Cron {
                expr: "0 9 * * *".into(),
                tz: shanghai()
            }
        );
    }

    #[test]
    fn six_fields_are_refused_rather_than_read_as_seconds() {
        let err = parse_schedule("0 0 9 * * *", &shanghai(), NOW, &shanghai_zone()).unwrap_err();
        assert!(
            matches!(err, ScheduleError::NotFiveFields { found: 6, .. }),
            "{err}"
        );
    }

    #[test]
    fn nicknames_are_not_one_of_the_two_accepted_spellings() {
        assert!(matches!(
            parse_schedule("@daily", &shanghai(), NOW, &shanghai_zone()),
            Err(ScheduleError::Unsupported { .. })
        ));
    }

    #[test]
    fn a_nonsense_expression_is_rejected() {
        assert!(matches!(
            parse_schedule("0 99 * * *", &shanghai(), NOW, &shanghai_zone()),
            Err(ScheduleError::InvalidCron { .. })
        ));
    }

    #[test]
    fn an_at_trigger_resolves_to_its_instant_in_the_jobs_zone() {
        let trigger =
            parse_schedule("@at 2026-09-16 09:00", &shanghai(), NOW, &shanghai_zone()).unwrap();
        let Trigger::At { at } = trigger else {
            panic!()
        };
        // 上海的 9 点是 UTC 的 1 点。
        assert_eq!(
            at,
            "2026-09-16T01:00:00Z".parse::<jiff::Timestamp>().unwrap()
        );
    }

    #[test]
    fn an_at_in_the_past_is_refused_while_the_person_is_still_there() {
        let err =
            parse_schedule("@at 2026-09-14 09:00", &shanghai(), NOW, &shanghai_zone()).unwrap_err();
        assert!(matches!(err, ScheduleError::AtInThePast { .. }), "{err}");
    }

    #[test]
    fn a_malformed_at_says_what_the_spelling_is() {
        for input in [
            "@at 2026-09-16",
            "@at 2026/09/16 09:00",
            "@at 2026-09-16 09:00:00",
            "@at 2026-02-30 09:00",
            "@at 2026-09-16 25:00",
        ] {
            assert!(
                matches!(
                    parse_schedule(input, &shanghai(), NOW, &shanghai_zone()),
                    Err(ScheduleError::InvalidAt { .. })
                ),
                "{input}"
            );
        }
    }

    #[test]
    fn the_next_occurrence_of_a_daily_job_is_in_its_own_zone() {
        let trigger = parse_schedule("0 9 * * *", &shanghai(), NOW, &shanghai_zone()).unwrap();
        // NOW 是 UTC 08:00 = 上海 16:00，所以下一次是明天上海 09:00。
        let next = next_occurrence(&trigger, NOW, &shanghai_zone())
            .unwrap()
            .unwrap();
        assert_eq!(
            next,
            "2026-09-16T01:00:00Z".parse::<jiff::Timestamp>().unwrap()
        );
        assert_eq!(
            jiff::tz::offset(8).to_datetime(next).hour(),
            9,
            "在它自己的时区里就是 9 点"
        );
    }

    #[test]
    fn the_next_occurrence_is_strictly_after_the_given_moment() {
        let utc = FixedOffsetZone::utc();
        let trigger = parse_schedule("0 9 * * *", &TimeZone::utc(), NOW, &utc).unwrap();
        let nine = "2026-09-15T09:00:00Z".parse::<jiff::Timestamp>().unwrap();
        assert_eq!(
            next_occurrence(&trigger, nine, &utc).unwrap().unwrap(),
            "2026-09-16T09:00:00Z".parse::<jiff::Timestamp>().unwrap()
        );
        assert!(matches(&trigger, nine, &utc).unwrap());
    }

    #[test]
    fn a_weekday_expression_lands_on_the_right_day() {
        let utc = FixedOffsetZone::utc();
        // 每周五 18:00。2026-09-15 是星期二。
        let trigger = parse_schedule("0 18 * * FRI", &TimeZone::utc(), NOW, &utc).unwrap();
        let next = next_occurrence(&trigger, NOW, &utc).unwrap().unwrap();
        assert_eq!(
            next,
            "2026-09-18T18:00:00Z".parse::<jiff::Timestamp>().unwrap()
        );
        assert_eq!(
            Offset::UTC.to_datetime(next).weekday(),
            jiff::civil::Weekday::Friday
        );
    }

    #[test]
    fn a_one_shot_has_no_next_occurrence_after_it_fires() {
        let utc = FixedOffsetZone::utc();
        let trigger = parse_schedule("@at 2026-09-16 09:00", &TimeZone::utc(), NOW, &utc).unwrap();
        let Trigger::At { at } = trigger.clone() else {
            panic!()
        };
        assert_eq!(next_occurrence(&trigger, NOW, &utc).unwrap(), Some(at));
        assert_eq!(next_occurrence(&trigger, at, &utc).unwrap(), None);
    }

    #[test]
    fn a_job_is_only_due_when_active_and_its_slot_has_come() {
        let zone = shanghai_zone();
        let mut job = CronJob {
            id: CronJobId::from_raw("job-1"),
            name: "morning-summary".into(),
            version: 1,
            trigger: parse_schedule("0 9 * * *", &shanghai(), NOW, &zone).unwrap(),
            prompt: "整理今天的动态".into(),
            command: None,
            precheck: None,
            workdir: None,
            status: JobStatus::Active,
            overlap: OverlapPolicy::Skip,
            model: None,
            effort: None,
            skills: vec![],
            max_rounds: None,
            notify: Default::default(),
            next_run_at: None,
            last_error: None,
            item: None,
            once: false,
            until: None,
            wake: None,
            bot: None,
        };
        job.advance(NOW, &zone).unwrap();
        let slot = job.next_run_at.unwrap();
        assert!(!job.is_due(NOW));
        assert!(job.is_due(slot));

        job.status = JobStatus::Paused;
        assert!(!job.is_due(slot));
    }

    fn hourly_job(once: bool, until: Option<Timestamp>) -> CronJob {
        let zone = shanghai_zone();
        CronJob {
            id: CronJobId::from_raw("job-until"),
            name: "等 CI".into(),
            version: 1,
            trigger: parse_schedule("0 * * * *", &shanghai(), NOW, &zone).unwrap(),
            prompt: String::new(),
            command: None,
            precheck: Some("true".into()),
            workdir: None,
            status: JobStatus::Active,
            overlap: OverlapPolicy::Skip,
            model: None,
            effort: None,
            skills: vec![],
            max_rounds: None,
            notify: Default::default(),
            next_run_at: None,
            last_error: None,
            item: None,
            once,
            until,
            wake: None,
            bot: None,
        }
    }

    #[test]
    fn a_waiting_job_gets_a_last_slot_at_its_deadline() {
        let zone = shanghai_zone();
        let until = NOW + SignedDuration::from_secs(90 * 60);
        let mut job = hourly_job(true, Some(until));
        job.advance(NOW, &zone).unwrap();
        // 下一个整点在截止之前：照常。
        let first = job.next_run_at.unwrap();
        assert!(first <= until);
        assert!(!job.is_deadline_slot(first) || first == until);
        // 再往后一个整点已过截止：槽位落在截止时刻本身，状态仍是 active。
        job.advance(first, &zone).unwrap();
        assert_eq!(job.next_run_at, Some(until));
        assert!(job.is_deadline_slot(until));
        assert_eq!(job.status, JobStatus::Active);
    }

    #[test]
    fn a_recurring_job_stops_at_its_deadline_without_a_last_firing() {
        let zone = shanghai_zone();
        let until = NOW + SignedDuration::from_secs(90 * 60);
        let mut job = hourly_job(false, Some(until));
        job.advance(NOW, &zone).unwrap();
        let first = job.next_run_at.unwrap();
        job.advance(first, &zone).unwrap();
        assert_eq!(job.next_run_at, None);
        assert_eq!(job.status, JobStatus::Done);
        assert!(!job.is_deadline_slot(until));
    }

    #[test]
    fn a_job_whose_zone_cannot_be_resolved_says_so_instead_of_going_quiet() {
        /// 一个什么区都不认识的 resolver。
        struct NoZones;
        impl ZoneResolver for NoZones {
            fn resolve(&self, zone: &str, _local: DateTime) -> Result<ZoneResolution, ZoneError> {
                Err(ZoneError::UnknownZone(zone.into()))
            }
            fn offset_at(
                &self,
                zone: &str,
                _instant: Timestamp,
            ) -> Result<jiff::tz::Offset, ZoneError> {
                Err(ZoneError::UnknownZone(zone.into()))
            }
        }

        let mut job = CronJob {
            id: CronJobId::from_raw("job-1"),
            name: "x".into(),
            version: 1,
            trigger: Trigger::Cron {
                expr: "0 9 * * *".into(),
                tz: TimeZone::new("Mars/Olympus"),
            },
            prompt: String::new(),
            command: None,
            precheck: None,
            workdir: None,
            status: JobStatus::Active,
            overlap: OverlapPolicy::Skip,
            model: None,
            effort: None,
            skills: vec![],
            max_rounds: None,
            notify: Default::default(),
            next_run_at: Some(NOW),
            last_error: None,
            item: None,
            once: false,
            until: None,
            wake: None,
            bot: None,
        };
        assert!(job.advance(NOW, &NoZones).is_err());
        assert!(job.next_run_at.is_none());
        assert!(job.last_error.unwrap().contains("Mars/Olympus"));

        // 创建时就拒绝，而不是等到 03:00 才发现。
        assert!(matches!(
            parse_schedule("0 9 * * *", &TimeZone::new("Mars/Olympus"), NOW, &NoZones),
            Err(ScheduleError::Zone(ZoneError::UnknownZone(_)))
        ));
    }

    #[test]
    fn a_time_zone_serializes_as_its_iana_name() {
        let tz = shanghai();
        assert_eq!(serde_json::to_string(&tz).unwrap(), "\"Asia/Shanghai\"");
        assert_eq!(
            serde_json::from_str::<TimeZone>("\"Asia/Shanghai\"").unwrap(),
            tz
        );
    }

    /// `notify` 过滤的是**结果**的投递；`waiting` 不受它约束——那是任务在**问**。
    #[test]
    fn notify_never_still_lets_a_waiting_firing_reach_the_operator() {
        use FiringStatus::*;
        assert!(NotifyPolicy::Always.delivers(Ok));
        assert!(NotifyPolicy::Always.delivers(Error));

        assert!(!NotifyPolicy::OnError.delivers(Ok));
        assert!(NotifyPolicy::OnError.delivers(Error));

        assert!(!NotifyPolicy::Never.delivers(Ok));
        assert!(!NotifyPolicy::Never.delivers(Error));

        // 三档都投：一条没人看见的提问等于这个 Job 从此停在那里。
        for policy in [
            NotifyPolicy::Always,
            NotifyPolicy::OnError,
            NotifyPolicy::Never,
        ] {
            assert!(policy.delivers(Waiting), "{policy:?} 也要投 waiting");
        }
    }

    #[test]
    fn an_unknown_notify_spelling_is_refused_rather_than_read_as_the_default() {
        assert_eq!(NotifyPolicy::parse("always"), Some(NotifyPolicy::Always));
        assert_eq!(
            NotifyPolicy::parse(" On_Error "),
            Some(NotifyPolicy::OnError)
        );
        assert_eq!(NotifyPolicy::parse("on-error"), Some(NotifyPolicy::OnError));
        assert_eq!(NotifyPolicy::parse("never"), Some(NotifyPolicy::Never));
        // 打错字不该变成"每次都投"。
        assert_eq!(NotifyPolicy::parse("nerver"), None);
        assert_eq!(NotifyPolicy::parse(""), None);
    }

    /// 错过太久的槽位不补跑，而"太久"是**这个 Job 自己的间隔**（§10）。
    #[test]
    fn a_slot_missed_by_more_than_the_jobs_own_interval_is_not_made_up() {
        let zone = FixedOffsetZone::utc();
        let mut daily = CronJob {
            id: CronJobId::from_raw("job-1"),
            name: "daily".into(),
            version: 1,
            trigger: parse_schedule("0 9 * * *", &TimeZone::utc(), NOW, &zone).unwrap(),
            prompt: String::new(),
            command: None,
            precheck: None,
            workdir: None,
            status: JobStatus::Active,
            overlap: OverlapPolicy::Skip,
            model: None,
            effort: None,
            skills: vec![],
            max_rounds: None,
            notify: NotifyPolicy::Always,
            next_run_at: None,
            last_error: None,
            item: None,
            once: false,
            until: None,
            wake: None,
            bot: None,
        };
        let slot = "2026-09-15T09:00:00Z".parse::<jiff::Timestamp>().unwrap();

        // 迟到一小时：照跑。
        assert!(!daily.slot_missed_by_too_much(slot, slot + SignedDuration::from_hours(1), &zone));
        // 迟到两天：这一槽过去了。
        assert!(daily.slot_missed_by_too_much(
            slot,
            slot + SignedDuration::from_hours(24 * 2),
            &zone
        ));
        assert_eq!(
            daily.own_interval(slot, &zone),
            Some(SignedDuration::from_hours(24))
        );

        // 同一段延迟，对每分钟的 Job 早就太久了——一个全局宽限期对两端一定有一端是错的。
        daily.trigger = parse_schedule("* * * * *", &TimeZone::utc(), NOW, &zone).unwrap();
        assert_eq!(
            daily.own_interval(slot, &zone),
            Some(SignedDuration::from_mins(1))
        );
        assert!(daily.slot_missed_by_too_much(slot, slot + SignedDuration::from_hours(1), &zone));

        // 一次性触发**永不过期**：人指定了一个时刻要它跑一次。
        daily.trigger = Trigger::At { at: slot };
        assert_eq!(daily.own_interval(slot, &zone), None);
        assert!(!daily.slot_missed_by_too_much(
            slot,
            slot + SignedDuration::from_hours(24 * 30),
            &zone
        ));
    }

    /// 一条 `skipped` 的触发记录是**留痕**，不是一个空行：它说得出为什么。
    #[test]
    fn a_skipped_firing_keeps_the_reason() {
        let zone = FixedOffsetZone::utc();
        let job = CronJob {
            id: CronJobId::from_raw("job-1"),
            name: "x".into(),
            version: 7,
            trigger: parse_schedule("0 9 * * *", &TimeZone::utc(), NOW, &zone).unwrap(),
            prompt: "整理".into(),
            command: None,
            precheck: None,
            workdir: None,
            status: JobStatus::Active,
            overlap: OverlapPolicy::Skip,
            model: None,
            effort: None,
            skills: vec![],
            max_rounds: None,
            notify: NotifyPolicy::Always,
            next_run_at: None,
            last_error: None,
            item: None,
            once: false,
            until: None,
            wake: None,
            bot: None,
        };
        let slot = "2026-09-15T09:00:00Z".parse::<jiff::Timestamp>().unwrap();

        let claimed = CronFiring::claimed(&job, slot);
        assert_eq!(claimed.status, FiringStatus::Queued);
        assert_eq!(claimed.job_version, 7, "触发记的是当时那一版");
        assert_eq!(claimed.prompt, "整理", "不可变的触发快照");

        let skipped = CronFiring::skipped(&job, slot, "上一次还没结束");
        assert_eq!(skipped.status, FiringStatus::Skipped);
        assert_eq!(skipped.error.as_deref(), Some("上一次还没结束"));
    }

    /// 旧版本写下的一行（没有 `notify` / `status`）读得出来，读成默认值。
    #[test]
    fn a_row_written_before_these_fields_existed_still_reads() {
        let firing: CronFiring = serde_json::from_str(
            r#"{"job":"job-1","job_version":1,"scheduled_at":"2026-09-15T09:00:00Z","prompt":"x"}"#,
        )
        .unwrap();
        assert_eq!(firing.status, FiringStatus::Queued);
        assert!(firing.error.is_none());
    }

    #[test]
    fn a_fixed_offset_zone_never_reports_a_gap_or_an_overlap() {
        let zone = FixedOffsetZone::new(jiff::tz::offset(8));
        assert_eq!(
            zone.resolve("whatever", jiff::civil::date(2026, 3, 29).at(2, 30, 0, 0)),
            Ok(ZoneResolution::Single(jiff::tz::offset(8)))
        );
    }
}

/// 下一次触发的不变量（docs/invariants.md K-1）：在会跳时、会回拨的时区里（脚本替身，欧洲
/// 2026 两次切换前后），`next_occurrence` 严格在 `after` 之后、本身是计划时间，并且和逐分钟
/// 暴力找到的第一个计划时间相同——中间一槽都不漏，回拨那天两次都算。
#[cfg(test)]
mod props {
    use jiff::{SignedDuration, Timestamp};
    use proptest::prelude::*;

    use super::*;
    use crate::test_support::ScriptedZoneResolver;

    const EXPRS: &[&str] = &[
        "30 2 * * *",
        "0 2 * * *",
        "59 2 * * *",
        "0 3 * * *",
        "15 1-3 * * *",
        "*/20 * * * *",
        "0 * * * *",
    ];

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(160))]

        #[test]
        fn the_next_occurrence_is_the_first_matching_minute(
            expr in proptest::sample::select(EXPRS),
            fall in any::<bool>(),
            offset_secs in -2 * 86_400i64..2 * 86_400,
        ) {
            let zones = ScriptedZoneResolver::european_2026();
            let trigger = Trigger::Cron { expr: expr.into(), tz: TimeZone::new("Europe/Berlin") };
            let pivot: Timestamp = if fall { "2026-10-25T01:00:00Z" } else { "2026-03-29T01:00:00Z" }
                .parse()
                .unwrap();
            let after = pivot + SignedDuration::from_secs(offset_secs);
            let next = next_occurrence(&trigger, after, &zones).unwrap().expect("周期任务总有下一次");
            prop_assert!(next > after);
            prop_assert!(matches(&trigger, next, &zones).unwrap(), "{} 不是计划时间", next);

            // 暴力：after 之后的第一个整分钟起逐分钟找。
            let minute = 60;
            let mut probe = Timestamp::from_second(after.as_second().div_euclid(minute) * minute + minute).unwrap();
            while !matches(&trigger, probe, &zones).unwrap() {
                probe += SignedDuration::from_secs(minute);
                prop_assert!(probe <= next, "暴力搜索越过了 {}", next);
            }
            prop_assert_eq!(next, probe, "{} 从 {} 起漏了一槽", expr, after);
        }
    }

    /// 上面性质找到的反例：起点已在回拨那段重复墙上时间的后一半（柏林 02:00 CET），后一半
    /// 里的 02:30 还没到，不能跳到第二天。
    #[test]
    fn a_start_inside_the_later_half_still_gets_the_later_twin() {
        let zones = ScriptedZoneResolver::european_2026();
        let trigger = Trigger::Cron {
            expr: "30 2 * * *".into(),
            tz: TimeZone::new("Europe/Berlin"),
        };
        let after: Timestamp = "2026-10-25T01:00:00Z".parse().unwrap();
        let next = next_occurrence(&trigger, after, &zones).unwrap();
        assert_eq!(next, Some("2026-10-25T01:30:00Z".parse().unwrap()));
    }
}
