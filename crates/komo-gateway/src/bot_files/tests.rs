use jiff::civil::date;

use super::tidy::{self, Material};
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

// ---------------------------------------------------------------- Tidy-up：块格式解析、校验与提交

fn memory_of(lines: &[&str]) -> String {
    lines.join("\n") + "\n"
}

fn ten() -> String {
    memory_of(&[
        "# 记忆",
        "- 2026-12-04 部署用 cargo build 然后复制二进制",
        "- 2026-12-03 部署的时候先 cargo build 再复制二进制",
        "- 2026-12-02 PR #123 pending 等评审",
        "- 2026-12-01 总是用中文回复",
        "- 2026-11-30 homelab 在 10.0.0.2",
        "- 2026-11-29 周报写在 Notion · from: slack-general",
        "- 2026-11-28 第 3 轮排查没结论",
        "- 没有日期的一行",
        "- 2026-11-27 喜欢用 pnpm",
        "- 2026-11-26 发布步骤：打 tag 后等 CI 完再推镜像",
    ])
}

#[test]
fn tidy_input_carries_memory_topics_archive_tail_and_talk() {
    let prompt = tidy::system_prompt(DAY);
    assert!(prompt.contains("BEGIN MEMORY.md"), "{prompt}");
    assert!(prompt.contains("BEGIN memory/<topic>.md"), "{prompt}");
    assert!(prompt.contains("BEGIN REPLACED"), "{prompt}");
    assert!(prompt.contains("· from:"), "{prompt}");
    assert!(prompt.contains("（主人决定）"), "{prompt}");

    let rendered = tidy::input(&Material {
        today: DAY,
        memory: "2026-12-01 测试行\n",
        topics: &[("tooling".into(), "# 工具\n2026-11-01 用 uv\n".into())],
        archive: "[2026-11-20 removed] 旧记忆\n",
        talk: "### 主会话\n主人：以后用表格\nbot：收到\n",
    });
    assert!(rendered.contains("2026-12-01 测试行"), "{rendered}");
    assert!(rendered.contains("### memory/tooling.md"), "{rendered}");
    assert!(rendered.contains("旧记忆"), "{rendered}");
    assert!(rendered.contains("主人：以后用表格"), "{rendered}");
}

#[test]
fn tidy_block_merges_replaces_files_to_topics_and_learns_with_summary() {
    let memory = ten();
    let reply = "\
BEGIN MEMORY.md
# 记忆
- 2026-12-05 喜欢喝乌龙茶
- 2026-12-05 以后周报都用表格（主人决定）
- 2026-12-03 部署的时候先 cargo build 再复制二进制
- 2026-12-02 PR #123 pending 等评审
- 2026-12-01 总是用中文回复
- 2026-11-30 homelab 在 10.0.0.2
- 2026-11-29 周报写在 Notion · from: slack-general
- 2026-11-28 第 3 轮排查没结论
- 2026-12-05 发布流程细节：memory/release-notes.md
- 没有日期的一行
END MEMORY.md
BEGIN memory/release-notes.md
# 发布步骤细节
- 2026-11-26 发布步骤：打 tag 后等 CI 完再推镜像
END
BEGIN REPLACED
- 2026-11-27 喜欢用 pnpm
END REPLACED";

    let plan = tidy::plan(&memory, reply, DAY).unwrap();
    let applied = tidy::apply(&memory, plan);

    assert_eq!(applied.learned, 2); // 乌龙茶 + 周报表格
    assert_eq!(applied.replaced, 1);
    assert_eq!(applied.filed.get("release-notes"), Some(&1));
    assert_eq!(applied.removed, 1); // 12-04 合并进 12-03
    assert!(
        applied
            .archive
            .contains(&"[2026-12-05 replaced] - 2026-11-27 喜欢用 pnpm".to_owned()),
        "{:?}",
        applied.archive
    );
    assert!(
        applied
            .summary()
            .contains("tidy-up 记下了 2 条、替换 1 条、下放到 release-notes（1 条）、去掉了 1 条"),
        "{}",
        applied.summary()
    );
}

