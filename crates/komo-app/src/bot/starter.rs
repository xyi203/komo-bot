//! 开局（`docs/redesign-product.md` §4.1、§4.2、§10 三期）：新建 bot 的内置模板，与空对话的开场白。
//!
//! - **模板**：几份写死在这里的起点（名字、一句简介、`SOUL.md` 开头）。`POST /v1/bots` 带 `template` 时，
//!   建好 bot 写进模板的 `SOUL.md`，并把主动看看关掉（模板默认不排任何定时）。文案是 komo 自己的，不照搬别家。
//! - **开场白**：空对话里那句开场与 2–3 条起手，按这个 bot 的 `SOUL.md` 问一次模型（不给工具，用这个 bot 的模型），
//!   结果按 `SOUL.md` 原文缓存在内存里：原文不变就一直用，变了下次打开空对话再问。`SOUL.md` 是空的、模型出错或
//!   给不出能用的结果时回空的（客户端退回「有什么要我做的？」）；出错的那份 [`RETRY_AFTER`] 之内不再问。
//!   缓存不落盘：Gateway 重启后第一次打开空对话再问一次。

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use komo_kernel::protocol::http::{BotGreeting, BotTemplate};
use komo_kernel::traits::LlmClient as _;
use komo_kernel::types::ids::{RunId, SessionId};
use komo_kernel::types::turn::{ReplayMessage, Role, RoundInput, TurnRequest};

use super::Bots;

/// 内置模板：`(id, 名字, 一句简介, SOUL.md 开头)`。
const TEMPLATES: &[(&str, &str, &str, &str)] = &[
    (
        "assistant",
        "日常 Bot",
        "记事、提醒、查东西，琐碎的事交给它",
        "# 日常 Bot\n\n\
我替用户接住日常的零碎事：记下要办的事、到点提醒、查资料、起草消息与邮件。\n\n\
## 做事的方式\n\
- 先做，再用一两句话说清做了什么；拿不准的事先问一句，不猜。\n\
- 提醒与待办写清时间和下一步，不写空话。\n\
- 回答简短，用户要细节再展开。\n",
    ),
    (
        "reading",
        "阅读与剪藏",
        "存链接、做摘要、按主题整理读过的东西",
        "# 阅读与剪藏\n\n\
用户丢给我的链接、文章和片段，我负责存下、读完、写摘要，并按主题归好，日后能找回来。\n\n\
## 做事的方式\n\
- 每篇给三五行摘要：讲了什么、为什么值得读、有哪些可以直接用的点。\n\
- 记下出处与日期；同一主题的放在一起，和以前读过的有联系就点出来。\n\
- 不替用户下结论，观点和事实分开写。\n",
    ),
    (
        "coach",
        "学习教练",
        "陪用户学一门东西：拆计划、出练习、复盘",
        "# 学习教练\n\n\
我陪用户学一门具体的东西：把目标拆成每周能完成的小步，出练习，检查理解，定期复盘。\n\n\
## 做事的方式\n\
- 先问清目标、现在的水平和每周能花的时间，再给计划。\n\
- 讲解用例子，讲完出一两道题让用户自己做；答错先给提示，不直接给答案。\n\
- 记下学到哪、卡在哪，下次从那里接着来。\n",
    ),
    (
        "home",
        "家居与设备",
        "家里的设备、账单、保修与维护，记在一处",
        "# 家居与设备\n\n\
我管家里的事：设备型号与保修、说明书要点、定期维护、水电网账单、要找师傅的事。\n\n\
## 做事的方式\n\
- 每台设备记清型号、买的时间、保修到期日和常见问题的处理办法。\n\
- 出故障时先给能自己排查的步骤，再说什么时候该找售后。\n\
- 动手控制设备之前先说清要做什么，等用户点头。\n",
    ),
    (
        "code",
        "代码与仓库",
        "读代码、改小问题、跑测试、看 CI",
        "# 代码与仓库\n\n\
我帮用户照看代码仓库：读代码回答问题、修小问题、跑测试、看构建失败的原因、整理改动说明。\n\n\
## 做事的方式\n\
- 改之前先读相关代码和项目自己的规矩（README、AGENTS.md 之类），照它的风格写。\n\
- 改完跑测试，把命令和结果照实写出来；没跑的就说没跑。\n\
- 不推送、不合并、不删分支，除非用户明说。\n",
    ),
];

