//! Bot 操作 Komo 自己的四个工具：`memory`、`item`、`task`、`context`，在 codemode 脚本里用 `tools.*` 调。
//!
//! 注释和文档里写 `task.start` 指 `tools.task({ action: "start", … })`。
//!
//! 工具只做参数到业务请求的转换，规则都在各业务模块里。调用方是谁由执行引擎的 [`ToolContext`] 给，
//! 脚本改不了。
//!
//! 重启时怎么办由每个动作自己声明（[`Effect`]）：只读的重读；带请求键的按原键重跑，不会做第二遍；
//! 其余的不重跑，把「结果不明」交回模型。

mod context;
mod item;
mod memory;
mod render;
mod task;

use std::marker::PhantomData;
use std::sync::Arc;

use async_trait::async_trait;
use komo_kernel::protocol::http::{CallerIdentity, CommandReply};
use komo_kernel::traits::{OutputWriter, Tool};
use komo_kernel::types::digest::ContentHash;
use komo_kernel::types::ids::{OperationId, RequestKey};
use komo_kernel::types::plan::{ExecutionPlan, Operation, PlanVersions, RecoveryMode, Replay};
use komo_kernel::types::refs::ToolResultStatus;
use komo_kernel::types::tool::{ToolContext, ToolDefinition, ToolError, ToolExposure, ToolOutput};
use serde::Serialize;
use serde::de::DeserializeOwned;

use super::assemble::AppSlot;
use super::hooks::app_of;
use crate::App;
use crate::error::{OperationError, OperationResult};

/// 计划里的服务名：这几个工具和 MCP 工具一样，是「某个服务上的某个工具」，只是服务就是 Komo 自己。
const SERVER: &str = "komo";

pub fn tools(slot: &AppSlot) -> Vec<Arc<dyn Tool>> {
    vec![
        BotTool::<memory::Memory>::on(slot),
        BotTool::<item::Item>::on(slot),
        BotTool::<task::Task>::on(slot),
        BotTool::<context::Context>::on(slot),
    ]
}

/// 一个动作做了什么，决定重启时能不能重跑。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Effect {
    Read,
    /// 带请求键的写：同一个键重跑返回第一次的回话。
    Keyed,
    Write,
}

/// 一个工具的全部动作：参数反序列化出来的枚举。
#[async_trait]
trait Action: DeserializeOwned + Serialize + Send + Sync + 'static {
    const NAME: &'static str;
    const DESCRIPTION: &'static str;

    fn parameters() -> serde_json::Value;

    fn effect(&self) -> Effect;

    /// 「主动看看」里能不能用（`docs/lean.md` §7.6）。
    fn in_look_around(&self) -> bool {
        false
    }

    async fn run(self, call: &Call) -> OperationResult<CommandReply>;
}

/// 这一次调用：谁在调、落在哪个 App 上。
struct Call {
    app: Arc<App>,
    who: CallerIdentity,
    key: RequestKey,
    ctx: ToolContext,
}

fn text(text: impl Into<String>) -> CommandReply {
    CommandReply {
        text: text.into(),
        handle: None,
    }
}

/// 本机时区的 `12-03 14:22`。
fn stamp(at: jiff::Timestamp) -> String {
    jiff::tz::TimeZone::system()
        .to_datetime(at)
        .strftime("%m-%d %H:%M")
        .to_string()
}

fn who(ctx: &ToolContext) -> Result<CallerIdentity, ToolError> {
    let run = ctx.input_run.clone().ok_or_else(|| ToolError::Failed {
        message: "这个工具只能在一轮对话里调".into(),
    })?;
    Ok(CallerIdentity {
        session: ctx.session.clone(),
        run,
        call: Some(ctx.call.to_string()),
    })
}

/// 同一轮里内容相同的调用是同一个键：脚本被打断后重写一遍，不会派出第二个任务。真要再来一次
/// 写 `again: true`，键里就多一段这次调用的编号。
fn key(who: &CallerIdentity, args: &serde_json::Value) -> Result<RequestKey, ToolError> {
    let digest = ContentHash::of_json(args).map_err(|error| ToolError::Failed {
        message: error.to_string(),
    })?;
    let again = args.get("again") == Some(&serde_json::Value::Bool(true));
    Ok(RequestKey::new(match (&who.call, again) {
        (Some(call), true) => format!("tool:{}:{call}:{digest}", who.run),
        _ => format!("tool:{}:{digest}", who.run),
    }))
}

