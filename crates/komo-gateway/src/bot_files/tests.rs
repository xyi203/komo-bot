use std::sync::Arc;

use jiff::civil::date;
use komo_kernel::types::bot_doc::DocAuthor;
use komo_store::{Db, TursoBotDocRepo};

use super::tidy::{self, Material};
use super::*;

const DAY: Date = date(2026, 12, 5);
const BOT: &str = "bot-main";

async fn docs() -> Arc<BotDocs> {
    let repo = Arc::new(TursoBotDocRepo::new(Db::open_memory().await.unwrap()));
    Arc::new(BotDocs::load(repo).await.unwrap())
}

async fn files() -> (tempfile::TempDir, BotFiles) {
    let dir = tempfile::tempdir().unwrap();
    let files = BotFiles::new(docs().await, BOT, dir.path().join("bots").join("main"));
    (dir, files)
}

fn now() -> Timestamp {
    Timestamp::now()
}

fn by(author: DocAuthor) -> DocChange {
    DocChange::new(author, "测试")
}

async fn write_memory(files: &BotFiles, text: &str) {
    files.put(MEMORY, text).await;
}

fn read(path: PathBuf) -> String {
    fs::read_to_string(path).unwrap_or_default()
}

/// 投影文件去掉说明行之后的正文。
fn projected(path: PathBuf) -> String {
    strip_header(&read(path))
}

// ---------------------------------------------------------------- 行操作、版本与投影

#[tokio::test]
async fn forget_moves_the_exact_line_to_the_archive_in_one_save() {
    let (_dir, files) = files().await;
    write_memory(&files, "2026-12-01 用 pnpm\n2026-11-20 部署在 homelab\n").await;

    let moved = files
        .forget("2026-12-01 用 pnpm", DAY, by(DocAuthor::Model), now())
        .await
        .unwrap();

    assert_eq!(moved, 1);
    assert_eq!(files.read_memory(), "2026-11-20 部署在 homelab\n");
    assert_eq!(
        files.read_archive(),
        "[2026-12-05 forget] 2026-12-01 用 pnpm\n"
    );
    assert_eq!(files.revision(MEMORY), 2);
    assert_eq!(files.revision(ARCHIVE), 1);
    assert_eq!(
        projected(files.memory_path()),
        "2026-11-20 部署在 homelab\n"
    );
    assert!(read(files.memory_path()).starts_with(PROJECTION_HEADER));
}

#[tokio::test]
async fn replacing_a_line_archives_the_old_one_and_writes_the_new_one_in_place() {
    let (_dir, files) = files().await;
    write_memory(
        &files,
        "# 记忆\n- 2026-12-01 喜欢简短的回复\n- 2026-11-20 部署在 homelab\n",
    )
    .await;

    let line = files
        .replace_memory_line(
            "- 2026-12-01 喜欢简短的回复",
            "喜欢详细的回复",
            DAY,
            by(DocAuthor::Model),
            now(),
        )
        .await
        .unwrap();

    assert_eq!(line, "- 2026-12-05 喜欢详细的回复", "没写日期补今天");
    assert_eq!(
        files.read_memory(),
        "# 记忆\n- 2026-12-05 喜欢详细的回复\n- 2026-11-20 部署在 homelab\n"
    );
    assert_eq!(
        files.read_archive(),
        "[2026-12-05 replace] - 2026-12-01 喜欢简短的回复\n"
    );
}

#[tokio::test]
async fn replacing_or_adding_refuses_empty_multi_line_and_missing_lines() {
    let (_dir, files) = files().await;
    write_memory(&files, "# 记忆\n2026-11-20 部署在 homelab\n").await;
    let change = || by(DocAuthor::Model);
    assert_eq!(
        files.add_memory_line("  ", DAY, change(), now()).await,
        Err(DocError::Empty)
    );
    assert!(matches!(
        files.add_memory_line("a\nb", DAY, change(), now()).await,
        Err(DocError::Invalid(_))
    ));
    assert!(matches!(
        files
            .replace_memory_line("没有这一行", "新的", DAY, change(), now())
            .await,
        Err(DocError::NotFound(_))
    ));
    assert_eq!(files.read_memory(), "# 记忆\n2026-11-20 部署在 homelab\n");
    assert_eq!(files.revision(MEMORY), 1, "失败的操作不存新版");
    assert_eq!(files.revision(ARCHIVE), 0);
}

#[tokio::test]
async fn adding_a_line_puts_it_after_the_headings_with_a_date_once() {
    let (_dir, files) = files().await;
    write_memory(&files, "# 记忆\n- 2026-11-20 部署在 homelab").await;
    let added = files
        .add_memory_line("喜欢茶", DAY, by(DocAuthor::Model), now())
        .await
        .unwrap();
    assert_eq!(added.as_deref(), Some("- 2026-12-05 喜欢茶"));
    let again = files
        .add_memory_line("- 2026-12-06 喜欢茶", DAY, by(DocAuthor::Model), now())
        .await
        .unwrap();
    assert_eq!(again, None, "同一句换了日期也算已经有了");
    assert_eq!(
        files.read_memory(),
        "# 记忆\n- 2026-12-05 喜欢茶\n- 2026-11-20 部署在 homelab\n"
    );
}

