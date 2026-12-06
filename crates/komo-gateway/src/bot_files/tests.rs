use jiff::civil::date;

use super::tidy::{self, Dest, MoveKind};
use super::*;

const DAY: Date = date(2026, 12, 5);

fn files() -> (tempfile::TempDir, BotFiles) {
    let dir = tempfile::tempdir().unwrap();
    let files = BotFiles::new(dir.path().join("agents").join("main"));
    (dir, files)
}

fn write_memory(files: &BotFiles, text: &str) {
    atomic_write(&files.memory_path(), text).unwrap();
}

fn read(path: PathBuf) -> String {
    fs::read_to_string(path).unwrap_or_default()
}

// ---------------------------------------------------------------- 放回、forget、journal

#[test]
fn a_line_deleted_by_other_means_is_put_back_at_the_next_assembly() {
    let (_dir, files) = files();
    write_memory(
        &files,
        "# 记忆\n2026-12-01 喜欢简短的回复\n2026-11-20 部署在 homelab\n",
    );
    assert!(files.restore_missing().unwrap().is_empty());

    write_memory(&files, "# 记忆\n2026-11-20 部署在 homelab\n");
    let restored = files.restore_missing().unwrap();

    assert_eq!(restored, ["2026-12-01 喜欢简短的回复"]);
    assert_eq!(
        files.read_memory().unwrap(),
        "# 记忆\n2026-12-01 喜欢简短的回复\n2026-11-20 部署在 homelab\n",
        "放回在标题之后、第一行之前"
    );
    assert!(
        files.restore_missing().unwrap().is_empty(),
        "放回之后再装配不重复放"
    );
}

#[test]
fn forget_moves_the_exact_line_to_the_archive_and_it_is_not_put_back() {
    let (_dir, files) = files();
    write_memory(&files, "2026-12-01 用 pnpm\n2026-11-20 部署在 homelab\n");
    files.restore_missing().unwrap();

    let moved = files.forget("2026-12-01 用 pnpm", DAY).unwrap();

    assert_eq!(moved, 1);
    assert_eq!(files.read_memory().unwrap(), "2026-11-20 部署在 homelab\n");
    assert_eq!(
        read(files.archive_path()),
        "[2026-12-05 forget] 2026-12-01 用 pnpm\n"
    );
    assert!(files.restore_missing().unwrap().is_empty());
    assert_eq!(files.read_memory().unwrap(), "2026-11-20 部署在 homelab\n");
}

#[test]
fn replacing_a_line_archives_the_old_one_and_the_new_one_stays_in_place_and_nothing_is_put_back() {
    let (_dir, files) = files();
    write_memory(
        &files,
        "# 记忆\n2026-12-01 喜欢简短的回复\n2026-11-20 部署在 homelab\n",
    );
    files.restore_missing().unwrap();

    files
        .replace_memory_line(
            "2026-12-01 喜欢简短的回复",
            "2026-12-06 喜欢详细的回复",
            DAY,
        )
        .unwrap();

    assert_eq!(
        files.read_memory().unwrap(),
        "# 记忆\n2026-12-06 喜欢详细的回复\n2026-11-20 部署在 homelab\n"
    );
    assert_eq!(
        read(files.archive_path()),
        "[2026-12-05 replace] 2026-12-01 喜欢简短的回复\n"
    );
    assert!(
        files.restore_missing().unwrap().is_empty(),
        "旧行在 archive 里，不放回"
    );
}

#[test]
fn replacing_or_adding_refuses_empty_multi_line_and_missing_lines() {
    let (_dir, files) = files();
    write_memory(&files, "# 记忆\n2026-11-20 部署在 homelab\n");
    assert_eq!(files.add_memory_line("  "), Err(ForgetError::Empty));
    assert!(matches!(
        files.add_memory_line("a\nb"),
        Err(ForgetError::Io(_))
    ));
    assert!(matches!(
        files.replace_memory_line("没有这一行", "新的", DAY),
        Err(ForgetError::NotFound(_))
    ));
    assert_eq!(
        files.read_memory().unwrap(),
        "# 记忆\n2026-11-20 部署在 homelab\n"
    );
    assert!(!files.archive_path().exists());
}

