//! 目标与领域的操作（`docs/goals.md` §4）：`komo goal` / `komo area` 经 Gateway 落到这里。
//!
//! 状态机在 kernel（[`transition`]），这一层只做三件事：把请求的文字规整成一次
//! [`MatterChange`]（长度、凭证、哪个动词认哪些字段），按调用方决定要不要用户原话作证据，
//! 再带着预期版本读改写。
//!
//! **谁能改什么**按改的是不是"承诺"分（[`MatterVerb::is_commitment`]）：add / done / drop /
//! park / retire / reopen / edit 改的是用户要做、要管什么，Agent 在 Run 里改要有这个 Run 里
//! 用户说的话（`docs/goals.md` §4），后台任务会话一律不行；next / wait / resume 是推进，
//! Agent 自己的工作。这不是安全边界（bash 去掉两个变量就走终端那条路，
//! §7 没有 Policy），分的是常态下谁在说话。

use std::sync::Arc;

use komo_kernel::protocol::http::{MatterActionRequest, MatterAddRequest};
use komo_kernel::traits::{Clock, MatterRepo, RepoError, SessionEvents, StoreError};
use komo_kernel::types::ids::{MatterId, RunId, SessionId};
use komo_kernel::types::matter::{
    MAX_TITLE_CHARS, Matter, MatterChange, MatterError, MatterKind, MatterTrigger, MatterVerb,
    NewMatter, transition,
};
use komo_kernel::types::memory::Evidence;

use crate::{MAX_CONTENT_CHARS, looks_like_secret, run_user_evidence};

/// 事项操作的失败。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MatterFailure {
    /// 状态机不允许（起点不对、种类不对、字段不对）。
    #[error(transparent)]
    Rule(#[from] MatterError),
    /// 请求本身不成立：文字不合格、session/run 只给一个、Run 里没有用户原话。
    #[error("{0}")]
    Invalid(String),
    #[error(transparent)]
    Repo(#[from] RepoError),
    #[error("读不出会话：{0}")]
    Ledger(String),
}

impl From<StoreError> for MatterFailure {
    fn from(error: StoreError) -> Self {
        MatterFailure::Ledger(error.to_string())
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
    ) -> Result<Caller, MatterFailure> {
        match (session, run) {
            (None, None) => Ok(Caller::Operator),
            (Some(session), Some(run)) => Ok(Caller::Run {
                session,
                run,
                background_task,
            }),
            _ => Err(MatterFailure::Invalid(
                "session 与 run 要么都给（Agent 在 Run 里改），要么都不给（操作者自己改）".into(),
            )),
        }
    }
}

/// 事项的读写入口。
pub struct MatterManager {
    repo: Arc<dyn MatterRepo>,
    events: Arc<dyn SessionEvents>,
    clock: Arc<dyn Clock>,
}

impl std::fmt::Debug for MatterManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MatterManager").finish_non_exhaustive()
    }
}

impl MatterManager {
    pub fn new(
        repo: Arc<dyn MatterRepo>,
        events: Arc<dyn SessionEvents>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        MatterManager {
            repo,
            events,
            clock,
        }
    }

    pub async fn list(
        &self,
        kind: Option<MatterKind>,
        include_closed: bool,
    ) -> Result<Vec<Matter>, MatterFailure> {
        Ok(self.repo.list(kind, include_closed).await?)
    }

    /// 目标绑定的支线对话（会话 id，P22）；没绑定是 `None`，事项不存在报 NotFound。
    pub async fn chat_of(&self, id: &MatterId) -> Result<Option<String>, MatterFailure> {
        Ok(self.repo.chat(id).await?)
    }

    /// 全部绑定：`(事项 id, 会话 id)`。
    pub async fn chats(&self) -> Result<Vec<(MatterId, String)>, MatterFailure> {
        Ok(self.repo.chats().await?)
    }

    /// 记下 / 清掉（`None`）绑定。不升事项的版本、不看事项状态：能不能绑由调用方定。
    pub async fn set_chat(&self, id: &MatterId, chat: Option<String>) -> Result<(), MatterFailure> {
        Ok(self.repo.set_chat(id, chat).await?)
    }

