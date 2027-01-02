//! Telegram 备用入口（`docs/telegram.md`）：网页进不去的时候（隧道断了、登录服务挂了、网页发坏了），只要
//! Gateway 还活着，就能在 Telegram 里跟 Komo 说话、看状态、答复在等你的确认。
//!
//! - **只认一个人**：`[telegram] operator` 那个用户的私聊。别人、群里的消息一律不理，也不回话（不给人试探）。
//! - **收**：长轮询 `getUpdates`（Gateway 主动往外连，不要公开地址）。一句话进默认 bot 的主对话，与网页发消息
//!   同一条路；请求键是 `telegram:<update_id>`，重启后同一个 update 再来一次也只受理一次。
//! - **去哪**：`@bot名 …` 进那个 bot 的主对话；长按「回复」某条消息，进那条消息所属的对话（[`routes`]）；回复
//!   问题卡就是答复它。
//! - **回**：等这条输入结算，把那一轮的文字回复原样发回来（太长按 Telegram 的上限切几段）。
//! - **主动找你**：与浏览器推送同一组时机（[`GatewayState::notify_operator`]）——停住的运行在问你、定时结果、
//!   不是你发起的那一轮说了话。
//! - **命令**：`/status`、`/bots`、`/pending`、`/resolve` `/abandon`（可带句柄，只有一条能答时省略）。
//!
//! 不做群聊、话题、图片——2026-11-13 删掉的那套渠道里这些都有，备用入口用不上（`docs/redesign.md` P17）。
//! 唯一的按钮是问题卡（`item.ask`）的选项：点一个等同于 `POST /v1/matters/{id}/answer`。

pub mod api;
mod routes;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use komo_app::config::ConfigHolder;
use komo_kernel::protocol::http::{
    InterventionListQuery, InterventionSummary, InterventionVerdict,
};
use komo_kernel::traits::Shutdown;
use komo_kernel::types::agent::{AgentConfig, AgentProfile};
use komo_runtime::durable::harness::InputEntry;
use serde_json::json;

use crate::service::state::GatewayState;
use api::{BotApi, CallbackQuery, DEFAULT_ENDPOINT, Keyboard, Message, Update};
use komo_app::chat::chats::say::origin_of;
use komo_app::chat::submit::{DEFAULT_INPUT_KIND, InputRequest};
use komo_app::notify::{ChatKind, ChatOrigin, NotifyEvent};
use routes::{Route, Routes};

/// 一次长轮询挂多久（秒）。
const POLL_SECS: u64 = 25;
/// 轮询失败后的退避：从 2 秒翻倍到 1 分钟。
const BACKOFF_FIRST: Duration = Duration::from_secs(2);
const BACKOFF_MAX: Duration = Duration::from_secs(60);
/// Telegram 一条消息最多 4096 个字符；留点余量给分段标记。
const MESSAGE_CHARS: usize = 4000;

/// 配好了的 bot。没配 `[telegram]`、或没存 token，Gateway 就没有它。
pub struct Telegram {
    bot: Option<Bot>,
}

struct Bot {
    api: BotApi,
    /// 操作者的用户 id。私聊里 chat id 就是它，发消息也发到这里。
    operator: i64,
    routes: Routes,
}

impl std::fmt::Debug for Telegram {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Telegram")
            .field("enabled", &self.bot.is_some())
            .finish()
    }
}

