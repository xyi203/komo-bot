//! `tools.memory`：查以前的事，改 bot 自己的文档。

use async_trait::async_trait;
use komo_kernel::protocol::http::{
    CommandReply, MemoryEditOp, MemoryEditRequest, MemoryLineOp, MemoryReadRequest,
    MemoryRecallHit, MemoryRecallRequest, SessionSearchHit, SessionSearchQuery,
};
use komo_kernel::types::memory::MEMORY_QUERY_MARKER;
use serde::{Deserialize, Serialize};

use super::{Action, Call, Effect, text};
use crate::error::{OperationError, OperationResult};
use crate::memory::{docs, ops};

#[derive(Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Memory {
    Recall {
        query: String,
        #[serde(default)]
        limit: Option<u32>,
    },
    Search {
        query: String,
        #[serde(default)]
        limit: Option<u32>,
    },
    Read {
        #[serde(default)]
        topic: Option<String>,
        #[serde(default)]
        shared: bool,
        #[serde(default)]
        session: Option<String>,
        #[serde(default)]
        query: Option<String>,
        #[serde(default)]
        from: Option<usize>,
    },
    Edit {
        ops: Vec<MemoryLineOp>,
        #[serde(default)]
        shared: bool,
    },
    Write {
        topic: String,
        text: String,
    },
}

/// `read` / `write` 的主题名里，指 `SOUL.md` 与 `memory/archive.md` 的两个。
const SOUL: &str = "soul";
const ARCHIVE: &str = "archive";

#[async_trait]
impl Action for Memory {
    const NAME: &'static str = "memory";
    const DESCRIPTION: &'static str = "查以前的事，改你自己的记忆和身份说明。\n\
        - recall { query }：按一句话查长期记忆\n\
        - search { query }：在以前的对话里找关键词，给出会话编号和片段\n\
        - read {}：MEMORY.md 和主题列表；{ topic } 读一份主题，archive 是移走的旧行；{ session, query?, from? } 读那次对话的原文\n\
        - edit { ops: [{ add: \"一行\" }, { replace: [\"原文\", \"新的一行\"] }, { forget: \"原文\" }], shared? }：改 MEMORY.md，全成或全不成\n\
        - write { topic, text }：整份写一份主题；topic 是 soul 时换掉你的身份说明 SOUL.md";

