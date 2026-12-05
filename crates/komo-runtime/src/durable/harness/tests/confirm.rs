//! 被点名的对外工具（`docs/lean.md` 第二次修订 §2）：有人值守的 Run 照常执行；无人值守的 Run
//! （Cron、监听、worker 交回、任务会话）不执行也不等确认，报错让模型先问主人；主人答复唤醒的那一轮
//! 按有人值守处理。工具表始终只有 codemode，无人值守的 Run 也不把对外工具提升进去（D5）。

use std::sync::Arc;

use serde_json::{Value, json};

use super::super::{InputEntry, SubmissionDraft};
use super::support::*;
use crate::durable::Engine;

/// 由 Cron 起的 Run（第一条输入是 `cron.input`）。
async fn submit_cron(world: &World, engine: &Engine) -> komo_kernel::durable::SubmissionId {
    world
        .harness
        .submit(
            engine,
            CONV,
            SubmissionDraft::input("tick").with_entry(InputEntry::new("cron.input", None)),
        )
        .await
        .expect("submit")
}

async fn result_view(world: &World) -> (Value, String) {
    let entries = world.entries_of("komo.tool-result").await;
    assert_eq!(entries.len(), 1);
    let entry = &entries[0];
    (
        entry.data.clone().unwrap(),
        text_of(&entry.model.as_ref().unwrap()[0]),
    )
}

fn outward_tool(world: &World) -> Arc<TestTool> {
    Arc::new(TestTool::writer("send", &world.log).outward())
}

/// 工具任务里没有任何停在确认上的：这个 checkpoint 不再产生。
async fn nothing_waits_for_confirmation(world: &World) {
    for task in world.tasks("komo.tool").await {
        let phase = match &task.state {
            komo_kernel::durable::TaskState::Running { checkpoint }
            | komo_kernel::durable::TaskState::Pending { checkpoint } => {
                checkpoint["phase"].as_str().map(str::to_owned)
            }
            _ => None,
        };
        assert_ne!(phase.as_deref(), Some("confirm"));
    }
}

