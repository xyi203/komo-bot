//! Item 的操作（`docs/slim.md` §6）：`komo item` 经 Gateway 落到这里。
//!
//! 状态机在 kernel（[`transition`]），这一层只做三件事：把请求的文字规整成一次
//! [`ItemChange`]（长度、凭证、哪个动词认哪些字段），按调用方决定要不要用户原话作证据，
//! 再带着预期版本读改写。
//!
//! **谁能改什么**按改的是不是"承诺"分（[`ItemChange::is_commitment`]）：add、改完成标准、cancel
//! 改的是用户要做什么，Agent 在 Run 里改要有这个 Run 里用户说的话，后台任务会话一律不行；
//! 改标题 / 说明 / 状态与 link 是推进，Agent 自己的工作。done 是按用户定下的完成标准结案：有用户原话
//! 就引原话，没有就要一句核对说明（[`ItemManager::done_evidence`]），后台任务会话同样不行。这不是
//! 安全边界（bash 去掉两个变量就走终端那条路，没有 Policy），分的是常态下谁在说话。

use std::sync::Arc;

use komo_kernel::protocol::http::{ErrorCode, ItemActionRequest, ItemAddRequest};
use komo_kernel::traits::{Clock, ItemRepo, RepoError, SessionEvents, StoreError};
use komo_kernel::types::ids::{ItemId, RunId, SessionId};
use komo_kernel::types::item::{
    Item, ItemChange, ItemError, ItemStatus, ItemVerb, MAX_TITLE_CHARS, NewItem, transition,
};
use komo_kernel::types::memory::{Evidence, EvidenceRef, Provenance};

use crate::error::OperationError;
use crate::evidence::run_user_evidence;
use crate::secrets::looks_like_secret;

/// 事项文字的长度上限（字符）。
pub(crate) const MAX_CONTENT_CHARS: usize = 300;
/// 说明的字数上限（字符）。说明不进注入行，可以写成几行；到点（定时）做的事就取它。
pub(crate) const MAX_DESCRIPTION_CHARS: usize = 8000;

/// 事项操作的失败。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ItemFailure {
    /// 状态机不允许（起点不对、种类不对、字段不对）。
    #[error(transparent)]
    Rule(#[from] ItemError),
    /// 请求本身不成立：文字不合格、session/run 只给一个、Run 里没有用户原话。
    #[error("{0}")]
    Invalid(String),
    #[error(transparent)]
    Repo(#[from] RepoError),
    #[error("读不出会话：{0}")]
    Ledger(String),
}

impl From<StoreError> for ItemFailure {
    fn from(error: StoreError) -> Self {
        ItemFailure::Ledger(error.to_string())
    }
}

/// 事项失败对应的操作错误（HTTP 与 CLI 共用）。
pub(crate) fn failure(error: ItemFailure) -> OperationError {
    match error {
        // 起点不对：请求读得懂，是它与此刻的状态对不上。
        ItemFailure::Rule(error @ ItemError::NotAllowed { .. }) => {
            OperationError::new(ErrorCode::Conflict, error.to_string())
        }
        ItemFailure::Rule(error) => OperationError::invalid(error.to_string()),
        ItemFailure::Invalid(message) => OperationError::invalid(message),
        ItemFailure::Repo(error) => error.into(),
        ItemFailure::Ledger(message) => OperationError::new(ErrorCode::Internal, message),
    }
}

/// 谁在改。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Caller {
    /// 操作者在终端：直接改，不带证据。
    Operator,
    /// Agent 在某个 Run 里（bash 子进程带着 `KOMO_SESSION` / `KOMO_RUN`）。
    Run {
        session: SessionId,
        run: RunId,
        /// 这个会话是后台任务（`kind = task`）：任务正文是主 Agent 写的，不是用户原话。
        background_task: bool,
    },
}

impl Caller {
    /// session 与 run 要么都给、要么都不给。
    pub fn new(
        session: Option<SessionId>,
        run: Option<RunId>,
        background_task: bool,
    ) -> Result<Caller, ItemFailure> {
        match (session, run) {
            (None, None) => Ok(Caller::Operator),
            (Some(session), Some(run)) => Ok(Caller::Run {
                session,
                run,
                background_task,
            }),
            _ => Err(ItemFailure::Invalid(
                "session 与 run 要么都给（Agent 在 Run 里改），要么都不给（操作者自己改）".into(),
            )),
        }
    }
}

/// 事项的读写入口。
pub struct ItemManager {
    repo: Arc<dyn ItemRepo>,
    events: Arc<dyn SessionEvents>,
    clock: Arc<dyn Clock>,
}

impl std::fmt::Debug for ItemManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ItemManager").finish_non_exhaustive()
    }
}

impl ItemManager {
    /// `set --status waiting` 的说明（等什么）：一行、不空、不像凭证。
    pub fn validate_wait_note(raw: &str) -> Result<String, ItemFailure> {
        line("等待说明（--note）", raw, MAX_CONTENT_CHARS)
    }

