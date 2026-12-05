//! Tidy-up 的纯逻辑（`docs/lean.md` §7.9）：引用号、模型输入、三种操作的逐条校验与应用。
//!
//! 这个 Run 没有工具，模型只回一个 JSON 数组。校验针对**应用那一刻**的 `MEMORY.md`：模型想的这段时间里
//! 文件可能被人或 bot 改过，引用号（行号 + 内容哈希）对不上的行直接跳过。没有"新增或改写措辞"的操作——
//! 新行只来自正常对话。

use std::collections::{BTreeMap, BTreeSet};

use jiff::civil::Date;
use komo_kernel::types::digest::ContentHash;
use komo_matters::looks_like_secret;
use serde_json::Value;

use super::{archive_entry, has_date, is_item, join_lines};

/// 带"长期"口气的用语：这样的行是主人的规则、偏好或决定，Tidy-up 不能动。
const DURABLE_PHRASES: [&str; 14] = [
    "总是",
    "永远",
    "从现在起",
    "从现在开始",
    "以后都",
    "以后一律",
    "一律",
    "绝不",
    "务必",
    "主人定",
    "主人决定",
    "主人要求",
    "always",
    "never",
];

const RETIRE_REASONS: [&str; 4] = ["stale", "done", "wrong", "not-a-lesson"];
const MERGE_MIN: usize = 2;
const MERGE_MAX: usize = 8;

/// 行的引用号：`L<行号>#<内容哈希前六位>`。哈希按去掉首尾空白的原文算。
pub fn reference(number: usize, line: &str) -> String {
    let hash = ContentHash::of_str(line.trim());
    format!("L{number}#{}", &hash.as_str()[..6])
}

fn parse_reference(raw: &str) -> Option<(usize, &str)> {
    let rest = raw.trim().strip_prefix('L')?;
    let (number, hash) = rest.split_once('#')?;
    Some((number.parse().ok().filter(|n| *n > 0)?, hash))
}

/// 这一行为什么不能被 Tidy-up 动；`None` = 可以动。
pub fn protection(line: &str) -> Option<&'static str> {
    if !is_item(line) {
        return Some("标题和空行不能动");
    }
    if looks_like_secret(line) {
        return Some("疑似密钥的行不能动");
    }
    if !has_date(line) {
        return Some("没有日期的行不能动");
    }
    let lowered = line.to_lowercase();
    if DURABLE_PHRASES
        .iter()
        .any(|phrase| lowered.contains(phrase))
    {
        return Some("主人的规则、偏好、决定（带长期用语）不能动");
    }
    None
}

/// 看起来是工作状态的行（PR 号、SHA、worker id、"第 N 轮"、pending / merged 之类）。只用来在输入里
/// 提个醒，不参与校验。
pub fn looks_like_work_state(line: &str) -> bool {
    let lowered = line.to_lowercase();
    if [
        "pr #",
        "pr#",
        "worker #",
        "worker#",
        "pending",
        "merged",
        "in-progress",
        "wip",
    ]
    .iter()
    .any(|word| lowered.contains(word))
    {
        return true;
    }
    if line
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|word| {
            (7..=40).contains(&word.len())
                && word.chars().all(|c| c.is_ascii_hexdigit())
                && word.chars().any(|c| c.is_ascii_digit())
                && word.chars().any(|c| c.is_ascii_alphabetic())
        })
    {
        return true;
    }
    let chars: Vec<char> = line.chars().collect();
    chars.iter().enumerate().any(|(at, c)| {
        *c == '第' && {
            let digits = chars[at + 1..]
                .iter()
                .skip_while(|c| **c == ' ')
                .take_while(|c| c.is_ascii_digit())
                .count();
            digits > 0
                && chars[at + 1..]
                    .iter()
                    .skip_while(|c| **c == ' ')
                    .skip(digits)
                    .find(|c| **c != ' ')
                    == Some(&'轮')
        }
    })
}

