use serde_json::json;

use super::*;
use crate::durable::context::derive_context;
use crate::durable::ids::ConversationId;

const CONV: ConversationId = ConversationId::new(1);

fn entry(id: u64, kind: &str, message: Message) -> EntryRecord {
    EntryRecord::new(EntryId::new(id), CONV, kind).with_model(vec![message])
}

fn call(id: u64, call_id: &str, description: &str) -> EntryRecord {
    entry(
        id,
        "komo.assistant",
        Message::assistant(
            vec![ContentBlock::tool_call(
                call_id,
                "codemode",
                json!({ "description": description, "code": "1" }),
            )],
            StopReason::ToolUse,
            id as i64,
        ),
    )
}

fn result(id: u64, call_id: &str, text: &str) -> EntryRecord {
    entry(
        id,
        "komo.tool-result",
        Message::tool_result(call_id, "codemode", text, id as i64),
    )
}

fn say(id: u64, text: &str) -> EntryRecord {
    entry(
        id,
        "komo.assistant",
        Message::assistant(vec![ContentBlock::text(text)], StopReason::Stop, id as i64),
    )
}

/// 1 输入 · 2 调用 c1 · 3 结果 · 4 调用 c2 · 5 结果 · 6 调用 c3 · 7 结果 · 8 回答。
/// 受保护：#1（首条输入）与第二新的 assistant（#6）起的一切。
fn history() -> Vec<EntryRecord> {
    vec![
        entry(1, "komo.user", Message::user("把日志整理一下", 1)),
        call(2, "c1", "读第一份日志"),
        result(3, "c1", &"日志内容\n".repeat(400)),
        call(4, "c2", "读第二份日志"),
        result(5, "c2", &"另一份日志\n".repeat(400)),
        call(6, "c3", "跑统计"),
        result(7, "c3", "共 3 条"),
        say(8, "整理好了"),
    ]
}

fn view_of(entries: &[EntryRecord]) -> ContextView {
    derive_context(entries, None)
}

fn drop_of(from: u64, to: u64) -> EditRequest {
    EditRequest {
        op: EditOp::Drop,
        from,
        to,
    }
}

fn replace_of(from: u64, to: u64, summary: &str) -> EditRequest {
    EditRequest {
        op: EditOp::Replace {
            summary: summary.into(),
        },
        from,
        to,
    }
}

#[test]
fn show_lists_visible_entries_with_kind_tokens_summary_and_protection() {
    let listing = list(&view_of(&history()));
    let ids: Vec<u64> = listing.entries.iter().map(|entry| entry.id).collect();
    assert_eq!(ids, [1, 2, 3, 4, 5, 6, 7, 8]);
    let kinds: Vec<ListedKind> = listing.entries.iter().map(|entry| entry.kind).collect();
    assert_eq!(
        kinds,
        [
            ListedKind::User,
            ListedKind::Assistant,
            ListedKind::ToolResult,
            ListedKind::Assistant,
            ListedKind::ToolResult,
            ListedKind::Assistant,
            ListedKind::ToolResult,
            ListedKind::Assistant,
        ]
    );
    let protected: Vec<bool> = listing
        .entries
        .iter()
        .map(|entry| entry.protected)
        .collect();
    assert_eq!(
        protected,
        [true, false, false, false, false, true, true, true],
        "首条输入与最近两轮不能动"
    );
    assert_eq!(listing.entries[1].summary, "调用 codemode 读第一份日志");
    assert_eq!(
        listing.entries[2].summary, "codemode 读第一份日志",
        "结果沿用调用的说明"
    );
    assert!(listing.entries[2].tokens > 500);
    assert!(listing.total_tokens >= listing.entries.iter().map(|e| e.tokens).sum::<u64>());

    let text = render_listing(&listing, Some(3));
    assert!(text.starts_with("#3 tool "), "{text}");
    assert!(!text.contains("#2 "), "{text}");
    assert!(text.contains("（受保护）"), "{text}");
    assert!(
        text.lines().last().unwrap().starts_with("合计约 "),
        "{text}"
    );
}

#[test]
fn system_entries_and_empty_entries_are_not_listed() {
    let mut entries = history();
    entries.insert(
        0,
        EntryRecord::new(EntryId::new(0), CONV, "komo.system").with_model(vec![Message::system(
            crate::durable::Sections::default().set("base", "提示"),
            0,
        )]),
    );
    entries.push(EntryRecord::new(EntryId::new(9), CONV, "komo.settled"));
    let ids: Vec<u64> = list(&view_of(&entries))
        .entries
        .iter()
        .map(|entry| entry.id)
        .collect();
    assert_eq!(ids, [1, 2, 3, 4, 5, 6, 7, 8]);
}