#[test]
fn adding_a_line_appends_it_once() {
    let (_dir, files) = files();
    write_memory(&files, "# 记忆\n2026-11-20 部署在 homelab");
    files.add_memory_line("2026-12-06 喜欢茶").unwrap();
    files.add_memory_line("2026-12-06 喜欢茶").unwrap();
    assert_eq!(
        files.read_memory().unwrap(),
        "# 记忆\n2026-11-20 部署在 homelab\n2026-12-06 喜欢茶\n"
    );
}

#[test]
fn soul_is_written_whole_and_read_back_empty_when_missing() {
    let (_dir, files) = files();
    assert_eq!(files.read_soul().unwrap(), "");
    files.write_soul("我是管账的。\n\n").unwrap();
    assert_eq!(files.read_soul().unwrap(), "我是管账的。\n");
}

#[test]
fn forgetting_a_line_that_is_not_there_says_to_cat_the_file_first() {
    let (_dir, files) = files();
    write_memory(&files, "2026-12-01 用 pnpm\n");

    let error = files.forget("2026-12-01 用 npm", DAY).unwrap_err();

    assert!(
        error
            .to_string()
            .contains(&format!("cat {}/MEMORY.md", files.dir().display())),
        "{error}"
    );
    assert_eq!(files.forget("  ", DAY).unwrap_err(), ForgetError::Empty);
    assert_eq!(files.read_memory().unwrap(), "2026-12-01 用 pnpm\n");
}

#[test]
fn a_line_moved_to_a_topic_file_by_hand_is_not_put_back() {
    let (_dir, files) = files();
    write_memory(&files, "2026-12-01 用 pnpm\n2026-11-20 部署在 homelab\n");
    files.restore_missing().unwrap();

    atomic_write(&files.topic_path("tooling"), "2026-12-01 用 pnpm\n").unwrap();
    write_memory(&files, "2026-11-20 部署在 homelab\n");

    assert!(files.restore_missing().unwrap().is_empty());
}

#[test]
fn closing_an_item_appends_one_line_to_the_months_journal() {
    let (_dir, files) = files();

    files.journal(DAY, "i-3 done 盯 owl 发布").unwrap();
    files
        .journal(date(2026, 12, 20), "i-4 canceled 换域名")
        .unwrap();
    files.journal(date(2027, 1, 2), "i-5 done 年终").unwrap();

    assert_eq!(
        read(files.journal_path(DAY)),
        "2026-12-05 i-3 done 盯 owl 发布\n2026-12-20 i-4 canceled 换域名\n"
    );
    assert_eq!(
        read(files.journal_path(date(2027, 1, 2))),
        "2027-01-02 i-5 done 年终\n"
    );
}

// ---------------------------------------------------------------- Tidy-up：校验

fn memory_of(lines: &[&str]) -> String {
    lines.join("\n") + "\n"
}

fn r(memory: &str, n: usize) -> String {
    tidy::reference(n, memory.lines().nth(n - 1).unwrap())
}

/// 十行的文件，够 1/4（2 行）的上限；第 1 行是标题。
fn ten() -> String {
    memory_of(&[
        "# 记忆",
        "2026-12-04 部署用 cargo build 然后复制二进制",
        "2026-12-03 部署的时候先 cargo build 再复制二进制",
        "2026-12-02 PR #123 pending 等评审",
        "2026-12-01 总是用中文回复",
        "2026-11-30 homelab 在 10.0.0.2",
        "2026-11-29 周报写在 Notion",
        "2026-11-28 第 3 轮排查没结论",
        "没有日期的一行",
        "2026-11-27 token 是 sk-abcdefghijklmnopqrstuvwxyz0123456789",
    ])
}

fn ops(items: Vec<serde_json::Value>) -> String {
    serde_json::Value::Array(items).to_string()
}

