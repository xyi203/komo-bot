//! 对话列表（`GET /v1/chats`）：主对话固定第一，其余在等你的在前、再按最后一句话的时刻倒序。
//!
//! - **最后一句话**取对话当前分支上最近一条用户或 Komo 的文字（用户输入、最终回复、投进来的话）；
//!   触发器起的输入（定时、监听、任务交回）、工具结果、`!` 命令不算。读最近的 [`SCAN_ENTRIES`] 条
//!   entry，找不到就是空串。
//! - **时刻**取会话行的 `last_message_at`，旧会话回落到 `changed_at`、`created_at`。
//! - **在等你**：有指向这段对话的、还没答复的介入（faulted、崩溃停住、待确认），指向关系见
//!   [`DurableCore::route_of`]。`waitingCount` 是这类介入的条数。
//! - **在跑**：这段对话当前有 Run（含停在等你上的）。
//! - **绑定的目标**：支线绑了目标（P22）的行带 `goal`（id 与标题）；读取时只看绑定记录与目标，
//!   不核对目标是否结案（结案的目标，旗仍在）。已归档的支线本来就不在列表里，绑定自然看不到。
//! - 支线对话取活着的 `kind = normal` 会话、排除 `source` 以 `chat:` 开头的存量渠道 / 群会话；
//!   最多给 [`MAX_SIDE_CHATS`] 段（等你的在前，所以不会被截掉）。
//! - **已归档**（`GET /v1/chats?archived=true`，[`DurableCore::archived_chats`]）：归档就是逻辑删除
//!   （`deleted` / 还在收尾的 `closing`），内容都在、可恢复；按归档时刻倒序，不带主对话，`waitingCount` 恒为 0。
//! - **按 bot**（`?bot=<id>`，[`DurableCore::bot_chats`]，`docs/redesign-product.md` §4.1）：第一行是这个 bot 的
//!   主对话（它的默认对话，没有就建），其余只要会话行上的 Agent 是它的支线（没写 Agent 的算默认 bot）；归档的同理。
//!   每行都带 `bot`。

use std::collections::HashMap;

use komo_kernel::durable::legacy_events::{MAIN_REPLY_ENTRY, PROJECT_UPDATE_AT};
use komo_kernel::durable::storage::{EntryQuery, SessionQuery};
use komo_kernel::durable::{
    EntryRecord, Message, ScanOrder, SessionCursor, SessionKind, SessionLifecycle, SessionRecord,
};
use komo_kernel::protocol::http::{ChatListResponse, ChatRow};
use komo_kernel::types::chat::is_silent_reply;
use komo_kernel::types::ids::SessionId;
use komo_runtime::durable::harness::{Harness, is_trigger_input};

use super::super::interventions::FaultIndex;
use super::super::sessions::tree::content_text;
use super::super::sessions::{SessionError, time_of};
use super::say::SaySource;
use super::{Route, is_channel_session};
use crate::durable::DurableCore;

/// 最后一句话最多留这么多字（按字符，超出补 `…`）。
pub const PREVIEW_CHARS: usize = 80;
/// 往回读多少条 entry 找最后一句话（一个 Run 里工具调用多时，最终回复前面隔着很多 entry）。
const SCAN_ENTRIES: usize = 64;
/// 列表里最多几段支线对话。
const MAX_SIDE_CHATS: usize = 100;
const SCAN_PAGE: usize = 256;

/// 截断成一行预览：空白折成一个空格，超出 [`PREVIEW_CHARS`] 补 `…`。
pub fn preview(text: &str) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= PREVIEW_CHARS {
        return flat;
    }
    let mut cut: String = flat.chars().take(PREVIEW_CHARS).collect();
    cut.push('…');
    cut
}

/// 回复某一句时，话前面有一行引用（网页 `quote.ts`）：不是这次说的，去掉。
fn without_quote(text: &str) -> &str {
    match text.split_once("\n\n") {
        Some((quote, said))
            if quote.starts_with("> ") && !quote.contains('\n') && !said.trim().is_empty() =>
        {
            said
        }
        _ => text,
    }
}

