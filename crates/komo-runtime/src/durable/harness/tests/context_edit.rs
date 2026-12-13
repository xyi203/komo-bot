//! 模型自管上下文（`docs/lean.md` §4.7）：登记的编辑在下一圈 `prepare` 里转成一条 write entry、与
//! checkpoint 同一次提交；重启后只采用一次；不合法的不采用并附注；API 拒收退回上一个被接受的上下文。
//! 纯逻辑（配对、范围、最近 2 轮保护、退回的目标）的用例在 `komo-kernel` 的 `context_edit/tests.rs`。

use std::sync::Arc;

use komo_kernel::durable::context_edit::{CONTEXT_EDIT_ENTRY_KIND, EditOp, EditRequest};
use komo_kernel::durable::{EntryRecord, Message};
use komo_kernel::types::turn::LlmError;
use serde_json::json;

use super::super::context_edit as edits;
use super::support::*;
use crate::durable::Engine;

/// 三次读、一次回答：user · a(c1) r(c1) · a(c2) r(c2) · a(c3) r(c3) · a(ok)。
async fn history(world: &World) -> Engine {
    let read = Arc::new(TestTool::reader("read", &world.log).with_text(&"A".repeat(2000)));
    world.tools(vec![read]);
    world.script.calls(&[("c1", "read", json!({}))]);
    world.script.calls(&[("c2", "read", json!({}))]);
    world.script.calls(&[("c3", "read", json!({}))]);
    world.script.reply("ok");
    let engine = world.open().await;
    let id = world.submit(&engine, "读三次").await;
    world.harness.wait(&engine, id).await.unwrap();
    engine
}

/// 对话里的 assistant 与 tool-result entry（编辑的目标），按次序。
async fn rounds(world: &World) -> Vec<EntryRecord> {
    world
        .entries()
        .await
        .into_iter()
        .filter(|entry| matches!(entry.kind.as_str(), "komo.assistant" | "komo.tool-result"))
        .collect()
}

async fn register(engine: &Engine, request: EditRequest) -> u64 {
    engine
        .commit(move |tx| Box::pin(async move { edits::register_in(tx, CONV, request).await }))
        .await
        .expect("register")
}

fn drop_range(from: &EntryRecord, to: &EntryRecord) -> EditRequest {
    EditRequest {
        op: EditOp::Drop,
        from: from.id.get(),
        to: to.id.get(),
    }
}

async fn pending(world: &World) -> usize {
    match world
        .storage_handle()
        .find_document(&edits::address(CONV))
        .await
        .unwrap()
    {
        Some(record) => record.value["pending"].as_array().map_or(0, Vec::len),
        None => 0,
    }
}

fn mentions(messages: &[Message], needle: &str) -> bool {
    outline(messages).iter().any(|line| line.contains(needle))
}

/// 登记 → 下一圈 `prepare` 采用：一条只带 `edits` 的 write entry，登记同时清掉，这一圈的请求就看不到被删的
/// 调用与结果；附注写明省了多少。
#[tokio::test(start_paused = true)]
async fn a_registered_drop_is_adopted_by_the_next_prepare_in_one_commit() {
    let world = World::new();
    let engine = history(&world).await;
    let all = rounds(&world).await;
    let id = register(&engine, drop_range(&all[0], &all[3])).await;
    assert_eq!(pending(&world).await, 1, "还只是登记，没有 entry");
    assert!(world.entries_of(CONTEXT_EDIT_ENTRY_KIND).await.is_empty());

    world.script.reply("again");
    let run = world.submit(&engine, "接着").await;
    world.harness.wait(&engine, run).await.unwrap();

    let written = world.entries_of(CONTEXT_EDIT_ENTRY_KIND).await;
    assert_eq!(written.len(), 1);
    assert!(written[0].model.is_none() && written[0].head.is_none());
    // c1、c2 的调用与结果，加上夹在它们中间的那条 meter 附注（`komo.note`，范围内的 entry 一并省掉）。
    assert_eq!(
        written[0].edits.len(),
        5,
        "c1、c2 的调用与结果与中间的 meter 附注"
    );
    assert_eq!(written[0].data.as_ref().unwrap()["applied"][0]["id"], id);
    assert_eq!(pending(&world).await, 0, "同一次提交里清掉登记");

    let last = world.script.requests().pop().unwrap();
    assert!(
        !mentions(&last, "(c1)") && !mentions(&last, "(c2)"),
        "{:?}",
        outline(&last)
    );
    assert!(
        mentions(&last, "read(c3)"),
        "最近两轮原样在：{:?}",
        outline(&last)
    );
    assert!(
        mentions(&last, "上下文已删除"),
        "附注：{:?}",
        outline(&last)
    );
    engine.close().await.unwrap();
}

/// 重启之后只采用一次：已经转成 entry 的登记不会再被采用，上下文也还是编辑后的样子。
#[tokio::test(start_paused = true)]
async fn an_adopted_edit_is_not_adopted_again_after_a_restart() {
    let world = World::new();
    let engine = history(&world).await;
    let all = rounds(&world).await;
    register(&engine, drop_range(&all[0], &all[3])).await;
    world.script.reply("again");
    let run = world.submit(&engine, "接着").await;
    world.harness.wait(&engine, run).await.unwrap();

    let engine = world.restart(engine).await;
    world.script.reply("third");
    let run = world.submit(&engine, "再接着").await;
    world.harness.wait(&engine, run).await.unwrap();
    assert_eq!(world.entries_of(CONTEXT_EDIT_ENTRY_KIND).await.len(), 1);
    let last = world.script.requests().pop().unwrap();
    assert!(!mentions(&last, "(c1)"), "{:?}", outline(&last));
    engine.close().await.unwrap();
}