impl Telegram {
    /// 按启动时的配置造。配了却没有 token 记一条警告，当作没配——别让一个漏填的变量拦住 Gateway 启动。
    /// `runtime_dir` 放「哪条消息属于哪段对话」的账。
    pub fn from_config(config: &ConfigHolder, runtime_dir: &Path) -> Self {
        let snapshot = config.current();
        let Some(telegram) = snapshot.start_only.telegram.as_ref() else {
            return Telegram { bot: None };
        };
        let secrets = config.secrets();
        let Some(token) = secrets
            .get(&telegram.token_env)
            .map(str::trim)
            .filter(|token| !token.is_empty())
        else {
            tracing::warn!(
                env = %telegram.token_env,
                "配了 [telegram]，但没有存 bot token：Telegram 备用入口不开"
            );
            return Telegram { bot: None };
        };
        let endpoint = telegram.endpoint.as_deref().unwrap_or(DEFAULT_ENDPOINT);
        // token 冒号前那段是 bot 的公开 id；后半段是密钥，不能写进账里。
        let bot_id = token.split_once(':').map_or("", |(id, _)| id);
        Telegram {
            bot: Some(Bot {
                api: BotApi::new(endpoint, token, reqwest::Client::new()),
                operator: telegram.operator,
                routes: Routes::open(
                    runtime_dir.join("telegram-routes.json"),
                    format!("{bot_id}:{}", telegram.operator),
                ),
            }),
        }
    }

    pub fn enabled(&self) -> bool {
        self.bot.is_some()
    }

    /// 给操作者发一段话。太长切成几段按顺序发；任何失败只记日志——这是备用通道，不能反过来拖住主流程。
    pub async fn send(&self, text: &str) {
        self.send_routed(text, None, None).await;
    }

    /// 同 [`Self::send`]：`route` 是回复这段话时去哪，每一段都记上；`keyboard` 挂在最后一段。
    async fn send_routed(&self, text: &str, route: Option<Route>, keyboard: Option<&Keyboard>) {
        let Some(bot) = &self.bot else { return };
        let parts = chunks(text, MESSAGE_CHARS);
        let last = parts.len().saturating_sub(1);
        for (at, part) in parts.iter().enumerate() {
            let sent = match keyboard.filter(|_| at == last) {
                Some(keyboard) => {
                    bot.api
                        .send_message_with_keyboard(bot.operator, part, keyboard)
                        .await
                }
                None => bot.api.send_message(bot.operator, part).await,
            };
            match (sent, &route) {
                (Ok(id), Some(route)) => bot.routes.put(id, route.clone()),
                (Ok(_), None) => {}
                (Err(error), _) => {
                    tracing::warn!(%error, "Telegram 消息没发出去");
                    return;
                }
            }
        }
    }

    /// 按纯业务通知自行渲染标题、正文（全文不截断）、出处标签、回网页链接、选项按钮与回复路由。
    /// **立即返回**，后台发。
    pub fn notify_event(self: &Arc<Self>, event: &NotifyEvent, public_url: Option<&str>) {
        if self.bot.is_none() {
            return;
        }
        let (text, route, keyboard) = render_telegram(event, public_url);
        let this = Arc::clone(self);
        tokio::spawn(async move { this.send_routed(&text, route, keyboard.as_ref()).await });
    }
}

fn chat_url(session: &komo_kernel::types::ids::SessionId, kind: ChatKind) -> String {
    match kind {
        ChatKind::Main => "/".to_owned(),
        ChatKind::Side => format!("/chats/{session}"),
    }
}