/// 一条 entry 里"用户或 Komo 说的话"；不是话（工具、系统、触发器的输入、`!` 命令）是 `None`。
fn words(entry: &EntryRecord) -> Option<String> {
    let kind = entry.kind.as_str();
    if kind == MAIN_REPLY_ENTRY {
        return entry
            .data
            .as_ref()
            // 用户自己改动的记录、点的表情，都不算一句话。
            .filter(|data| {
                ![SaySource::Quiet, SaySource::Reaction]
                    .iter()
                    .any(|source| data["source"] == source.as_str())
            })?
            .get("text")?
            .as_str()
            .map(str::to_owned)
            .filter(|text| !text.trim().is_empty());
    }
    if kind == "komo.assistant" {
        return entry
            .model
            .iter()
            .flatten()
            .find_map(|message| match message {
                Message::Assistant(assistant) if !assistant.stop_reason.excluded_from_context() => {
                    let text = assistant
                        .content
                        .iter()
                        .filter_map(|block| match block {
                            komo_kernel::durable::ContentBlock::Text { text, .. } => {
                                Some(text.as_str())
                            }
                            _ => None,
                        })
                        .collect::<Vec<_>>()
                        .join("\n");
                    // 静默的一轮没说话：NO_REPLY 不是最后一句
                    (!text.trim().is_empty() && !is_silent_reply(&text)).then_some(text)
                }
                _ => None,
            });
    }
    // 用户的输入：`komo.user` 与各入口自己的 kind（`cli.input` …）。别的 `komo.*`、`!` 命令、触发器起的
    // 输入（定时、监听、任务交回）不是话。
    let plain = kind == "komo.user" || !(kind.starts_with("komo.") || kind == "branch.summary");
    if !plain || kind == "shell.command" || is_trigger_input(kind) || entry.head.is_some() {
        return None;
    }
    let mut text = entry
        .model
        .iter()
        .flatten()
        .find_map(|message| match message {
            Message::User(user) if user.host_origin().is_none() => {
                Some(content_text(&user.content))
            }
            _ => None,
        })?;
    // 输入正文后面可能补了项目规范（只给模型），切回用户说的话。
    if let Some(at) = entry
        .data
        .as_ref()
        .and_then(|data| data.get(PROJECT_UPDATE_AT))
        .and_then(serde_json::Value::as_u64)
        .map(|at| at as usize)
        && text.is_char_boundary(at)
    {
        text.truncate(at);
    }
    let text = without_quote(&text);
    (!text.trim().is_empty()).then(|| text.to_owned())
}

impl DurableCore {
    /// 对话当前分支上最近一句话（见模块文档）。
    pub async fn last_words(&self, record: &SessionRecord) -> Result<String, SessionError> {
        let mut query = EntryQuery::new(record.current_branch);
        query.order = Some(ScanOrder::Descending);
        let page = self
            .storage
            .scan_entries(&query, SCAN_ENTRIES, None)
            .await?;
        Ok(page
            .items
            .iter()
            .find_map(words)
            .map(|text| preview(&text))
            .unwrap_or_default())
    }

    /// 对话列表（见模块文档）。主对话没有就建（同 `/v1/home-session`）。
    pub async fn chats(&self, faults: &FaultIndex) -> Result<ChatListResponse, SessionError> {
        let main = self.resolve_route(Route::Main).await?;
        self.chats_with(faults, main, None).await
    }

    /// 一个 bot 的对话：它的主对话在前（没有就建），再是它名下的支线（排序同 [`Self::chats`]）。
    pub async fn bot_chats(
        &self,
        faults: &FaultIndex,
        bot: &str,
    ) -> Result<ChatListResponse, SessionError> {
        let (main, _) = self.main_session(bot).await?;
        self.chats_with(faults, main, Some(bot)).await
    }

    /// `main` 打头、`bot` 给了就只要它名下支线的对话列表。
    async fn chats_with(
        &self,
        faults: &FaultIndex,
        main: SessionRecord,
        bot: Option<&str>,
    ) -> Result<ChatListResponse, SessionError> {
        let default_main = match bot {
            Some(_) => self.resolve_route(Route::Main).await?.id,
            None => main.id.clone(),
        };

        // 等你的事：每条介入归到它落话的那段对话。
        let mut waiting: HashMap<String, u32> = HashMap::new();
        for session in self.pending_intervention_sessions(faults).await? {
            let chat = match self.route_of(&session).await? {
                Route::Chat(record) => record.id,
                Route::Main => default_main.clone(),
            };
            *waiting.entry(chat).or_default() += 1;
        }

        // 绑了目标的支线（P22）：行上带目标的 id 与标题，网页画小旗。
        let mut goals = self.bound_goals().await?;

        let mut sides = self.side_chats().await?;
        if let Some(bot) = bot {
            sides.retain(|record| self.owned_by(record, bot));
        }
        sides.sort_by(|a, b| {
            let wa = waiting.contains_key(&a.id);
            let wb = waiting.contains_key(&b.id);
            wb.cmp(&wa)
                .then(b.last_message_ms().cmp(&a.last_message_ms()))
                .then(b.id.cmp(&a.id))
        });
        sides.truncate(MAX_SIDE_CHATS);

        let mut chats = Vec::with_capacity(sides.len() + 1);
        let mut waiting_count = 0;
        for (record, is_main) in
            std::iter::once((&main, true)).chain(sides.iter().map(|r| (r, false)))
        {
            let count = waiting.get(&record.id).copied().unwrap_or(0);
            waiting_count += count;
            let goal = if is_main {
                None
            } else {
                goals.remove(&record.id)
            };
            chats.push(self.chat_row(record, is_main, count > 0, goal).await?);
        }
        Ok(ChatListResponse {
            chats,
            waiting_count,
        })
    }