#[tokio::test]
async fn every_save_keeps_a_revision_with_who_and_why() {
    let (_dir, files) = files().await;
    files
        .add_memory_line(
            "用 pnpm",
            DAY,
            DocChange::new(DocAuthor::Model, "记一行"),
            now(),
        )
        .await
        .unwrap();
    files
        .forget(
            "- 2026-12-05 用 pnpm",
            DAY,
            DocChange::new(DocAuthor::Owner, "忘掉一行"),
            now(),
        )
        .await
        .unwrap();
    let revisions = files
        .docs
        .repo()
        .revisions(&DocKey::bot(BOT, MEMORY), 10)
        .await
        .unwrap();
    let seen: Vec<_> = revisions
        .iter()
        .map(|r| (r.revision, r.change.author, r.change.reason.as_str()))
        .collect();
    assert_eq!(
        seen,
        [
            (2, DocAuthor::Owner, "忘掉一行"),
            (1, DocAuthor::Model, "记一行")
        ]
    );
}

#[tokio::test]
async fn soul_is_written_whole_and_a_stale_expected_revision_is_a_conflict() {
    let (_dir, files) = files().await;
    assert_eq!(files.read_soul(), "");
    files
        .write_soul("我是管账的。\n\n", None, by(DocAuthor::Owner), now())
        .await
        .unwrap();
    assert_eq!(files.read_soul(), "我是管账的。\n");
    assert_eq!(
        files
            .write_soul("别的", Some(0), by(DocAuthor::Owner), now())
            .await,
        Err(DocError::Conflict)
    );
    assert_eq!(files.read_soul(), "我是管账的。\n");
}

#[tokio::test]
async fn forgetting_a_line_that_is_not_there_says_how_to_copy_it() {
    let (_dir, files) = files().await;
    write_memory(&files, "2026-12-01 用 pnpm\n").await;

    let error = files
        .forget("2026-12-01 用 npm", DAY, by(DocAuthor::Model), now())
        .await
        .unwrap_err();

    assert!(error.to_string().contains("komo memory read"), "{error}");
    assert_eq!(
        files.forget("  ", DAY, by(DocAuthor::Model), now()).await,
        Err(DocError::Empty)
    );
    assert_eq!(files.read_memory(), "2026-12-01 用 pnpm\n");
}

#[tokio::test]
async fn a_projection_edited_by_hand_is_put_back_and_does_not_change_the_document() {
    let (_dir, files) = files().await;
    write_memory(&files, "- 2026-12-01 用 pnpm\n").await;
    atomic_write(&files.memory_path(), "随手改的\n").unwrap();
    fs::remove_file(files.dir().join(SOUL)).ok();

    assert_eq!(files.read_memory(), "- 2026-12-01 用 pnpm\n", "库为准");
    assert_eq!(files.project(), 1);
    assert_eq!(projected(files.memory_path()), "- 2026-12-01 用 pnpm\n");
    assert_eq!(files.project(), 0, "校回之后不再写");
}

#[tokio::test]
async fn topics_are_written_whole_listed_and_reserved_names_refused() {
    let (_dir, files) = files().await;
    files
        .write_topic("tooling", "# 工具\n- 用 uv\n", by(DocAuthor::Model), now())
        .await
        .unwrap();
    for bad in ["archive", "journal", "a/b", ".seen", ""] {
        assert!(
            files
                .write_topic(bad, "x", by(DocAuthor::Model), now())
                .await
                .is_err(),
            "{bad}"
        );
    }
    assert_eq!(
        files.topics(),
        [("tooling".to_owned(), "# 工具\n- 用 uv\n".to_owned())]
    );
    assert_eq!(files.topic("tooling").as_deref(), Some("# 工具\n- 用 uv\n"));
    assert_eq!(projected(files.topic_path("tooling")), "# 工具\n- 用 uv\n");
}