/// 把纯业务通知渲染成 Telegram 文本、回复路由和可选的内联按钮。
fn render_telegram(
    event: &NotifyEvent,
    public_url: Option<&str>,
) -> (String, Option<Route>, Option<Keyboard>) {
    let (title, body, url, origin, question) = match event {
        NotifyEvent::ItemAsked {
            bot,
            item_id,
            item_title,
            question_id,
            question,
            options,
        } => (
            format!("{bot} 在等你"),
            format!("{item_title}：{question}"),
            format!("/goals/{item_id}"),
            None,
            Some((item_id.to_string(), question_id.clone(), options.clone())),
        ),
        NotifyEvent::InterventionPosted {
            text,
            origin,
            chat_kind,
            ..
        } => (
            format!("{} 在等你", origin.bot),
            text.clone(),
            chat_url(&origin.session, *chat_kind),
            Some(origin),
            None,
        ),
        NotifyEvent::CronPosted {
            text,
            origin,
            chat_kind,
            ..
        } => (
            format!("{} 的定时任务", origin.bot),
            text.clone(),
            chat_url(&origin.session, *chat_kind),
            Some(origin),
            None,
        ),
        NotifyEvent::UnpromptedReply {
            text,
            origin,
            chat_kind,
            ..
        } => (
            origin.bot.clone(),
            text.clone(),
            chat_url(&origin.session, *chat_kind),
            Some(origin),
            None,
        ),
        NotifyEvent::CardPosted {
            bot, text, origin, ..
        } => (
            format!("{} 在等你", origin.bot),
            format!("{text}（在网页上点）"),
            format!("/bots/{bot}"),
            Some(origin),
            None,
        ),
        NotifyEvent::BotLoopExceeded { notice } => (
            "bot 之间来回太多次".to_owned(),
            notice.clone(),
            "/".to_owned(),
            None,
            None,
        ),
    };
    let chat = origin
        .and_then(|origin| origin.chat.as_deref())
        .map(|chat| format!(" · {chat}"))
        .unwrap_or_default();
    let mut text = format!("{title}{chat}\n\n{}", body.trim());
    if let Some(base) = public_url.filter(|base| !base.is_empty()) {
        text.push_str(&format!("\n\n{}{url}", base.trim_end_matches('/')));
    }
    let keyboard: Option<Keyboard> = question.as_ref().map(|(item, id, options)| {
        options
            .iter()
            .enumerate()
            .map(|(at, option)| (option.clone(), callback_data(item, id, at)))
            .collect()
    });
    let route = match (question, origin) {
        (Some((item, id, _)), _) => Some(Route::Question { item, id }),
        (None, Some(origin)) => Some(Route::Session(origin.session.to_string())),
        (None, None) => None,
    };
    (text, route, keyboard)
}

/// 问题卡按钮的 `callback_data`：`ia:<Item id>:<问题句柄>:<第几个选项>`。选项原文不放进去（64 字节放不下），
/// 点的时候按序号回问题里取。
fn callback_data(item: &str, question: &str, option: usize) -> String {
    format!("ia:{item}:{question}:{option}")
}

fn parse_callback_data(data: &str) -> Option<(&str, &str, usize)> {
    let rest = data.strip_prefix("ia:")?;
    let (rest, option) = rest.rsplit_once(':')?;
    let (item, question) = rest.rsplit_once(':')?;
    Some((item, question, option.parse().ok()?))
}

/// 起长轮询（`background::spawn` 里调）。没开就什么都不做。
pub fn spawn(state: &Arc<GatewayState>, shutdown: &Shutdown) {
    if !state.telegram.enabled() {
        return;
    }
    let state = Arc::clone(state);
    let shutdown = shutdown.clone();
    tokio::spawn(async move { poll(state, shutdown).await });
}

async fn poll(state: Arc<GatewayState>, shutdown: Shutdown) {
    let Some(bot) = &state.telegram.bot else {
        return;
    };
    let mut offset = None;
    let mut backoff = BACKOFF_FIRST;
    while !shutdown.is_cancelled() {
        match bot.api.get_updates(offset, POLL_SECS).await {
            Ok(updates) => {
                backoff = BACKOFF_FIRST;
                for update in updates {
                    // 先推进 offset 再处理：处理里出的错不该让同一个 update 被无限重取。重启后没处理完的那条
                    // 会再来一次，靠请求键去重。
                    offset = Some(update.update_id + 1);
                    handle(&state, bot, update).await;
                }
            }
            Err(error) if error.is_fatal() => {
                tracing::error!(%error, "Telegram bot token 不对或 bot 已被删除，备用入口停了");
                return;
            }
            Err(error) => {
                tracing::warn!(%error, ?backoff, "Telegram 长轮询失败，稍后重试");
                tokio::time::sleep(backoff).await;
                backoff = (backoff * 2).min(BACKOFF_MAX);
            }
        }
    }
}

