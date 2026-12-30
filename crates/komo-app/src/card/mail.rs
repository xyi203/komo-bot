//! 邮件卡片：Bot 只写草稿，用户在卡片里改、发。

use komo_kernel::protocol::http::{
    Card, CardContent, ErrorCode, MailCard, MailEdit, PermissionKind,
};
use komo_kernel::types::ids::SessionId;
use komo_tools::mail::{Draft, DraftEdit, MailError, Mailbox};

use super::store::{self, DraftRef, NewRule, State, Stored};
use super::{Cards, failed, gone};
use crate::error::{OperationError, OperationResult};

/// `名字 <a@b>` 里的地址，小写。
fn address(recipient: &str) -> String {
    let inner = recipient
        .rsplit_once('<')
        .and_then(|(_, rest)| rest.split_once('>'))
        .map_or(recipient, |(address, _)| address);
    inner.trim().to_lowercase()
}

/// `名字 <a@b>` 里的名字；没有名字就是地址。
fn name_of(recipient: &str) -> &str {
    match recipient.split_once('<') {
        Some((name, _)) if !name.trim().is_empty() => name.trim(),
        _ => recipient,
    }
}

fn rule_of(recipient: &str) -> NewRule {
    let address = address(recipient);
    NewRule {
        kind: PermissionKind::Mail,
        key: address.clone(),
        label: address,
    }
}

fn content(app: &str, draft: Draft, rev: u32) -> MailCard {
    MailCard {
        app: app.to_owned(),
        from: draft.from,
        to: draft.to,
        cc: draft.cc,
        bcc: draft.bcc,
        subject: draft.subject,
        body: draft.body,
        quoted: draft.quoted,
        attachments: draft.attachments,
        body_locked: draft.body_locked,
        rev,
    }
}

fn same_mail(a: &MailCard, b: &MailCard) -> bool {
    MailCard {
        rev: b.rev,
        ..a.clone()
    } == *b
}

fn mail_failed(error: MailError) -> OperationError {
    OperationError::new(ErrorCode::Conflict, error.to_string())
}

impl Cards {
    fn mailbox(&self, server: &str) -> OperationResult<Mailbox> {
        self.mcp.mailbox(server).ok_or_else(|| {
            OperationError::new(ErrorCode::Conflict, format!("{server} 现在没有连接"))
        })
    }

    /// Bot 写了或改了一封草稿：出卡片，或把已有的那张换成新内容。回给 Bot 的话。
    pub(crate) async fn drafted(
        &self,
        session: &SessionId,
        server: &str,
        draft: String,
    ) -> OperationResult<String> {
        let mailbox = self.mailbox(server)?;
        let read = mailbox.draft(&draft).await.map_err(mail_failed)?;
        let draft = DraftRef {
            server: server.to_owned(),
            id: draft,
        };
        let card = self
            .post_mail(session, draft, content(mailbox.app(), read, 1))
            .await?;
        self.announce(&card).await;
        let CardContent::Mail(mail) = &card.content else {
            return Err(gone());
        };
        Ok(if self.covered(mail).await? {
            format!(
                "[komo] 草稿已经在卡片 #{0} 里。收件人都在「不用问」里：用户要你发，就调 tools.context({{ action: \"send_mail\", card: \"{0}\" }})；\
                 只是要草稿，就让用户自己看",
                card.id
            )
        } else {
            "[komo] 草稿已经在卡片里给用户了，由用户改和发送。不用再贴一遍内容，也不用再问要不要发"
                .to_owned()
        })
    }