#[tokio::test]
async fn legacy_files_are_imported_once_with_a_backup_and_the_seen_file_removed() {
    let dir = tempfile::tempdir().unwrap();
    let bot_dir = dir.path().join("bots").join("main");
    atomic_write(&bot_dir.join(SOUL), "我是管账的。\n").unwrap();
    atomic_write(&bot_dir.join(MEMORY), "2026-12-01 用 pnpm\n").unwrap();
    atomic_write(&bot_dir.join(ARCHIVE), "[2026-11-01 forget] 旧的\n").unwrap();
    atomic_write(&bot_dir.join("memory/tooling.md"), "# 工具\n").unwrap();
    atomic_write(&bot_dir.join("memory/.seen"), "x\n").unwrap();
    atomic_write(
        &bot_dir.join("memory/journal/2026-12.md"),
        "2026-12-01 i-1 done\n",
    )
    .unwrap();
    let docs = docs().await;

    assert_eq!(
        docs.import_legacy(BOT, &bot_dir, DAY, now()).await.unwrap(),
        4
    );
    assert_eq!(
        docs.import_legacy(BOT, &bot_dir, DAY, now()).await.unwrap(),
        0,
        "进过库的不再导"
    );

    let files = BotFiles::new(docs, BOT, bot_dir.clone());
    assert_eq!(files.read_soul(), "我是管账的。\n");
    assert_eq!(files.read_memory(), "2026-12-01 用 pnpm\n");
    assert_eq!(files.read_archive(), "[2026-11-01 forget] 旧的\n");
    assert_eq!(files.topics().len(), 1, "journal 与 .seen 不是文档");
    assert!(!bot_dir.join("memory/.seen").exists());
    assert_eq!(
        read(bot_dir.join(".pre-db-2026-12-05/MEMORY.md")),
        "2026-12-01 用 pnpm\n"
    );
    assert!(read(bot_dir.join(MEMORY)).starts_with(PROJECTION_HEADER));
    assert_eq!(
        read(bot_dir.join("memory/journal/2026-12.md")),
        "2026-12-01 i-1 done\n",
        "journal 不动"
    );
}

#[tokio::test]
async fn closing_an_item_appends_one_line_to_the_months_journal() {
    let (_dir, files) = files().await;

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

#[tokio::test]
async fn committing_a_tidy_plan_saves_archive_topics_and_memory_as_one_version() {
    let (_dir, files) = files().await;
    let memory = memory_of(&[
        "- 2026-12-05 最新的偏好",
        "- 2026-12-04 PR #9 pending",
        "- 2026-12-03 细节 x",
        "- 2026-12-02 旧规则",
        "- 2026-12-01 另一条",
        "- 2026-11-30 再一条",
    ]);
    write_memory(&files, &memory).await;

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
            .commit_tidy(&memory, &applied, DAY, &applied.summary(), now())
            .await
            .unwrap()
    );
    assert_eq!(
        files.read_memory(),
        "- 2026-12-05 新增的偏好（主人决定）\n- 2026-12-05 最新的偏好\n- 2026-12-01 另一条\n- 2026-11-30 再一条\n"
    );
    let archive = files.read_archive();
    assert!(archive.contains("[2026-12-05 replaced] - 2026-12-02 旧规则"));
    assert!(archive.contains("[2026-12-05 removed] - 2026-12-04 PR #9 pending"));
    assert_eq!(
        files.topic("details").as_deref(),
        Some("# 细节主题\n- 2026-12-03 细节 x\n")
    );
    assert!(read(files.journal_path(DAY)).contains(
        "2026-12-05 tidy-up 记下了 1 条、替换 1 条、下放到 details（1 条）、去掉了 1 条"
    ));
    let latest = files
        .docs
        .repo()
        .revisions(&DocKey::bot(BOT, MEMORY), 1)
        .await
        .unwrap();
    assert_eq!(latest[0].change.author, DocAuthor::TidyUp);
}

#[tokio::test]
async fn a_plan_is_dropped_when_memory_changed_while_the_model_was_thinking() {
    let (_dir, files) = files().await;
    let memory = memory_of(&["2026-12-05 a", "2026-12-04 PR #9 pending", "x", "y"]);
    write_memory(&files, &memory).await;
    let reply = "BEGIN MEMORY.md\n2026-12-05 a\nx\ny\nEND MEMORY.md";
    let plan = tidy::plan(&memory, reply, DAY).unwrap();
    let applied = tidy::apply(&memory, plan);
    write_memory(&files, &format!("2026-12-06 新的\n{memory}")).await;

    assert!(
        !files
            .commit_tidy(&memory, &applied, DAY, "x", now())
            .await
            .unwrap()
    );
    assert!(files.read_memory().starts_with("2026-12-06 新的"));
    assert_eq!(files.read_archive(), "");
}

#[tokio::test]
async fn soul_md_is_never_a_tidy_up_target() {
    let (_dir, files) = files().await;
    files
        .write_soul("你是 komo。\n", None, by(DocAuthor::Owner), now())
        .await
        .unwrap();
    let memory = memory_of(&[
        "2026-12-05 a",
        "2026-12-04 b",
        "2026-12-03 c",
        "2026-12-02 d",
    ]);
    write_memory(&files, &memory).await;
    let reply = "BEGIN MEMORY.md\n2026-12-04 b\n2026-12-03 c\n2026-12-02 d\nEND MEMORY.md";
    let plan = tidy::plan(&memory, reply, DAY).unwrap();
    let applied = tidy::apply(&memory, plan);
    files
        .commit_tidy(&memory, &applied, DAY, "x", now())
        .await
        .unwrap();

    assert_eq!(files.read_soul(), "你是 komo。\n");
    assert_eq!(files.revision(SOUL), 1);
}