    fn parameters() -> serde_json::Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "action": { "type": "string", "enum": ["recall", "search", "read", "edit", "write"] },
                "query": { "type": "string", "description": "recall：一句话；search：关键词，空格分开的要同时出现；read 会话时从最近一处命中开始" },
                "limit": { "type": "integer", "minimum": 1, "description": "最多几条" },
                "topic": { "type": "string", "description": "主题名，一个词；read 还认 archive，write 还认 soul" },
                "text": { "type": "string", "description": "write 的整份正文" },
                "ops": {
                    "type": "array",
                    "description": "改哪几行。一行一事，日期自动补；临时的在行尾写「 · until: YYYY-MM-DD」。原文照 MEMORY 里那行抄，开头的「- 日期 」可以不写",
                    "items": {
                        "type": "object",
                        "properties": {
                            "add": { "type": "string" },
                            "replace": { "type": "array", "items": { "type": "string" }, "description": "[原文, 新的一行]" },
                            "forget": { "type": "string" }
                        },
                        "additionalProperties": false
                    }
                },
                "shared": { "type": "boolean", "description": "关于用户本人、所有 bot 共用的那份记忆" },
                "session": { "type": "string", "description": "search 给出的会话编号" },
                "from": { "type": "integer", "minimum": 1, "description": "从第几条消息读起" }
            },
            "required": ["action"],
            "additionalProperties": false
        })
    }

    fn effect(&self) -> Effect {
        match self {
            Memory::Recall { .. } | Memory::Search { .. } | Memory::Read { .. } => Effect::Read,
            Memory::Edit { .. } | Memory::Write { .. } => Effect::Write,
        }
    }

    async fn run(self, call: &Call) -> OperationResult<CommandReply> {
        let memories = call.app.memories();
        let session = Some(call.who.session.clone());
        let run = Some(call.who.run.clone());
        Ok(match self {
            Memory::Recall { query, limit } => {
                let request = MemoryRecallRequest {
                    query,
                    limit,
                    session,
                    run,
                    agent: None,
                };
                let hits = ops::recall(memories, request).await?.hits;
                if hits.is_empty() {
                    return Ok(text("没有相关记忆"));
                }
                let lines: Vec<String> = hits.iter().map(recalled).collect();
                // 自动记忆靠这一行认出「这是查出来的旧记忆」，不当成新证据再记一遍。
                text(format!("{MEMORY_QUERY_MARKER}\n{}", lines.join("\n")))
            }
            Memory::Search { query, limit } => {
                let query = SessionSearchQuery { q: query, limit };
                let hits = call.app.chats().search_sessions(query).await?.hits;
                if hits.is_empty() {
                    return Ok(text("没有匹配的会话"));
                }
                let blocks: Vec<String> = hits.iter().map(found).collect();
                text(blocks.join("\n"))
            }
            Memory::Read {
                session: Some(id),
                query,
                from,
                topic: None,
                shared: false,
            } => text(
                call.app
                    .chats()
                    .read_session(&id, query.as_deref(), from)
                    .await?,
            ),
            Memory::Read {
                topic,
                shared,
                session: None,
                query: None,
                from: None,
            } => {
                let archive = topic.as_deref().map(str::trim) == Some(ARCHIVE);
                let request = MemoryReadRequest {
                    topic: topic.filter(|_| !archive),
                    archive,
                    shared,
                    session,
                    run,
                    agent: None,
                };
                text(docs::read(memories, request).await?)
            }
            Memory::Read { .. } => {
                return Err(OperationError::invalid(
                    "读文档给 topic / shared，读以前的对话给 session（可带 query、from），两边不能混",
                ));
            }
            Memory::Edit { ops, shared } => {
                if ops.is_empty() {
                    return Err(OperationError::invalid("ops 是空的：写要改哪几行"));
                }
                let request = MemoryEditRequest {
                    op: MemoryEditOp::Apply { ops },
                    shared,
                    session,
                    run,
                    agent: None,
                };
                text(docs::edit(memories, request).await?)
            }
            Memory::Write { topic, text: body } => {
                if let Some(reason) = polluted(&body) {
                    return Err(OperationError::invalid(format!("没有写入：{reason}")));
                }
                let op = if topic.trim().eq_ignore_ascii_case(SOUL) {
                    MemoryEditOp::Soul { text: body }
                } else {
                    MemoryEditOp::Write { topic, text: body }
                };
                let request = MemoryEditRequest {
                    op,
                    shared: false,
                    session,
                    run,
                    agent: None,
                };
                text(docs::edit(memories, request).await?)
            }
        })
    }
}

fn recalled(hit: &MemoryRecallHit) -> String {
    [
        format!("hindsight:{}", hit.id),
        hit.score
            .map_or_else(|| "-".to_owned(), |score| format!("{score:.2}")),
        hit.kind.clone().unwrap_or_else(|| "-".to_owned()),
        // 只到天，按 UTC 写：Hindsight 给的是带时区的时刻，这里不假装知道用户在哪个时区。
        hit.at.map_or_else(
            || "-".to_owned(),
            |at| at.to_string().chars().take(10).collect(),
        ),
        hit.text.replace(['\t', '\r', '\n'], " "),
    ]
    .join("\t")
}

fn found(hit: &SessionSearchHit) -> String {
    let title = if hit.title.is_empty() {
        "（无标题）"
    } else {
        &hit.title
    };
    let mut out = format!(
        "{} · {} · {title}\n  最近命中 {} · {} 处",
        hit.session,
        hit.kind,
        super::stamp(hit.matched_at),
        hit.matches
    );
    if let Some(task) = &hit.task {
        out.push_str(&format!(" · 任务 {task}"));
    }
    if let Some(parent) = &hit.parent_session {
        out.push_str(&format!(" · 派它的会话 {parent}"));
    }
    for snippet in &hit.snippets {
        out.push_str(&format!("\n  {snippet}"));
    }
    out
}

/// 正文像不像被污染了：把读出来的投影原样写回，或把工具输出的抬头一起抄进来。像就回原因。
fn polluted(text: &str) -> Option<String> {
    if text
        .trim_start()
        .starts_with(crate::bot_files::PROJECTION_MARK)
    {
        return Some(
            "开头是「<!-- komo 生成」说明行：这是读出来的投影，不是正文；去掉说明行再写".into(),
        );
    }
    text.lines().enumerate().find_map(|(number, line)| {
        ["[bash · ", "[codemode · ", "exit=0 stdout="]
            .iter()
            .find(|head| line.starts_with(**head))
            .map(|head| {
                format!(
                    "第 {} 行以「{}」开头：这是工具输出的抬头，只留正文再写",
                    number + 1,
                    head.trim_end()
                )
            })
    })
}