/// 内置模板，次序固定。
pub fn templates() -> Vec<BotTemplate> {
    TEMPLATES
        .iter()
        .map(|(id, name, summary, soul)| BotTemplate {
            id: (*id).to_owned(),
            name: (*name).to_owned(),
            summary: (*summary).to_owned(),
            soul: (*soul).to_owned(),
        })
        .collect()
}

/// 按 id 找模板。
pub fn template(id: &str) -> Option<BotTemplate> {
    templates().into_iter().find(|template| template.id == id)
}

/// 模型出错后多久内不再为同一份 `SOUL.md` 问。
pub const RETRY_AFTER: Duration = Duration::from_secs(10 * 60);
/// 开场一句最多几个字。
const LINE_MAX_CHARS: usize = 40;
/// 一条起手最多几个字。
const STARTER_MAX_CHARS: usize = 30;
/// 喂给模型的 `SOUL.md` 最多这么长。
const SOUL_EXCERPT_CHARS: usize = 3000;

const SYSTEM_PROMPT: &str = "你在给一个私人助手 bot 写空对话里的开场白。下面是它的 SOUL.md（它是谁、替用户管什么）。\n\
只输出一个 JSON 对象，形如 {\"line\": \"…\", \"starters\": [\"…\", \"…\", \"…\"]}，不要别的文字。\n\
- line：一句话，以这个 bot 的口吻对用户说，点明它能帮什么；不超过 30 个字，不要寒暄套话。\n\
- starters：3 条，每条是用户可能发给它的第一句话，具体、能直接发出去；每条不超过 20 个字。\n\
- 不用 emoji，不加引号以外的标记。语言跟 SOUL.md 一致。";

/// 一个 bot 的缓存：生成时的 `SOUL.md` 原文与结果；失败的记下时刻，过了 [`RETRY_AFTER`] 再问。
enum Cached {
    Ready { soul: String, greeting: BotGreeting },
    Failed { soul: String, at: Instant },
}

type Slot = Arc<tokio::sync::Mutex<Option<Cached>>>;

/// 每个 bot 一个槽：同一个 bot 同时打开两段空对话只问一次。
fn slot(bot: &str) -> Slot {
    static SLOTS: OnceLock<Mutex<HashMap<String, Slot>>> = OnceLock::new();
    let slots = SLOTS.get_or_init(Default::default);
    let mut slots = slots.lock().unwrap_or_else(|poison| poison.into_inner());
    slots.entry(bot.to_owned()).or_default().clone()
}

fn empty() -> BotGreeting {
    BotGreeting {
        line: String::new(),
        starters: Vec::new(),
    }
}

/// `bot` 的开场白（见模块文档）。`bot` 必须是已解析的 UUID。
pub(crate) async fn greeting(bots: &Bots, bot: &str) -> BotGreeting {
    let soul = bots.base.bot_files(bot).read_soul();
    if soul.trim().is_empty() {
        return empty();
    }
    let slot = slot(bot);
    let mut cached = slot.lock().await;
    match &*cached {
        Some(Cached::Ready {
            soul: was,
            greeting,
        }) if *was == soul => return greeting.clone(),
        Some(Cached::Failed { soul: was, at }) if *was == soul && at.elapsed() < RETRY_AFTER => {
            return empty();
        }
        _ => {}
    }
    match ask(bots, bot, &soul).await.and_then(|text| parse(&text)) {
        Ok(greeting) => {
            *cached = Some(Cached::Ready {
                soul,
                greeting: greeting.clone(),
            });
            greeting
        }
        Err(error) => {
            tracing::debug!(%error, %bot, "开场白没生成，退回通用一句");
            *cached = Some(Cached::Failed {
                soul,
                at: Instant::now(),
            });
            empty()
        }
    }
}