    pub fn new(
        repo: Arc<dyn ItemRepo>,
        events: Arc<dyn SessionEvents>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        ItemManager {
            repo,
            events,
            clock,
        }
    }

    pub async fn list(&self, include_closed: bool) -> Result<Vec<Item>, ItemFailure> {
        Ok(self.repo.list(include_closed).await?)
    }

    /// 目标绑定的支线对话（会话 id，P22）；没绑定是 `None`，事项不存在报 NotFound。
    pub async fn chat_of(&self, id: &ItemId) -> Result<Option<String>, ItemFailure> {
        Ok(self.repo.chat(id).await?)
    }

    /// 事项的历史（建出、换状态），按先后；加历史之前的存量没有。
    pub async fn events(
        &self,
        id: &ItemId,
    ) -> Result<Vec<komo_kernel::types::item::ItemEvent>, ItemFailure> {
        Ok(self.repo.events(id).await?)
    }

    /// 全部绑定：`(事项 id, 会话 id)`。
    pub async fn chats(&self) -> Result<Vec<(ItemId, String)>, ItemFailure> {
        Ok(self.repo.chats().await?)
    }

    /// 记下 / 清掉（`None`）绑定。不升事项的版本、不看事项状态：能不能绑由调用方定。
    pub async fn set_chat(&self, id: &ItemId, chat: Option<String>) -> Result<(), ItemFailure> {
        Ok(self.repo.set_chat(id, chat).await?)
    }

    /// 换负责人（`docs/redesign-bots.md` §4）：bot 的 id，`None` = 用户。不升版；唤不唤醒谁由调用方定。
    pub async fn set_assignee(
        &self,
        id: &ItemId,
        assignee: Option<String>,
    ) -> Result<(), ItemFailure> {
        Ok(self.repo.set_assignee(id, assignee).await?)
    }

    pub async fn get(&self, id: &ItemId) -> Result<Item, ItemFailure> {
        self.repo.get(id).await?.ok_or_else(|| {
            ItemFailure::Repo(RepoError::NotFound {
                what: format!("事项 {id}"),
            })
        })
    }

    /// 新建一条，revision 1，缺省 `in_progress`。新建是承诺类操作。
    pub async fn add(
        &self,
        request: &ItemAddRequest,
        caller: &Caller,
    ) -> Result<Item, ItemFailure> {
        let draft = NewItem {
            title: line("标题", &request.title, MAX_TITLE_CHARS)?,
            done_means: optional_line("完成标准", request.done_means.as_deref())?.flatten(),
            description: optional_text("说明", request.description.as_deref())?.flatten(),
            status: request.status.unwrap_or(ItemStatus::InProgress),
            assignee: request
                .assignee
                .as_deref()
                .map(str::trim)
                .filter(|bot| !bot.is_empty())
                .map(str::to_owned),
        };
        let now = self.clock.now();
        let mut item = draft.build(ItemId::new_at(now), now)?;
        item.evidence = self.commitment_evidence(caller, "add").await?;
        Ok(self.repo.put(item, None).await?)
    }

    /// 一次 `POST /v1/matters/{id}/{action}`。状态没变返回原样，不升版、不追加证据。
    pub async fn apply(
        &self,
        id: &ItemId,
        verb: ItemVerb,
        request: &ItemActionRequest,
        caller: &Caller,
    ) -> Result<Item, ItemFailure> {
        let change = change_of(verb, request)?;
        self.apply_change(id, change, request, caller).await
    }

    /// Gateway 在 `ask` / 答复之后推 `needs_you` 的进出（不是用户或模型能直接说的动词）。
    /// 两者都是幂等的状态推进，遇并发 `VersionConflict` 自动重试数次；其余错误原样返回。
    pub async fn apply_internal(
        &self,
        id: &ItemId,
        change: ItemChange,
    ) -> Result<Item, ItemFailure> {
        const MAX_ATTEMPTS: usize = 4;
        let request = ItemActionRequest::default();
        let mut attempt = 0;
        loop {
            match self
                .apply_change(id, change.clone(), &request, &Caller::Operator)
                .await
            {
                Err(ItemFailure::Repo(RepoError::VersionConflict { .. }))
                    if attempt + 1 < MAX_ATTEMPTS =>
                {
                    attempt += 1;
                }
                other => return other,
            }
        }
    }