#[test]
fn tidy_refuses_removing_more_than_one_fifth_of_non_filed_lines() {
    // 5 条数据行 → 上限 ceil(5 / 5) = 1 行；删掉 2 行必须被拒绝。
    let memory = memory_of(&[
        "- 2026-12-05 第一条",
        "- 2026-12-04 第二条",
        "- 2026-12-03 第三条",
        "- 2026-12-02 第四条",
        "- 2026-12-01 第五条",
    ]);
    let reply = "\
BEGIN MEMORY.md
- 2026-12-05 第一条
- 2026-12-04 第二条
- 2026-12-03 第三条
END MEMORY.md";

    let err = tidy::plan(&memory, reply, DAY).unwrap_err();
    assert!(err.to_string().contains("1/5"), "{err}");
}

#[test]
fn tidy_drops_added_lines_without_today_date_or_looking_like_secrets() {
    let memory = memory_of(&[
        "- 2026-12-05 已有记忆 A",
        "- 2026-12-04 已有记忆 B",
        "- 2026-12-03 已有记忆 C",
        "- 2026-12-02 已有记忆 D",
        "- 2026-12-01 已有记忆 E",
    ]);
    let reply = "\
BEGIN MEMORY.md
- 2026-12-05 已有记忆 A
- 2026-12-04 已有记忆 B
- 2026-12-03 已有记忆 C
- 2026-12-02 已有记忆 D
- 2026-12-01 已有记忆 E
- 没有日期的新增行
- 2020-01-01 日期不是今天也不是旧行的新增行
- 2026-12-05 API 密钥是 sk-abcdefghijklmnopqrstuvwxyz0123456789
- 2026-12-05 主人喜欢深色主题（主人决定）
END MEMORY.md";

    let plan = tidy::plan(&memory, reply, DAY).unwrap();
    assert_eq!(plan.dropped.len(), 3, "{:?}", plan.dropped);
    let applied = tidy::apply(&memory, plan);

    assert_eq!(applied.learned, 1);
    assert!(!applied.memory.contains("没有日期的新增行"));
    assert!(!applied.memory.contains("2020-01-01"));
    assert!(!applied.memory.contains("sk-abcdefgh"));
    assert!(
        applied
            .memory
            .contains("- 2026-12-05 主人喜欢深色主题（主人决定）")
    );
}

#[test]
fn tidy_keeps_from_marked_and_undated_lines_if_dropped_or_stripped() {
    let memory = memory_of(&[
        "# 记忆",
        "- 2026-12-05 普通行 A",
        "- 2026-12-04 普通行 B",
        "- 2026-12-03 周报写表格 · from: alice",
        "- 2026-12-02 用 pnpm · from: bob",
        "- 永远保留的无日期规则",
    ]);
    // 模型在回复里：
    // 1) 丢掉了 `- 2026-12-03 周报写表格 · from: alice`（且既没下放也没进 REPLACED）
    // 2) 把 `- 2026-12-02 用 pnpm · from: bob` 剥掉了 ` · from: bob`
    // 3) 漏掉了 `- 永远保留的无日期规则`
    let reply = "\
BEGIN MEMORY.md
# 记忆
- 2026-12-05 普通行 A
- 2026-12-04 普通行 B
- 2026-12-02 用 pnpm
END MEMORY.md";

    let plan = tidy::plan(&memory, reply, DAY).unwrap();
    let applied = tidy::apply(&memory, plan);

    assert!(
        applied
            .memory
            .contains("- 2026-12-03 周报写表格 · from: alice"),
        "未被下放/替换的带 from 行必须保留：\n{}",
        applied.memory
    );
    assert!(
        applied.memory.contains("- 2026-12-02 用 pnpm · from: bob"),
        "被剥掉 ` · from: ` 标记的保留行必须恢复原文：\n{}",
        applied.memory
    );
    assert!(
        applied.memory.contains("- 永远保留的无日期规则"),
        "无日期行必须全部保留：\n{}",
        applied.memory
    );
    assert!(applied.archive.is_empty(), "{:?}", applied.archive);
}