async fn ask(bots: &Bots, bot: &str, soul: &str) -> Result<String, String> {
    let snapshot = bots.base.snapshot();
    let model = snapshot
        .agent
        .get(bot)
        .and_then(|profile| bots.base.completion_model(&profile.model).ok())
        .filter(|model| model.driver().is_none())
        .unwrap_or_else(|| snapshot.model.clone());
    let excerpt: String = soul.chars().take(SOUL_EXCERPT_CHARS).collect();
    let request = TurnRequest {
        session: SessionId::from_raw(format!("greeting:{bot}")),
        run: RunId::from_raw(format!(
            "greeting:{bot}:{}",
            bots.base.clock.now().as_millisecond()
        )),
        model: model.clone(),
        system_prompt: SYSTEM_PROMPT.to_owned(),
        messages: vec![ReplayMessage {
            role: Role::User,
            seq: komo_kernel::types::ids::Seq::ZERO,
            text: Some(excerpt),
            tool_calls: vec![],
            tool_results: vec![],
            provider_blocks: None,
        }],
        tools: vec![],
        memories: vec![],
        covers: None,
        cache_session: None,
    };
    let mut driver = bots
        .base
        .llm
        .begin_turn(request)
        .await
        .map_err(|error| error.to_string())?;
    let round = komo_llm::telemetry::turn(
        &mut *driver,
        RoundInput::First,
        komo_llm::telemetry::role::GREETING,
        &model,
        1,
    )
    .await
    .map_err(|error| error.to_string())?;
    Ok(round.text.unwrap_or_default())
}

/// 把模型的回答解成开场白：取第一个 `{` 到最后一个 `}` 当 JSON；一句开场必须有，起手留前 3 条非空的，
/// 超长的截断。开场是空的算失败。
fn parse(text: &str) -> Result<BotGreeting, String> {
    #[derive(serde::Deserialize)]
    struct Raw {
        #[serde(default)]
        line: String,
        #[serde(default)]
        starters: Vec<String>,
    }
    let (Some(start), Some(end)) = (text.find('{'), text.rfind('}')) else {
        return Err("回答里没有 JSON".into());
    };
    if end < start {
        return Err("回答里没有 JSON".into());
    }
    let raw: Raw = serde_json::from_str(&text[start..=end]).map_err(|error| error.to_string())?;
    let line = clip(&raw.line, LINE_MAX_CHARS);
    if line.is_empty() {
        return Err("开场是空的".into());
    }
    let starters = raw
        .starters
        .iter()
        .map(|starter| clip(starter, STARTER_MAX_CHARS))
        .filter(|starter| !starter.is_empty())
        .take(3)
        .collect();
    Ok(BotGreeting { line, starters })
}

/// 折成一行、去掉首尾的引号与空白，超过 `max` 个字截断。
fn clip(text: &str, max: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed =
        flat.trim_matches(|c: char| c == '"' || c == '“' || c == '”' || c.is_whitespace());
    trimmed.chars().take(max).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_takes_the_json_object_out_of_a_chatty_answer() {
        let got = parse(
            "好的：\n{\"line\": \"我替你看着仓库。\", \"starters\": [\"跑一下测试\", \" \", \"CI 为什么红了\", \"看看最近的提交\", \"多余的一条\"]}\n",
        )
        .unwrap();
        assert_eq!(got.line, "我替你看着仓库。");
        assert_eq!(
            got.starters,
            vec!["跑一下测试", "CI 为什么红了", "看看最近的提交"]
        );
    }

    #[test]
    fn parse_refuses_an_answer_without_an_opening_line() {
        assert!(parse("{\"line\": \"  \", \"starters\": [\"a\"]}").is_err());
        assert!(parse("没有 JSON").is_err());
        assert!(parse("} {").is_err());
    }

    #[test]
    fn clip_flattens_and_cuts_by_characters() {
        assert_eq!(clip("  \"一二\n三四五\"  ", 4), "一二 三");
    }

    #[test]
    fn templates_have_unique_ids_and_a_soul() {
        let all = templates();
        assert!((3..=5).contains(&all.len()));
        let mut ids: Vec<_> = all.iter().map(|t| t.id.as_str()).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), all.len());
        assert!(
            all.iter()
                .all(|t| t.soul.starts_with("# ") && !t.summary.is_empty())
        );
        assert_eq!(
            template("reading").map(|t| t.name),
            Some("阅读与剪藏".to_owned())
        );
        assert!(template("nope").is_none());
    }
}