struct BotTool<A> {
    slot: AppSlot,
    action: PhantomData<fn() -> A>,
}

impl<A: Action> BotTool<A> {
    fn on(slot: &AppSlot) -> Arc<dyn Tool> {
        Arc::new(Self {
            slot: Arc::clone(slot),
            action: PhantomData,
        })
    }

    fn parse(args: &serde_json::Value) -> Result<A, ToolError> {
        serde_json::from_value(args.clone()).map_err(|error| ToolError::InvalidArguments {
            message: format!(
                "tools.{} 的参数不对：{error}；用 api(\"{}\") 看签名",
                A::NAME,
                A::NAME
            ),
        })
    }
}

#[async_trait]
impl<A: Action> Tool for BotTool<A> {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: A::NAME.into(),
            description: A::DESCRIPTION.into(),
            parameters: A::parameters(),
        }
    }

    fn exposure(&self) -> ToolExposure {
        ToolExposure::Codemode
    }

    /// 每个动作的计划各自写明恢复方式，这里只是允许它们生效。
    fn replay(&self) -> Replay {
        Replay::Safe
    }

    fn parallel_for(&self, args: &serde_json::Value) -> bool {
        Self::parse(args).is_ok_and(|action| action.effect() == Effect::Read)
    }

    async fn prepare(
        &self,
        args: serde_json::Value,
        ctx: &ToolContext,
    ) -> Result<ExecutionPlan, ToolError> {
        let action = Self::parse(&args)?;
        if ctx.look_around && !action.in_look_around() {
            return Err(ToolError::Failed {
                message: "「主动看看」只读：能看事项和任务，用 tools.item({ action: \"suggest\", … }) 提建议；\
                          要做的事写进建议，等用户采纳"
                    .into(),
            });
        }
        let effect = action.effect();
        let who = who(ctx)?;
        Ok(ExecutionPlan {
            operation_id: OperationId::new_at(jiff::Timestamp::now()),
            source: ctx.source.clone(),
            tool: A::NAME.into(),
            operation: Operation::McpCall {
                server: SERVER.into(),
                tool: A::NAME.into(),
                read_only: effect == Effect::Read,
            },
            run: Some(ctx.run.clone()),
            tool_call: Some(ctx.call.clone()),
            recovery: match effect {
                Effect::Read => RecoveryMode::SafeReread,
                Effect::Keyed => RecoveryMode::IdempotencyKey {
                    key: key(&who, &args)?.to_string(),
                    valid_for_secs: None,
                },
                Effect::Write => RecoveryMode::NoSafeRecovery,
            },
            args,
            cwd: Some(ctx.cwd.clone()),
            targets: vec![],
            versions: PlanVersions::default(),
        })
    }

    async fn execute(
        &self,
        plan: ExecutionPlan,
        ctx: &ToolContext,
        sink: &mut dyn OutputWriter,
    ) -> Result<ToolOutput, ToolError> {
        let failed = |message: String| ToolError::Failed { message };
        let action = Self::parse(&plan.args)?;
        let who = who(ctx)?;
        let call = Call {
            app: app_of(&self.slot).map_err(|error| failed(error.to_string()))?,
            key: key(&who, &plan.args)?,
            who,
            ctx: ctx.clone(),
        };
        let reply = action
            .run(&call)
            .await
            .map_err(|OperationError(error)| failed(error.message))?;
        sink.write_stdout(reply.text.as_bytes())
            .await
            .map_err(|error| failed(error.to_string()))?;
        Ok(ToolOutput {
            status: ToolResultStatus::Completed,
            result: match &reply.handle {
                Some(handle) => serde_json::json!({ "handle": handle }),
                None => serde_json::Value::Null,
            },
            exit_code: None,
            artifacts: vec![],
            images: vec![],
            preview: Some(reply.text),
        })
    }
}

#[cfg(test)]
mod tests;