#[test]
fn dropping_a_whole_call_and_its_result_omits_both() {
    let view = view_of(&history());
    let planned = plan_edit(&view, &drop_of(2, 5), 100).unwrap();
    assert_eq!(
        planned.edits,
        [2, 3, 4, 5].map(|id| ContextEdit::omit(EntryId::new(id)))
    );
    assert!(planned.saved_tokens > 1000, "{planned:?}");

    // 写成 write entry 之后推导出来的上下文里没有这几条。
    let mut entries = history();
    let mut write = EntryRecord::new(EntryId::new(9), CONV, CONTEXT_EDIT_ENTRY_KIND);
    write.edits = planned.edits;
    entries.push(write);
    let after = list(&view_of(&entries));
    let ids: Vec<u64> = after.entries.iter().map(|entry| entry.id).collect();
    assert_eq!(ids, [1, 6, 7, 8]);
}

#[test]
fn a_call_and_its_result_must_be_handled_together() {
    let view = view_of(&history());
    // #4 的调用在范围里，结果 #5 不在。
    assert_eq!(
        plan_edit(&view, &drop_of(2, 4), 100),
        Err(EditError::SplitPair {
            inside: 4,
            outside: 5
        })
    );
    // 反过来：结果 #3 在范围里，调用 #2 不在。
    assert_eq!(
        plan_edit(&view, &drop_of(3, 5), 100),
        Err(EditError::SplitPair {
            inside: 3,
            outside: 2
        })
    );
    let message = plan_edit(&view, &drop_of(3, 5), 100)
        .unwrap_err()
        .to_string();
    assert!(
        message.contains("#3") && message.contains("#2"),
        "{message}"
    );
}

#[test]
fn the_first_input_and_the_last_two_rounds_are_never_touched() {
    let view = view_of(&history());
    assert_eq!(
        plan_edit(&view, &drop_of(1, 3), 100),
        Err(EditError::Protected {
            id: 1,
            why: Protection::FirstInput
        })
    );
    assert_eq!(
        plan_edit(&view, &drop_of(4, 7), 100),
        Err(EditError::Protected {
            id: 6,
            why: Protection::RecentRounds
        })
    );
    // 不足两轮时整个上下文都算最近：除首条输入外一条都动不了。
    let short = vec![
        entry(1, "komo.user", Message::user("在吗", 1)),
        call(2, "c1", "看一眼"),
        result(3, "c1", "好"),
    ];
    assert!(matches!(
        plan_edit(&view_of(&short), &drop_of(2, 3), 100),
        Err(EditError::Protected {
            why: Protection::RecentRounds,
            ..
        })
    ));
}

#[test]
fn both_ends_of_the_range_must_exist_and_be_ordered() {
    let view = view_of(&history());
    assert_eq!(
        plan_edit(&view, &drop_of(2, 99), 100),
        Err(EditError::NotFound { id: 99 })
    );
    assert_eq!(
        plan_edit(&view, &drop_of(0, 3), 100),
        Err(EditError::NotFound { id: 0 })
    );
    assert_eq!(
        plan_edit(&view, &drop_of(5, 2), 100),
        Err(EditError::Reversed { from: 5, to: 2 })
    );
    assert_eq!(
        plan_edit(&view, &replace_of(2, 5, "  \n"), 100),
        Err(EditError::EmptySummary)
    );
}

#[test]
fn replace_puts_the_summary_on_the_first_entry_and_omits_the_rest() {
    let view = view_of(&history());
    let planned = plan_edit(&view, &replace_of(2, 5, "读了两份日志，都没有报错"), 100).unwrap();
    assert_eq!(planned.edits.len(), 4);
    let EditAction::Replace { messages } = &planned.edits[0].action else {
        panic!("replace expected: {:?}", planned.edits[0]);
    };
    assert_eq!(planned.edits[0].target, EntryId::new(2));
    let Message::User(user) = &messages[0] else {
        panic!("user message expected");
    };
    assert!(
        user.host_origin().is_none(),
        "摘要要在之后的压缩里被当成内容"
    );
    let Content::Text(text) = &user.content else {
        panic!("text expected")
    };
    assert!(
        text.starts_with("[你的摘要 · 替换 #2-#5]\n读了两份日志"),
        "{text}"
    );
    assert!(
        planned.edits[1..]
            .iter()
            .all(|edit| edit.action == EditAction::Omit)
    );

    // 之后的上下文：#2 是摘要，#3-#5 没了，其余原样。
    let mut entries = history();
    let mut write = EntryRecord::new(EntryId::new(9), CONV, CONTEXT_EDIT_ENTRY_KIND);
    write.edits = planned.edits.clone();
    entries.push(write);
    let after = list(&view_of(&entries));
    let ids: Vec<u64> = after.entries.iter().map(|entry| entry.id).collect();
    assert_eq!(ids, [1, 2, 6, 7, 8]);
    assert_eq!(after.entries[1].kind, ListedKind::Summary);
    let before = list(&view);
    assert!(after.total_tokens < before.total_tokens);
    assert!(planned.saved_tokens > 0);
}

