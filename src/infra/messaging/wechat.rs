//! WeChat (微信) ingress channel, over the iLink personal-bot protocol.
//!
//! Built on the `wechatbot` crate (the iLink Bot API: HTTP/JSON long-polling
//! against `ilinkai.weixin.qq.com`, no public callback URL — like telegram's
//! `getUpdates`). Unlike telegram/feishu, the crate owns its own poll loop
//! (`WeChatBot::run`) and fires a **synchronous** `on_message` callback, so the
//! channel adapts rather than drives: it registers a handler that clones the
//! message and `tokio::spawn`s the async pairing + dispatch, then hands the
//! thread to `run()` under a shutdown `select!`.
//!
//! Two consequences of the iLink protocol shape, both deliberate:
//!
//!   - **Login is QR-based and interactive.** The gateway can't render a QR, so
//!     credentials must be provisioned once on the host with `shion wechat
//!     login` (writes `~/.shion/wechat/credentials.json`); the channel is inert
//!     until they exist. After that the gateway reuses them non-interactively.
//!   - **Proactive sends need a prior inbound message.** `WeChatBot::send`
//!     needs a `context_token`, which is only remembered after that user has
//!     messaged the bot since the process started (the crate keeps it in
//!     memory, not on disk). So `HomeNotifier` output (reminders/briefing)
//!     reaches a WeChat user only once they've talked to the bot this run. This
//!     is why the [`WeChatSender`] and [`WeChatChannel`] share **one** bot
//!     instance — the channel's poll loop is what populates the token map the
//!     sender reads.
//!
//! DM-focused by design: an iLink bot identity generally can't be invited into
//! ordinary WeChat groups, so there is no group/mention gate here — the
//! `PairingGuard` is the only admission control.

use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use tokio::sync::watch;
use tracing::{error, info, warn};
use wechatbot::{BotOptions, WeChatBot};

use crate::{
    agent::{
        gateway::Channel,
        interaction::GatewayDispatcher,
        pairing::{Gate, PairingGuard},
    },
    config::WeChatConfig,
    domain::{gateway::ReplySink, pairing::PairingRepository},
    infra::messaging::home_notifier::TextSender,
};

/// Construct the shared bot. Created once at wiring time and handed to *both*
/// the sender and the channel so they share the in-memory `context_token` map
/// (see the module docs on proactive sends).
pub fn build_bot(cred_path: &PathBuf) -> Arc<WeChatBot> {
    Arc::new(WeChatBot::new(BotOptions {
        cred_path: Some(cred_path.to_string_lossy().into_owned()),
        on_qr_url: Some(Box::new(|_| {
            warn!(
                "wechat: QR login required but the gateway has no terminal — \
                 run `shion wechat login` on the host"
            );
        })),
        on_error: Some(Box::new(|e| warn!(error = %e, "wechat bot error"))),
        ..Default::default()
    }))
}

/// Outbound side, shared by the channel (replies) and the `HomeNotifier`
/// (proactive output). Both go through `WeChatBot::send`, so both are subject to
/// the prior-inbound-message constraint described in the module docs.
pub struct WeChatSender {
    bot: Arc<WeChatBot>,
}

impl WeChatSender {
    pub fn new(bot: Arc<WeChatBot>) -> Self {
        Self { bot }
    }
}

#[async_trait]
impl TextSender for WeChatSender {
    async fn send_text(&self, chat_id: &str, text: &str) -> anyhow::Result<()> {
        self.bot
            .send(chat_id, text)
            .await
            .map_err(|e| anyhow::anyhow!("wechat send: {e}"))
    }
}

/// Sends a turn's output (and any mid-turn approval prompts) back to one user.
struct WeChatReplySink {
    bot: Arc<WeChatBot>,
    user_id: String,
}

#[async_trait]
impl ReplySink for WeChatReplySink {
    async fn send(&self, text: &str) -> anyhow::Result<()> {
        self.bot
            .send(&self.user_id, text)
            .await
            .map_err(|e| anyhow::anyhow!("wechat send: {e}"))
    }
}

pub struct WeChatChannel {
    bot: Arc<WeChatBot>,
    guard: Arc<PairingGuard>,
    cred_path: PathBuf,
}

impl WeChatChannel {
    pub fn new(
        bot: Arc<WeChatBot>,
        config: &WeChatConfig,
        cred_path: PathBuf,
        pairings: Arc<dyn PairingRepository>,
    ) -> Self {
        Self {
            bot,
            guard: Arc::new(PairingGuard::new(
                "wechat",
                config.allow_from.clone(),
                pairings,
            )),
            cred_path,
        }
    }
}

#[async_trait]
impl Channel for WeChatChannel {
    fn name(&self) -> &str {
        "wechat"
    }

    async fn serve(
        &self,
        dispatcher: Arc<GatewayDispatcher>,
        mut shutdown: watch::Receiver<bool>,
    ) -> anyhow::Result<()> {
        // No QR rendering in a daemon: stay inert until creds are provisioned
        // interactively with `shion wechat login`.
        if !self.cred_path.exists() {
            warn!(
                path = %self.cred_path.display(),
                "wechat channel: no stored credentials; run `shion wechat login` on the host first"
            );
            return Ok(());
        }

        // The crate's `on_message` is a sync callback fired from inside `run()`.
        // Clone owned data out of the borrowed message and spawn the async work
        // (pairing + dispatch) so the poll loop keeps flowing — and so an
        // `/approve` reply can land mid-turn, exactly like the other channels.
        let dispatcher = dispatcher.clone();
        let guard = self.guard.clone();
        let bot = self.bot.clone();
        self.bot
            .on_message(Box::new(move |msg| {
                let text = msg.text.trim().to_string();
                if text.is_empty() {
                    return;
                }
                let user_id = msg.user_id.clone();
                let dispatcher = dispatcher.clone();
                let guard = guard.clone();
                let bot = bot.clone();
                tokio::spawn(async move {
                    // DM-only: sender and chat are the same iLink user id.
                    match guard.check(&user_id, &user_id).await {
                        Ok(Gate::Allowed) => {}
                        Ok(Gate::Denied { reply }) => {
                            info!(sender = %user_id, "wechat sender unpaired; sent pairing code");
                            if let Err(error) = bot.send(&user_id, &reply).await {
                                error!(%error, "failed to send wechat pairing prompt");
                            }
                            return;
                        }
                        Err(error) => {
                            warn!(%error, "pairing check failed; dropping message");
                            return;
                        }
                    }
                    let session_id = format!("wechat:{user_id}");
                    info!(user = %user_id, "wechat message received");
                    let sink: Arc<dyn ReplySink> = Arc::new(WeChatReplySink {
                        bot: bot.clone(),
                        user_id: user_id.clone(),
                    });
                    dispatcher.handle(&session_id, text, sink).await;
                });
            }))
            .await;

        // Creds exist, so this loads them without prompting for a QR.
        if let Err(error) = self.bot.login(false).await {
            error!(%error, "wechat login failed; channel stopped");
            return Ok(());
        }
        info!("wechat channel connected");

        // `run()` owns the long-poll loop; dropping its future on shutdown
        // cancels the in-flight poll cleanly.
        tokio::select! {
            _ = shutdown.changed() => {}
            result = self.bot.run() => {
                if let Err(error) = result {
                    error!(%error, "wechat poll loop stopped");
                }
            }
        }
        info!("wechat channel stopped");
        Ok(())
    }
}