/// 一个 update：只收操作者私聊里的文字。
async fn handle(state: &Arc<GatewayState>, bot: &Bot, update: Update) {
    let operator = bot.operator;
    if let Some(callback) = update.callback_query {
        handle_callback(state, operator, callback).await;
        return;
    }
    let Some(message) = update.message else {
        return;
    };
    if !from_operator(&message, operator) {
        tracing::debug!(chat = message.chat.id, "Telegram：不是操作者的私聊，不理");
        return;
    }
    let Some(text) = message
        .text
        .as_deref()
        .or(message.caption.as_deref())
        .map(str::trim)
        .filter(|text| !text.is_empty())
    else {
        state
            .telegram
            .send("备用入口只收文字。图片和文件请回网页发。")
            .await;
        return;
    };
    if let Some(command) = Command::parse(text) {
        let reply = command.run(state).await;
        state.telegram.send(&reply).await;
        return;
    }
    let replied = message
        .reply_to_message
        .as_ref()
        .map(|original| bot.routes.get(original.message_id));
    if let Some(Some(Route::Question { item, id })) = &replied {
        let reply = answer_card(state, update.update_id, item, id, text).await;
        state.telegram.send(&reply).await;
        return;
    }
    let (target, text) = match mention(&state.snapshot().agent, text) {
        Mention::None => match replied {
            Some(Some(Route::Session(session))) => (Target::Session(session), text),
            Some(_) => (Target::Lost, text),
            None => (Target::Default, text),
        },
        Mention::Bot { id, text } => (Target::Bot(id), text),
        Mention::Refused(why) => {
            state.telegram.send(&why).await;
            return;
        }
    };
    submit(state, bot, update.update_id, &message, target, text).await;
}

/// 一句话进哪段对话。
enum Target {
    /// 默认 bot 的主对话。
    Default,
    /// 回复了一条，但不知道它属于哪段：进默认 bot 的主对话，并说一声。
    Lost,
    /// 这个 bot 的主对话。
    Bot(String),
    Session(String),
}

#[derive(Debug, PartialEq, Eq)]
enum Mention<'a> {
    /// 没点名，整句照发。
    None,
    Bot {
        id: String,
        text: &'a str,
    },
    /// 点了名但发不了，这是原因。
    Refused(String),
}

/// 开头的 `@bot名`。名字可以带空格、后面可以不隔开（中文打字常不隔），所以拿现有的名字去对，取最长的那个。
fn mention<'a>(agents: &AgentConfig, text: &'a str) -> Mention<'a> {
    let Some(rest) = text.strip_prefix('@') else {
        return Mention::None;
    };
    let named: Vec<(&AgentProfile, &'a str)> = agents
        .agents
        .values()
        .filter_map(|bot| {
            Some((
                bot,
                after_name(rest, agents.display_name(bot).trim())
                    .or_else(|| after_name(rest, bot.name.trim()))?,
            ))
        })
        .collect();
    let Some(shortest) = named.iter().map(|(_, after)| after.len()).min() else {
        // 只有一个 bot 时没有点名这回事，`@types/node 怎么升` 就是一句话。
        if agents.agents.len() < 2 {
            return Mention::None;
        }
        return Mention::Refused(format!(
            "没有这个名字的 bot，没发出去。现在有：\n{}\n\n@ 开头就是点名；要原样发这句话，别拿 @ 开头。",
            bot_list(agents)
        ));
    };
    let hits: Vec<_> = named
        .into_iter()
        .filter(|(_, after)| after.len() == shortest)
        .collect();
    let [(bot, after)] = hits.as_slice() else {
        return Mention::Refused(format!(
            "有 {} 个 bot 都叫「{}」，分不清是哪个，没发出去。先在网页里改个名。",
            hits.len(),
            hits[0].0.name
        ));
    };
    let body = after.trim_start_matches(|c: char| c.is_whitespace() || ",，:：、".contains(c));
    if body.is_empty() {
        return Mention::Refused(format!("@{} 后面写上要说的话。", bot.name));
    }
    Mention::Bot {
        id: bot.id.clone(),
        text: body,
    }
}

