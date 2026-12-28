//! `read` / `edit` 在 Gateway 进程里执行，bwrap 管不到：在沙箱任务里只许碰它自己的代码副本。
//!
//! 开计划前按参数里的路径拦一次，执行前再核对一次；核对与打开之间把路径换成符号链接的，由打开文件那一步
//! 发现（[`open_real`](crate::tools::paths::open_real)）。

use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use komo_kernel::traits::{OutputWriter, Tool};
use komo_kernel::types::plan::{ExecutionPlan, Replay};
use komo_kernel::types::tool::{
    ToolContext, ToolDefinition, ToolError, ToolExposure, ToolNamespace, ToolOutput,
};

use super::{Jail, Jails};
use crate::tools::paths::{real_root, resolve};

pub struct Confined {
    inner: Arc<dyn Tool>,
    jails: Jails,
}

impl Confined {
    pub fn new(inner: Arc<dyn Tool>, jails: Jails) -> Self {
        Self { inner, jails }
    }

    fn jail(&self, ctx: &ToolContext) -> Result<Option<Jail>, ToolError> {
        self.jails
            .for_dir(&ctx.cwd)
            .map_err(|message| ToolError::Failed { message })
    }
}

/// 除了任务自己的，还有这个会话截断的输出与产物：那是 Gateway 写的，沙箱里也只读挂着。
fn inside(path: &Path, jail: &Jail, ctx: &ToolContext) -> Result<(), ToolError> {
    let session = ctx.mounts.session_root.iter();
    let mut session = session.flat_map(|root| [root.join("tool-output"), root.join("artifacts")]);
    let mine = jail.owns(path) || session.any(|dir| path.starts_with(dir));
    if mine && real_root(path) == path {
        return Ok(());
    }
    Err(ToolError::Denied {
        reason: format!(
            "{} 不在这个任务的代码目录 {} 里，沙箱里的任务读写不了它；/tmp 里的用 bash 看",
            path.display(),
            jail.root.display()
        ),
    })
}

/// 计划里的本地路径都得在代码副本里。`skill://` 等资源入口有自己的边界，不在这里管。
fn check_plan(plan: &ExecutionPlan, jail: &Jail, ctx: &ToolContext) -> Result<(), ToolError> {
    plan.targets
        .iter()
        .filter(|target| target.uri().is_none())
        .filter_map(|target| target.path())
        .try_for_each(|path| inside(path, jail, ctx))
}

#[async_trait]
impl Tool for Confined {
    async fn prepare(
        &self,
        args: serde_json::Value,
        ctx: &ToolContext,
    ) -> Result<ExecutionPlan, ToolError> {
        let Some(jail) = self.jail(ctx)? else {
            return self.inner.prepare(args, ctx).await;
        };
        if let Some(raw) = args.get("path").and_then(serde_json::Value::as_str)
            && !raw.contains("://")
        {
            inside(&resolve(raw.trim(), &ctx.cwd)?, &jail, ctx)?;
        }
        let plan = self.inner.prepare(args, ctx).await?;
        check_plan(&plan, &jail, ctx)?;
        Ok(plan)
    }

    async fn execute(
        &self,
        plan: ExecutionPlan,
        ctx: &ToolContext,
        sink: &mut dyn OutputWriter,
    ) -> Result<ToolOutput, ToolError> {
        if let Some(jail) = self.jail(ctx)? {
            check_plan(&plan, &jail, ctx)?;
        }
        self.inner.execute(plan, ctx, sink).await
    }

    fn definition(&self) -> ToolDefinition {
        self.inner.definition()
    }

    fn doc(&self) -> Option<String> {
        self.inner.doc()
    }

    fn replay(&self) -> Replay {
        self.inner.replay()
    }

    fn parallel_for(&self, args: &serde_json::Value) -> bool {
        self.inner.parallel_for(args)
    }

    fn exposure(&self) -> ToolExposure {
        self.inner.exposure()
    }

    fn namespace(&self) -> Option<ToolNamespace> {
        self.inner.namespace()
    }

    fn outward(&self) -> bool {
        self.inner.outward()
    }
}
