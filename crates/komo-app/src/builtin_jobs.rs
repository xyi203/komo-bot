//! 内置定时作业的标识：主动看看按 bot 各一个（`look-around:<agent>`），建在 cron 里、随 bot 增删。
//!
//! 只放纯判定（job id / 会话来源 → 是不是内置、属于哪个 bot），业务在 `automation::look_around`。
//! worker 的运行记录、会话解析、cron 调度、自动化清单都要认这几个标识，所以是叶子。

use komo_kernel::types::ids::CronJobId;

pub const LOOK_AROUND_JOB_PREFIX: &str = "look-around:";

pub fn look_around_job_id(agent_id: &str) -> CronJobId {
    CronJobId::from_raw(format!("{LOOK_AROUND_JOB_PREFIX}{agent_id}"))
}

pub fn agent_of_look_around_job(job_id: &str) -> Option<&str> {
    job_id.strip_prefix(LOOK_AROUND_JOB_PREFIX)
}

/// 会话的 `source`（`cron:<job id>`）是不是主动看看的作业。
pub fn is_look_around_source(source: &str) -> bool {
    source
        .strip_prefix("cron:")
        .is_some_and(|id| id.starts_with(LOOK_AROUND_JOB_PREFIX))
}

pub fn is_builtin_job(job_id: &str) -> bool {
    job_id.starts_with(LOOK_AROUND_JOB_PREFIX)
}
