//! `system_sections`：系统提示的按段装配。这里测的是 [`super::system_sections`] 自己拼的那几段
//! （instructions 最前），不是 `prompt` 内部的规则——那块有自己的测试。

use std::path::PathBuf;

use komo_kernel::types::task::{TASK_STATUS_BLOCKED, TASK_STATUS_DONE};

use super::*;

fn input(instructions: Option<&str>) -> ContextInput {
    ContextInput {
        instructions: instructions.map(str::to_string),
        project_files: Vec::new(),
        workspace: PathBuf::from("/tmp/w"),
        skills_dirs: Vec::new(),
        bot_dir: PathBuf::from("/tmp/bot"),
        soul_file: None,
        memory_file: None,
        background_task: false,
    }
}

/// 段用 `"\n\n"` 连起来就是完整的系统提示。
fn prompt_of(input: &ContextInput) -> String {
    system_sections(input)
        .iter()
        .map(|(_, text)| text.as_str())
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// 身份指令在系统提示**最前面**，首尾空白先修掉，与基座提示之间空一行。
#[test]
fn instructions_lead_the_system_prompt() {
    let prompt = prompt_of(&input(Some("  你是 coder。\n只改 Rust。\n")));
    assert!(
        prompt.starts_with("你是 coder。\n只改 Rust。\n\n你是 komo"),
        "{prompt}"
    );
}

/// 没有指令时基座提示前面不多一个字。
#[test]
fn no_instructions_means_no_leading_blank_section() {
    let prompt = prompt_of(&input(None));
    assert!(prompt.starts_with("你是 komo"), "{prompt}");
}

/// 任务会话的 `base` 段末尾是任务模式；对话会话没有，段的 key 与次序不变。
#[test]
fn a_task_session_ends_its_base_with_the_task_mode() {
    let task = system_sections(&ContextInput {
        background_task: true,
        ..input(Some("你是 coder。"))
    });
    let keys: Vec<&str> = task.iter().map(|(key, _)| key.as_str()).collect();
    assert_eq!(keys, ["instructions", "base"]);
    assert!(task[1].1.ends_with(TASK_MODE_BLOCK), "{}", task[1].1);
    // 交回按这两种末行定标题（runtime 的 report），写法以 kernel 的常量为准。
    for status in [TASK_STATUS_DONE, TASK_STATUS_BLOCKED] {
        assert!(TASK_MODE_BLOCK.contains(status), "{status}");
    }

    let prompt = prompt_of(&input(None));
    assert!(!prompt.contains(TASK_MODE_BLOCK), "{prompt}");
}

/// `SOUL.md` 是 `base` 之后的一段，正文原样；空白或没有就不出现。
/// worker 的 `base` 不再说"新增直接写进去 / komo memory forget"，也不提 SOUL。
#[test]
fn the_soul_is_a_section_after_base_and_empty_ones_are_skipped() {
    let sections = system_sections(&ContextInput {
        project_files: vec![ProjectFile {
            path: "/w/AGENTS.md".into(),
            content: "规范".into(),
        }],
        soul_file: Some("# 灵魂\n说话简短，不寒暄。\n".into()),
        memory_file: Some("2026-12-01 用 pnpm\n".into()),
        ..input(Some("你是 coder。"))
    });
    let keys: Vec<&str> = sections.iter().map(|(key, _)| key.as_str()).collect();
    assert_eq!(
        keys,
        ["instructions", "base", "soul", "project", "memory_file"]
    );
    let soul = &sections[2].1;
    assert!(soul.starts_with("SOUL（/tmp/bot/SOUL.md"), "{soul}");
    assert!(soul.ends_with("# 灵魂\n说话简短，不寒暄。"), "{soul}");
    assert!(sections[1].1.contains("komo memory forget"));

    for blank in [None, Some(String::new()), Some("  \n".into())] {
        let keys: Vec<String> = system_sections(&ContextInput {
            soul_file: blank,
            ..input(None)
        })
        .into_iter()
        .map(|(key, _)| key)
        .collect();
        assert_eq!(keys, ["base"]);
    }
}

/// worker 的提示里 MEMORY 照常、MEMORY.md 写明只读，没有"新增直接写进去 / forget"那句。
#[test]
fn a_worker_prompt_says_memory_is_read_only_and_never_offers_forget() {
    let sections = system_sections(&ContextInput {
        background_task: true,
        memory_file: Some("2026-12-01 用 pnpm\n".into()),
        ..input(None)
    });
    let keys: Vec<&str> = sections.iter().map(|(key, _)| key.as_str()).collect();
    assert_eq!(keys, ["base", "memory_file"]);
    let base = &sections[0].1;
    assert!(base.contains("你只能读"), "{base}");
    assert!(base.contains("写进交回结果"), "{base}");
    for said in ["komo memory forget", "新增直接写进", "SOUL"] {
        assert!(!base.contains(said), "{said}：{base}");
    }
}

/// 召回的记忆不进系统提示：它按 Run 追加在输入之后（`docs/memory.md` §9.4）。
#[test]
fn the_system_prompt_never_carries_recalled_memories() {
    let prompt = prompt_of(&input(None));
    assert!(!prompt.contains("已知记忆"), "{prompt}");
}

#[test]
fn system_sections_are_keyed_in_prompt_order_and_skip_the_empty_ones() {
    let sections = system_sections(&ContextInput {
        project_files: vec![ProjectFile {
            path: "/w/AGENTS.md".into(),
            content: "规范".into(),
        }],
        skills_dirs: vec!["/s".into()],
        ..input(Some("你是 coder。"))
    });
    let keys: Vec<&str> = sections.iter().map(|(key, _)| key.as_str()).collect();
    assert_eq!(keys, ["instructions", "base", "project"], "没有 skills 段");
    assert_eq!(sections[0].1, "你是 coder。");
    assert!(sections[1].1.starts_with("你是 komo"));
    assert!(sections[1].1.contains("skills 在 /s"), "{}", sections[1].1);

    let bare = system_sections(&input(None));
    let keys: Vec<&str> = bare.iter().map(|(key, _)| key.as_str()).collect();
    assert_eq!(keys, ["base"]);
}

/// 一个 head 内系统提示逐字节不变：同一份事实连续装配 20 次完全相同（lean `base` 不含会变的事实）。
#[test]
fn the_lean_prompt_is_byte_stable_across_twenty_assemblies() {
    let first = prompt_of(&input(Some("你是 coder。")));
    for round in 0..20 {
        assert_eq!(
            first,
            prompt_of(&input(Some("你是 coder。"))),
            "第 {round} 次"
        );
    }
}

/// 任务会话的 worker 一句：状态行的两种写法 `report.rs` 认得出，并且告诉它没人能回答。
#[test]
fn the_worker_line_keeps_the_status_endings_and_says_nobody_can_answer() {
    assert!(TASK_MODE_BLOCK.contains("没人能回答"), "{TASK_MODE_BLOCK}");
    assert!(
        TASK_MODE_BLOCK.contains("komo item ask"),
        "{TASK_MODE_BLOCK}"
    );
}

/// `MEMORY.md` 是 `project` 之后的一段，正文原样；空白或没有就不出现。
#[test]
fn the_memory_file_is_a_section_after_project_and_empty_ones_are_skipped() {
    let sections = system_sections(&ContextInput {
        project_files: vec![ProjectFile {
            path: "/w/AGENTS.md".into(),
            content: "规范".into(),
        }],
        memory_file: Some("2026-12-01 总是用中文回复\n2026-11-20 部署在 homelab\n".into()),
        ..input(Some("你是 coder。"))
    });
    let keys: Vec<&str> = sections.iter().map(|(key, _)| key.as_str()).collect();
    assert_eq!(keys, ["instructions", "base", "project", "memory_file"]);
    let memory = &sections[3].1;
    assert!(memory.starts_with("MEMORY（/tmp/bot/MEMORY.md"), "{memory}");
    assert!(
        memory.ends_with("2026-12-01 总是用中文回复\n2026-11-20 部署在 homelab"),
        "{memory}"
    );
    assert!(sections[1].1.contains("/tmp/bot：SOUL.md 是你的身份"));

    for blank in [None, Some(String::new()), Some("  \n".into())] {
        let keys: Vec<String> = system_sections(&ContextInput {
            memory_file: blank,
            ..input(None)
        })
        .into_iter()
        .map(|(key, _)| key)
        .collect();
        assert_eq!(keys, ["base"]);
    }
}
