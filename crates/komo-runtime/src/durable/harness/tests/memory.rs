//! 输入 Run 身份与产物命名空间分开；真实 bash → CLI 请求身份 → 用户原话接缝（目标的承诺类操作与 retain 泵都读它）。

use std::sync::Arc;

use komo_kernel::events::EventPayload;
use komo_kernel::traits::SessionEvents;
use komo_kernel::types::ids::{RunId, SessionId};
use serde_json::json;

use super::super::SubmissionDraft;
use super::support::*;
use crate::durable::memory::DurableSessionEvents;
use crate::durable::tx::ConversationOwnership;
use komo_tools::codemode::Worker;
use komo_tools::tools::{bash::BashTool, codemode::CodemodeTool, write::WriteTool};

/// 同一个 conversation 连跑三个 Run，覆盖普通 bash、脚本子 bash 和 then_run。
/// 用实际子进程的环境里的会话与 Run，去事件里找这个 Run 里用户说的话。
#[tokio::test]
async fn bash_input_run_finds_user_evidence_without_changing_output_paths() {
    let dir = tempfile::tempdir().unwrap();
    let world = World::new();
    world.hooks.set_cwd(dir.path().to_owned());
    world.hooks.set_tools(vec![
        Arc::new(BashTool::new()),
        Arc::new(CodemodeTool::new()),
        Arc::new(WriteTool::new()),
    ]);
    world
        .harness
        .deps()
        .set_codemode(Some(Worker::in_process()));
    let engine = Arc::new(world.open().await);
    let conversation = engine
        .commit(|tx| {
            Box::pin(async move {
                Ok(tx
                    .create_conversation_in("s1", ConversationOwnership::Ownerless)
                    .await?
                    .id)
            })
        })
        .await
        .unwrap();
    let events = DurableSessionEvents::new(world.storage_handle());
    let command = "printf '%s\\n%s\\n' \"$KOMO_SESSION\" \"$KOMO_RUN\" > identity";
    for kind in ["bash", "codemode", "then_run"] {
        let (tool, arguments) = match kind {
            "bash" => ("bash", json!({"command": command})),
            "codemode" => (
                "codemode",
                json!({"description": "测试脚本", "code": format!("const r = await tools.bash({{ command: {} }}); text(r);", serde_json::to_string(command).unwrap())}),
            ),
            _ => (
                "write",
                json!({"path": "note", "content": "saved", "then_run": {"command": command}}),
            ),
        };
        world.script.calls(&[(kind, tool, arguments)]);
        world.script.reply("ok");
        let content = format!("发布工单 Platform 以后都选 saas（{kind}）");
        let submission = world
            .harness
            .submit(&engine, conversation, SubmissionDraft::input(&content))
            .await
            .unwrap();
        world.harness.wait(&engine, submission).await.unwrap();
        let identity = std::fs::read_to_string(dir.path().join("identity")).unwrap();
        let mut lines = identity.lines();
        let session = SessionId::from_raw(lines.next().unwrap());
        let run = RunId::from_raw(lines.next().unwrap());
        assert_eq!(session.as_str(), "s1");
        assert_eq!(run.as_str(), submission.to_string());
        assert_ne!(run.as_str(), conversation.to_string());
        let log = events.events_of(&session).await.unwrap();
        let said = |run: &RunId| {
            log.iter().any(|event| {
                event.run.as_ref() == Some(run)
                    && matches!(&event.payload, EventPayload::RunAccepted(body)
                        if body.text.as_deref() == Some(content.as_str()))
            })
        };
        assert!(said(&run), "子进程环境里的 Run 就是输入这句话的 Run");
        assert!(
            !said(&RunId::from_raw(conversation.to_string())),
            "conversation id cannot masquerade as a Run"
        );
    }
    for task in world.tasks("komo.tool").await {
        let path = format!("tool-output/{conversation}/{}/1/output.json", task.id);
        assert!(world.mem.published_body(&path).is_some(), "{path}");
    }
    Arc::try_unwrap(engine).ok().unwrap().close().await.unwrap();
}

/// 插话已经并入后再调用工具，也必须保留宿主 Run 的首个输入，而不是取最新输入。
#[tokio::test(start_paused = true)]
async fn a_tool_after_a_steer_keeps_the_hosts_input_run() {
    let world = World::new();
    let gate = Arc::new(tokio::sync::Notify::new());
    let slow = Arc::new(TestTool::writer("slow", &world.log).with_gate(&gate));
    let read = Arc::new(TestTool::reader("read", &world.log));
    world.tools(vec![slow, read.clone()]);
    world.script.calls(&[("before", "slow", json!({}))]);
    world.script.calls(&[("after", "read", json!({}))]);
    world.script.reply("ok");
    let engine = world.open().await;
    let first = world.submit(&engine, "first statement").await;
    world.until_log("start slow #1").await;
    let steer = world
        .harness
        .submit(
            &engine,
            CONV,
            SubmissionDraft::input("newer statement").steer(),
        )
        .await
        .unwrap();
    gate.notify_one();
    world.harness.wait(&engine, first).await.unwrap();
    assert_ne!(first, steer);
    let runs = read.input_runs.lock().unwrap().clone();
    assert_eq!(
        runs,
        vec![Some(komo_kernel::durable::legacy_ids::run_id(first))]
    );
    engine.close().await.unwrap();
}