#[test]
fn tidy_validates_topic_names_copy_only_and_max_20_filed_per_night() {
    let memory = ten();
    // 非法主题名
    for bad in ["Release", "archive", "journal", "a--b", "发布"] {
        let reply = format!(
            "BEGIN MEMORY.md\n{memory}END MEMORY.md\nBEGIN memory/{bad}.md\n- 2026-11-30 homelab 在 10.0.0.2\nEND"
        );
        assert!(tidy::plan(&memory, &reply, DAY).is_err(), "{bad}");
    }
    // 主题文件里夹带了 MEMORY.md 原先没有的新行
    let invented_topic = format!(
        "BEGIN MEMORY.md\n{memory}END MEMORY.md\nBEGIN memory/notes.md\n- 2026-12-05 凭空编的新行\nEND"
    );
    assert!(tidy::plan(&memory, &invented_topic, DAY).is_err());

    // 一次下放超过 20 行
    let twenty_five: Vec<String> = (1..=25)
        .map(|i| format!("- 2026-11-{:02} 事实 {i}", (i % 28) + 1))
        .collect();
    let big = twenty_five.join("\n") + "\n";
    let reply = format!(
        "BEGIN MEMORY.md\n{}\nEND MEMORY.md\nBEGIN memory/details.md\n{}\nEND",
        twenty_five[22..].join("\n"),
        twenty_five[..21].join("\n")
    );
    let err = tidy::plan(&big, &reply, DAY).unwrap_err();
    assert!(err.to_string().contains("20"), "{err}");
}

#[test]
fn committing_a_tidy_plan_writes_archive_topics_memory_journal_and_restore_does_not_put_back() {
    let (_dir, files) = files();
    let memory = memory_of(&[
        "- 2026-12-05 最新的偏好",
        "- 2026-12-04 PR #9 pending",
        "- 2026-12-03 细节 x",
        "- 2026-12-02 旧规则",
        "- 2026-12-01 另一条",
        "- 2026-11-30 再一条",
    ]);
    write_memory(&files, &memory);
    files.restore_missing().unwrap();

    let reply = "\
BEGIN MEMORY.md
- 2026-12-05 新增的偏好（主人决定）
- 2026-12-05 最新的偏好
- 2026-12-01 另一条
- 2026-11-30 再一条
END MEMORY.md
BEGIN memory/details.md
# 细节主题
- 2026-12-03 细节 x
END
BEGIN REPLACED
- 2026-12-02 旧规则
END";
    let plan = tidy::plan(&memory, reply, DAY).unwrap();
    let applied = tidy::apply(&memory, plan);

    assert!(
        files
            .commit_tidy(&memory, &applied, DAY, &applied.summary())
            .unwrap()
    );
    assert_eq!(
        files.read_memory().unwrap(),
        "- 2026-12-05 新增的偏好（主人决定）\n- 2026-12-05 最新的偏好\n- 2026-12-01 另一条\n- 2026-11-30 再一条\n"
    );
    let archive = read(files.archive_path());
    assert!(archive.contains("[2026-12-05 replaced] - 2026-12-02 旧规则"));
    assert!(archive.contains("[2026-12-05 removed] - 2026-12-04 PR #9 pending"));
    assert_eq!(
        read(files.topic_path("details")),
        "# 细节主题\n- 2026-12-03 细节 x\n"
    );
    assert!(read(files.journal_path(DAY)).contains(
        "2026-12-05 tidy-up 记下了 1 条、替换 1 条、下放到 details（1 条）、去掉了 1 条"
    ));
    assert!(
        files.restore_missing().unwrap().is_empty(),
        "进 archive 和主题文件的行不会被误放回"
    );
}

#[test]
fn a_plan_is_dropped_when_the_file_changed_while_the_model_was_thinking() {
    let (_dir, files) = files();
    let memory = memory_of(&["2026-12-05 a", "2026-12-04 PR #9 pending", "x", "y"]);
    write_memory(&files, &memory);
    let reply = "BEGIN MEMORY.md\n2026-12-05 a\nx\ny\nEND MEMORY.md";
    let plan = tidy::plan(&memory, reply, DAY).unwrap();
    let applied = tidy::apply(&memory, plan);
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
    let reply = "BEGIN MEMORY.md\n2026-12-04 b\n2026-12-03 c\n2026-12-02 d\nEND MEMORY.md";
    let plan = tidy::plan(&memory, reply, DAY).unwrap();
    let applied = tidy::apply(&memory, plan);
    files.commit_tidy(&memory, &applied, DAY, "x").unwrap();

    assert_eq!(read(files.dir().join("SOUL.md")), "你是 komo。\n");
}