    pub async fn get(&self, id: &MatterId) -> Result<Matter, MatterFailure> {
        self.repo.get(id).await?.ok_or_else(|| {
            MatterFailure::Repo(RepoError::NotFound {
                what: format!("事项 {id}"),
            })
        })
    }

    /// 新建一条，`active`、revision 1。新建是承诺类操作。
    pub async fn add(
        &self,
        request: &MatterAddRequest,
        caller: &Caller,
    ) -> Result<Matter, MatterFailure> {
        // 目标要写完成标准：没有它，"做完"没有判据，模型也没法对着它收尾（`docs/lean.md` §7.6）。
        let done_means = match (request.kind, request.done_means.as_deref()) {
            (MatterKind::Goal, None) => return Err(missing_done_means()),
            (MatterKind::Goal, Some(raw)) => match optional_line("完成标准", Some(raw))?.flatten()
            {
                Some(text) => Some(text),
                None => return Err(missing_done_means()),
            },
            (MatterKind::Area, _) => None,
        };
        let draft = NewMatter {
            kind: request.kind,
            title: line("标题", &request.title, MAX_TITLE_CHARS)?,
            next: optional_line("下一步", request.next.as_deref())?.flatten(),
            due: request.due,
            standard: optional_line("标准", request.standard.as_deref())?.flatten(),
            done_means,
        };
        let now = self.clock.now();
        let mut matter = draft.build(MatterId::new_at(now), now)?;
        matter.description = optional_text("说明", request.description.as_deref())?.flatten();
        matter.evidence = self.commitment_evidence(caller, "add").await?;
        Ok(self.repo.put(matter, None).await?)
    }

    /// 一次 `POST /v1/matters/{id}/{action}`，不带唤醒（`wait` 要等的唤醒见 [`Self::apply_with_wake`]）。
    pub async fn apply(
        &self,
        id: &MatterId,
        verb: MatterVerb,
        request: &MatterActionRequest,
        caller: &Caller,
    ) -> Result<Matter, MatterFailure> {
        self.apply_with_wake(id, verb, request, caller, None).await
    }