    async fn apply_change(
        &self,
        id: &ItemId,
        change: ItemChange,
        request: &ItemActionRequest,
        caller: &Caller,
    ) -> Result<Item, ItemFailure> {
        let verb = change.verb();
        let existing = self.get(id).await?;
        if let Some(expected) = request.expected_revision
            && expected != existing.revision
        {
            return Err(RepoError::VersionConflict {
                expected,
                actual: existing.revision,
            }
            .into());
        }
        let now = self.clock.now();
        // 状态不允许的先报：比"缺原话"更说明问题。
        let changed = transition(&existing, &change, now)?;
        let evidence = if matches!(change, ItemChange::Done) {
            self.done_evidence(caller, request.checked.as_deref())
                .await?
        } else if change.is_commitment() {
            self.commitment_evidence(caller, verb.as_str()).await?
        } else {
            Vec::new()
        };
        let Some(mut next) = changed else {
            return Ok(existing);
        };
        for item in evidence {
            if !next
                .evidence
                .iter()
                .any(|have| have.reference == item.reference)
            {
                next.evidence.push(item);
            }
        }
        Ok(self.repo.put(next, Some(existing.revision)).await?)
    }

    /// 改承诺要的证据：终端里不要；Run 里要这个 Run 里用户说的话，一句都没有就拒；
    /// 后台任务会话直接拒（§4「谁能改什么」）。Cron 的 Run 不必单列：它的提示词不算用户原话
    /// （[`run_user_evidence`] 的口径），一句都没有，照样被拒。
    pub async fn commitment_evidence(
        &self,
        caller: &Caller,
        verb: &str,
    ) -> Result<Vec<Evidence>, ItemFailure> {
        let Caller::Run {
            session,
            run,
            background_task,
        } = caller
        else {
            return Ok(Vec::new());
        };
        if *background_task {
            return Err(background_task_refused(session, verb));
        }
        let evidence = run_user_evidence(&*self.events, session, run, self.clock.now()).await?;
        if evidence.is_empty() {
            return Err(ItemFailure::Invalid(format!(
                "会话 {session} 的 Run {run} 里找不到用户说的话：{verb} 改的是用户要做、要管什么，\
                 要有用户原话作证据（改标题、说明、状态与 link 不需要；done 可带 --checked 核对说明）"
            )));
        }
        Ok(evidence)
    }

    /// done 要的证据（§4「谁能改什么」）。完成标准是 add 时用户用原话定的，达到标准后结案是推进，
    /// 不是改承诺，所以不非要用户原话：这个 Run 里有用户说的话照旧引作证据；没有（被定时、
    /// worker 交回叫醒的 Run）就要带一句核对说明（`checked`），记成 Agent 的核对、不冒充用户原话；
    /// 有原话时也可同时带。两样都没有才拒。终端里不要证据（带了核对说明也只核对格式）；
    /// 后台任务会话照旧拒：交回主会话结案。
    pub async fn done_evidence(
        &self,
        caller: &Caller,
        checked: Option<&str>,
    ) -> Result<Vec<Evidence>, ItemFailure> {
        let checked = checked
            .map(|raw| line("核对说明", raw, MAX_CONTENT_CHARS))
            .transpose()?;
        let Caller::Run {
            session,
            run,
            background_task,
        } = caller
        else {
            return Ok(Vec::new());
        };
        if *background_task {
            return Err(background_task_refused(session, "done"));
        }
        let now = self.clock.now();
        let mut evidence = run_user_evidence(&*self.events, session, run, now).await?;
        if let Some(note) = checked {
            evidence.push(Evidence {
                reference: EvidenceRef::Check {
                    session: session.clone(),
                    run: run.clone(),
                    note,
                },
                provenance: Provenance::ModelInference,
                observed_at: now,
                extracted_from_run: Some(run.clone()),
            });
        }
        if evidence.is_empty() {
            return Err(ItemFailure::Invalid(format!(
                "会话 {session} 的 Run {run} 里没有用户说的话：done 要带一句核对说明，写清对着完成标准\
                 核对了什么，例如 komo item done ID --checked '推到 main，CI run 49083338527 通过'"
            )));
        }
        Ok(evidence)
    }
}

/// 后台任务会话（`kind = task`）改承诺、结案都被拒：任务正文是主 Agent 写的，不是用户原话。
fn background_task_refused(session: &SessionId, verb: &str) -> ItemFailure {
    ItemFailure::Invalid(format!(
        "会话 {session} 是后台任务：任务正文不是用户原话，不能 {verb}；把要改的交回主会话"
    ))
}

