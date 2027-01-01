//! 主页的 bot 列表要的两个读法（`docs/lean.md` §9.7）：一个会话归哪个 bot，各 bot 有几条停住等你的介入。
//!
//! 归属沿用对话的落话规则（[`DurableCore::route_of`]）：主会话、支线是自己，任务会话沿 `parent_session` 往上
//! 找，定时触发的会话看目标绑的支线（没有就是建这个定时的 bot）。会话行上的 `agent` 就是 bot；没写的算默认 bot。

use std::collections::HashMap;

use komo_kernel::durable::SessionRecord;

use super::super::interventions::FaultIndex;
use super::super::sessions::SessionError;
use super::Route;
use crate::durable::DurableCore;

impl DurableCore {
    /// 这个会话上的话落在哪个 bot 名下。
    pub async fn bot_of(
        &self,
        record: &SessionRecord,
        default: &str,
    ) -> Result<String, SessionError> {
        Ok(match self.route_of(record).await? {
            Route::Chat(root) => root.agent.clone().unwrap_or_else(|| default.to_owned()),
            Route::Main => default.to_owned(),
        })
    }

    /// 各 bot 名下还没答复的介入（停住的运行在等你）条数；没有的 bot 不在表里。
    pub async fn interventions_by_bot(
        &self,
        faults: &FaultIndex,
        default: &str,
    ) -> Result<HashMap<String, u32>, SessionError> {
        let mut out: HashMap<String, u32> = HashMap::new();
        for session in self.pending_intervention_sessions(faults).await? {
            let bot = self.bot_of(&session, default).await?;
            *out.entry(bot).or_default() += 1;
        }
        Ok(out)
    }
}