/// 给模型看的 `MEMORY.md`：每个非空行前面一个引用号；疑似工作状态的行后面标一下。
pub fn listing(memory: &str) -> String {
    memory
        .lines()
        .enumerate()
        .filter(|(_, line)| !line.trim().is_empty())
        .map(|(at, line)| {
            let mark = if is_item(line) && looks_like_work_state(line) {
                "  [疑似工作状态]"
            } else {
                ""
            };
            format!("{} {}{mark}", reference(at + 1, line), line.trim_end())
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub const SYSTEM_PROMPT: &str = "你在整理一个 Agent 的长期记忆文件 MEMORY.md：一行一事，带日期，新的在前。\n\
你没有工具，只回一个 JSON 数组，不要任何别的文字；没有要改的就回 []。每个元素是下面三种操作之一：\n\
{\"op\":\"merge\",\"lines\":[\"L3#…\",\"L9#…\"],\"keep\":\"L9#…\"}   说同一件事的 2–8 行；keep 那行原文保留，其余移进 archive\n\
{\"op\":\"retire\",\"line\":\"L7#…\",\"reason\":\"stale|done|wrong|not-a-lesson\"}   不再成立，或算不上经验，移进 archive\n\
{\"op\":\"demote\",\"lines\":[\"L12#…\"],\"topic\":\"主题名\"} 或 {\"op\":\"demote\",\"range\":[\"L20#…\",\"L45#…\"],\"topic\":\"主题名\"}   \
不是每次对话都要的细节，原文挪到 memory/<主题名>.md；主题名是小写英文词，用 - 连接\n\
规则：\n\
- 引用号照输入原样写；不要新增行，也不要改写任何一行的措辞。\n\
- 主人的规则、偏好、决定，带“总是 / 永远不 / 从现在起”这类长期用语的行，没有日期的行，疑似密钥的行：不要动。\n\
- 一次最多移走全部行数的 1/4（merge 与 retire 合计）；demote 不限。\n\
- 标了 [疑似工作状态] 的行（PR 号、SHA、worker id、第 N 轮、pending / merged 这类）：工作状态应该放在 Item 和 journal 里，不属于长期记忆，请 retire 或 demote。\n\
- 材料里还有主题文件、archive 的结尾和上次整理以来的对话，只用来判断哪些行已经过时、重复或已被取代。";

/// 模型输入用的材料；各段已按字数裁好。
pub struct Material<'a> {
    pub memory: &'a str,
    pub topics: &'a [(String, String)],
    pub archive: &'a str,
    pub talk: &'a str,
}

const TOPIC_CHARS: usize = 3000;
const ARCHIVE_TAIL_LINES: usize = 30;

fn clip(text: &str, max: usize) -> String {
    let text = text.trim();
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let head: String = text.chars().take(max).collect();
    format!("{head}…（后面略）")
}

pub fn input(material: &Material<'_>) -> String {
    let mut out = format!(
        "## MEMORY.md（每行前面是引用号）\n{}\n",
        listing(material.memory)
    );
    for (name, text) in material.topics {
        out.push_str(&format!(
            "\n## memory/{name}.md\n{}\n",
            clip(text, TOPIC_CHARS)
        ));
    }
    let archive: Vec<&str> = material.archive.lines().collect();
    let tail = &archive[archive.len().saturating_sub(ARCHIVE_TAIL_LINES)..];
    if !tail.is_empty() {
        out.push_str(&format!(
            "\n## memory/archive.md 的最后 {} 行（已经移走的）\n{}\n",
            tail.len(),
            tail.join("\n")
        ));
    }
    if !material.talk.trim().is_empty() {
        out.push_str(&format!(
            "\n## 上次整理以来的对话（按会话、最新在前）\n{}\n",
            material.talk.trim()
        ));
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MoveKind {
    Merge,
    Retire,
    Demote,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Dest {
    /// 进 archive，带原因。
    Archive(String),
    /// 原文挪到 `memory/<主题>.md`。
    Topic(String),
}

/// 一条通过校验的操作：要从 `MEMORY.md` 里拿走哪些行（零基行号）和它们的去处。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Move {
    pub kind: MoveKind,
    pub lines: Vec<usize>,
    pub dest: Dest,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Plan {
    pub moves: Vec<Move>,
    /// 被跳过的操作（原样的 JSON）和原因。
    pub skipped: Vec<(String, String)>,
    /// 模型回了几条操作。
    pub proposed: usize,
}

impl Plan {
    /// 回了操作、却一条都没通过：算失败（连续 10 次自动关）。
    pub fn all_rejected(&self) -> bool {
        self.proposed > 0 && self.moves.is_empty()
    }
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
#[error("{0}")]
pub struct PlanError(pub String);

fn extract_array(text: &str) -> Result<Vec<Value>, PlanError> {
    let (Some(start), Some(end)) = (text.find('['), text.rfind(']')) else {
        return Err(PlanError("回的不是 JSON 数组".into()));
    };
    if end < start {
        return Err(PlanError("回的不是 JSON 数组".into()));
    }
    match serde_json::from_str::<Value>(&text[start..=end]) {
        Ok(Value::Array(items)) => Ok(items),
        Ok(_) => Err(PlanError("回的不是 JSON 数组".into())),
        Err(error) => Err(PlanError(format!("JSON 解不开：{error}"))),
    }
}

struct Resolved {
    kind: MoveKind,
    moved: Vec<usize>,
    named: Vec<usize>,
    dest: Dest,
}

fn strings(value: Option<&Value>) -> Option<Vec<String>> {
    value?
        .as_array()?
        .iter()
        .map(|item| item.as_str().map(str::to_owned))
        .collect()
}

fn valid_topic(topic: &str) -> bool {
    !topic.is_empty()
        && topic != "archive"
        && topic != "journal"
        && topic.split('-').all(|word| {
            !word.is_empty()
                && word.chars().next().is_some_and(|c| c.is_ascii_lowercase())
                && word
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        })
}

struct Check<'a> {
    lines: Vec<&'a str>,
    counts: BTreeMap<&'a str, usize>,
}

impl Check<'_> {
    fn locate(&self, raw: &str) -> Result<usize, String> {
        let (number, hash) =
            parse_reference(raw).ok_or_else(|| format!("引用号 `{raw}` 写法不对"))?;
        let line = self
            .lines
            .get(number - 1)
            .ok_or_else(|| format!("引用号 {raw} 对不上当前文件（行已变）"))?;
        if !reference(number, line).ends_with(&format!("#{hash}")) {
            return Err(format!("引用号 {raw} 对不上当前文件（行已变）"));
        }
        Ok(number - 1)
    }

    fn locate_all(&self, raws: &[String]) -> Result<Vec<usize>, String> {
        let mut seen = BTreeSet::new();
        let mut out = Vec::new();
        for raw in raws {
            let at = self.locate(raw)?;
            if !seen.insert(at) {
                return Err(format!("{raw} 在同一个操作里写了两次"));
            }
            out.push(at);
        }
        Ok(out)
    }

    fn movable(&self, at: usize) -> Result<(), String> {
        let line = self.lines[at];
        if let Some(why) = protection(line) {
            return Err(format!("第 {} 行：{why}", at + 1));
        }
        if self.counts.get(line.trim()).copied().unwrap_or(0) > 1 {
            return Err(format!(
                "第 {} 行的原文在文件里出现了多次，认不准是哪一行",
                at + 1
            ));
        }
        Ok(())
    }

    fn resolve(&self, op: &Value) -> Result<Resolved, String> {
        let kind = op.get("op").and_then(Value::as_str).unwrap_or_default();
        match kind {
            "merge" => {
                let raws = strings(op.get("lines")).ok_or("merge 要有 lines（引用号数组）")?;
                let keep = op
                    .get("keep")
                    .and_then(Value::as_str)
                    .ok_or("merge 要有 keep")?;
                if !(MERGE_MIN..=MERGE_MAX).contains(&raws.len()) {
                    return Err(format!(
                        "merge 要 {MERGE_MIN}–{MERGE_MAX} 行，给了 {}",
                        raws.len()
                    ));
                }
                if !raws.iter().any(|raw| raw.trim() == keep.trim()) {
                    return Err("keep 必须是 lines 里的一行".into());
                }
                let named = self.locate_all(&raws)?;
                let kept = self.locate(keep)?;
                let moved: Vec<usize> = named.iter().copied().filter(|at| *at != kept).collect();
                for at in &moved {
                    self.movable(*at)?;
                }
                Ok(Resolved {
                    kind: MoveKind::Merge,
                    moved,
                    named,
                    dest: Dest::Archive("merge".into()),
                })
            }
            "retire" => {
                let raw = op
                    .get("line")
                    .and_then(Value::as_str)
                    .ok_or("retire 要有 line")?;
                let reason = op.get("reason").and_then(Value::as_str).unwrap_or_default();
                if !RETIRE_REASONS.contains(&reason) {
                    return Err(format!(
                        "retire 的 reason 要是 {} 之一",
                        RETIRE_REASONS.join(" / ")
                    ));
                }
                let at = self.locate(raw)?;
                self.movable(at)?;
                Ok(Resolved {
                    kind: MoveKind::Retire,
                    moved: vec![at],
                    named: vec![at],
                    dest: Dest::Archive(format!("retire:{reason}")),
                })
            }
            "demote" => {
                let topic = op
                    .get("topic")
                    .and_then(Value::as_str)
                    .ok_or("demote 要有 topic")?;
                if !valid_topic(topic) {
                    return Err(format!(
                        "主题名 `{topic}` 不合规：小写英文词，用 - 连接，不能叫 archive 或 journal"
                    ));
                }
                let (named, moved) = match (strings(op.get("lines")), strings(op.get("range"))) {
                    (Some(raws), None) if !raws.is_empty() => {
                        let at = self.locate_all(&raws)?;
                        (at.clone(), at)
                    }
                    (None, Some(range)) if range.len() == 2 => {
                        let (from, to) = (self.locate(&range[0])?, self.locate(&range[1])?);
                        if from > to {
                            return Err("range 的起点在终点后面".into());
                        }
                        let moved: Vec<usize> =
                            (from..=to).filter(|at| is_item(self.lines[*at])).collect();
                        if moved.is_empty() {
                            return Err("range 里没有可挪的行".into());
                        }
                        ((from..=to).collect(), moved)
                    }
                    _ => {
                        return Err(
                            "demote 要给 lines（引用号数组）或 range（起止两个引用号）".into()
                        );
                    }
                };
                for at in &moved {
                    self.movable(*at)?;
                }
                Ok(Resolved {
                    kind: MoveKind::Demote,
                    moved,
                    named,
                    dest: Dest::Topic(topic.to_owned()),
                })
            }
            other => Err(format!(
                "不认识的操作 `{other}`：只有 merge / retire / demote"
            )),
        }
    }
}

/// 把模型的回答校验成一份计划。`memory` 是**现在**的 `MEMORY.md`。回的不是 JSON 数组是 `Err`；
/// 单条操作不合规只是跳过并记下原因。
pub fn plan(memory: &str, reply: &str) -> Result<Plan, PlanError> {
    let ops = extract_array(reply)?;
    let lines: Vec<&str> = memory.lines().collect();
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for line in lines.iter().filter(|line| is_item(line)) {
        *counts.entry(line.trim()).or_default() += 1;
    }
    let cap = counts.values().sum::<usize>() / 4;
    let check = Check { lines, counts };

    let mut resolved: Vec<(String, Result<Resolved, String>)> = ops
        .iter()
        .map(|op| (op.to_string(), check.resolve(op)))
        .collect();

    let mut named: BTreeMap<usize, usize> = BTreeMap::new();
    for (_, result) in &resolved {
        if let Ok(op) = result {
            for at in &op.named {
                *named.entry(*at).or_default() += 1;
            }
        }
    }
    for (_, result) in &mut resolved {
        if let Ok(op) = result
            && let Some(at) = op.named.iter().find(|at| named[*at] > 1)
        {
            *result = Err(format!("第 {} 行被两个操作点名", at + 1));
        }
    }

    let mut plan = Plan {
        proposed: ops.len(),
        ..Plan::default()
    };
    let mut removed = 0;
    let mut truncated = false;
    for (text, result) in resolved {
        let op = match result {
            Ok(op) => op,
            Err(why) => {
                plan.skipped.push((text, why));
                continue;
            }
        };
        if op.kind != MoveKind::Demote {
            let gone = op.moved.len();
            if truncated || removed + gone > cap {
                truncated = true;
                plan.skipped.push((
                    text,
                    format!("超过一次最多移走 1/4 的上限（这份文件最多 {cap} 行）"),
                ));
                continue;
            }
            removed += gone;
        }
        plan.moves.push(Move {
            kind: op.kind,
            lines: op.moved,
            dest: op.dest,
        });
    }
    Ok(plan)
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Applied {
    pub memory: String,
    pub archive: Vec<String>,
    pub topics: BTreeMap<String, Vec<String>>,
    pub merged: usize,
    pub retired: usize,
    pub demoted: usize,
}

impl Applied {
    pub fn summary(&self) -> String {
        format!(
            "tidy-up 合并 {} 行、退休 {} 行、挪到主题文件 {} 行",
            self.merged, self.retired, self.demoted
        )
    }

    pub fn is_empty(&self) -> bool {
        self.merged + self.retired + self.demoted == 0
    }
}

/// 把一份通过校验的计划套在 `memory` 上。
pub fn apply(memory: &str, plan: &Plan, date: Date) -> Applied {
    let lines: Vec<&str> = memory.lines().collect();
    let mut gone: BTreeSet<usize> = BTreeSet::new();
    let mut out = Applied::default();
    for step in &plan.moves {
        for at in &step.lines {
            gone.insert(*at);
            match &step.dest {
                Dest::Archive(reason) => {
                    out.archive
                        .push(archive_entry(date, reason, lines[*at].trim()))
                }
                Dest::Topic(topic) => out
                    .topics
                    .entry(topic.clone())
                    .or_default()
                    .push(lines[*at].trim_end().to_owned()),
            }
        }
        match step.kind {
            MoveKind::Merge => out.merged += step.lines.len(),
            MoveKind::Retire => out.retired += step.lines.len(),
            MoveKind::Demote => out.demoted += step.lines.len(),
        }
    }
    let kept: Vec<&str> = lines
        .iter()
        .enumerate()
        .filter(|(at, _)| !gone.contains(at))
        .map(|(_, line)| *line)
        .collect();
    out.memory = join_lines(&kept);
    out
}