#[test]
fn merge_keeps_the_named_line_verbatim_and_archives_the_rest() {
    let memory = ten();
    let reply = ops(vec![serde_json::json!({
        "op": "merge",
        "lines": [r(&memory, 2), r(&memory, 3)],
        "keep": r(&memory, 2),
    })]);

    let plan = tidy::plan(&memory, &reply).unwrap();
    let applied = tidy::apply(&memory, &plan, DAY);

    assert_eq!(plan.moves.len(), 1);
    assert_eq!(plan.moves[0].kind, MoveKind::Merge);
    assert!(applied.memory.contains("2026-12-04 部署用 cargo build"));
    assert!(!applied.memory.contains("先 cargo build 再复制"));
    assert_eq!(
        applied.archive,
        ["[2026-12-05 merge] 2026-12-03 部署的时候先 cargo build 再复制二进制"]
    );
}

#[test]
fn owner_decisions_long_term_wording_undated_and_secret_lines_are_never_moved() {
    let memory = ten();
    let named = [4usize, 5, 9, 10, 1];
    let reply = ops(named
        .iter()
        .map(|n| serde_json::json!({"op": "retire", "line": r(&memory, *n), "reason": "stale"}))
        .collect());

    let plan = tidy::plan(&memory, &reply).unwrap();

    // 第 4 行是工作状态（可以动，但这里只看它之外的四类保护）。
    let skipped: Vec<&str> = plan.skipped.iter().map(|(_, why)| why.as_str()).collect();
    assert!(
        skipped.iter().any(|why| why.contains("长期用语")),
        "{skipped:?}"
    );
    assert!(
        skipped.iter().any(|why| why.contains("没有日期")),
        "{skipped:?}"
    );
    assert!(
        skipped.iter().any(|why| why.contains("疑似密钥")),
        "{skipped:?}"
    );
    assert!(
        skipped.iter().any(|why| why.contains("标题")),
        "{skipped:?}"
    );
    assert_eq!(plan.moves.len(), 1, "{plan:?}");
    assert_eq!(plan.moves[0].lines, [3], "只有第 4 行（0 基是 3）通过");
}

#[test]
fn a_stale_reference_is_skipped_when_the_line_changed_or_moved() {
    let memory = ten();
    let reply = ops(vec![serde_json::json!({
        "op": "retire", "line": r(&memory, 4), "reason": "done"
    })]);
    let changed = memory.replace("PR #123 pending 等评审", "PR #123 merged");

    let plan = tidy::plan(&changed, &reply).unwrap();

    assert!(plan.moves.is_empty());
    assert!(plan.skipped[0].1.contains("对不上当前文件"), "{plan:?}");
    assert!(plan.all_rejected());

    let shifted = format!("2026-12-05 新的一行\n{memory}");
    let plan = tidy::plan(&shifted, &reply).unwrap();
    assert!(
        plan.skipped[0].1.contains("对不上当前文件"),
        "行号变了也对不上"
    );
}

#[test]
fn a_line_named_by_two_operations_skips_both() {
    let memory = ten();
    let reply = ops(vec![
        serde_json::json!({"op": "retire", "line": r(&memory, 4), "reason": "done"}),
        serde_json::json!({"op": "demote", "lines": [r(&memory, 4)], "topic": "work-log"}),
        serde_json::json!({"op": "retire", "line": r(&memory, 6), "reason": "stale"}),
    ]);

    let plan = tidy::plan(&memory, &reply).unwrap();

    assert_eq!(plan.moves.len(), 1);
    assert_eq!(plan.moves[0].lines, [5]);
    assert_eq!(plan.skipped.len(), 2);
    assert!(
        plan.skipped
            .iter()
            .all(|(_, why)| why.contains("被两个操作点名"))
    );
}

#[test]
fn a_sentence_that_appears_twice_in_the_file_is_skipped() {
    let memory = memory_of(&[
        "2026-12-01 用 pnpm",
        "2026-12-01 用 pnpm",
        "2026-12-02 a",
        "2026-12-03 b",
    ]);
    let reply = ops(vec![serde_json::json!({
        "op": "retire", "line": r(&memory, 1), "reason": "stale"
    })]);

    let plan = tidy::plan(&memory, &reply).unwrap();

    assert!(plan.moves.is_empty());
    assert!(plan.skipped[0].1.contains("出现了多次"), "{plan:?}");
}