/// 一个动词认哪些字段（[`ItemActionRequest`] 的表），带了别的报错。
fn change_of(verb: ItemVerb, request: &ItemActionRequest) -> Result<ItemChange, ItemFailure> {
    let given: Vec<&str> = [
        ("title", request.title.is_some()),
        ("description", request.description.is_some()),
        ("done_means", request.done_means.is_some()),
        ("status", request.status.is_some()),
        ("note", request.note.is_some()),
        ("link", request.link.is_some()),
        ("remove", request.remove),
        ("force", request.force),
        ("checked", request.checked.is_some()),
    ]
    .into_iter()
    .filter_map(|(name, present)| present.then_some(name))
    .collect();
    let accepted: &[&str] = match verb {
        ItemVerb::Set => &["title", "description", "done_means", "status", "note"],
        ItemVerb::Done => &["force", "checked"],
        ItemVerb::Cancel => &[],
        ItemVerb::Link => &["link", "remove"],
    };
    if let Some(extra) = given.iter().find(|name| !accepted.contains(name)) {
        return Err(ItemFailure::Invalid(format!(
            "{verb} 不认 `{extra}` 这个字段"
        )));
    }
    Ok(match verb {
        ItemVerb::Set => {
            // 进 waiting 要带一句说明（等什么），Gateway 记成一条评论。
            if request.status == Some(ItemStatus::Waiting) {
                match request.note.as_deref() {
                    Some(raw) => {
                        ItemManager::validate_wait_note(raw)?;
                    }
                    None => {
                        return Err(ItemFailure::Invalid(
                            "status=waiting 要带 --note \"在等什么\"：它会记成一条评论".into(),
                        ));
                    }
                }
            } else if request.note.is_some() {
                return Err(ItemFailure::Invalid(
                    "--note 只在 --status waiting 时用；要记别的用 `komo item comment`".into(),
                ));
            }
            ItemChange::Set {
                title: request
                    .title
                    .as_deref()
                    .map(|title| line("标题", title, MAX_TITLE_CHARS))
                    .transpose()?,
                description: optional_text("说明", request.description.as_deref())?,
                done_means: match request.done_means.as_deref() {
                    None => None,
                    Some(raw) => Some(
                        optional_line("完成标准", Some(raw))?
                            .flatten()
                            .ok_or_else(|| ItemFailure::Invalid("完成标准不能清空".into()))?,
                    ),
                },
                status: request.status,
            }
        }
        ItemVerb::Done => ItemChange::Done,
        ItemVerb::Cancel => ItemChange::Cancel,
        ItemVerb::Link => {
            let link = request.link.clone().ok_or_else(|| {
                ItemFailure::Invalid("link 要给 --worker / --url / --file 之一".into())
            })?;
            link.check_shape().map_err(ItemFailure::Invalid)?;
            ItemChange::Link {
                link,
                remove: request.remove,
            }
        }
    })
}

/// 一行必填文字：去首尾空白、不空、不换行、不超长、不像凭证（同记忆的闸，§9.3）。
fn line(what: &str, raw: &str, max: usize) -> Result<String, ItemFailure> {
    let text = raw.trim();
    if text.is_empty() {
        return Err(ItemFailure::Invalid(format!("{what}是空的")));
    }
    // 清单一条一行（§4），注入也是一条一行（P1b）：换行会把一条拆成两条。
    if text.contains(['\n', '\r']) {
        return Err(ItemFailure::Invalid(format!("{what}写成一行")));
    }
    let chars = text.chars().count();
    if chars > max {
        return Err(ItemFailure::Invalid(format!(
            "{what} {chars} 字，超过 {max}：写成一句能独立看懂的话"
        )));
    }
    if looks_like_secret(text) {
        return Err(ItemFailure::Invalid(format!(
            "{what}里像是有密钥、令牌或密码，不记"
        )));
    }
    Ok(text.to_string())
}

/// 可空的一行：`None` = 没给；`Some(None)` = 给了空串（清空）；`Some(Some(..))` = 新值。
fn optional_line(what: &str, raw: Option<&str>) -> Result<Option<Option<String>>, ItemFailure> {
    match raw {
        None => Ok(None),
        Some(raw) if raw.trim().is_empty() => Ok(Some(None)),
        Some(raw) => Ok(Some(Some(line(what, raw, MAX_CONTENT_CHARS)?))),
    }
}

