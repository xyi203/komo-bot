//! 卡片与「不用问」的规则存在 `durable.db` 的两份 document 里：放行、叫醒会话和收起卡片要在同一次提交里。
//!
//! 持久化格式（document kind、版本、serde 形状）是旧数据的读法，改动要带迁移。

use std::collections::BTreeSet;

use jiff::Timestamp;
use komo_kernel::durable::{DocumentAddress, DocumentScope, Storage};
use komo_kernel::protocol::http::{Card, CardContent, PermissionKind, PermissionRule};
use komo_kernel::types::ids::SessionId;
use komo_runtime::durable::{DurableError, Tx};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

const CARDS_KIND: &str = "komo.cards";
const RULES_KIND: &str = "komo.card_rules";
const VERSION: u32 = 1;
/// 最多留多少张，超出的从最早的开始丢：没人理的卡片不该无限堆下去。
const MAX_CARDS: usize = 200;
/// 点了「允许这次」之后多久没用上就作废。
const GRANT_MS: i64 = 60 * 60 * 1000;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "state")]
pub(super) enum State {
    Open,
    /// 用户允许了这次。用掉它的那次调用重启后会再问一遍，所以记下是谁用的。
    #[serde(rename_all = "camelCase")]
    Allowed {
        until: i64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        used_by: Option<String>,
    },
    /// 邮件正在发。进程在这时没了，就说不清发没发出去。
    Sending,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Stored {
    pub card: Card,
    pub state: State,
    /// 同一个会话里同一件事只出一张：确认卡是动作的摘要，邮件是草稿，连接是应用。
    pub subject: String,
    /// 确认卡选「以后都允许」时记下的规则。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rules: Vec<NewRule>,
    /// 邮件草稿在哪个应用里、编号是什么。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft: Option<DraftRef>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct DraftRef {
    pub server: String,
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct NewRule {
    pub kind: PermissionKind,
    pub key: String,
    pub label: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(super) struct Cards {
    next: u32,
    pub cards: Vec<Stored>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(super) struct Rules {
    next: u32,
    pub rules: Vec<StoredRule>,
    /// 每次都要先问的应用工具（`应用/工具`），比上面的规则优先。
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub ask: BTreeSet<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct StoredRule {
    pub key: String,
    #[serde(flatten)]
    pub rule: PermissionRule,
}

impl Cards {
    pub fn find(&mut self, id: &str) -> Option<&mut Stored> {
        self.cards.iter_mut().find(|stored| stored.card.id == id)
    }

    pub fn open_on(&mut self, session: &SessionId, subject: &str) -> Option<&mut Stored> {
        self.cards.iter_mut().find(|stored| {
            stored.state == State::Open
                && stored.card.session == *session
                && stored.subject == subject
        })
    }

    pub fn remove(&mut self, id: &str) {
        self.cards.retain(|stored| stored.card.id != id);
    }

    pub fn add(
        &mut self,
        session: &SessionId,
        subject: String,
        content: CardContent,
        now: i64,
    ) -> &mut Stored {
        self.next += 1;
        self.cards.push(Stored {
            card: Card {
                id: format!("c{}", self.next),
                session: session.clone(),
                created_at: Timestamp::from_millisecond(now).unwrap_or(Timestamp::UNIX_EPOCH),
                content,
            },
            state: State::Open,
            subject,
            rules: Vec::new(),
            draft: None,
        });
        if self.cards.len() > MAX_CARDS {
            self.cards.remove(0);
        }
        self.cards.last_mut().expect("刚放进去")
    }

    pub fn allow(&mut self, id: &str, now: i64) {
        if let Some(stored) = self.find(id) {
            stored.state = State::Allowed {
                until: now + GRANT_MS,
                used_by: None,
            };
        }
    }

    /// 有一次还没用掉的允许就用掉它。
    pub fn spend(&mut self, session: &SessionId, subject: &str, call: &str, now: i64) -> bool {
        self.cards
            .retain(|stored| !matches!(stored.state, State::Allowed { until, .. } if until <= now));
        self.cards.iter_mut().any(|stored| {
            let State::Allowed { used_by, .. } = &mut stored.state else {
                return false;
            };
            if stored.card.session != *session
                || stored.subject != subject
                || used_by.as_deref().is_some_and(|by| by != call)
            {
                return false;
            }
            *used_by = Some(call.to_owned());
            true
        })
    }
}

impl Rules {
    pub fn cover(&self, needed: &[NewRule]) -> bool {
        !needed.is_empty()
            && needed.iter().all(|need| {
                self.rules
                    .iter()
                    .any(|known| known.rule.kind == need.kind && known.key == need.key)
            })
    }

    pub fn add(&mut self, new: Vec<NewRule>, now: i64) {
        for rule in new {
            if self.cover(std::slice::from_ref(&rule)) {
                continue;
            }
            self.next += 1;
            self.rules.push(StoredRule {
                key: rule.key,
                rule: PermissionRule {
                    id: format!("p{}", self.next),
                    kind: rule.kind,
                    label: rule.label,
                    created_at: Timestamp::from_millisecond(now).unwrap_or(Timestamp::UNIX_EPOCH),
                },
            });
        }
    }
}

fn address(kind: &str) -> DocumentAddress {
    DocumentAddress {
        kind: kind.to_owned(),
        scope: DocumentScope::Session,
        key: None,
    }
}

fn parse<T: DeserializeOwned>(kind: &str, value: serde_json::Value) -> Result<T, DurableError> {
    serde_json::from_value(value)
        .map_err(|error| DurableError::rejected(format!("{kind} is malformed: {error}")))
}

async fn load<T: DeserializeOwned + Default>(tx: &mut Tx, kind: &str) -> Result<T, DurableError> {
    match tx.document(&address(kind)).await? {
        None => Ok(T::default()),
        Some((_, value)) => parse(kind, value),
    }
}

async fn save<T: Serialize>(tx: &mut Tx, kind: &str, value: &T) -> Result<(), DurableError> {
    let value = serde_json::to_value(value).expect("可序列化");
    tx.put_document(address(kind), VERSION, value).await
}

async fn read<T: DeserializeOwned + Default>(
    storage: &dyn Storage,
    kind: &str,
) -> Result<T, DurableError> {
    match storage.find_document(&address(kind)).await? {
        None => Ok(T::default()),
        Some(record) => parse(kind, record.value),
    }
}

pub(super) async fn load_cards(tx: &mut Tx) -> Result<Cards, DurableError> {
    load(tx, CARDS_KIND).await
}

pub(super) async fn save_cards(tx: &mut Tx, cards: &Cards) -> Result<(), DurableError> {
    save(tx, CARDS_KIND, cards).await
}

pub(super) async fn load_rules(tx: &mut Tx) -> Result<Rules, DurableError> {
    load(tx, RULES_KIND).await
}

pub(super) async fn save_rules(tx: &mut Tx, rules: &Rules) -> Result<(), DurableError> {
    save(tx, RULES_KIND, rules).await
}

pub(super) async fn read_cards(storage: &dyn Storage) -> Result<Cards, DurableError> {
    read(storage, CARDS_KIND).await
}

pub(super) async fn read_rules(storage: &dyn Storage) -> Result<Rules, DurableError> {
    read(storage, RULES_KIND).await
}