    async fn post_mail(
        &self,
        session: &SessionId,
        draft: DraftRef,
        mail: MailCard,
    ) -> OperationResult<Card> {
        let core = self.base.core()?;
        core.engine.resume();
        let session = session.clone();
        core.engine
            .commit(move |tx| {
                Box::pin(async move {
                    let mut cards = store::load_cards(tx).await?;
                    let subject = format!("mail:{}:{}", draft.server, draft.id);
                    let now = tx.now();
                    let known = cards
                        .cards
                        .iter_mut()
                        .find(|stored| stored.state == State::Open && stored.subject == subject);
                    let card = match known {
                        Some(stored) => {
                            replace(stored, mail);
                            stored.card.clone()
                        }
                        None => {
                            let stored = cards.add(&session, subject, CardContent::Mail(mail), now);
                            stored.draft = Some(draft);
                            stored.card.clone()
                        }
                    };
                    store::save_cards(tx, &cards).await?;
                    Ok(card)
                })
            })
            .await
            .map_err(failed)
    }

    /// 收件人、抄送、密送全都在「不用问」里。
    async fn covered(&self, mail: &MailCard) -> OperationResult<bool> {
        let core = self.base.core()?;
        let rules = store::read_rules(&*core.storage).await.map_err(failed)?;
        let everyone = [&mail.to, &mail.cc, &mail.bcc].into_iter().flatten();
        let needed: Vec<NewRule> = everyone.map(|to| rule_of(to)).collect();
        Ok(rules.cover(&needed))
    }

    /// Bot 自己发：只有收件人全在「不用问」里才行。
    pub(crate) async fn send_known(
        &self,
        session: &SessionId,
        id: &str,
    ) -> OperationResult<String> {
        let core = self.base.core()?;
        let cards = store::read_cards(&*core.storage).await.map_err(failed)?;
        let id = id.trim_start_matches('#');
        let stored = cards
            .cards
            .into_iter()
            .find(|stored| {
                stored.card.id == id
                    && stored.card.session == *session
                    && stored.state == State::Open
            })
            .ok_or_else(gone)?;
        let CardContent::Mail(mail) = &stored.card.content else {
            return Err(OperationError::invalid("这张卡片不是邮件"));
        };
        if !self.covered(mail).await? {
            return Err(OperationError::invalid(
                "收件人不都在「不用问」里：等用户在卡片上发",
            ));
        }
        let edit = MailEdit {
            rev: mail.rev,
            to: mail.to.clone(),
            cc: mail.cc.clone(),
            subject: mail.subject.clone(),
            body: mail.body.clone(),
        };
        let text = self.send_mail(stored, edit, false).await?;
        self.changed();
        Ok(text)
    }

    pub(super) async fn discard_mail(&self, stored: &Stored) -> OperationResult<String> {
        if !self.claim(&stored.card.id).await? {
            return Err(gone());
        }
        self.close(&stored.card.id).await?;
        let text = "已放弃这封邮件，草稿还在邮箱里".to_owned();
        self.receipt(stored, text.clone()).await?;
        Ok(text)
    }

    /// 发出用户看到的这一份。草稿在别处改过就不发，先把新内容给用户看。
    pub(super) async fn send_mail(
        &self,
        stored: Stored,
        edit: MailEdit,
        remember: bool,
    ) -> OperationResult<String> {
        let (CardContent::Mail(shown), Some(draft)) = (&stored.card.content, &stored.draft) else {
            return Err(gone());
        };
        let changed = || OperationError::new(ErrorCode::Conflict, "草稿变了，请再看一遍再发");
        if edit.rev != shown.rev {
            return Err(changed());
        }
        if edit.to.is_empty() {
            return Err(OperationError::invalid("还没写收件人"));
        }
        let mailbox = self.mailbox(&draft.server)?;
        // 先占住：连点两下只发一次。
        if !self.claim(&stored.card.id).await? {
            return Err(gone());
        }
        let now = match mailbox.draft(&draft.id).await {
            Ok(now) => content(mailbox.app(), now, shown.rev),
            Err(error) => {
                self.reopen(&stored.card.id, None).await?;
                return Err(mail_failed(error));
            }
        };
        if !same_mail(&now, shown) {
            self.reopen(&stored.card.id, Some(now)).await?;
            self.changed();
            return Err(changed());
        }
        let sent = mailbox
            .send(
                &draft.id,
                &DraftEdit {
                    to: edit.to.clone(),
                    cc: edit.cc.clone(),
                    subject: edit.subject.clone(),
                    body: (edit.body != shown.body).then(|| edit.body.clone()),
                },
            )
            .await;
        let text = match sent {
            Ok(()) => {
                if remember {
                    self.remember(
                        edit.to
                            .iter()
                            .chain(&edit.cc)
                            .map(|to| rule_of(to))
                            .collect(),
                    )
                    .await?;
                }
                let to: Vec<_> = edit.to.iter().map(|to| name_of(to)).collect();
                format!("已发送给 {}：{}", to.join("、"), edit.subject)
            }
            Err(MailError::Uncertain(_)) => uncertain(mailbox.app()),
            Err(error) => {
                self.reopen(&stored.card.id, None).await?;
                return Err(mail_failed(error));
            }
        };
        self.close(&stored.card.id).await?;
        self.receipt(&stored, text.clone()).await?;
        Ok(text)
    }