/// Cron 起的 Run 调被点名的对外工具：不执行、不等确认，结果是失败，告诉模型先 `komo item ask`。
#[tokio::test(start_paused = true)]
async fn a_cron_run_is_refused_an_outward_call_and_told_to_ask_the_owner_first() {
    let world = World::new();
    let send = outward_tool(&world);
    world.tools(vec![send.clone()]);
    world.script.calls(&[("c1", "send", json!({ "to": "x" }))]);
    world.script.reply("ok");
    let engine = world.open().await;
    let id = submit_cron(&world, &engine).await;

    world.harness.wait(&engine, id).await.unwrap();
    assert_eq!(send.runs(), 0);
    let (data, view) = result_view(&world).await;
    assert_eq!(data["status"], "failed");
    assert!(view.contains("send 需要主人同意"), "{view}");
    assert!(
        view.contains(r#"komo item ask <item> --question "…" --option 同意 --option 不同意"#),
        "{view}"
    );
    assert!(view.contains("答复会唤醒你，那一轮可以直接调用"), "{view}");
    nothing_waits_for_confirmation(&world).await;
    engine.close().await.unwrap();
}

/// 主人答复（`item.answer`）唤醒的那一轮按有人值守处理：同一个调用直接执行。
#[tokio::test(start_paused = true)]
async fn a_run_woken_by_the_owners_answer_may_call_the_outward_tool_directly() {
    let world = World::new();
    let send = outward_tool(&world);
    world.tools(vec![send.clone()]);
    world.script.calls(&[("c1", "send", json!({}))]);
    world.script.reply("ok");
    let engine = world.open().await;
    let id = world
        .harness
        .submit(
            &engine,
            CONV,
            SubmissionDraft::input("答复：同意").with_entry(InputEntry::new("item.answer", None)),
        )
        .await
        .expect("submit");

    world.harness.wait(&engine, id).await.unwrap();
    assert_eq!(send.runs(), 1);
    engine.close().await.unwrap();
}

/// worker（任务）会话里 `item ask`，答复唤醒的那一轮同样有人值守：任务会话本来无人值守，`item.answer` 例外。
#[tokio::test(start_paused = true)]
async fn a_task_session_woken_by_an_answer_may_call_the_outward_tool_directly() {
    let world = World::new();
    world.hooks.set_conversation(false);
    let send = outward_tool(&world);
    world.tools(vec![send.clone()]);
    world.script.calls(&[("c1", "send", json!({}))]);
    world.script.reply("ok");
    let engine = world.open().await;
    let id = world
        .harness
        .submit(
            &engine,
            CONV,
            SubmissionDraft::input("答复：同意").with_entry(InputEntry::new("item.answer", None)),
        )
        .await
        .expect("submit");

    world.harness.wait(&engine, id).await.unwrap();
    assert_eq!(send.runs(), 1);
    engine.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn an_attended_run_calls_an_outward_tool_directly() {
    let world = World::new();
    let send = outward_tool(&world);
    world.tools(vec![send.clone()]);
    world.script.calls(&[("c1", "send", json!({}))]);
    world.script.reply("ok");
    let engine = world.open().await;
    let id = world.submit(&engine, "send it").await;

    world.harness.wait(&engine, id).await.unwrap();
    assert_eq!(send.runs(), 1);
    engine.close().await.unwrap();
}

/// worker（任务）会话没人在等，打的字也算无人值守。
#[tokio::test(start_paused = true)]
async fn a_task_session_counts_as_unattended_even_for_typed_input() {
    let world = World::new();
    world.hooks.set_conversation(false);
    let send = outward_tool(&world);
    world.tools(vec![send.clone()]);
    world.script.calls(&[("c1", "send", json!({}))]);
    world.script.reply("ok");
    let engine = world.open().await;
    let id = world.submit(&engine, "send it").await;

    world.harness.wait(&engine, id).await.unwrap();
    assert_eq!(send.runs(), 0);
    let (_, view) = result_view(&world).await;
    assert!(view.contains("send 需要主人同意"), "{view}");
    engine.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn a_tool_not_declared_outward_runs_in_an_unattended_run() {
    let world = World::new();
    let bash = Arc::new(TestTool::writer("bash", &world.log));
    world.tools(vec![bash.clone()]);
    world.script.calls(&[("c1", "bash", json!({}))]);
    world.script.reply("ok");
    let engine = world.open().await;
    let id = submit_cron(&world, &engine).await;

    world.harness.wait(&engine, id).await.unwrap();
    assert_eq!(bash.runs(), 1);
    engine.close().await.unwrap();
}

/// 第一次请求里模型看得见的工具名（system entry 回放出的工具表）。
fn declared(world: &World) -> Vec<String> {
    komo_llm::replay_system(&world.script.requests()[0])
        .tools
        .into_iter()
        .map(|tool| tool.name)
        .collect()
}

/// 工具表只有 `codemode`：有人值守与无人值守的 Run 一样，对外工具不会被提升进去（缓存不因
/// 有人 / 无人切换而反复重写）。
#[tokio::test(start_paused = true)]
async fn the_tool_table_is_codemode_alone_attended_or_not() {
    for cron in [true, false] {
        let world = World::new();
        let codemode = Arc::new(TestTool::reader("codemode", &world.log));
        let send = Arc::new(TestTool {
            codemode_only: true,
            ..TestTool::writer("send", &world.log).outward()
        });
        let bash = Arc::new(TestTool::writer("bash", &world.log));
        world.tools(vec![codemode, send, bash]);
        world.script.reply("ok");
        let engine = world.open().await;
        let id = if cron {
            submit_cron(&world, &engine).await
        } else {
            world.submit(&engine, "hi").await
        };
        world.harness.wait(&engine, id).await.unwrap();
        assert_eq!(declared(&world), ["codemode"], "cron = {cron}");
        engine.close().await.unwrap();
    }
}
