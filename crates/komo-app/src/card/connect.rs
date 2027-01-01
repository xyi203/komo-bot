//! 要用的应用没连接：出一张「连接」卡片，连上之后叫醒在等的会话。

use komo_kernel::protocol::config::app_of;
use komo_kernel::protocol::http::{
    Card, CardChoice, CardContent, ConnectCard, McpServerState, McpServerView,
};
use komo_kernel::types::ids::SessionId;

use super::store::{self, State};
use super::{Cards, failed};
use crate::chat::sessions::bot_of_session;
use crate::error::{OperationError, OperationResult};

/// 配置里的名字给人看的样子：`outlook` → `Outlook`。
pub(crate) fn app_title(server: &str) -> String {
    let mut chars = app_of(server).chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

impl Cards {
    /// 等登录的应用，按配置里的名字。
    pub(crate) fn disconnected(&self) -> Vec<String> {
        let views = self.mcp.views().into_iter();
        views
            .filter(|view| view.state == McpServerState::NeedsAuth)
            .map(|view| view.name)
            .collect()
    }

    /// 给用户一张连接卡片；回给 Bot 的话。
    pub(crate) async fn connect(&self, session: &SessionId, app: &str) -> OperationResult<String> {
        let core = self.base.core()?;
        let config = self.base.snapshot();
        let bot = bot_of_session(core, Some(session.as_str()), &config.agent.default_bot).await;
        let profile = config.agent.get(&bot);
        let mut views = self.mcp.views();
        // 别的 bot 自己连的不算
        views.retain(|view| view.bot.as_ref().is_none_or(|owner| *owner == bot));
        let named = |view: &&McpServerView| {
            view.name.eq_ignore_ascii_case(app) || app_of(&view.name).eq_ignore_ascii_case(app)
        };
        // 自己连了的，先用自己那份
        let own = views.iter().filter(|view| view.bot.is_some()).find(named);
        let Some(view) = own.or_else(|| views.iter().find(named)) else {
            let names: Vec<_> = views.iter().map(|view| app_of(&view.name)).collect();
            return Err(OperationError::invalid(format!(
                "没有叫 {app} 的应用；现在有：{}",
                names.join("、")
            )));
        };
        let title = app_title(&view.name);
        if profile.is_some_and(|profile| profile.apps_off.contains(&view.name)) {
            return Err(OperationError::invalid(format!(
                "用户没让你用 {title}；要用的话，请用户改 bot.toml 的 apps_off"
            )));
        }
        match view.state {
            McpServerState::NeedsAuth => {}
            McpServerState::Connected => return Ok(format!("{title} 已经连着，直接用")),
            McpServerState::Disabled => {
                return Err(OperationError::invalid(format!(
                    "用户断开了 {title}；要用的话，请用户在设置的「连接」里重新连上"
                )));
            }
            _ => {
                return Err(OperationError::invalid(format!(
                    "{title} 现在用不了，不是登录的问题：{}",
                    view.detail.as_deref().unwrap_or("还在连接")
                )));
            }
        }
        let card = self.post_connect(session, &view.name).await?;
        if let Some(card) = card {
            self.announce(&card).await;
        }
        Ok(format!(
            "「连接 {title}」的卡片已经给用户了。告诉用户点一下，然后结束这一轮；连上之后会叫醒你"
        ))
    }

    async fn post_connect(
        &self,
        session: &SessionId,
        server: &str,
    ) -> OperationResult<Option<Card>> {
        let core = self.base.core()?;
        core.engine.resume();
        let session = session.clone();
        let content = ConnectCard {
            server: server.to_owned(),
            title: app_title(server),
        };
        core.engine
            .commit(move |tx| {
                Box::pin(async move {
                    let mut cards = store::load_cards(tx).await?;
                    let subject = format!("connect:{}", content.server);
                    if cards.open_on(&session, &subject).is_some() {
                        return Ok(None);
                    }
                    let now = tx.now();
                    let content = CardContent::Connect(content);
                    let card = cards.add(&session, subject, content, now).card.clone();
                    store::save_cards(tx, &cards).await?;
                    Ok(Some(card))
                })
            })
            .await
            .map_err(failed)
    }

    /// 应用连上了：收起在等它的卡片，叫醒那些会话。
    pub(crate) async fn connected(&self, server: &str) -> OperationResult<()> {
        let core = self.base.core()?;
        let cards = store::read_cards(&*core.storage).await.map_err(failed)?;
        let waiting = cards.cards.iter().filter(|stored| {
            stored.state == State::Open
                && matches!(&stored.card.content, CardContent::Connect(card) if card.server == server)
        });
        let mut any = false;
        for stored in waiting {
            any = true;
            let question = format!("连接 {}", app_title(server));
            self.settle(stored, CardChoice::No, question, "已连接")
                .await?;
        }
        if any {
            self.changed();
        }
        Ok(())
    }
}
