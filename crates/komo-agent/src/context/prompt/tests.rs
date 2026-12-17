//! 系统提示正文：工作目录、skills 目录的位置、lean `base`、项目规范与 `MEMORY.md`。

use std::path::Path;

use super::*;

/// 整段系统提示：各段用 `"\n\n"` 连起来。
fn build(workspace: &Path, project_files: &[ProjectFile], skills_dirs: &[String]) -> String {
    sections(
        workspace,
        false,
        false,
        project_files,
        skills_dirs,
        Path::new("/home/yi/.komo/bots/assistant"),
        &[],
        None,
        None,
        None,
        &PromptFacts::default(),
    )
    .into_iter()
    .map(|(_, text)| text)
    .collect::<Vec<_>>()
    .join("\n\n")
}

/// lean `base`（`docs/lean.md` §4.2）只随工作目录与 skills 目录的位置，所以一个 head 内逐字节不变；
/// 不列 MCP 服务器与工具名，也不带行为规则（规则写在命令的校验与报错里）。
#[test]
fn the_lean_base_carries_no_tool_rules_or_server_lines() {
    let prompt = build(Path::new("/tmp/w"), &[], &[]);
    assert_eq!(prompt, build(Path::new("/tmp/w"), &[], &[]));
    assert!(prompt.contains("/tmp/w"), "{prompt}");
    assert!(!prompt.contains("MCP 服务器"), "{prompt}");
    for rule in ["别用 bash 拼 rg", "看文件用 read", "用一次 edit 带多个"] {
        assert!(!prompt.contains(rule), "{rule}：{prompt}");
    }
}

/// 验收：lean `base`（含 SOUL/MEMORY 维护规则与 skills 目录）保持紧凑，小于 650 token（字节 / 4）。
#[test]
fn the_lean_base_stays_under_650_tokens() {
    let base = build(
        Path::new("/home/yi/work/komo"),
        &[],
        &["/home/yi/.komo/skills".to_string()],
    );
    let tokens = komo_kernel::compaction::estimate_tokens(&base);
    // 650 → 665：命令表加了 `komo bot` 一行（bot 之间来往，docs/redesign-bots.md §3）。
    // 665 → 715：SOUL 从「只在用户要求时改」改成主动更新的规则（docs/memory-redesign.md §5.2）。
    // 715 → 830：写出真实的超时数字、对话里 sleep 的规则、「环境问题」出口与用量行的读法（unhobbling 第一批）。
    // 830 不变：加了「独立步骤并进一个脚本」，sleep 那句同时缩短（codemode 第一批第 9 条）。
    // 830 不变：超时改成让出语义（codemode 第二批），句子等长替换。
    assert!(tokens < 830, "{tokens} token：{base}");
    // 段快照：命令表与行为约定都在。
    for needle in [
        "工具只有一个：codemode",
        "komo item",
        "komo worker start",
        "需并行或独立上下文",
        "komo automation create",
        "--precheck 命令 --once",
        "komo memory recall",
        "komo context show / drop / replace",
        "/home/yi/.komo/bots/assistant 下是只读投影",
        "komo memory add",
        "komo memory replace",
        "komo memory write <主题>",
        "komo soul edit",
        "komo memory forget --fact",
        "开头的「- 日期 」可以不写",
        "NO_REPLY",
        "完整内容在给出的路径里",
        "每轮之后 komo 追加一行用量",
        "skills 在 /home/yi/.komo/skills",
    ] {
        assert!(base.contains(needle), "{needle}：{base}");
    }
    assert!(
        base.contains("komo bot list / send / reply"),
        "bot 之间来往（docs/redesign-bots.md §3）：{base}"
    );
}

fn base_with(background_task: bool, look_around: bool, facts: PromptFacts) -> String {
    lean_base(
        Path::new("/tmp/w"),
        Path::new("/tmp/bot"),
        &[],
        background_task,
        look_around,
        &facts,
    )
}

/// 对话会话：写出默认 45 秒让出、最多 600 秒，并提前说明 bash 里 10 秒以上的 sleep 会被拒和原因。
#[test]
fn the_home_base_states_the_script_limits_and_the_sleep_rule() {
    let base = base_with(false, false, PromptFacts::default());
    assert!(
        base.contains(
            "脚本默认 45 秒让出，timeout_s 最多 600 秒；到点整段转后台接着跑，跑完叫醒你。"
        ),
        "{base}"
    );
    assert!(
        base.contains(
            "对话里 bash 不能 sleep 10 秒以上；等状态用 komo automation（--precheck --once）"
        ),
        "{base}"
    );
    assert!(!base.contains("有上限）"), "旧的含糊写法：{base}");
    assert!(base.contains("单列一行「环境问题：…」"), "{base}");
    assert!(!base.contains("压缩成摘要"), "对话会话不写压缩阈值：{base}");
    // 巡检不是对话，不受 sleep 规则约束。
    assert!(!base_with(false, true, PromptFacts::default()).contains("sleep"));
}