/// 不合法的（动到最近两轮）不采用，原因写进附注，登记照样清掉。
#[tokio::test(start_paused = true)]
async fn an_invalid_edit_is_not_adopted_and_says_why() {
    let world = World::new();
    let engine = history(&world).await;
    let all = rounds(&world).await;
    // c3 的调用与结果在最近两轮里。
    register(&engine, drop_range(&all[4], &all[5])).await;
    world.script.reply("again");
    let run = world.submit(&engine, "接着").await;
    world.harness.wait(&engine, run).await.unwrap();

    assert!(world.entries_of(CONTEXT_EDIT_ENTRY_KIND).await.is_empty());
    assert_eq!(pending(&world).await, 0);
    let last = world.script.requests().pop().unwrap();
    assert!(mentions(&last, "read(c3)"), "{:?}", outline(&last));
    assert!(
        mentions(&last, "未采用") && mentions(&last, "最近 2 轮"),
        "{:?}",
        outline(&last)
    );
    engine.close().await.unwrap();
}

/// 模型 API 拒收编辑后的请求：退回编辑之前的上下文（一条 `data.revert` 的 write entry），附注说明，
/// 重发的请求与编辑之前的逐条相同；这一次不占重试预算。
#[tokio::test(start_paused = true)]
async fn a_rejected_request_reverts_the_edit_and_resends() {
    let world = World::new();
    let engine = history(&world).await;
    let all = rounds(&world).await;
    let before = world.messages().await;
    register(&engine, drop_range(&all[0], &all[3])).await;

    world.script.push(Step::Error(LlmError::Rejected {
        status: 400,
        message: "messages.2: `tool_use` ids were found without `tool_result` blocks".into(),
    }));
    world.script.reply("recovered");
    let run = world.submit(&engine, "接着").await;
    world.harness.wait(&engine, run).await.unwrap();

    let written = world.entries_of(CONTEXT_EDIT_ENTRY_KIND).await;
    assert_eq!(written.len(), 2, "采用一条、退回一条");
    assert_eq!(
        written[1].data.as_ref().unwrap()["revert"],
        written[0].id.get()
    );
    let requests = world.script.requests();
    let first = &requests[requests.len() - 2];
    let resent = requests.last().unwrap();
    assert!(
        !mentions(first, "(c1)"),
        "被拒收的那次带着编辑：{:?}",
        outline(first)
    );
    assert!(mentions(resent, "read(c1)") && mentions(resent, "read(c2)"));
    assert!(mentions(resent, "已退回"), "{:?}", outline(resent));
    let kept: Vec<String> = outline(&before);
    let resent_outline = outline(resent);
    assert_eq!(
        &resent_outline[..kept.len()],
        kept.as_slice(),
        "退回之后重发的前缀与编辑之前逐条相同"
    );
    engine.close().await.unwrap();
}

/// 退回只退一次：拒收一直拒收就照常失败，不转圈。
#[tokio::test(start_paused = true)]
async fn a_second_rejection_after_the_revert_fails_the_run() {
    let world = World::new();
    let engine = history(&world).await;
    let all = rounds(&world).await;
    register(&engine, drop_range(&all[0], &all[3])).await;
    let rejection = || {
        Step::Error(LlmError::Rejected {
            status: 400,
            message: "invalid request".into(),
        })
    };
    world.script.push(rejection());
    world.script.push(rejection());
    let run = world.submit(&engine, "接着").await;
    let settled = world.harness.wait(&engine, run).await.unwrap();
    assert!(matches!(
        &settled.kind,
        komo_kernel::durable::SubmissionKind::Input {
            state: komo_kernel::durable::InputState::Unanswered { .. }
        }
    ));
    assert_eq!(world.entries_of(CONTEXT_EDIT_ENTRY_KIND).await.len(), 2);
    engine.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn working_memory_is_restored_in_the_request_that_drops_its_note() {
    let world = World::new();
    let engine = history(&world).await;
    let state = serde_json::from_value(json!({"goal":"active-goal"})).unwrap();
    engine
        .commit(|tx| {
            Box::pin(async move { super::super::working::save(tx, CONV, Some(state)).await })
        })
        .await
        .unwrap();
    for prompt in ["one", "two"] {
        world.script.reply("ok");
        let id = world.submit(&engine, prompt).await;
        world.harness.wait(&engine, id).await.unwrap();
    }
    let note = world
        .entries_of("komo.note")
        .await
        .into_iter()
        .find(|entry| entry.data.as_ref().unwrap().get("working").is_some())
        .unwrap();
    register(&engine, drop_range(&note, &note)).await;
    world.script.reply("ok");
    let id = world.submit(&engine, "three").await;
    world.harness.wait(&engine, id).await.unwrap();
    assert_eq!(world.entries_of(CONTEXT_EDIT_ENTRY_KIND).await.len(), 1);
    assert!(mentions(
        &world.script.requests().pop().unwrap(),
        "active-goal"
    ));
    engine.close().await.unwrap();
}