    /// 一次 `POST /v1/matters/{id}/{action}`。状态没变返回原样，不升版、不追加证据。
    ///
    /// `wake` 是 `wait` 要等的那个唤醒：调用方（Gateway）已经对着登记核对过它还有效；`wait` 不带它被拒。
    pub async fn apply_with_wake(
        &self,
        id: &MatterId,
        verb: MatterVerb,
        request: &MatterActionRequest,
        caller: &Caller,
        wake: Option<MatterTrigger>,
    ) -> Result<Matter, MatterFailure> {
        let change = change_of(id, verb, request, wake)?;
        let existing = self.get(id).await?;
        if let Some(kind) = request.kind
            && kind != existing.kind
        {
            return Err(MatterFailure::Invalid(format!(
                "{id} 是{}，不是{}：用 `komo {}`",
                existing.kind.label(),
                kind.label(),
                existing.kind
            )));
        }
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
        let evidence = if verb.is_commitment() {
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
    ) -> Result<Vec<Evidence>, MatterFailure> {
        let Caller::Run {
            session,
            run,
            background_task,
        } = caller
        else {
            return Ok(Vec::new());
        };
        if *background_task {
            return Err(MatterFailure::Invalid(format!(
                "会话 {session} 是后台任务：任务正文不是用户原话，不能 {verb}；把要改的交回主会话"
            )));
        }
        let evidence = run_user_evidence(&*self.events, session, run, self.clock.now()).await?;
        if evidence.is_empty() {
            return Err(MatterFailure::Invalid(format!(
                "会话 {session} 的 Run {run} 里找不到用户说的话：{verb} 改的是用户要做、要管什么，\
                 要有用户原话作证据（推进用的 next / wait / resume 不需要）"
            )));
        }
        Ok(evidence)
    }
}

/// 一个动词认哪些字段（[`MatterActionRequest`] 的表），带了别的报错。
fn change_of(
    id: &MatterId,
    verb: MatterVerb,
    request: &MatterActionRequest,
    wake: Option<MatterTrigger>,
) -> Result<MatterChange, MatterFailure> {
    let given: Vec<&str> = [
        ("title", request.title.is_some()),
        ("next", request.next.is_some()),
        ("waiting_for", request.waiting_for.is_some()),
        ("due", request.due.is_some()),
        ("clear_due", request.clear_due),
        ("standard", request.standard.is_some()),
        ("done_means", request.done_means.is_some()),
        ("description", request.description.is_some()),
        ("schedule", request.schedule.is_some()),
        ("trigger", request.trigger.is_some()),
        ("wake", request.wake.is_some()),
        ("force", request.force),
    ]
    .into_iter()
    .filter_map(|(name, present)| present.then_some(name))
    .collect();
    let accepted: &[&str] = match verb {
        MatterVerb::Next | MatterVerb::Resume => &["next"],
        MatterVerb::Wait => &["waiting_for", "wake"],
        MatterVerb::Done => &["force"],
        MatterVerb::Edit => &[
            "title",
            "due",
            "clear_due",
            "standard",
            "done_means",
            "description",
        ],
        MatterVerb::Link | MatterVerb::Unlink => &["trigger"],
        _ => &[],
    };
    if let Some(extra) = given.iter().find(|name| !accepted.contains(name)) {
        return Err(MatterFailure::Invalid(format!(
            "{verb} 不认 `{extra}` 这个字段"
        )));
    }
    Ok(match verb {
        MatterVerb::Next => {
            let next = optional_line("下一步", request.next.as_deref())?
                .ok_or_else(|| MatterFailure::Invalid("next 要给下一步（空 = 清空）".into()))?;
            MatterChange::Next(next)
        }
        MatterVerb::Wait => {
            let waiting_for = line(
                "在等什么",
                request.waiting_for.as_deref().unwrap_or_default(),
                MAX_CONTENT_CHARS,
            )?;
            // waiting 必须挂一个会叫醒你的东西（`docs/lean.md` §7.4）。
            let Some(wake) = wake else {
                return Err(MatterFailure::Invalid(no_wake_text(id)));
            };
            MatterChange::Wait {
                waiting_for,
                wake: Some(wake),
            }
        }
        MatterVerb::Resume => MatterChange::Resume {
            next: optional_line("下一步", request.next.as_deref())?.flatten(),
        },
        // 定时三个动词不走状态机：Gateway 对着定时仓储做（`http::matters`），到不了这里。
        MatterVerb::Schedule | MatterVerb::Unschedule | MatterVerb::Run => {
            return Err(MatterFailure::Invalid(format!(
                "{verb} 是定时的操作，不改目标的内容"
            )));
        }
        MatterVerb::Park => MatterChange::Park,
        MatterVerb::Done => MatterChange::Done,
        MatterVerb::Drop => MatterChange::Drop,
        MatterVerb::Retire => MatterChange::Retire,
        MatterVerb::Reopen => MatterChange::Reopen,
        MatterVerb::Link | MatterVerb::Unlink => {
            let trigger = request.trigger.clone().ok_or_else(|| {
                MatterFailure::Invalid(format!("{verb} 要给 trigger（Cron Job 或 monitor）"))
            })?;
            trigger.check_shape().map_err(MatterFailure::Invalid)?;
            // 定时不再是挂在目标上的引用，而是目标自己的配置；老数据里残留的 cron 触发器仍可摘掉。
            if verb == MatterVerb::Link && matches!(trigger, MatterTrigger::Cron { .. }) {
                return Err(MatterFailure::Invalid(
                    "定时现在是目标自己的配置，不再挂 Cron Job：用 schedule 给目标设定时".into(),
                ));
            }
            if verb == MatterVerb::Link {
                MatterChange::Link(trigger)
            } else {
                MatterChange::Unlink(trigger)
            }
        }
        MatterVerb::Edit => {
            if request.due.is_some() && request.clear_due {
                return Err(MatterFailure::Invalid(
                    "--due 与 --no-due 只能给一个".into(),
                ));
            }
            MatterChange::Edit {
                title: request
                    .title
                    .as_deref()
                    .map(|title| line("标题", title, MAX_TITLE_CHARS))
                    .transpose()?,
                due: if request.clear_due {
                    Some(None)
                } else {
                    request.due.map(Some)
                },
                standard: optional_line("标准", request.standard.as_deref())?,
                done_means: match request.done_means.as_deref() {
                    None => None,
                    Some(raw) => Some(
                        optional_line("完成标准", Some(raw))?
                            .flatten()
                            .ok_or_else(missing_done_means)?,
                    ),
                },
                description: optional_text("说明", request.description.as_deref())?,
            }
        }
    })
}

fn missing_done_means() -> MatterFailure {
    MatterFailure::Invalid("Item 要写完成标准：--done-means \"怎样算做完\"".into())
}

/// `item wait` 没带有效唤醒时的拒绝（`docs/lean.md` §7.4）。
pub fn no_wake_text(id: &MatterId) -> String {
    format!(
        "不能只标 waiting 而不挂唤醒：没有东西会叫醒你。先 komo automation create --after 30m --item {id}\
         （或 komo monitor start --item {id} …），再用返回的句柄重试：komo item wait {id} --for \"…\" --wake <句柄>。"
    )
}

/// 一行必填文字：去首尾空白、不空、不换行、不超长、不像凭证（同记忆的闸，§9.3）。
fn line(what: &str, raw: &str, max: usize) -> Result<String, MatterFailure> {
    let text = raw.trim();
    if text.is_empty() {
        return Err(MatterFailure::Invalid(format!("{what}是空的")));
    }
    // 清单一条一行（§4），注入也是一条一行（P1b）：换行会把一条拆成两条。
    if text.contains(['\n', '\r']) {
        return Err(MatterFailure::Invalid(format!("{what}写成一行")));
    }
    let chars = text.chars().count();
    if chars > max {
        return Err(MatterFailure::Invalid(format!(
            "{what} {chars} 字，超过 {max}：写成一句能独立看懂的话"
        )));
    }
    if looks_like_secret(text) {
        return Err(MatterFailure::Invalid(format!(
            "{what}里像是有密钥、令牌或密码，不记"
        )));
    }
    Ok(text.to_string())
}

/// 可空的一行：`None` = 没给；`Some(None)` = 给了空串（清空）；`Some(Some(..))` = 新值。
fn optional_line(what: &str, raw: Option<&str>) -> Result<Option<Option<String>>, MatterFailure> {
    match raw {
        None => Ok(None),
        Some(raw) if raw.trim().is_empty() => Ok(Some(None)),
        Some(raw) => Ok(Some(Some(line(what, raw, MAX_CONTENT_CHARS)?))),
    }
}

/// 说明的字数上限。说明不进注入行，可以写成几行；到点（定时）做的事就取它。
pub const MAX_DESCRIPTION_CHARS: usize = 8000;

/// 可空的多行文字（说明）：`None` = 没给；`Some(None)` = 给了空串（清空）。
fn optional_text(what: &str, raw: Option<&str>) -> Result<Option<Option<String>>, MatterFailure> {
    match raw {
        None => Ok(None),
        Some(raw) if raw.trim().is_empty() => Ok(Some(None)),
        Some(raw) => {
            let text = raw.trim();
            let chars = text.chars().count();
            if chars > MAX_DESCRIPTION_CHARS {
                return Err(MatterFailure::Invalid(format!(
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
    use komo_kernel::types::matter::MatterState;
    use komo_kernel::types::memory::EvidenceRef;
    use komo_store::{Db, TursoMatterRepo};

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

    async fn manager() -> (MatterManager, tempfile::TempDir) {
        let dir = tempfile::tempdir().expect("临时目录");
        let db = Db::connect(dir.path().join("aux.db"))
            .await
            .expect("打开库");
        let manager = MatterManager::new(
            Arc::new(TursoMatterRepo::new(db)),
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

    fn add_goal(title: &str) -> MatterAddRequest {
        MatterAddRequest {
            kind: MatterKind::Goal,
            title: title.into(),
            next: Some("看 AB 组的 5xx".into()),
            due: None,
            standard: None,
            done_means: Some("线上 5xx 低于 0.1%".into()),
            description: None,
            schedule: None,
            session: None,
            run: None,
            request_key: None,
        }
    }

    fn cited(matter: &Matter) -> Vec<&str> {
        matter
            .evidence
            .iter()
            .map(|evidence| match &evidence.reference {
                EvidenceRef::Event { event, .. } => event.as_str(),
                EvidenceRef::Memos { .. } => "memos",
            })
            .collect()
    }

    /// Run 里新建：引这个 Run 里用户说的话作证据；终端里新建不带证据。
    #[tokio::test]
    async fn an_add_inside_a_run_cites_the_users_words() {
        let (manager, _dir) = manager().await;
        let matter = manager
            .add(&add_goal("这周把 owl 的发布观察做完"), &in_run("run-user"))
            .await
            .unwrap();
        assert_eq!(matter.state, MatterState::Active);
        assert_eq!(cited(&matter), ["evt-1"]);
        let operator = manager
            .add(&add_goal("把周报模板改好"), &Caller::Operator)
            .await
            .unwrap();
        assert!(operator.evidence.is_empty());
    }

    /// Run 里一句用户原话都没有：承诺类操作被拒，推进类照常。
    #[tokio::test]
    async fn a_commitment_without_user_words_is_refused_but_progress_is_not() {
        let (manager, _dir) = manager().await;
        let silent = in_run("run-silent");
        assert!(matches!(
            manager.add(&add_goal("发布观察"), &silent).await,
            Err(MatterFailure::Invalid(message)) if message.contains("找不到用户说的话")
        ));
        let goal = manager
            .add(&add_goal("发布观察"), &Caller::Operator)
            .await
            .unwrap();

        // 推进：next / wait / resume 不要原话。
        let request = |next: Option<&str>, waiting_for: Option<&str>| MatterActionRequest {
            next: next.map(str::to_string),
            waiting_for: waiting_for.map(str::to_string),
            ..MatterActionRequest::default()
        };
        let next = manager
            .apply(
                &goal.id,
                MatterVerb::Next,
                &request(Some("提工单"), None),
                &silent,
            )
            .await
            .unwrap();
        assert_eq!(next.revision, 2);
        let waiting = manager
            .apply_with_wake(
                &goal.id,
                MatterVerb::Wait,
                &request(None, Some("SRE 审批")),
                &silent,
                Some(MatterTrigger::Task {
                    handle: "k3x9qa".into(),
                }),
            )
            .await
            .unwrap();
        assert_eq!(waiting.state, MatterState::Waiting);
        let resumed = manager
            .apply(&goal.id, MatterVerb::Resume, &request(None, None), &silent)
            .await
            .unwrap();
        assert_eq!(resumed.state, MatterState::Active);
        assert!(resumed.evidence.is_empty(), "推进不追加证据");

        // 承诺：park / done / drop / edit 都要原话。
        for verb in [MatterVerb::Park, MatterVerb::Done, MatterVerb::Drop] {
            assert!(
                matches!(
                    manager
                        .apply(&goal.id, verb, &MatterActionRequest::default(), &silent)
                        .await,
                    Err(MatterFailure::Invalid(_))
                ),
                "{verb}"
            );
        }
        // 有原话的 Run：done 落库，证据追加。
        let done = manager
            .apply(
                &goal.id,
                MatterVerb::Done,
                &MatterActionRequest::default(),
                &in_run("run-user"),
            )
            .await
            .unwrap();
        assert_eq!(done.state, MatterState::Done);
        assert_eq!(cited(&done), ["evt-1"]);
        assert_eq!(manager.get(&goal.id).await.unwrap(), done);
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
            manager.add(&add_goal("发布观察"), &task).await,
            Err(MatterFailure::Invalid(message)) if message.contains("后台任务")
        ));
        let goal = manager
            .add(&add_goal("发布观察"), &Caller::Operator)
            .await
            .unwrap();
        assert!(
            manager
                .apply(
                    &goal.id,
                    MatterVerb::Park,
                    &MatterActionRequest::default(),
                    &task
                )
                .await
                .is_err()
        );
        let waiting = manager
            .apply_with_wake(
                &goal.id,
                MatterVerb::Wait,
                &MatterActionRequest {
                    waiting_for: Some("审批".into()),
                    ..MatterActionRequest::default()
                },
                &task,
                Some(MatterTrigger::Task {
                    handle: "k3x9qa".into(),
                }),
            )
            .await
            .unwrap();
        assert_eq!(waiting.state, MatterState::Waiting);
    }

    /// session / run 只给一个、文字不合格、动词带了别人的字段、预期版本不符、种类对不上：都拒。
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
                    .add(&add_goal(title), &Caller::Operator)
                    .await
                    .is_err(),
                "{title:?}"
            );
        }
        assert!(manager.list(None, true).await.unwrap().is_empty());

        let goal = manager
            .add(&add_goal("发布观察"), &Caller::Operator)
            .await
            .unwrap();
        let park_with_title = MatterActionRequest {
            title: Some("x".into()),
            ..MatterActionRequest::default()
        };
        assert!(
            manager
                .apply(
                    &goal.id,
                    MatterVerb::Park,
                    &park_with_title,
                    &Caller::Operator
                )
                .await
                .is_err()
        );
        let stale = MatterActionRequest {
            expected_revision: Some(9),
            ..MatterActionRequest::default()
        };
        assert!(matches!(
            manager
                .apply(&goal.id, MatterVerb::Park, &stale, &Caller::Operator)
                .await,
            Err(MatterFailure::Repo(RepoError::VersionConflict {
                expected: 9,
                actual: 1
            }))
        ));
        let as_area = MatterActionRequest {
            kind: Some(MatterKind::Area),
            title: Some("新标题".into()),
            ..MatterActionRequest::default()
        };
        assert!(
            manager
                .apply(&goal.id, MatterVerb::Edit, &as_area, &Caller::Operator)
                .await
                .is_err()
        );
        let wait_without_what = MatterActionRequest::default();
        assert!(
            manager
                .apply(
                    &goal.id,
                    MatterVerb::Wait,
                    &wait_without_what,
                    &Caller::Operator
                )
                .await
                .is_err()
        );
        assert_eq!(manager.get(&goal.id).await.unwrap().revision, 1);
    }

    /// 对 parked 再 park：原样返回、不升版，Run 里也不追加证据。
    #[tokio::test]
    async fn an_unchanged_state_returns_the_matter_as_is() {
        let (manager, _dir) = manager().await;
        let goal = manager
            .add(&add_goal("发布观察"), &Caller::Operator)
            .await
            .unwrap();
        let park = MatterActionRequest::default();
        let parked = manager
            .apply(&goal.id, MatterVerb::Park, &park, &Caller::Operator)
            .await
            .unwrap();
        assert_eq!(parked.revision, 2);
        let again = manager
            .apply(&goal.id, MatterVerb::Park, &park, &in_run("run-user"))
            .await
            .unwrap();
        assert_eq!(again, parked);
        assert!(again.evidence.is_empty());
    }

    fn link_request(trigger: Option<MatterTrigger>) -> MatterActionRequest {
        MatterActionRequest {
            trigger,
            ..MatterActionRequest::default()
        }
    }

    /// link / unlink 是推进：Run 里没有用户原话也行，终端里更行；已挂着的再挂不升版，摘掉
    /// 没挂着的报错，结案后都拒。
    #[tokio::test]
    async fn linking_is_progress_and_needs_no_user_words() {
        let (manager, _dir) = manager().await;
        let goal = manager
            .add(&add_goal("发布观察"), &Caller::Operator)
            .await
            .unwrap();
        let monitor = MatterTrigger::parse_monitor("sess-1:#3f2a").unwrap();
        // 找不到用户原话的 Run（Events 只有 run-user 那一轮有话）。
        let linked = manager
            .apply(
                &goal.id,
                MatterVerb::Link,
                &link_request(Some(monitor.clone())),
                &in_run("run-silent"),
            )
            .await
            .unwrap();
        assert_eq!(linked.triggers, vec![monitor.clone()]);
        assert_eq!(linked.revision, 2);
        assert!(linked.evidence.is_empty());
        let again = manager
            .apply(
                &goal.id,
                MatterVerb::Link,
                &link_request(Some(monitor.clone())),
                &Caller::Operator,
            )
            .await
            .unwrap();
        assert_eq!(again, linked);
        let gone = manager
            .apply(
                &goal.id,
                MatterVerb::Unlink,
                &link_request(Some(monitor.clone())),
                &Caller::Operator,
            )
            .await
            .unwrap();
        assert!(gone.triggers.is_empty());
        assert!(
            manager
                .apply(
                    &goal.id,
                    MatterVerb::Unlink,
                    &link_request(Some(monitor.clone())),
                    &Caller::Operator,
                )
                .await
                .is_err()
        );
        manager
            .apply(
                &goal.id,
                MatterVerb::Done,
                &MatterActionRequest::default(),
                &Caller::Operator,
            )
            .await
            .unwrap();
        assert!(matches!(
            manager
                .apply(
                    &goal.id,
                    MatterVerb::Link,
                    &link_request(Some(monitor)),
                    &Caller::Operator,
                )
                .await,
            Err(MatterFailure::Rule(MatterError::NotAllowed { .. }))
        ));
    }

    /// 没给 trigger、形状不对、带了别的字段，都在读写之前就被拒。
    #[tokio::test]
    async fn a_link_without_a_well_formed_trigger_is_refused() {
        let (manager, _dir) = manager().await;
        let goal = manager
            .add(&add_goal("发布观察"), &Caller::Operator)
            .await
            .unwrap();
        let bad_monitor = MatterTrigger::Monitor {
            session: SessionId::from_raw("sess-1"),
            monitor: "3f 2a".into(),
        };
        let with_next = MatterActionRequest {
            next: Some("x".into()),
            trigger: Some(MatterTrigger::cron(
                komo_kernel::types::ids::CronJobId::from_raw("job-1"),
            )),
            ..MatterActionRequest::default()
        };
        for request in [
            link_request(None),
            link_request(Some(bad_monitor)),
            with_next,
        ] {
            assert!(
                matches!(
                    manager
                        .apply(&goal.id, MatterVerb::Link, &request, &Caller::Operator)
                        .await,
                    Err(MatterFailure::Invalid(_))
                ),
                "{request:?}"
            );
        }
        assert_eq!(manager.get(&goal.id).await.unwrap().revision, 1);
    }

    /// `item add` 必须有完成标准；空串也不行；报错写明怎么补。
    #[tokio::test]
    async fn adding_a_goal_without_done_means_is_refused_with_the_flag_to_add() {
        let (manager, _dir) = manager().await;
        for done_means in [None, Some("   ".to_string())] {
            let request = MatterAddRequest {
                done_means,
                ..add_goal("发布观察")
            };
            let error = manager.add(&request, &Caller::Operator).await.unwrap_err();
            assert!(
                matches!(&error, MatterFailure::Invalid(message)
                    if message.contains("--done-means")),
                "{error}"
            );
        }
        let goal = manager
            .add(&add_goal("发布观察"), &Caller::Operator)
            .await
            .unwrap();
        assert_eq!(goal.done_means.as_deref(), Some("线上 5xx 低于 0.1%"));
    }

    /// `item wait` 没有有效唤醒被拒，报错里带着下一步的命令；挂上之后进 waiting，唤醒进触发器。
    #[tokio::test]
    async fn waiting_without_a_wake_is_refused_and_with_one_it_is_linked() {
        let (manager, _dir) = manager().await;
        let goal = manager
            .add(&add_goal("发布观察"), &Caller::Operator)
            .await
            .unwrap();
        let wait = MatterActionRequest {
            waiting_for: Some("CI 跑完".into()),
            ..MatterActionRequest::default()
        };
        let error = manager
            .apply(&goal.id, MatterVerb::Wait, &wait, &Caller::Operator)
            .await
            .unwrap_err();
        let MatterFailure::Invalid(message) = &error else {
            panic!("{error}");
        };
        assert!(message.contains("不能只标 waiting 而不挂唤醒"), "{message}");
        assert!(
            message.contains(&format!(
                "komo automation create --after 30m --item {}",
                goal.id
            )),
            "{message}"
        );
        assert!(message.contains("komo monitor start --item"), "{message}");
        assert_eq!(
            manager.get(&goal.id).await.unwrap().state,
            MatterState::Active
        );

        let wake = MatterTrigger::Wake {
            session: SessionId::from_raw("sess-1"),
            wake: "a7".into(),
        };
        let waiting = manager
            .apply_with_wake(
                &goal.id,
                MatterVerb::Wait,
                &wait,
                &Caller::Operator,
                Some(wake.clone()),
            )
            .await
            .unwrap();
        assert_eq!(waiting.state, MatterState::Waiting);
        assert_eq!(waiting.triggers, [wake]);
    }
}
