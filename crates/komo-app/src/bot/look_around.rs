//! 改主动看看的设置（写进 `bot.toml` 并热重载）。主动看看的业务本身在 `automation::look_around`。

use komo_kernel::protocol::http::{CommandReply, LookAroundSetRequest};
use komo_kernel::types::agent::ResolveBotError;

use super::Bots;
use crate::builtin_jobs::look_around_job_id;
use crate::config::LookAroundPatch;
use crate::error::{OperationError, OperationResult};

/// 改主动看看的设置（写进 `bot.toml` 并热重载）。
pub(crate) async fn set(
    bots: &Bots,
    request: LookAroundSetRequest,
) -> OperationResult<CommandReply> {
    super::bot_messages::refuse_if_bot_turn(
        &bots.base,
        request.caller.as_ref(),
        "改主动看看的设置",
    )
    .await?;
    let snapshot = bots.base.snapshot();
    let profile = match request
        .agent
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
    {
        Some(wanted) => snapshot
            .agent
            .resolve_ref(wanted)
            .map_err(|err| match err {
                ResolveBotError::NotFound { .. } => OperationError::not_found(err.to_string()),
                _ => OperationError::invalid(err.to_string()),
            })?
            .clone(),
        None => snapshot.agent.default_profile().clone(),
    };
    let agent_id = profile.id.clone();

    let patch = LookAroundPatch {
        enabled: request.enabled,
        every: request.every,
        weekdays_only: request.weekdays_only,
        focus: request.focus,
    };
    super::bots::run_bot_edit(bots, |_, snap| {
        let current = snap
            .agent
            .get(&agent_id)
            .ok_or_else(|| crate::config::EditError::NotFound(format!("bot `{agent_id}`")))?;
        let path = crate::config::bot_toml_path(&snap.start_only.data_dir, current);
        crate::config::edit_bot_toml_file(&path, |text| {
            crate::config::set_bot_look_around_text(text, &patch)
        })
    })
    .await?;

    let updated_profile = bots
        .base
        .snapshot()
        .agent
        .get(&agent_id)
        .cloned()
        .unwrap_or(profile);
    let updated = updated_profile.look_around;
    let status = if updated.enabled {
        "已开启"
    } else {
        "已关闭"
    };
    let days = if updated.weekdays_only {
        "仅工作日"
    } else {
        "每天"
    };
    let focus = updated
        .focus
        .as_deref()
        .map(|f| format!(" · focus={f}"))
        .unwrap_or_default();
    let job_id = look_around_job_id(&agent_id).to_string();
    Ok(CommandReply {
        text: format!(
            "{} 的主动看看{status}（{}，{days}{focus}）",
            updated_profile.name,
            updated.every.as_str()
        ),
        handle: Some(job_id),
    })
}
