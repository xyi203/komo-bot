//! 内存里的 [`CronRepo`]。

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use jiff::Timestamp;

use crate::traits::*;
use crate::types::ids::*;

use crate::cron::{CronFiring, CronJob, JobStatus, ScheduleSeen};

/// 内存里的 [`CronRepo`]。`claim_firing` 的唯一键是真的。
#[derive(Debug, Clone, Default)]
pub struct MemCronRepo {
    state: Arc<Mutex<CronState>>,
}

#[derive(Debug, Default)]
struct CronState {
    jobs: BTreeMap<CronJobId, CronJob>,
    keys: BTreeMap<String, (String, CronJobId)>,
    firings: Vec<CronFiring>,
}

impl MemCronRepo {
    pub fn new() -> Self {
        Self::default()
    }
}

#[async_trait]
impl CronRepo for MemCronRepo {
    async fn list(&self) -> Result<Vec<CronJob>, RepoError> {
        Ok(self
            .state
            .lock()
            .expect("cron")
            .jobs
            .values()
            .cloned()
            .collect())
    }

    async fn get(&self, id: &CronJobId) -> Result<Option<CronJob>, RepoError> {
        Ok(self.state.lock().expect("cron").jobs.get(id).cloned())
    }

    async fn put(&self, mut job: CronJob) -> Result<CronJob, RepoError> {
        let mut state = self.state.lock().expect("cron");
        if let Some(existing) = state.jobs.get(&job.id) {
            job.version = existing.version + 1;
        }
        state.jobs.insert(job.id.clone(), job.clone());
        Ok(job)
    }

    async fn lookup_request_key(
        &self,
        request_key: &str,
        request_hash: &str,
    ) -> Result<Option<CronCreateOutcome>, RepoError> {
        let state = self.state.lock().expect("cron");
        let Some((stored_hash, id)) = state.keys.get(request_key) else {
            return Ok(None);
        };
        let Some(job) = state.jobs.get(id) else {
            return Ok(None);
        };
        if stored_hash != request_hash {
            return Ok(Some(CronCreateOutcome::Conflict));
        }
        Ok(Some(CronCreateOutcome::Deduplicated(job.clone())))
    }

    async fn create_idempotent(
        &self,
        mut job: CronJob,
        request_key: &str,
        request_hash: &str,
    ) -> Result<CronCreateOutcome, RepoError> {
        let mut state = self.state.lock().expect("cron");
        if let Some((stored_hash, id)) = state.keys.get(request_key)
            && let Some(existing) = state.jobs.get(id)
        {
            return Ok(if stored_hash != request_hash {
                CronCreateOutcome::Conflict
            } else {
                CronCreateOutcome::Deduplicated(existing.clone())
            });
        }
        job.version = job.version.max(1);
        state.keys.insert(
            request_key.to_owned(),
            (request_hash.to_owned(), job.id.clone()),
        );
        state.jobs.insert(job.id.clone(), job.clone());
        Ok(CronCreateOutcome::Created(job))
    }

    async fn advance(
        &self,
        id: &CronJobId,
        next_run_at: Option<Timestamp>,
        status: JobStatus,
        last_error: Option<String>,
    ) -> Result<(), RepoError> {
        let mut state = self.state.lock().expect("cron");
        let job = state.jobs.get_mut(id).ok_or_else(|| RepoError::NotFound {
            what: format!("cron job {id}"),
        })?;
        // 版本一个字都不动：推进槽位不是定义变更。
        job.next_run_at = next_run_at;
        job.status = status;
        job.last_error = last_error;
        Ok(())
    }

    async fn advance_from(
        &self,
        id: &CronJobId,
        seen: ScheduleSeen,
        next_run_at: Option<Timestamp>,
        status: JobStatus,
        last_error: Option<String>,
    ) -> Result<bool, RepoError> {
        let mut state = self.state.lock().expect("cron");
        let job = state.jobs.get_mut(id).ok_or_else(|| RepoError::NotFound {
            what: format!("cron job {id}"),
        })?;
        if job.seen() != seen {
            return Ok(false);
        }
        job.next_run_at = next_run_at;
        job.status = status;
        job.last_error = last_error;
        Ok(true)
    }

    async fn remove(&self, id: &CronJobId) -> Result<bool, RepoError> {
        let mut state = self.state.lock().expect("cron");
        let removed = state.jobs.remove(id).is_some();
        if removed {
            state.keys.retain(|_, (_, job_id)| job_id != id);
        }
        Ok(removed)
    }