/// `rest` 以 `name` 开头（不分大小写）时，返回名字后面的部分。英文名后面紧跟字母数字的不算：`@Mainframe`
/// 不是在叫 `Main`。
fn after_name<'a>(rest: &'a str, name: &str) -> Option<&'a str> {
    let mut left = rest.chars();
    for want in name.chars() {
        let got = left.next()?;
        if !got.to_lowercase().eq(want.to_lowercase()) {
            return None;
        }
    }
    let after = left.as_str();
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
    let runs_on =
        name.chars().next_back().is_some_and(word) && after.chars().next().is_some_and(word);
    (!name.is_empty() && !runs_on).then_some(after)
}

fn bot_list(agents: &AgentConfig) -> String {
    agents
        .agents
        .values()
        .map(|bot| {
            let note = if bot.id == agents.default_bot {
                "（默认，不点名就是它）"
            } else {
                ""
            };
            format!("@{}{note}", bot.name)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// 回复了一张问题卡：文字就是答复，等同于 `POST /v1/matters/{id}/answer`。
async fn answer_card(
    state: &Arc<GatewayState>,
    update_id: i64,
    item: &str,
    question: &str,
    text: &str,
) -> String {
    let id = komo_kernel::types::ids::ItemId::from_raw(item);
    match komo_app::item::answer_question(
        state.item_ops(),
        &id,
        question,
        text,
        Some(format!("telegram:{update_id}")),
    )
    .await
    {
        Ok(_) => "已答复。".to_owned(),
        Err(error) => format!("没答上：{}", error.0.message),
    }
}

/// 点了问题卡上的一个选项：等同于 `POST /v1/matters/{id}/answer`。只认操作者本人，别人点了不理也不回。
async fn handle_callback(state: &Arc<GatewayState>, operator: i64, callback: CallbackQuery) {
    let Some(bot) = &state.telegram.bot else {
        return;
    };
    if callback.from.id != operator {
        tracing::debug!(
            from = callback.from.id,
            "Telegram：不是操作者点的按钮，不理"
        );
        return;
    }
    let toast = async {
        let (item, question, option) = callback
            .data
            .as_deref()
            .and_then(parse_callback_data)
            .ok_or_else(|| "看不懂这个按钮".to_owned())?;
        let id = komo_kernel::types::ids::ItemId::from_raw(item);
        let core = state.core().map_err(|error| error.to_string())?;
        let notes = komo_app::item::notes_of(core, &id)
            .await
            .map_err(|error| error.0.message)?;
        let picked = notes
            .iter()
            .find(|note| note.id == question)
            .and_then(|note| note.options.get(option))
            .cloned()
            .ok_or_else(|| "这个问题或选项已经不在了".to_owned())?;
        komo_app::item::answer_question(
            state.item_ops(),
            &id,
            question,
            &picked,
            Some(format!("telegram:callback:{}", callback.id)),
        )
        .await
        .map_err(|error| error.0.message)?;
        Ok::<_, String>(format!("已答复：{picked}"))
    }
    .await;
    let answered = toast.is_ok();
    let text = toast.unwrap_or_else(|error| error);
    let text: String = text.chars().take(190).collect();
    if let Err(error) = bot.api.answer_callback_query(&callback.id, &text).await {
        tracing::warn!(%error, "Telegram：回应按钮失败");
    }
    if answered
        && let Some(message) = &callback.message
        && let Err(error) = bot
            .api
            .clear_keyboard(message.chat.id, message.message_id)
            .await
    {
        tracing::warn!(%error, "Telegram：去掉按钮失败");
    }
}

fn from_operator(message: &Message, operator: i64) -> bool {
    message.chat.kind == "private"
        && message
            .from
            .as_ref()
            .is_some_and(|from| from.id == operator)
}

/// 一句话进 `target` 那段对话；结算后把回复发回来（后台等，不挡下一条 update）。
async fn submit(
    state: &Arc<GatewayState>,
    bot: &Bot,
    update_id: i64,
    message: &Message,
    target: Target,
    text: &str,
) {
    let lost = matches!(target, Target::Lost);
    let accepted = async {
        let core = state.core().map_err(|error| error.to_string())?;
        let config = state.snapshot();
        let record = match &target {
            Target::Session(id) => core.session(id).await,
            Target::Bot(agent) => core.main_session(agent).await.map(|(record, _)| record),
            Target::Default | Target::Lost => core
                .main_session(&config.agent.default_bot)
                .await
                .map(|(record, _)| record),
        }
        .map_err(|error| error.to_string())?;
        let mut request = InputRequest::new(text);
        request.request_id = Some(format!("telegram:{update_id}"));
        request.entry = Some(InputEntry::new(
            DEFAULT_INPUT_KIND,
            Some(json!({ "via": "telegram" })),
        ));
        let accepted = core
            .submit_input(&record.id, request)
            .await
            .map_err(|error| error.to_string())?;
        Ok::<_, String>((accepted, origin_of(&config, &record)))
    }
    .await;
    let (accepted, ChatOrigin { session, label, .. }) = match accepted {
        Ok(accepted) => accepted,
        Err(error) => {
            tracing::warn!(%error, "Telegram 的消息没进对话");
            state.telegram.send(&format!("没收进去：{error}")).await;
            return;
        }
    };
    // 同一个 update 重启后再来一次：原来那条已经在跑或跑完了，它的回复由第一次的等待负责。
    if accepted.deduplicated {
        return;
    }
    let route = Route::Session(session.to_string());
    bot.routes.put(message.message_id, route.clone());
    if lost {
        state
            .telegram
            .send("认不出你回复的那条属于哪段对话（太早了），这句进了默认 bot 的主对话。")
            .await;
    }
    let state = Arc::clone(state);
    tokio::spawn(async move {
        let reply = match state.core() {
            Ok(core) => match core.wait_submission(accepted.submission).await {
                Ok(record) => komo_app::chat::watch::completed_text(&core, &record)
                    .await
                    .unwrap_or_else(|| {
                        "这一轮没有完成（被停下或出错了），回网页看看过程。".to_owned()
                    }),
                Err(error) => format!("等回复时出错了：{error}"),
            },
            Err(error) => format!("等回复时出错了：{error}"),
        };
        let reply = match label {
            Some(label) => format!("【{label}】\n{reply}"),
            None => reply,
        };
        state.telegram.send_routed(&reply, Some(route), None).await;
    });
}

// ------------------------------------------------------------------ 命令

#[derive(Debug, Clone, PartialEq, Eq)]
enum Command {
    Help,
    Status,
    Bots,
    Pending,
    Answer {
        verdict: InterventionVerdict,
        handle: Option<String>,
    },
}

impl Command {
    /// `/命令[@bot名] [参数]`。不以 `/` 开头的不是命令，交给主对话。认不出的命令当 `/help`。
    fn parse(text: &str) -> Option<Command> {
        let rest = text.strip_prefix('/')?;
        let mut words = rest.split_whitespace();
        let name = words.next().unwrap_or_default();
        // 群里或带了 bot 名的写法：`/status@komo_bot`。
        let name = name
            .split('@')
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        let arg = words.next().map(str::to_owned);
        Some(match name.as_str() {
            "status" => Command::Status,
            "bots" => Command::Bots,
            "pending" => Command::Pending,
            other => match InterventionVerdict::parse(other) {
                Some(verdict) => Command::Answer {
                    verdict,
                    handle: arg,
                },
                None => Command::Help,
            },
        })
    }

    async fn run(self, state: &Arc<GatewayState>) -> String {
        match self {
            Command::Help => HELP.to_owned(),
            Command::Status => status(state).await,
            Command::Bots => bot_list(&state.snapshot().agent),
            Command::Pending => match pending(state).await {
                Ok(list) if list.is_empty() => "没有在等你答复的。".to_owned(),
                Ok(list) => list.iter().map(describe).collect::<Vec<_>>().join("\n\n"),
                Err(error) => format!("读不出待处理清单：{error}"),
            },
            Command::Answer { verdict, handle } => answer(state, verdict, handle.as_deref()).await,
        }
    }
}

const HELP: &str = "直接发文字就是在主对话里说话。\n\
@bot名 加上要说的话，发给那个 bot\n\
长按一条消息选「回复」，接着它那段对话说；回复一个提问就是答复它\n\n\
/bots 看有哪些 bot\n\
/status 看 Gateway 在不在、有几条在等你\n\
/pending 列出在等你答复的\n\
/resolve /abandon 答复卡住的运行（在等的只有一条时可以不带句柄）";

async fn status(state: &Arc<GatewayState>) -> String {
    let started = state.started_at.to_string();
    let waiting = match pending(state).await {
        Ok(list) => format!("{} 条", list.len()),
        Err(error) => format!("读不出（{error}）"),
    };
    format!(
        "Komo Gateway 在跑\n版本 {}\n启动于 {started}\n在等你答复：{waiting}",
        env!("CARGO_PKG_VERSION")
    )
}

async fn pending(state: &Arc<GatewayState>) -> Result<Vec<InterventionSummary>, String> {
    state
        .chats()
        .interventions(&InterventionListQuery::default())
        .await
        .map_err(|error| error.to_string())
}

fn describe(item: &InterventionSummary) -> String {
    let verdicts = item
        .verdicts
        .iter()
        .map(|verdict| format!("/{} {}", verdict.as_str(), item.handle))
        .collect::<Vec<_>>()
        .join("  ");
    format!(
        "【{}】{}\n{}",
        item.kind.as_str(),
        item.question.trim(),
        verdicts
    )
}

/// 答复。没给句柄时：在等的里面能答这个结论的恰好一条就答它，否则列出来让人挑。
async fn answer(
    state: &Arc<GatewayState>,
    verdict: InterventionVerdict,
    handle: Option<&str>,
) -> String {
    let handle = match handle {
        Some(handle) => handle.to_owned(),
        None => {
            let list = match pending(state).await {
                Ok(list) => list,
                Err(error) => return format!("读不出待处理清单：{error}"),
            };
            let candidates: Vec<_> = list
                .into_iter()
                .filter(|item| item.verdicts.contains(&verdict))
                .collect();
            match candidates.as_slice() {
                [] => return format!("没有能 /{} 的。", verdict.as_str()),
                [only] => only.handle.clone(),
                many => {
                    return format!(
                        "有 {} 条能 /{}，带上句柄：\n\n{}",
                        many.len(),
                        verdict.as_str(),
                        many.iter().map(describe).collect::<Vec<_>>().join("\n\n")
                    );
                }
            }
        }
    };
    match state.chats().answer_intervention(&handle, verdict).await {
        Ok(answered) => answered.note,
        Err(error) => format!("没答上：{error}"),
    }
}

/// 按字符数切段，尽量在换行处断开。
fn chunks(text: &str, limit: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = text.trim();
    while !rest.is_empty() {
        if rest.chars().count() <= limit {
            out.push(rest.to_owned());
            break;
        }
        let cut = rest
            .char_indices()
            .nth(limit)
            .map_or(rest.len(), |(index, _)| index);
        let head = &rest[..cut];
        let at = head.rfind('\n').filter(|at| *at > cut / 2).unwrap_or(cut);
        out.push(rest[..at].trim_end().to_owned());
        rest = rest[at..].trim_start();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_question_button_round_trips_through_callback_data() {
        let item = "0192f3a4-7b1c-7d2e-8a3f-4b5c6d7e8f90";
        let data = callback_data(item, "q12", 3);
        assert!(data.len() <= 64, "Bot API 只收 64 字节：{data}");
        assert_eq!(parse_callback_data(&data), Some((item, "q12", 3)));
        assert_eq!(parse_callback_data("别的按钮"), None);
        assert_eq!(parse_callback_data("ia:x:q1:不是数字"), None);
    }

    fn agents(names: &[&str]) -> AgentConfig {
        let agents = names.iter().enumerate().map(|(at, name)| {
            let id = format!("bot-{at}");
            let profile: AgentProfile =
                serde_json::from_value(json!({ "id": id, "name": name })).unwrap();
            (id, profile)
        });
        AgentConfig {
            default_bot: "bot-0".into(),
            agents: agents.collect(),
        }
    }

    fn to(id: &str, text: &'static str) -> Mention<'static> {
        Mention::Bot {
            id: id.into(),
            text,
        }
    }

    #[test]
    fn a_mention_takes_the_longest_name_with_or_without_a_gap() {
        let bots = agents(&["Main", "研究", "研究员", "Main Two"]);
        assert_eq!(mention(&bots, "帮我看看 @研究"), Mention::None);
        assert_eq!(mention(&bots, "@研究员帮我查"), to("bot-2", "帮我查"));
        assert_eq!(mention(&bots, "@研究：查一下"), to("bot-1", "查一下"));
        assert_eq!(mention(&bots, "@main 在吗"), to("bot-0", "在吗"));
        assert_eq!(mention(&bots, "@main two hi"), to("bot-3", "hi"));
        assert!(matches!(
            mention(&bots, "@Mainframe 坏了"),
            Mention::Refused(_)
        ));
        assert!(matches!(mention(&bots, "@研究员"), Mention::Refused(_)));
    }

    #[test]
    fn a_lone_bot_leaves_text_that_starts_with_an_at_sign_alone() {
        let bots = agents(&["Main"]);
        assert_eq!(mention(&bots, "@types/node 怎么升"), Mention::None);
        assert_eq!(mention(&bots, "@Main 怎么升"), to("bot-0", "怎么升"));
    }

    #[test]
    fn two_bots_with_the_same_name_are_not_guessed_between() {
        let bots = agents(&["Main", "同名", "同名"]);
        let Mention::Refused(why) = mention(&bots, "@同名 在吗") else {
            panic!("该拒绝");
        };
        assert!(why.contains("2 个"), "{why}");
    }

    #[test]
    fn plain_text_is_not_a_command() {
        assert_eq!(Command::parse("帮我看下发布"), None);
        assert_eq!(Command::parse("/status"), Some(Command::Status));
        assert_eq!(Command::parse("/status@komo_bot"), Some(Command::Status));
        assert_eq!(Command::parse("/PENDING"), Some(Command::Pending));
        assert_eq!(Command::parse("/start"), Some(Command::Help));
    }

    #[test]
    fn a_verdict_command_takes_an_optional_handle() {
        assert_eq!(
            Command::parse("/resolve 42"),
            Some(Command::Answer {
                verdict: InterventionVerdict::Resolve,
                handle: Some("42".into()),
            })
        );
        assert_eq!(
            Command::parse("/abandon"),
            Some(Command::Answer {
                verdict: InterventionVerdict::Abandon,
                handle: None,
            })
        );
    }

    #[test]
    fn long_text_is_cut_at_line_breaks_within_the_limit() {
        let text = format!("{}\n{}", "a".repeat(8), "b".repeat(8));
        assert_eq!(chunks(&text, 12), vec!["a".repeat(8), "b".repeat(8)]);
        let one_line = "字".repeat(25);
        let parts = chunks(&one_line, 10);
        assert_eq!(parts.len(), 3);
        assert!(parts.iter().all(|part| part.chars().count() <= 10));
        assert_eq!(parts.concat(), one_line);
        assert!(chunks("  ", 10).is_empty());
    }
}

/// 分段的不变量（docs/invariants.md C-2）：每段非空、不超过字数上限；去掉空白后按序拼回就是原文
///（只在切口处吃掉空白）。前提：`limit > 0`（调用方用常量 `MESSAGE_CHARS`；`limit == 0` 会死循环）。
#[cfg(test)]
mod props {
    use proptest::prelude::*;

    use super::chunks;

    fn squeeze(text: &str) -> String {
        text.chars().filter(|c| !c.is_whitespace()).collect()
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(2000))]

        #[test]
        fn chunks_are_bounded_and_lose_only_whitespace(
            text in "(a|好|😀|\\n| |\\n\\n){0,60}",
            limit in 1usize..20,
        ) {
            let parts = chunks(&text, limit);
            for part in &parts {
                prop_assert!(!part.is_empty());
                prop_assert!(part.chars().count() <= limit, "{:?} 超过 {}", part, limit);
            }
            prop_assert_eq!(squeeze(&parts.concat()), squeeze(&text));
        }
    }
}