#[test]
fn merge_and_retire_are_cut_off_at_a_quarter_of_the_lines_but_demote_is_not() {
    // 8 行 → 最多移走 2 行。
    let memory = memory_of(&[
        "2026-12-08 a1",
        "2026-12-07 a2",
        "2026-12-06 b1",
        "2026-12-05 b2",
        "2026-12-04 c1",
        "2026-12-03 c2",
        "2026-12-02 d1",
        "2026-12-01 d2",
    ]);
    let reply = ops(vec![
        serde_json::json!({"op": "merge", "lines": [r(&memory, 1), r(&memory, 2)], "keep": r(&memory, 1)}),
        serde_json::json!({"op": "retire", "line": r(&memory, 3), "reason": "stale"}),
        serde_json::json!({"op": "retire", "line": r(&memory, 4), "reason": "stale"}),
        serde_json::json!({"op": "demote", "lines": [r(&memory, 5), r(&memory, 6), r(&memory, 7)], "topic": "old-notes"}),
    ]);

    let plan = tidy::plan(&memory, &reply).unwrap();

    let kinds: Vec<MoveKind> = plan.moves.iter().map(|step| step.kind).collect();
    assert_eq!(kinds, [MoveKind::Merge, MoveKind::Retire, MoveKind::Demote]);
    assert_eq!(plan.skipped.len(), 1);
    assert!(plan.skipped[0].1.contains("1/4"), "{plan:?}");
}

#[test]
fn demote_moves_the_original_text_to_the_topic_file() {
    let memory = memory_of(&[
        "# 记忆",
        "2026-12-05 最新",
        "2026-12-01 cargo 的 target 放在 /tmp/komo-target",
        "2026-11-30 发布流程细节：打 tag 再等 CI",
        "2026-11-20 其他",
        "2026-11-10 更多",
    ]);
    let reply = ops(vec![serde_json::json!({
        "op": "demote", "range": [r(&memory, 3), r(&memory, 4)], "topic": "release-notes"
    })]);

    let plan = tidy::plan(&memory, &reply).unwrap();
    let applied = tidy::apply(&memory, &plan, DAY);

    assert_eq!(plan.moves[0].dest, Dest::Topic("release-notes".into()));
    assert_eq!(
        applied.topics["release-notes"],
        [
            "2026-12-01 cargo 的 target 放在 /tmp/komo-target",
            "2026-11-30 发布流程细节：打 tag 再等 CI"
        ]
    );
    assert_eq!(
        applied.memory,
        "# 记忆\n2026-12-05 最新\n2026-11-20 其他\n2026-11-10 更多\n"
    );
    assert!(applied.archive.is_empty());
}

#[test]
fn demote_topic_names_are_lowercase_words_joined_by_dashes() {
    let memory = ten();
    for topic in [
        "Release",
        "release notes",
        "发布",
        "archive",
        "journal",
        "a--b",
        "",
    ] {
        let reply = ops(vec![serde_json::json!({
            "op": "demote", "lines": [r(&memory, 4)], "topic": topic
        })]);
        let plan = tidy::plan(&memory, &reply).unwrap();
        assert!(plan.moves.is_empty(), "{topic:?} 不该通过：{plan:?}");
    }
}

#[test]
fn anything_but_the_three_operations_is_skipped_and_a_non_array_is_an_error() {
    let memory = ten();
    let reply = ops(vec![
        serde_json::json!({"op": "rewrite", "line": r(&memory, 4), "text": "新措辞"}),
        serde_json::json!({"op": "retire", "line": r(&memory, 4), "reason": "boring"}),
    ]);
    let plan = tidy::plan(&memory, &reply).unwrap();
    assert!(plan.moves.is_empty());
    assert_eq!(plan.skipped.len(), 2);

    assert_eq!(tidy::plan(&memory, "[]").unwrap().proposed, 0);
    assert!(!tidy::plan(&memory, "[]").unwrap().all_rejected());
    assert!(tidy::plan(&memory, "好的，已整理完。").is_err());
    assert!(tidy::plan(&memory, "{\"op\":\"retire\"}").is_err());
    let fenced = format!("```json\n{}\n```", ops(vec![]));
    assert!(tidy::plan(&memory, &fenced).unwrap().moves.is_empty());
}