    async fn due(&self, now: Timestamp) -> Result<Vec<CronJob>, RepoError> {
        Ok(self
            .state
            .lock()
            .expect("cron")
            .jobs
            .values()
            .filter(|j| j.is_due(now))
            .cloned()
            .collect())
    }

    async fn claim_firing(&self, firing: CronFiring) -> Result<bool, RepoError> {
        let mut state = self.state.lock().expect("cron");
        let exists = state
            .firings
            .iter()
            .any(|f| f.job == firing.job && f.scheduled_at == firing.scheduled_at);
        if exists {
            return Ok(false);
        }
        state.firings.push(firing);
        Ok(true)
    }

    async fn update_firing(&self, firing: CronFiring) -> Result<bool, RepoError> {
        let mut state = self.state.lock().expect("cron");
        let Some(row) = state
            .firings
            .iter_mut()
            .find(|f| f.job == firing.job && f.scheduled_at == firing.scheduled_at)
        else {
            return Ok(false);
        };
        *row = firing;
        Ok(true)
    }

    async fn firings(&self, id: &CronJobId, limit: u32) -> Result<Vec<CronFiring>, RepoError> {
        Ok(self
            .state
            .lock()
            .expect("cron")
            .firings
            .iter()
            .filter(|f| &f.job == id)
            .take(limit as usize)
            .cloned()
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::block_on;

    #[test]
    fn the_same_scheduled_time_is_only_claimed_once() {
        block_on(async {
            let repo = MemCronRepo::new();
            let firing = CronFiring {
                job: CronJobId::from_raw("job-1"),
                job_version: 1,
                scheduled_at: "2026-09-16T01:00:00Z".parse::<jiff::Timestamp>().unwrap(),
                prompt: "整理今天的动态".into(),
                session: None,
                run: None,
                status: Default::default(),
                error: None,
            };
            assert!(repo.claim_firing(firing.clone()).await.unwrap());
            assert!(!repo.claim_firing(firing).await.unwrap());
        });
    }

    #[test]
    fn advancing_a_slot_does_not_bump_the_job_version() {
        block_on(async {
            use crate::cron::{
                CronJob, FixedOffsetZone, JobStatus, OverlapPolicy, TimeZone, parse_schedule,
            };

            let now = "2026-09-15T08:00:00Z".parse::<jiff::Timestamp>().unwrap();
            let zones = FixedOffsetZone::utc();
            let repo = MemCronRepo::new();
            let job = CronJob {
                id: CronJobId::from_raw("job-1"),
                name: "morning-summary".into(),
                version: 1,
                trigger: parse_schedule("0 9 * * *", &TimeZone::utc(), now, &zones).unwrap(),
                prompt: "整理今天的动态".into(),
                command: None,
                precheck: None,
                workdir: None,
                status: JobStatus::Active,
                overlap: OverlapPolicy::Skip,
                model: None,
                effort: None,
                skills: vec![],
                max_rounds: None,
                notify: Default::default(),
                next_run_at: Some(now),
                last_error: None,
                item: None,
                once: false,
                until: None,
                wake: None,
                bot: None,
            };
            let stored = repo.put(job.clone()).await.unwrap();
            assert_eq!(stored.version, 1, "第一次写就是第一版");

            // 推进槽位：版本一个字不动——版本回答的是"定义改没改过"。
            let next = "2026-09-16T09:00:00Z".parse::<jiff::Timestamp>().unwrap();
            repo.advance(&stored.id, Some(next), JobStatus::Active, None)
                .await
                .unwrap();
            let after = repo.get(&stored.id).await.unwrap().unwrap();
            assert_eq!(after.version, 1, "推进槽位不是定义变更");
            assert_eq!(after.next_run_at, Some(next));

            // 一次性触发跑完了：状态变 done，版本还是不动。
            repo.advance(&stored.id, None, JobStatus::Done, None)
                .await
                .unwrap();
            let done = repo.get(&stored.id).await.unwrap().unwrap();
            assert_eq!(done.version, 1);
            assert_eq!(done.status, JobStatus::Done);
            assert!(done.next_run_at.is_none());

            // 改定义才递增。
            let bumped = repo.put(after).await.unwrap();
            assert_eq!(bumped.version, 2);

            assert!(
                repo.advance(&CronJobId::from_raw("job-9"), None, JobStatus::Active, None)
                    .await
                    .is_err(),
                "推进一个不存在的 Job 是错误，不是无声无息"
            );
        });
    }
}
