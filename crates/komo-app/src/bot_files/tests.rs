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

    assert_eq!(moved, "2026-12-01 用 pnpm");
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
        Err(DocError::NotFound(..))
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
    assert_eq!(
        again.as_deref(),
        Some("- 2026-12-06 喜欢茶"),
        "同一句换了日期：只刷新日期，不加第二行"
    );
    assert_eq!(
        files.read_memory(),
        "# 记忆\n- 2026-12-06 喜欢茶\n- 2026-11-20 部署在 homelab\n"
    );
    let same = files
        .add_memory_line("- 2026-12-06 喜欢茶", DAY, by(DocAuthor::Model), now())
        .await
        .unwrap();
    assert_eq!(same, None, "一模一样的不再存一版");
    assert_eq!(files.revision(MEMORY), 3);
}

#[tokio::test]
async fn apply_does_every_line_op_in_one_save_or_none_of_them() {
    let (_dir, files) = files().await;
    write_memory(&files, "# 记忆\n- 2026-11-20 a\n- 2026-11-21 b\n").await;
    let failed = files
        .apply_lines(
            &[
                LineOp::Add("c".into()),
                LineOp::Forget("- 2026-11-20 没有这一行".into()),
            ],
            DAY,
            by(DocAuthor::Model),
            now(),
        )
        .await;
    match failed {
        Err(DocError::NotFound(_, near)) => {
            assert_eq!(
                near.first().map(String::as_str),
                Some("- 2026-11-20 a"),
                "{near:?}"
            )
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(files.revision(MEMORY), 1, "一条不成就都不存");

    let changes = files
        .apply_lines(
            &[
                LineOp::Add("c".into()),
                LineOp::Add("d".into()),
                LineOp::Replace {
                    old: "- 2026-11-21 b".into(),
                    new: "B".into(),
                },
                LineOp::Forget("- 2026-11-20 a".into()),
            ],
            DAY,
            by(DocAuthor::Model),
            now(),
        )
        .await
        .unwrap();
    assert_eq!(changes.len(), 4);
    assert_eq!(
        files.read_memory(),
        "# 记忆\n- 2026-12-05 c\n- 2026-12-05 d\n- 2026-12-05 B\n"
    );
    assert_eq!(files.revision(MEMORY), 2);
    assert_eq!(
        files.read_archive(),
        "[2026-12-05 replace] - 2026-11-21 b\n[2026-12-05 forget] - 2026-11-20 a\n"
    );
}

#[tokio::test]
async fn memory_over_the_limit_refuses_growth_but_still_allows_shrinking() {
    let (_dir, files) = files().await;
    let long: String = (0..MEMORY_LIMIT / 40)
        .map(|i| format!("- 2026-11-20 第 {i:03} 条：{}\n", "x".repeat(20)))
        .collect();
    write_memory(&files, &long).await;
    assert!(files.read_memory().len() > MEMORY_LIMIT - 60);
    let grown = files
        .add_memory_line(&"y".repeat(80), DAY, by(DocAuthor::Model), now())
        .await;
    assert!(
        matches!(&grown, Err(DocError::Invalid(m)) if m.contains("超过上限 4096")),
        "{grown:?}"
    );
    let first = long.lines().next().unwrap().to_owned();
    files
        .apply_lines(
            &[LineOp::Forget(first), LineOp::Add("短".into())],
            DAY,
            by(DocAuthor::Model),
            now(),
        )
        .await
        .expect("删旧加新、总量没变大，照样能做");
}

#[tokio::test]
async fn until_must_be_a_future_date_and_expired_lines_move_to_the_archive() {
    let (_dir, files) = files().await;
    write_memory(&files, "# 记忆\n- 2026-11-20 长期的\n").await;
    let past = files
        .add_memory_line("出差 · until: 2026-12-01", DAY, by(DocAuthor::Model), now())
        .await;
    assert!(matches!(past, Err(DocError::Invalid(m)) if m.contains("已经过了")));
    let bad = files
        .add_memory_line("出差 · until: 下周", DAY, by(DocAuthor::Model), now())
        .await;
    assert!(matches!(bad, Err(DocError::Invalid(_))));
    files
        .add_memory_line(
            "本周在上海出差 · until: 2026-12-07",
            DAY,
            by(DocAuthor::Model),
            now(),
        )
        .await
        .unwrap();

    assert!(
        files
            .expire(date(2026, 12, 7), now())
            .await
            .unwrap()
            .is_empty(),
        "当天还算"
    );
    let gone = files.expire(date(2026, 12, 8), now()).await.unwrap();
    assert_eq!(gone, ["- 2026-12-05 本周在上海出差 · until: 2026-12-07"]);
    assert_eq!(files.read_memory(), "# 记忆\n- 2026-11-20 长期的\n");
    assert_eq!(
        files.read_archive(),
        "[2026-12-08 到期] - 2026-12-05 本周在上海出差 · until: 2026-12-07\n"
    );
}

#[tokio::test]
async fn reverting_a_line_puts_the_old_one_back_and_a_stale_revision_conflicts() {
    let (_dir, files) = files().await;
    write_memory(&files, "# 记忆\n- 2026-11-20 a\n- 2026-11-21 b\n").await;
    files
        .replace_memory_line("- 2026-11-21 b", "B", DAY, by(DocAuthor::Model), now())
        .await
        .unwrap();
    let seen = files.revision(MEMORY);
    files
        .add_memory_line("c", DAY, by(DocAuthor::Model), now())
        .await
        .unwrap();
    assert_eq!(
        files
            .revert_line(
                Some("- 2026-12-05 B"),
                Some("- 2026-11-21 b"),
                Some(seen),
                by(DocAuthor::Owner),
                now()
            )
            .await,
        Err(DocError::Conflict),
        "回执之后又改过：不猜"
    );
    files
        .revert_line(
            Some("- 2026-12-05 B"),
            Some("- 2026-11-21 b"),
            Some(files.revision(MEMORY)),
            by(DocAuthor::Owner),
            now(),
        )
        .await
        .unwrap();
    files
        .revert_line(
            Some("- 2026-12-05 c"),
            None,
            None,
            by(DocAuthor::Owner),
            now(),
        )
        .await
        .unwrap();
    assert_eq!(
        files.read_memory(),
        "# 记忆\n- 2026-11-20 a\n- 2026-11-21 b\n"
    );
}

#[tokio::test]
async fn an_old_revision_can_be_restored_as_a_new_one() {
    let (_dir, files) = files().await;
    write_memory(&files, "- 第一版\n").await;
    write_memory(&files, "- 第二版\n").await;
    files
        .restore(MEMORY, 1, Some(2), by(DocAuthor::Owner), now())
        .await
        .unwrap();
    assert_eq!(files.read_memory(), "- 第一版\n");
    assert_eq!(files.revision(MEMORY), 3);
    assert_eq!(
        files
            .restore(MEMORY, 9, None, by(DocAuthor::Owner), now())
            .await,
        Err(DocError::Invalid("MEMORY.md 没有第 9 版".into()))
    );
}

#[tokio::test]
async fn shared_memory_is_its_own_document_projected_under_shared() {
    let dir = tempfile::tempdir().unwrap();
    let docs = docs().await;
    let bot = BotFiles::new(Arc::clone(&docs), BOT, dir.path().join("bots").join("main"));
    let shared = BotFiles::shared(Arc::clone(&docs), shared_dir(dir.path()));
    bot.add_memory_line("用 pnpm", DAY, by(DocAuthor::Model), now())
        .await
        .unwrap();
    shared
        .add_memory_line("用户叫 Yi", DAY, by(DocAuthor::Owner), now())
        .await
        .unwrap();
    assert_eq!(bot.read_memory(), "- 2026-12-05 用 pnpm\n");
    assert_eq!(shared.read_memory(), "- 2026-12-05 用户叫 Yi\n");
    assert_eq!(
        projected(dir.path().join("shared").join("MEMORY.md")),
        "- 2026-12-05 用户叫 Yi\n"
    );
    assert_eq!(shared.memory_limit(), SHARED_MEMORY_LIMIT);
    assert!(matches!(
        shared
            .write_document(SOUL, "x", None, by(DocAuthor::Owner), now())
            .await,
        Err(DocError::Invalid(_))
    ));
    assert_eq!(
        docs.bot_memories(),
        [(BOT.to_owned(), "- 2026-12-05 用 pnpm\n".to_owned())]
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

    assert!(error.to_string().contains("先 read"), "{error}");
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
    assert!(prompt.contains("（用户决定）"), "{prompt}");

    let rendered = tidy::input(&Material {
        today: DAY,
        memory: "2026-12-01 测试行\n",
        soul: "你是助手。\n\n## How I work\n- 先给结论\n",
        topics: &[("tooling".into(), "# 工具\n2026-11-01 用 uv\n".into())],
        archive: "[2026-11-20 removed] 旧记忆\n",
        talk: "### 主会话\n用户：以后用表格\nbot：收到\n",
    });
    assert!(rendered.contains("2026-12-01 测试行"), "{rendered}");
    assert!(rendered.contains("### memory/tooling.md"), "{rendered}");
    assert!(rendered.contains("旧记忆"), "{rendered}");
    assert!(rendered.contains("用户：以后用表格"), "{rendered}");
}

#[test]
fn tidy_block_merges_replaces_files_to_topics_and_learns_with_summary() {
    let memory = ten();
    let reply = "\
BEGIN MEMORY.md
# 记忆
- 2026-12-05 喜欢喝乌龙茶
- 2026-12-05 以后周报都用表格（用户决定）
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
        applied.summary().contains(
            "整理记忆：记下了 2 条、替换 1 条、下放到 release-notes（1 条）、去掉了 1 条"
        ),
        "{}",
        applied.summary()
    );
}

#[test]
fn the_tidy_summary_names_only_what_changed() {
    let learned_only = tidy::Applied {
        learned: 2,
        ..tidy::Applied::default()
    };
    assert_eq!(learned_only.summary(), "整理记忆：记下了 2 条");
    let removed_only = tidy::Applied {
        removed: 1,
        archive: vec!["x".to_owned()],
        ..tidy::Applied::default()
    };
    assert_eq!(removed_only.summary(), "整理记忆：去掉了 1 条");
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
- 2026-12-05 用户喜欢深色主题（用户决定）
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
            .contains("- 2026-12-05 用户喜欢深色主题（用户决定）")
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
- 2026-12-05 新增的偏好（用户决定）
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
        "- 2026-12-05 新增的偏好（用户决定）\n- 2026-12-05 最新的偏好\n- 2026-12-01 另一条\n- 2026-11-30 再一条\n"
    );
    let archive = files.read_archive();
    assert!(archive.contains("[2026-12-05 replaced] - 2026-12-02 旧规则"));
    assert!(archive.contains("[2026-12-05 removed] - 2026-12-04 PR #9 pending"));
    assert_eq!(
        files.topic("details").as_deref(),
        Some("# 细节主题\n- 2026-12-03 细节 x\n")
    );
    assert!(read(files.journal_path(DAY)).contains(
        "2026-12-05 整理记忆：记下了 1 条、替换 1 条、下放到 details（1 条）、去掉了 1 条"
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

/// 「挪进 SOUL」的候选：只认 MEMORY 里还在的事实行，SOUL 里已有的、重复的不算，最多 5 行；没有块就是空的。
#[test]
fn soul_candidates_keep_only_lines_still_in_memory_and_not_in_soul() {
    let memory = "- 2026-12-01 汇报先给结论（用户决定）\n- 2026-12-02 周三打羽毛球\n- 2026-12-03 大活派 worker（用户决定）\n";
    let soul = "你是助手。\n\n## How I work\n- 2026-12-03 大活派 worker（用户决定）\n";
    let reply = "BEGIN MEMORY.md\n- x\nEND\nBEGIN SOUL\n- 2026-12-01 汇报先给结论（用户决定）\n- 2026-12-01 汇报先给结论（用户决定）\n- 2026-12-03 大活派 worker（用户决定）\n- 2026-12-09 编出来的一行\nEND\n";
    assert_eq!(
        tidy::soul_candidates(reply, memory, soul),
        ["- 2026-12-01 汇报先给结论（用户决定）"]
    );
    assert!(tidy::soul_candidates("BEGIN MEMORY.md\n- x\nEND\n", memory, soul).is_empty());
}

/// 覆盖已有文件时保留原权限；新建的照 umask。
#[cfg(unix)]
#[test]
fn atomic_write_keeps_an_existing_files_permission_bits() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("MEMORY.md");
    atomic_write(&path, "一\n").unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    atomic_write(&path, "二\n").unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "二\n");
    let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o7777;
    assert_eq!(mode, 0o600);
}

// ---------------------------------------------------------------- forget / replace 按原文找行：可以不带「- 日期 」

#[tokio::test]
async fn forget_finds_the_line_with_the_full_text_without_the_dash_or_without_the_date() {
    let (_dir, files) = files().await;
    write_memory(
        &files,
        "# 记忆\n- 2026-12-01 用 pnpm\n- 2026-11-20 部署在 homelab\n- 2026-11-18 喜欢茶\n",
    )
    .await;
    let forget = |fact: &'static str| files.forget(fact, DAY, by(DocAuthor::Model), now());

    assert_eq!(
        forget("- 2026-12-01 用 pnpm").await.unwrap(),
        "- 2026-12-01 用 pnpm",
        "完整一行"
    );
    assert_eq!(
        forget("  部署在 homelab ").await.unwrap(),
        "- 2026-11-20 部署在 homelab",
        "不带「- 日期 」，首尾空白不算"
    );
    assert_eq!(
        forget("2026-11-18 喜欢茶").await.unwrap(),
        "- 2026-11-18 喜欢茶",
        "只去掉「- 」"
    );
    assert_eq!(files.read_memory(), "# 记忆\n");
    assert_eq!(
        files.read_archive(),
        "[2026-12-05 forget] - 2026-12-01 用 pnpm\n\
         [2026-12-05 forget] - 2026-11-20 部署在 homelab\n\
         [2026-12-05 forget] - 2026-11-18 喜欢茶\n",
        "archive 里记的是 MEMORY.md 里的原样"
    );
}

#[tokio::test]
async fn a_wrong_date_still_finds_the_only_line_with_that_text_and_a_miss_reports_first() {
    let (_dir, files) = files().await;
    write_memory(&files, "- 2026-12-01 用 pnpm\n").await;
    assert!(
        matches!(
            files
                .forget("- 2026-11-30 用 pnpm", DAY, by(DocAuthor::Model), now())
                .await,
            Ok(_)
        ),
        "写了日期但对不上：照样按正文找（同一句只有一行）"
    );
    write_memory(&files, "- 2026-12-01 用 pnpm\n").await;
    let error = files
        .forget("用 npm", DAY, by(DocAuthor::Model), now())
        .await
        .unwrap_err();
    let text = error.to_string();
    assert!(
        text.lines()
            .next()
            .unwrap()
            .starts_with("MEMORY.md 里没有这一行"),
        "报错在第一行：{text}"
    );
    assert!(text.contains("- 2026-12-01 用 pnpm"), "列出最像的：{text}");
}

#[tokio::test]
async fn replace_without_the_date_finds_the_line_and_dates_the_new_one_unless_it_has_a_date() {
    let (_dir, files) = files().await;
    write_memory(
        &files,
        "# 记忆\n- 2026-12-01 喜欢简短的回复\n- 2026-11-20 部署在 homelab\n",
    )
    .await;

    let line = files
        .replace_memory_line(
            "喜欢简短的回复",
            "喜欢详细的回复",
            DAY,
            by(DocAuthor::Model),
            now(),
        )
        .await
        .unwrap();
    assert_eq!(line, "- 2026-12-05 喜欢详细的回复", "新行没写日期补今天");

    let kept = files
        .replace_memory_line(
            "2026-11-20 部署在 homelab",
            "- 2026-11-20 部署在 homelab 的 opengym 栈",
            DAY,
            by(DocAuthor::Model),
            now(),
        )
        .await
        .unwrap();
    assert_eq!(
        kept, "- 2026-11-20 部署在 homelab 的 opengym 栈",
        "写了日期照原样"
    );
    assert_eq!(
        files.read_memory(),
        "# 记忆\n- 2026-12-05 喜欢详细的回复\n- 2026-11-20 部署在 homelab 的 opengym 栈\n",
        "换在原位"
    );
    assert_eq!(
        files.read_archive(),
        "[2026-12-05 replace] - 2026-12-01 喜欢简短的回复\n\
         [2026-12-05 replace] - 2026-11-20 部署在 homelab\n"
    );
}

#[tokio::test]
async fn the_until_marker_add_appends_can_be_left_out_too() {
    let (_dir, files) = files().await;
    write_memory(
        &files,
        "- 2026-12-01 这周在上海出差 · until: 2026-12-20\n- 2026-11-29 周报写在 Notion · from: slack-general\n",
    )
    .await;
    assert_eq!(
        files
            .forget("这周在上海出差", DAY, by(DocAuthor::Model), now())
            .await
            .unwrap(),
        "- 2026-12-01 这周在上海出差 · until: 2026-12-20"
    );
    assert_eq!(
        files
            .forget("周报写在 Notion", DAY, by(DocAuthor::Model), now())
            .await
            .unwrap(),
        "- 2026-11-29 周报写在 Notion · from: slack-general"
    );
    assert_eq!(files.read_memory(), "");
}

#[tokio::test]
async fn a_loose_match_on_several_lines_changes_nothing_and_lists_them_first_line_first() {
    let (_dir, files) = files().await;
    let memory = "# 记忆\n- 2026-12-01 用 pnpm\n- 2026-12-03 用 pnpm\n\
                  - 2026-11-29 周报写表格 · from: alice\n- 2026-11-28 周报写表格 · from: bob\n";
    write_memory(&files, memory).await;

    let error = files
        .forget("用 pnpm", DAY, by(DocAuthor::Model), now())
        .await
        .unwrap_err();
    assert_eq!(
        error,
        DocError::Ambiguous(
            "用 pnpm".into(),
            vec!["- 2026-12-01 用 pnpm".into(), "- 2026-12-03 用 pnpm".into()]
        )
    );
    let text = error.to_string();
    let first = text.lines().next().unwrap();
    assert!(
        first.starts_with("MEMORY.md 里有 2 行都对得上「用 pnpm」"),
        "{text}"
    );
    assert_eq!(
        text.lines().count(),
        3,
        "第一行报错，后面每行一个候选：{text}"
    );

    assert!(matches!(
        files
            .replace_memory_line("周报写表格", "周报写文档", DAY, by(DocAuthor::Model), now())
            .await,
        Err(DocError::Ambiguous(_, candidates)) if candidates.len() == 2
    ));
    assert_eq!(files.read_memory(), memory, "有歧义就都不动");
    assert_eq!(files.revision(MEMORY), 1);
    assert_eq!(files.revision(ARCHIVE), 0);

    assert_eq!(
        files
            .forget("- 2026-12-03 用 pnpm", DAY, by(DocAuthor::Model), now())
            .await
            .unwrap(),
        "- 2026-12-03 用 pnpm",
        "写完整一行就没有歧义"
    );
    assert_eq!(
        files
            .forget("周报写表格 · from: bob", DAY, by(DocAuthor::Model), now())
            .await
            .unwrap(),
        "- 2026-11-28 周报写表格 · from: bob",
        "带上标记、不带日期也能分开"
    );
}

#[tokio::test]
async fn identical_duplicate_lines_are_one_candidate_not_an_ambiguity() {
    let (_dir, files) = files().await;
    write_memory(
        &files,
        "- 2026-12-01 用 pnpm\n- 2026-12-01 用 pnpm\n- 2026-11-20 a\n",
    )
    .await;
    assert_eq!(
        files
            .forget("用 pnpm", DAY, by(DocAuthor::Model), now())
            .await
            .unwrap(),
        "- 2026-12-01 用 pnpm"
    );
    assert_eq!(
        files.read_memory(),
        "- 2026-11-20 a\n",
        "一模一样的几行一起移走"
    );
}

#[tokio::test]
async fn shared_memory_forget_and_replace_match_without_the_date_too() {
    let dir = tempfile::tempdir().unwrap();
    let docs = docs().await;
    let shared = BotFiles::shared(Arc::clone(&docs), shared_dir(dir.path()));
    shared
        .add_memory_line("叫我靓仔", DAY, by(DocAuthor::Owner), now())
        .await
        .unwrap();
    shared
        .add_memory_line("住在深圳", DAY, by(DocAuthor::Owner), now())
        .await
        .unwrap();

    let new = shared
        .replace_memory_line("住在深圳", "住在广州", DAY, by(DocAuthor::Model), now())
        .await
        .unwrap();
    assert_eq!(new, "- 2026-12-05 住在广州");
    assert_eq!(
        shared
            .forget("叫我靓仔", DAY, by(DocAuthor::Model), now())
            .await
            .unwrap(),
        "- 2026-12-05 叫我靓仔"
    );
    assert_eq!(shared.read_memory(), "- 2026-12-05 住在广州\n");
    assert_eq!(
        shared.read_archive(),
        "[2026-12-05 replace] - 2026-12-05 住在深圳\n[2026-12-05 forget] - 2026-12-05 叫我靓仔\n"
    );
}

#[test]
fn an_older_header_line_is_still_taken_off() {
    let old =
        "<!-- komo 生成：直接改这个文件不会生效，用 komo memory / komo soul 改 -->\n- 用 pnpm\n";
    assert_eq!(strip_header(old), "- 用 pnpm\n");
    assert_eq!(strip_header(&projection("- 用 pnpm\n")), "- 用 pnpm\n");
    assert_eq!(strip_header("- 用 pnpm\n"), "- 用 pnpm\n");
}