#[test]
fn a_batch_applies_in_order_and_later_edits_see_the_earlier_ones() {
    let view = view_of(&history());
    let batch = plan_batch(
        &view,
        &[
            (1, drop_of(2, 3)),
            // #2、#3 已经被第一条删了。
            (2, drop_of(2, 3)),
            (3, replace_of(4, 5, "第二份日志也读过了")),
        ],
        100,
    );
    assert_eq!(
        batch.applied.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
        [1, 3]
    );
    assert_eq!(batch.rejected, [(2, EditError::NotFound { id: 2 })]);
    assert_eq!(batch.edits().len(), 4);
    assert!(batch.saved_tokens() > 1000);

    // 受保护的范围按"采用之后"的上下文算：前面删掉一些之后，原来靠后的行仍是最近两轮。
    let batch = plan_batch(&view, &[(1, drop_of(2, 5)), (2, drop_of(6, 7))], 100);
    assert_eq!(batch.applied.len(), 1);
    assert!(matches!(
        batch.rejected[0].1,
        EditError::Protected {
            why: Protection::RecentRounds,
            ..
        }
    ));
}

#[test]
fn a_rejected_edit_is_reverted_to_the_view_before_it() {
    let mut entries = history();
    let planned = plan_edit(&view_of(&entries), &replace_of(2, 5, "摘要"), 100).unwrap();
    let mut edit = EntryRecord::new(EntryId::new(9), CONV, CONTEXT_EDIT_ENTRY_KIND);
    edit.edits = planned.edits;
    entries.push(edit);
    // 编辑之后的请求被模型 API 拒收：落了一条失败的 assistant（不进上下文，也不算接受）。
    entries.push(entry(
        10,
        "komo.assistant",
        Message::assistant(vec![], StopReason::Error, 10),
    ));
    let bad = unaccepted_edit(&entries).expect("没有被接受过的编辑");
    assert_eq!(bad.id, EntryId::new(9));

    let mut revert = EntryRecord::new(EntryId::new(11), CONV, CONTEXT_EDIT_ENTRY_KIND);
    revert.edits = revert_edits(&entries, bad);
    revert.data = Some(json!({ "revert": 9 }));
    entries.push(revert);
    assert_eq!(
        view_of(&entries).messages,
        view_of(&history()).messages,
        "退回之后上下文与编辑之前逐条相同"
    );
    assert!(unaccepted_edit(&entries).is_none(), "退回过一次不再退");
}

#[test]
fn a_revert_restores_an_earlier_decay_instead_of_the_original() {
    let mut entries = history();
    let mut decay = EntryRecord::new(EntryId::new(9), CONV, "komo.decay");
    decay.edits = vec![ContextEdit::replace(
        EntryId::new(3),
        vec![Message::tool_result("c1", "codemode", "短视图", 3)],
    )];
    entries.push(decay);
    let planned = plan_edit(&view_of(&entries), &drop_of(2, 5), 100).unwrap();
    let mut edit = EntryRecord::new(EntryId::new(10), CONV, CONTEXT_EDIT_ENTRY_KIND);
    edit.edits = planned.edits;
    entries.push(edit);
    let bad = unaccepted_edit(&entries).unwrap().clone();
    let restored = revert_edits(&entries, &bad);
    let for_3 = restored
        .iter()
        .find(|edit| edit.target == EntryId::new(3))
        .unwrap();
    assert_eq!(
        for_3.action,
        EditAction::Replace {
            messages: vec![Message::tool_result("c1", "codemode", "短视图", 3)]
        }
    );
    let for_2 = restored
        .iter()
        .find(|edit| edit.target == EntryId::new(2))
        .unwrap();
    assert!(matches!(&for_2.action, EditAction::Replace { messages } if messages.len() == 1));
}

#[test]
fn an_edit_that_a_reply_has_followed_is_accepted_and_never_reverted() {
    let mut entries = history();
    let planned = plan_edit(&view_of(&entries), &drop_of(2, 5), 100).unwrap();
    let mut edit = EntryRecord::new(EntryId::new(9), CONV, CONTEXT_EDIT_ENTRY_KIND);
    edit.edits = planned.edits;
    entries.push(edit);
    assert!(unaccepted_edit(&entries).is_some(), "还没有回复");
    entries.push(say(10, "收到"));
    assert!(
        unaccepted_edit(&entries).is_none(),
        "模型接受了：不再是被拒收的候选"
    );
    assert!(
        unaccepted_edit(&history()).is_none(),
        "没有编辑就没有可退的"
    );
}

#[test]
fn edit_requests_round_trip_as_flat_json() {
    let drop = serde_json::to_value(drop_of(12, 30)).unwrap();
    assert_eq!(drop, json!({ "op": "drop", "from": 12, "to": 30 }));
    let replace = serde_json::to_value(replace_of(12, 30, "摘要")).unwrap();
    assert_eq!(
        replace,
        json!({ "op": "replace", "summary": "摘要", "from": 12, "to": 30 })
    );
    assert_eq!(
        serde_json::from_value::<EditRequest>(replace).unwrap(),
        replace_of(12, 30, "摘要")
    );
}