/// 可空的多行文字（说明）：`None` = 没给；`Some(None)` = 给了空串（清空）。
fn optional_text(what: &str, raw: Option<&str>) -> Result<Option<Option<String>>, ItemFailure> {
    match raw {
        None => Ok(None),
        Some(raw) if raw.trim().is_empty() => Ok(Some(None)),
        Some(raw) => {
            let text = raw.trim();
            let chars = text.chars().count();
            if chars > MAX_DESCRIPTION_CHARS {
                return Err(ItemFailure::Invalid(format!(
                    "{what} {chars} 字，超过 {MAX_DESCRIPTION_CHARS}"
                )));
            }
            Ok(Some(Some(text.to_string())))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use jiff::Timestamp;
    use komo_kernel::events::{Event, EventPayload, MessageUser};
    use komo_kernel::types::ids::{EventId, Seq};
    use komo_kernel::types::item::{ItemLink, ItemStatus};
    use komo_kernel::types::memory::EvidenceRef;
    use komo_store::{Db, TursoItemRepo};

    const NOW: Timestamp = jiff::Timestamp::constant(1793260800, 0) /* 2026-10-29T08:00:00Z */;

    struct FixedClock;

    impl Clock for FixedClock {
        fn now(&self) -> Timestamp {
            NOW
        }
    }

    /// `sess-1` 里两个 Run：`run-user` 有一句用户原话，`run-silent` 一句都没有。
    struct Events;

    #[async_trait]
    impl SessionEvents for Events {
        async fn events_of(&self, session: &SessionId) -> Result<Vec<Event>, StoreError> {
            if session.as_str() != "sess-1" {
                return Ok(Vec::new());
            }
            Ok(vec![Event {
                v: 1,
                seq: Seq(1),
                event_id: EventId::from_raw("evt-1"),
                session: session.clone(),
                run: Some(RunId::from_raw("run-user")),
                ts: NOW,
                payload: EventPayload::MessageUser(MessageUser {
                    text: Some("开始做 owl 的发布观察".into()),
                    text_ref: None,
                    project_update: false,
                    shell: None,
                }),
            }])
        }
    }

    async fn manager() -> (ItemManager, tempfile::TempDir) {
        let dir = tempfile::tempdir().expect("临时目录");
        let db = Db::connect(dir.path().join("aux.db"))
            .await
            .expect("打开库");
        let manager = ItemManager::new(
            Arc::new(TursoItemRepo::new(db)),
            Arc::new(Events),
            Arc::new(FixedClock),
        );
        (manager, dir)
    }

    fn in_run(run: &str) -> Caller {
        Caller::new(
            Some(SessionId::from_raw("sess-1")),
            Some(RunId::from_raw(run)),
            false,
        )
        .unwrap()
    }

    fn add_item(title: &str) -> ItemAddRequest {
        ItemAddRequest {
            title: title.into(),
            done_means: Some("线上 5xx 低于 0.1%".into()),
            description: None,
            status: None,
            assignee: None,
            session: None,
            run: None,
            request_key: None,
        }
    }

    fn cited(item: &Item) -> Vec<&str> {
        item.evidence
            .iter()
            .map(|evidence| match &evidence.reference {
                EvidenceRef::Event { event, .. } => event.as_str(),
                EvidenceRef::Memos { .. } => "memos",
                EvidenceRef::Check { note, .. } => note.as_str(),
            })
            .collect()
    }

    fn checked(note: &str) -> ItemActionRequest {
        ItemActionRequest {
            checked: Some(note.into()),
            ..ItemActionRequest::default()
        }
    }

    fn status(status: ItemStatus, note: Option<&str>) -> ItemActionRequest {
        ItemActionRequest {
            status: Some(status),
            note: note.map(str::to_owned),
            ..ItemActionRequest::default()
        }
    }

    /// 被自动化、worker 叫醒的 Run 里没有用户原话：done 带核对说明就能结案，证据记成 Agent 的核对；
    /// 不带核对说明被拒，报错说清要带 --checked。
    #[tokio::test]
    async fn a_done_without_user_words_needs_and_records_the_agents_check() {
        let (manager, _dir) = manager().await;
        let silent = in_run("run-silent");
        let item = manager
            .add(&add_item("发布观察"), &Caller::Operator)
            .await
            .unwrap();
        assert!(matches!(
            manager
                .apply(&item.id, ItemVerb::Done, &ItemActionRequest::default(), &silent)
                .await,
            Err(ItemFailure::Invalid(message)) if message.contains("--checked")
        ));
        // 空白的核对说明不算。
        assert!(matches!(
            manager
                .apply(&item.id, ItemVerb::Done, &checked("  "), &silent)
                .await,
            Err(ItemFailure::Invalid(_))
        ));
        assert_eq!(manager.get(&item.id).await.unwrap(), item, "被拒的不落库");

        let done = manager
            .apply(
                &item.id,
                ItemVerb::Done,
                &checked("推到 main，CI run 49083338527 通过"),
                &silent,
            )
            .await
            .unwrap();
        assert_eq!(done.status, ItemStatus::Done);
        assert_eq!(cited(&done), ["推到 main，CI run 49083338527 通过"]);
        let evidence = &done.evidence[0];
        assert_eq!(
            evidence.provenance,
            Provenance::ModelInference,
            "不冒充用户原话"
        );
        assert_eq!(
            evidence.reference,
            EvidenceRef::Check {
                session: SessionId::from_raw("sess-1"),
                run: RunId::from_raw("run-silent"),
                note: "推到 main，CI run 49083338527 通过".into(),
            }
        );
    }

    /// 有用户原话的 Run 里 done 也可带核对说明：两样都记下，原话在前。
    #[tokio::test]
    async fn a_done_with_user_words_can_also_carry_a_check() {
        let (manager, _dir) = manager().await;
        let item = manager
            .add(&add_item("发布观察"), &Caller::Operator)
            .await
            .unwrap();
        let done = manager
            .apply(
                &item.id,
                ItemVerb::Done,
                &checked("对过了"),
                &in_run("run-user"),
            )
            .await
            .unwrap();
        assert_eq!(cited(&done), ["evt-1", "对过了"]);
    }

    /// 新建在 Run 里引用户原话；终端里不要证据。
    #[tokio::test]
    async fn an_add_inside_a_run_cites_the_users_words() {
        let (manager, _dir) = manager().await;
        let item = manager
            .add(&add_item("这周把 owl 的发布观察做完"), &in_run("run-user"))
            .await
            .unwrap();
        assert_eq!(item.status, ItemStatus::InProgress);
        assert_eq!(cited(&item), ["evt-1"]);
        let operator = manager
            .add(&add_item("把周报模板改好"), &Caller::Operator)
            .await
            .unwrap();
        assert!(operator.evidence.is_empty());
        // 完成标准可以不写；起点可以是 planned。
        let planned = manager
            .add(
                &ItemAddRequest {
                    done_means: None,
                    status: Some(ItemStatus::Planned),
                    ..add_item("下个月再看")
                },
                &Caller::Operator,
            )
            .await
            .unwrap();
        assert_eq!(
            (planned.status, planned.done_means),
            (ItemStatus::Planned, None)
        );
    }

    /// Run 里一句用户原话都没有：add / cancel / 改完成标准被拒，改状态、标题、link 照常。
    #[tokio::test]
    async fn a_commitment_without_user_words_is_refused_but_progress_is_not() {
        let (manager, _dir) = manager().await;
        let silent = in_run("run-silent");
        assert!(matches!(
            manager.add(&add_item("发布观察"), &silent).await,
            Err(ItemFailure::Invalid(message)) if message.contains("找不到用户说的话")
        ));
        let item = manager
            .add(&add_item("发布观察"), &Caller::Operator)
            .await
            .unwrap();

        // 推进：状态、标题、link 不要原话；waiting 带说明。
        let waiting = manager
            .apply(
                &item.id,
                ItemVerb::Set,
                &status(ItemStatus::Waiting, Some("等 SRE 审批")),
                &silent,
            )
            .await
            .unwrap();
        assert_eq!(waiting.status, ItemStatus::Waiting);
        let renamed = manager
            .apply(
                &item.id,
                ItemVerb::Set,
                &ItemActionRequest {
                    title: Some("发布观察（灰度）".into()),
                    ..ItemActionRequest::default()
                },
                &silent,
            )
            .await
            .unwrap();
        assert_eq!(renamed.revision, 3);
        assert!(renamed.evidence.is_empty(), "推进不追加证据");

        // 承诺：cancel、改完成标准要原话；done 没有原话时要核对说明。
        let new_standard = ItemActionRequest {
            done_means: Some("新标准".into()),
            ..ItemActionRequest::default()
        };
        for (verb, request) in [
            (ItemVerb::Cancel, ItemActionRequest::default()),
            (ItemVerb::Set, new_standard),
            (ItemVerb::Done, ItemActionRequest::default()),
        ] {
            assert!(
                matches!(
                    manager.apply(&item.id, verb, &request, &silent).await,
                    Err(ItemFailure::Invalid(_))
                ),
                "{verb}"
            );
        }
        // 有原话的 Run：done 落库，证据追加。
        let done = manager
            .apply(
                &item.id,
                ItemVerb::Done,
                &ItemActionRequest::default(),
                &in_run("run-user"),
            )
            .await
            .unwrap();
        assert_eq!(done.status, ItemStatus::Done);
        assert_eq!(cited(&done), ["evt-1"]);
        assert_eq!(manager.get(&item.id).await.unwrap(), done);
    }

    /// 后台任务会话：承诺类操作直接拒（哪怕有"用户输入"——那是主 Agent 写的任务正文），推进照常。
    #[tokio::test]
    async fn a_background_task_session_cannot_change_a_commitment() {
        let (manager, _dir) = manager().await;
        let task = Caller::new(
            Some(SessionId::from_raw("sess-1")),
            Some(RunId::from_raw("run-user")),
            true,
        )
        .unwrap();
        assert!(matches!(
            manager.add(&add_item("发布观察"), &task).await,
            Err(ItemFailure::Invalid(message)) if message.contains("后台任务")
        ));
        let item = manager
            .add(&add_item("发布观察"), &Caller::Operator)
            .await
            .unwrap();
        assert!(
            manager
                .apply(
                    &item.id,
                    ItemVerb::Cancel,
                    &ItemActionRequest::default(),
                    &task
                )
                .await
                .is_err()
        );
        // done 带了核对说明也不行：worker 交回主会话结案。
        assert!(matches!(
            manager
                .apply(&item.id, ItemVerb::Done, &checked("都做完了"), &task)
                .await,
            Err(ItemFailure::Invalid(message)) if message.contains("后台任务")
        ));
        let waiting = manager
            .apply(
                &item.id,
                ItemVerb::Set,
                &status(ItemStatus::Waiting, Some("审批")),
                &task,
            )
            .await
            .unwrap();
        assert_eq!(waiting.status, ItemStatus::Waiting);
    }

    /// session / run 只给一个、文字不合格、动词带了别人的字段、waiting 没说明、预期版本不符：都拒。
    #[tokio::test]
    async fn malformed_requests_are_refused() {
        let (manager, _dir) = manager().await;
        assert!(Caller::new(Some(SessionId::from_raw("sess-1")), None, false).is_err());
        assert!(Caller::new(None, Some(RunId::from_raw("run-user")), false).is_err());

        for title in [
            "   ",
            "两行\n标题",
            "OpenAI key 是 sk-abc123",
            &"长".repeat(81),
        ] {
            assert!(
                manager
                    .add(&add_item(title), &Caller::Operator)
                    .await
                    .is_err(),
                "{title:?}"
            );
        }
        assert!(manager.list(true).await.unwrap().is_empty());

        let item = manager
            .add(&add_item("发布观察"), &Caller::Operator)
            .await
            .unwrap();
        let cancel_with_title = ItemActionRequest {
            title: Some("x".into()),
            ..ItemActionRequest::default()
        };
        assert!(
            manager
                .apply(
                    &item.id,
                    ItemVerb::Cancel,
                    &cancel_with_title,
                    &Caller::Operator
                )
                .await
                .is_err()
        );
        let stale = ItemActionRequest {
            expected_revision: Some(9),
            title: Some("新标题".into()),
            ..ItemActionRequest::default()
        };
        assert!(matches!(
            manager
                .apply(&item.id, ItemVerb::Set, &stale, &Caller::Operator)
                .await,
            Err(ItemFailure::Repo(RepoError::VersionConflict {
                expected: 9,
                actual: 1
            }))
        ));
        // waiting 不带说明、说明带了却不是 waiting、结案用 set、手设 needs_you：都拒。
        for request in [
            status(ItemStatus::Waiting, None),
            status(ItemStatus::InProgress, Some("多余")),
            status(ItemStatus::Done, None),
            status(ItemStatus::NeedsYou, None),
            ItemActionRequest::default(),
        ] {
            assert!(
                manager
                    .apply(&item.id, ItemVerb::Set, &request, &Caller::Operator)
                    .await
                    .is_err(),
                "{request:?}"
            );
        }
        assert_eq!(manager.get(&item.id).await.unwrap().revision, 1);
    }

    /// 状态没变：原样返回、不升版，Run 里也不追加证据。
    #[tokio::test]
    async fn an_unchanged_state_returns_the_item_as_is() {
        let (manager, _dir) = manager().await;
        let item = manager
            .add(&add_item("发布观察"), &Caller::Operator)
            .await
            .unwrap();
        let planned = manager
            .apply(
                &item.id,
                ItemVerb::Set,
                &status(ItemStatus::Planned, None),
                &Caller::Operator,
            )
            .await
            .unwrap();
        assert_eq!(planned.revision, 2);
        let again = manager
            .apply(
                &item.id,
                ItemVerb::Set,
                &status(ItemStatus::Planned, None),
                &in_run("run-user"),
            )
            .await
            .unwrap();
        assert_eq!(again, planned);
        assert!(again.evidence.is_empty());
    }

    fn link_request(link: Option<ItemLink>, remove: bool) -> ItemActionRequest {
        ItemActionRequest {
            link,
            remove,
            ..ItemActionRequest::default()
        }
    }

    /// link 是推进：Run 里没有用户原话也行，终端里更行；已挂着的再挂不升版，摘掉没挂着的报错，结案后都拒。
    #[tokio::test]
    async fn linking_is_progress_and_needs_no_user_words() {
        let (manager, _dir) = manager().await;
        let item = manager
            .add(&add_item("发布观察"), &Caller::Operator)
            .await
            .unwrap();
        let worker = ItemLink::Worker {
            handle: "3f2a".into(),
        };
        let linked = manager
            .apply(
                &item.id,
                ItemVerb::Link,
                &link_request(Some(worker.clone()), false),
                &in_run("run-silent"),
            )
            .await
            .unwrap();
        assert_eq!(linked.links, vec![worker.clone()]);
        assert_eq!(linked.revision, 2);
        assert!(linked.evidence.is_empty());
        let again = manager
            .apply(
                &item.id,
                ItemVerb::Link,
                &link_request(Some(worker.clone()), false),
                &Caller::Operator,
            )
            .await
            .unwrap();
        assert_eq!(again, linked);
        let gone = manager
            .apply(
                &item.id,
                ItemVerb::Link,
                &link_request(Some(worker.clone()), true),
                &Caller::Operator,
            )
            .await
            .unwrap();
        assert!(gone.links.is_empty());
        assert!(
            manager
                .apply(
                    &item.id,
                    ItemVerb::Link,
                    &link_request(Some(worker.clone()), true),
                    &Caller::Operator,
                )
                .await
                .is_err()
        );
        manager
            .apply(
                &item.id,
                ItemVerb::Done,
                &ItemActionRequest::default(),
                &Caller::Operator,
            )
            .await
            .unwrap();
        assert!(matches!(
            manager
                .apply(
                    &item.id,
                    ItemVerb::Link,
                    &link_request(Some(worker), false),
                    &Caller::Operator,
                )
                .await,
            Err(ItemFailure::Rule(ItemError::NotAllowed { .. }))
        ));
        // 没给资源、形状不对：拒。
        for request in [
            link_request(None, false),
            link_request(
                Some(ItemLink::Worker {
                    handle: "3f 2a".into(),
                }),
                false,
            ),
        ] {
            assert!(
                manager
                    .apply(&item.id, ItemVerb::Link, &request, &Caller::Operator)
                    .await
                    .is_err(),
                "{request:?}"
            );
        }
    }

    /// 提问进 needs_you、答复回 in_progress（Gateway 经 `apply_internal` 推）。
    #[tokio::test]
    async fn ask_and_answer_move_through_needs_you() {
        let (manager, _dir) = manager().await;
        let item = manager
            .add(&add_item("发布观察"), &Caller::Operator)
            .await
            .unwrap();
        let asked = manager
            .apply_internal(&item.id, ItemChange::Asked)
            .await
            .unwrap();
        assert_eq!(asked.status, ItemStatus::NeedsYou);
        let answered = manager
            .apply_internal(&item.id, ItemChange::Answered)
            .await
            .unwrap();
        assert_eq!(answered.status, ItemStatus::InProgress);
    }

    /// 包装一个 ItemRepo，可按需让 `put` 返回一次或多次错误。
    struct FlakyPutRepo {
        inner: Arc<dyn ItemRepo>,
        failures: std::sync::Mutex<std::collections::VecDeque<RepoError>>,
    }

    #[async_trait]
    impl ItemRepo for FlakyPutRepo {
        async fn get(&self, id: &ItemId) -> Result<Option<Item>, RepoError> {
            self.inner.get(id).await
        }
        async fn list(&self, include_closed: bool) -> Result<Vec<Item>, RepoError> {
            self.inner.list(include_closed).await
        }
        async fn put(&self, item: Item, expected_revision: Option<u32>) -> Result<Item, RepoError> {
            if let Some(error) = self.failures.lock().unwrap().pop_front() {
                return Err(error);
            }
            self.inner.put(item, expected_revision).await
        }
        async fn chat(&self, id: &ItemId) -> Result<Option<String>, RepoError> {
            self.inner.chat(id).await
        }
        async fn chats(&self) -> Result<Vec<(ItemId, String)>, RepoError> {
            self.inner.chats().await
        }
        async fn set_chat(&self, id: &ItemId, chat: Option<String>) -> Result<(), RepoError> {
            self.inner.set_chat(id, chat).await
        }
        async fn set_assignee(
            &self,
            id: &ItemId,
            assignee: Option<String>,
        ) -> Result<(), RepoError> {
            self.inner.set_assignee(id, assignee).await
        }
        async fn events(
            &self,
            id: &ItemId,
        ) -> Result<Vec<komo_kernel::types::item::ItemEvent>, RepoError> {
            self.inner.events(id).await
        }
    }

    /// `apply_internal` 遇并发 `VersionConflict` 会重试并成功；遇到非冲突存储错误直接向上传播。
    #[tokio::test]
    async fn apply_internal_retries_version_conflict_and_propagates_storage_errors() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::connect(dir.path().join("aux.db")).await.unwrap();
        let flaky = Arc::new(FlakyPutRepo {
            inner: Arc::new(TursoItemRepo::new(db)),
            failures: std::sync::Mutex::new(std::collections::VecDeque::new()),
        });
        let manager = ItemManager::new(flaky.clone(), Arc::new(Events), Arc::new(FixedClock));
        let item = manager
            .add(&add_item("发布观察"), &Caller::Operator)
            .await
            .unwrap();

        flaky
            .failures
            .lock()
            .unwrap()
            .push_back(RepoError::VersionConflict {
                expected: 1,
                actual: 2,
            });
        let asked = manager
            .apply_internal(&item.id, ItemChange::Asked)
            .await
            .expect("一次版本冲突应重试成功");
        assert_eq!(asked.status, ItemStatus::NeedsYou);

        flaky
            .failures
            .lock()
            .unwrap()
            .push_back(RepoError::Other("disk full".into()));
        let error = manager
            .apply_internal(&item.id, ItemChange::Answered)
            .await
            .expect_err("存储错误不能静默吞掉");
        assert!(error.to_string().contains("disk full"), "{error}");
        assert_eq!(
            manager.get(&item.id).await.unwrap().status,
            ItemStatus::NeedsYou
        );
    }
}