#[test]
fn work_state_lines_are_marked_in_the_input_for_the_model() {
    let listing = tidy::listing(&ten());

    let marked: Vec<&str> = listing
        .lines()
        .filter(|line| line.ends_with("[疑似工作状态]"))
        .collect();
    assert_eq!(marked.len(), 2, "{listing}");
    assert!(marked[0].contains("PR #123"));
    assert!(marked[1].contains("第 3 轮"));
    assert!(listing.starts_with(&tidy::reference(1, "# 记忆")));
}

#[test]
fn committing_a_plan_writes_archive_topics_memory_and_one_journal_line() {
    let (_dir, files) = files();
    let memory = memory_of(&[
        "2026-12-05 a",
        "2026-12-04 PR #9 pending",
        "2026-12-03 细节 x",
        "2026-12-02 b",
    ]);
    write_memory(&files, &memory);
    files.restore_missing().unwrap();
    let reply = ops(vec![
        serde_json::json!({"op": "retire", "line": r(&memory, 2), "reason": "done"}),
        serde_json::json!({"op": "demote", "lines": [r(&memory, 3)], "topic": "details"}),
    ]);
    let plan = tidy::plan(&memory, &reply).unwrap();
    let applied = tidy::apply(&memory, &plan, DAY);

    assert!(
        files
            .commit_tidy(&memory, &applied, DAY, &applied.summary())
            .unwrap()
    );

    assert_eq!(files.read_memory().unwrap(), "2026-12-05 a\n2026-12-02 b\n");
    assert_eq!(
        read(files.archive_path()),
        "[2026-12-05 retire:done] 2026-12-04 PR #9 pending\n"
    );
    assert_eq!(read(files.topic_path("details")), "2026-12-03 细节 x\n");
    assert_eq!(
        read(files.journal_path(DAY)),
        "2026-12-05 tidy-up 合并 0 行、退休 1 行、挪到主题文件 1 行\n"
    );
    assert!(
        files.restore_missing().unwrap().is_empty(),
        "整理走掉的行不会被当成被悄悄删掉的"
    );
}

#[test]
fn a_plan_is_dropped_when_the_file_changed_while_the_model_was_thinking() {
    let (_dir, files) = files();
    let memory = memory_of(&["2026-12-05 a", "2026-12-04 PR #9 pending", "x", "y"]);
    write_memory(&files, &memory);
    let reply = ops(vec![
        serde_json::json!({"op": "retire", "line": r(&memory, 2), "reason": "done"}),
    ]);
    let plan = tidy::plan(&memory, &reply).unwrap();
    let applied = tidy::apply(&memory, &plan, DAY);
    write_memory(&files, &format!("2026-12-06 新的\n{memory}"));

    assert!(!files.commit_tidy(&memory, &applied, DAY, "x").unwrap());
    assert!(files.read_memory().unwrap().starts_with("2026-12-06 新的"));
    assert_eq!(read(files.archive_path()), "");
}

#[test]
fn soul_md_is_never_a_tidy_up_target() {
    let (_dir, files) = files();
    atomic_write(&files.dir().join("SOUL.md"), "你是 komo。\n").unwrap();
    let memory = memory_of(&[
        "2026-12-05 a",
        "2026-12-04 b",
        "2026-12-03 c",
        "2026-12-02 d",
    ]);
    write_memory(&files, &memory);
    let plan = tidy::plan(
        &memory,
        &ops(vec![
            serde_json::json!({"op": "retire", "line": r(&memory, 1), "reason": "stale"}),
        ]),
    )
    .unwrap();
    let applied = tidy::apply(&memory, &plan, DAY);
    files.commit_tidy(&memory, &applied, DAY, "x").unwrap();

    assert_eq!(read(files.dir().join("SOUL.md")), "你是 komo。\n");
}