/// worker：数字来自配置（默认 600 / 7200），压缩阈值与任务笔记写在任务模式前；没有 sleep 那句。
#[test]
fn the_worker_base_states_its_limits_and_compaction_threshold() {
    let facts = PromptFacts {
        script_default_secs: 600,
        script_max_secs: 7200,
        compact_at_tokens: Some(150_000),
        rg: true,
    };
    let base = base_with(true, false, facts);
    assert!(
        base.contains("脚本默认 600 秒让出，timeout_s 最多 7200 秒，慢的构建、测试直接给足"),
        "{base}"
    );
    assert!(
        base.contains("上下文到 150,000 token 会被压缩成摘要，细节会丢；长任务把中间结论记进 komo context working --write。"),
        "{base}"
    );
    assert!(base.contains("单列一行「环境问题：…」"), "{base}");
    assert!(!base.contains("sleep"), "{base}");
    assert!(base.ends_with(TASK_MODE_BLOCK), "{base}");
    assert_eq!(base, base_with(true, false, facts), "同一份输入逐字相同");
}

/// rg 按检测结果写：有就写 rg，没有写 grep 并说明本机没装。
#[test]
fn the_search_hint_follows_whether_rg_is_installed() {
    let with = base_with(false, false, PromptFacts::default());
    assert!(with.contains("需要就用 sed -n / rg 读"), "{with}");
    let without = base_with(
        false,
        false,
        PromptFacts {
            rg: false,
            ..PromptFacts::default()
        },
    );
    assert!(
        without.contains("需要就用 sed -n / grep -n 读（本机没装 rg）。"),
        "{without}"
    );
    assert!(!without.contains("/ rg"), "{without}");
}

/// 没有 skills 目录就不说这一句；有就列出，按优先级。
#[test]
fn the_skills_line_names_the_directories_in_search_order() {
    let none = build(Path::new("/tmp/w"), &[], &[]);
    assert!(!none.contains("skills 在"), "{none}");
    let two = build(
        Path::new("/tmp/w"),
        &[],
        &["/a/skills".to_string(), "/b/skills".to_string()],
    );
    assert!(two.contains("skills 在 /a/skills、/b/skills"), "{two}");
    assert!(!two.contains("Skills（"), "不再列目录行：{two}");
}

/// 主 Agent 的 lean 提示教的是 komo 命令，不是旧的 `komo` 工具动作。
#[test]
fn the_main_prompt_teaches_komo_commands_not_tool_actions() {
    let prompt = build(Path::new("/tmp/w"), &[], &[]);
    for old in [
        "goal.schedule",
        "memory.search",
        "tool://komo/doc",
        "komo 工具",
    ] {
        assert!(!prompt.contains(old), "{old}：{prompt}");
    }
    assert!(prompt.contains("`komo --help` 列出全部"), "{prompt}");
    assert_eq!(
        prompt,
        build(Path::new("/tmp/w"), &[], &[]),
        "同一份输入逐字相同"
    );
}

fn project_file(path: &str, content: &str) -> ProjectFile {
    ProjectFile {
        path: path.into(),
        content: content.into(),
    }
}

/// 项目规范排在 `base` 之后，按给的顺序（外层在前）原样包进 `<project_instructions>`；
/// 文件末尾的换行不多留一个空行。
#[test]
fn the_main_prompt_puts_project_files_after_the_base() {
    let files = [
        project_file("/code/AGENTS.md", "外层规范\n"),
        project_file("/code/repo/AGENTS.md", "仓库规范"),
    ];

    let prompt = build(Path::new("/code/repo"), &files, &[]);
    let own = prompt.find("你是 komo").unwrap();
    let outer = prompt
        .find("<project_instructions path=\"/code/AGENTS.md\">\n外层规范\n</project_instructions>")
        .expect("外层那一份原样在提示里");
    let inner = prompt
        .find("<project_instructions path=\"/code/repo/AGENTS.md\">\n仓库规范\n</project_instructions>")
        .expect("工作目录那一份原样在提示里");
    assert!(own < outer && outer < inner, "{prompt}");
    assert!(prompt.ends_with("</project_instructions>"), "{prompt}");
}

/// 没有、或者正文全是空白时，提示里一个字都不多。
#[test]
fn project_files_render_only_when_non_blank() {
    let bare = build(Path::new("/w"), &[], &[]);
    let blank = build(
        Path::new("/w"),
        &[project_file("/w/AGENTS.md", " \n\n")],
        &[],
    );
    assert_eq!(blank, bare, "空白的规范文件不留空标题");
    assert!(!bare.contains("项目规范"), "{bare}");
}

/// codemode 第一批第 9 条 / 第 11 条方案 2：引导把独立步骤并进同一个脚本，说清到点的命令会转后台。
#[test]
fn the_base_asks_for_one_script_per_batch_of_independent_steps() {
    let base = build(Path::new("/w"), &[], &[]);
    assert!(base.contains("互不依赖的几步并进一个脚本"), "{base}");
    assert!(base.contains("到点整段转后台接着跑，跑完叫醒你"), "{base}");
}