    /// 一个 bot 名下已归档的支线对话与 worker 各几个（侧栏「已归档（n）」的 n）：口径同
    /// [`Self::archived_chats_of`] 与 `GET /v1/bots/{id}/archived-workers`，各按 `chat_cap` / `worker_cap` 截；
    /// 只数不拼行（不读最后一句），比取两份清单省。
    pub async fn archived_count_of(
        &self,
        bot: &str,
        default: &str,
        chat_cap: usize,
        worker_cap: usize,
    ) -> Result<u32, SessionError> {
        let chats = self
            .side_chats_in(&[SessionLifecycle::Deleted, SessionLifecycle::Closing])
            .await?
            .iter()
            .filter(|record| !record.removed && self.owned_by(record, bot))
            .count()
            .min(chat_cap.min(MAX_SIDE_CHATS));
        let query = SessionQuery {
            lifecycles: vec![SessionLifecycle::Closing, SessionLifecycle::Deleted],
            kind: Some(SessionKind::Task),
            order: Some(ScanOrder::Descending),
            ..SessionQuery::default()
        };
        let mut workers = 0usize;
        let mut cursor: Option<SessionCursor> = None;
        'scan: loop {
            let page = self
                .storage
                .scan_sessions(&query, SCAN_PAGE, cursor.as_ref())
                .await?;
            for record in &page.items {
                if record.removed {
                    continue;
                }
                if self.bot_of(record, default).await? == bot {
                    workers += 1;
                    if workers >= worker_cap {
                        break 'scan;
                    }
                }
            }
            match page.next {
                Some(next) => cursor = Some(next),
                None => break,
            }
        }
        Ok(u32::try_from(chats + workers).unwrap_or(u32::MAX))
    }

    /// 已归档的支线；`bot` 给了只要它名下的。删除了的（`removed`）不列。
    pub async fn archived_chats_of(
        &self,
        bot: Option<&str>,
    ) -> Result<ChatListResponse, SessionError> {
        let mut archived = self
            .side_chats_in(&[SessionLifecycle::Deleted, SessionLifecycle::Closing])
            .await?;
        archived.retain(|record| !record.removed);
        if let Some(bot) = bot {
            archived.retain(|record| self.owned_by(record, bot));
        }
        archived.sort_by(|a, b| b.changed_at.cmp(&a.changed_at).then(b.id.cmp(&a.id)));
        archived.truncate(MAX_SIDE_CHATS);
        let mut chats = Vec::with_capacity(archived.len());
        for record in &archived {
            chats.push(self.chat_row(record, false, false, None).await?);
        }
        Ok(ChatListResponse {
            chats,
            waiting_count: 0,
        })
    }

    async fn chat_row(
        &self,
        record: &SessionRecord,
        is_main: bool,
        waiting: bool,
        goal: Option<komo_kernel::protocol::http::ChatGoal>,
    ) -> Result<ChatRow, SessionError> {
        let live = Harness::live(&*self.storage, record.current_branch).await?;
        Ok(ChatRow {
            id: SessionId::from_raw(record.id.clone()),
            main: is_main,
            title: match (&record.title, is_main) {
                (Some(title), _) if !title.trim().is_empty() => title.clone(),
                (_, true) => "主对话".to_owned(),
                (_, false) => "新对话".to_owned(),
            },
            last_message: self.last_words(record).await?,
            last_message_at: time_of(record.last_message_ms()),
            waiting,
            running: live.run.is_some(),
            goal,
            bot: record.agent.clone().or_else(|| self.default_agent()),
        })
    }

    /// 会话行上的 Agent 是 `bot`（没写的算默认 bot）。
    fn owned_by(&self, record: &SessionRecord, bot: &str) -> bool {
        match &record.agent {
            Some(agent) => agent == bot,
            None => self.default_agent().as_deref() == Some(bot),
        }
    }

    /// 活着的支线对话（`kind = normal`，排除渠道 / 群的存量会话与看不见的后台会话），次序不定。
    async fn side_chats(&self) -> Result<Vec<SessionRecord>, SessionError> {
        self.side_chats_in(&[SessionLifecycle::Active]).await
    }

    /// 生命周期在 `lifecycles` 里的支线对话，次序不定。
    async fn side_chats_in(
        &self,
        lifecycles: &[SessionLifecycle],
    ) -> Result<Vec<SessionRecord>, SessionError> {
        let query = SessionQuery {
            lifecycles: lifecycles.to_vec(),
            kind: Some(SessionKind::Normal),
            order: Some(ScanOrder::Descending),
            ..SessionQuery::default()
        };
        let mut found = Vec::new();
        let mut cursor: Option<SessionCursor> = None;
        loop {
            let page = self
                .storage
                .scan_sessions(&query, SCAN_PAGE, cursor.as_ref())
                .await?;
            found.extend(
                page.items
                    .into_iter()
                    .filter(|record| !is_channel_session(record) && !record.hidden),
            );
            match page.next {
                Some(next) => cursor = Some(next),
                None => return Ok(found),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::without_quote;

    #[test]
    fn the_quote_in_front_of_a_reply_is_not_what_was_said() {
        assert_eq!(
            without_quote("> 建好了\n\n改成 10 点\n\n谢谢"),
            "改成 10 点\n\n谢谢"
        );
        for plain in ["在吗", "> 只有引用", "> 两行\n> 引用\n\n自己写的"] {
            assert_eq!(without_quote(plain), plain);
        }
    }
}