    async fn remember(&self, new: Vec<NewRule>) -> OperationResult<()> {
        let core = self.base.core()?;
        core.engine
            .commit(move |tx| {
                Box::pin(async move {
                    let mut rules = store::load_rules(tx).await?;
                    rules.add(new, tx.now());
                    store::save_rules(tx, &rules).await
                })
            })
            .await
            .map_err(failed)
    }

    async fn claim(&self, id: &str) -> OperationResult<bool> {
        let core = self.base.core()?;
        core.engine.resume();
        let id = id.to_owned();
        core.engine
            .commit(move |tx| {
                Box::pin(async move {
                    let mut cards = store::load_cards(tx).await?;
                    let Some(stored) = cards.find(&id).filter(|card| card.state == State::Open)
                    else {
                        return Ok(false);
                    };
                    stored.state = State::Sending;
                    store::save_cards(tx, &cards).await?;
                    Ok(true)
                })
            })
            .await
            .map_err(failed)
    }

    async fn reopen(&self, id: &str, fresh: Option<MailCard>) -> OperationResult<()> {
        let core = self.base.core()?;
        let id = id.to_owned();
        core.engine
            .commit(move |tx| {
                Box::pin(async move {
                    let mut cards = store::load_cards(tx).await?;
                    if let Some(stored) = cards.find(&id) {
                        stored.state = State::Open;
                        if let Some(fresh) = fresh {
                            replace(stored, fresh);
                        }
                    }
                    store::save_cards(tx, &cards).await
                })
            })
            .await
            .map_err(failed)
    }

    async fn close(&self, id: &str) -> OperationResult<()> {
        let core = self.base.core()?;
        let id = id.to_owned();
        core.engine
            .commit(move |tx| {
                Box::pin(async move {
                    let mut cards = store::load_cards(tx).await?;
                    cards.remove(&id);
                    store::save_cards(tx, &cards).await
                })
            })
            .await
            .map_err(failed)
    }

    /// 上次停机时正在发的邮件：说不清发没发，收起卡片，让用户自己去看一眼。
    pub(crate) async fn recover(&self) -> OperationResult<()> {
        let core = self.base.core()?;
        let cards = store::read_cards(&*core.storage).await.map_err(failed)?;
        for stored in cards.cards {
            if let (State::Sending, CardContent::Mail(mail)) = (&stored.state, &stored.card.content)
            {
                self.receipt(&stored, uncertain(&mail.app)).await?;
                self.close(&stored.card.id).await?;
            }
        }
        Ok(())
    }
}

fn uncertain(app: &str) -> String {
    format!("不确定这封邮件发出去没有，到 {app} 的「已发送」里看一眼")
}

fn replace(stored: &mut Stored, mail: MailCard) {
    let rev = match &stored.card.content {
        CardContent::Mail(old) => old.rev + 1,
        _ => mail.rev,
    };
    stored.card.content = CardContent::Mail(MailCard { rev, ..mail });
}
