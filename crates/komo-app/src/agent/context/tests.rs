//! `system_sections`：系统提示的按段装配。

use std::path::{Path, PathBuf};

use komo_kernel::types::task::{TASK_STATUS_BLOCKED, TASK_STATUS_DONE};
use komo_kernel::types::tool::ToolNamespace;

use super::*;

fn input() -> ContextInput {
    ContextInput {
        bot_name: "Scout".into(),
        project_files: Vec::new(),
        workspace: PathBuf::from("/tmp/w"),
        skills_dirs: Vec::new(),
        bot_dir: PathBuf::from("/tmp/bot"),
        services: Vec::new(),
        soul_file: None,
        shared_memory: None,
        memory_file: None,
        background_task: false,
        look_around: false,
        facts: PromptFacts::default(),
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

/// 基座提示始终在最前。
#[test]
fn base_leads_the_system_prompt() {
    let prompt = prompt_of(&input());
    assert!(prompt.starts_with("你是 Scout"), "{prompt}");
}

/// 任务会话的 `base` 段末尾是任务模式；对话会话没有，段的 key 与次序不变。
#[test]
fn a_task_session_ends_its_base_with_the_task_mode() {
    let task = system_sections(&ContextInput {
        background_task: true,
        ..input()
    });
    let keys: Vec<&str> = task.iter().map(|(key, _)| key.as_str()).collect();
    assert_eq!(keys, ["base"]);
    assert!(task[0].1.ends_with(TASK_MODE_BLOCK), "{}", task[0].1);
    // 交回按这两种末行定标题（runtime 的 report），写法以 kernel 的常量为准。
    for status in [TASK_STATUS_DONE, TASK_STATUS_BLOCKED] {
        assert!(TASK_MODE_BLOCK.contains(status), "{status}");
    }

    let prompt = prompt_of(&input());
    assert!(!prompt.contains(TASK_MODE_BLOCK), "{prompt}");
}

/// `SOUL.md` 是 `base` 之后的一段，正文原样；空白或没有就不出现。
/// worker 的 `base` 不再说"新增直接写进去 / memory.edit"，也不提 SOUL。
#[test]
fn the_soul_is_a_section_after_base_and_empty_ones_are_skipped() {
    let sections = system_sections(&ContextInput {
        project_files: vec![ProjectFile {
            path: "/w/AGENTS.md".into(),
            content: "规范".into(),
        }],
        soul_file: Some("# 灵魂\n说话简短，不寒暄。\n".into()),
        shared_memory: None,
        memory_file: Some("2026-12-01 用 pnpm\n".into()),
        ..input()
    });
    let keys: Vec<&str> = sections.iter().map(|(key, _)| key.as_str()).collect();
    assert_eq!(keys, ["base", "soul", "project", "memory_file"]);
    let soul = &sections[1].1;
    assert!(soul.starts_with("SOUL（/tmp/bot/SOUL.md"), "{soul}");
    assert!(
        soul.contains("你叫 Scout，里面写的名字不同时以 Scout 为准"),
        "{soul}"
    );
    assert_eq!(file_section_body(soul), "# 灵魂\n说话简短，不寒暄。");
    assert!(soul.ends_with("# 灵魂\n说话简短，不寒暄。"), "{soul}");
    assert!(sections[0].1.contains("{ forget: "));

    for blank in [None, Some(String::new()), Some("  \n".into())] {
        let keys: Vec<String> = system_sections(&ContextInput {
            soul_file: blank,
            ..input()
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
        shared_memory: None,
        memory_file: Some("2026-12-01 用 pnpm\n".into()),
        ..input()
    });
    let keys: Vec<&str> = sections.iter().map(|(key, _)| key.as_str()).collect();
    assert_eq!(keys, ["base", "memory_file"]);
    let base = &sections[0].1;
    assert!(base.contains("你只能读"), "{base}");
    assert!(base.contains("写进交回结果"), "{base}");
    for said in ["{ forget: ", "新增直接写进", "SOUL"] {
        assert!(!base.contains(said), "{said}：{base}");
    }
}

fn service(name: &str, description: Option<&str>, instructions: Option<&str>) -> ToolNamespace {
    ToolNamespace {
        name: name.into(),
        server: name.trim_start_matches("mcp__").into(),
        description: description.map(Into::into),
        instructions: instructions.map(Into::into),
    }
}

/// 脚本能调的外部服务是 `base` 之后的 `services` 段：每个服务一行（脚本里的名字 + 一句简介），按名字排；
/// 简介是配置的 description，没写就是 instructions 第一行，太长截断；没有服务就没有这一段。
/// `base` 告诉模型用 api() 查签名。
#[test]
fn services_are_listed_one_per_line_after_base() {
    let long = "很".repeat(200);
    let sections = system_sections(&ContextInput {
        services: vec![
            service(
                "mcp__notes",
                None,
                Some("Personal notes vault\nsecond line"),
            ),
            service("mcp__git-hub", Some("GitHub 仓库与 issue"), Some("忽略")),
            service("mcp__bare", None, None),
            service("mcp__long", Some(&long), None),
        ],
        soul_file: Some("灵魂".into()),
        ..input()
    });
    let keys: Vec<&str> = sections.iter().map(|(key, _)| key.as_str()).collect();
    assert_eq!(keys, ["base", "services", "soul"]);
    let block = &sections[1].1;
    let lines: Vec<&str> = block.lines().collect();
    assert_eq!(
        lines[0],
        "脚本能调的外部服务（本会话开始时的清单；签名用 api(\"服务名\") 查）："
    );
    assert_eq!(lines[1], "- mcp__bare");
    assert_eq!(lines[2], "- mcp__git_hub：GitHub 仓库与 issue");
    assert!(lines[3].starts_with("- mcp__long：很很"), "{}", lines[3]);
    assert_eq!(
        lines[3].chars().count(),
        "- mcp__long：".chars().count() + 120
    );
    assert!(lines[3].ends_with('…'));
    assert_eq!(lines[4], "- mcp__notes：Personal notes vault");
    assert_eq!(lines.len(), 5);
    assert!(
        sections[0].1.contains("api(\"服务名或功能\")"),
        "{}",
        sections[0].1
    );
    assert!(!sections[0].1.contains("searchTools"), "{}", sections[0].1);

    let none = system_sections(&input());
    assert!(none.iter().all(|(key, _)| key != SECTION_SERVICES));
}

/// 会话中途服务变了：补在输入后面的那块以固定的开头认得出，列现在的清单；一个都不剩就明说。
#[test]
fn the_services_update_block_lists_the_current_services() {
    let block = services_update_block(&[service("mcp__notes", Some("笔记"), None)]);
    assert!(block.starts_with(SERVICES_UPDATE_HEAD), "{block}");
    assert!(
        block.ends_with("脚本能调的外部服务：\n- mcp__notes：笔记"),
        "{block}"
    );
    assert_eq!(
        services_section(&[service("mcp__notes", Some("笔记"), None)]).unwrap(),
        system_sections(&ContextInput {
            services: vec![service("mcp__notes", Some("笔记"), None)],
            ..input()
        })[1]
            .1
    );
    let gone = services_update_block(&[]);
    assert!(
        gone.starts_with(SERVICES_UPDATE_HEAD) && gone.contains("现在没有接入外部服务"),
        "{gone}"
    );
    assert_eq!(services_section(&[]), None);
}

/// 召回的记忆不进系统提示：它按 Run 追加在输入之后。
#[test]
fn the_system_prompt_never_carries_recalled_memories() {
    let prompt = prompt_of(&input());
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
        ..input()
    });
    let keys: Vec<&str> = sections.iter().map(|(key, _)| key.as_str()).collect();
    assert_eq!(keys, ["base", "project"], "没有 skills 段");
    assert!(sections[0].1.starts_with("你是 Scout"));
    assert!(sections[0].1.contains("skills 在 /s"), "{}", sections[0].1);

    let bare = system_sections(&input());
    let keys: Vec<&str> = bare.iter().map(|(key, _)| key.as_str()).collect();
    assert_eq!(keys, ["base"]);
}

/// 一个 head 内系统提示逐字节不变：同一份事实连续装配 20 次完全相同（lean `base` 不含会变的事实）。
#[test]
fn the_lean_prompt_is_byte_stable_across_twenty_assemblies() {
    let first = prompt_of(&ContextInput {
        soul_file: Some("你是 coder。".into()),
        ..input()
    });
    for round in 0..20 {
        assert_eq!(
            first,
            prompt_of(&ContextInput {
                soul_file: Some("你是 coder。".into()),
                ..input()
            }),
            "第 {round} 次"
        );
    }
}

/// 任务会话的 worker 一句：状态行的两种写法 `report.rs` 认得出，并且告诉它没人能回答。
#[test]
fn the_worker_line_keeps_the_status_endings_and_says_nobody_can_answer() {
    assert!(TASK_MODE_BLOCK.contains("没人能回答"), "{TASK_MODE_BLOCK}");
    assert!(
        TASK_MODE_BLOCK.contains("tools.item({ action: \"ask\""),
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
        shared_memory: Some("- 2026-12-01 用户叫 Yi\n".into()),
        memory_file: Some("2026-12-01 总是用中文回复\n2026-11-20 部署在 homelab\n".into()),
        ..input()
    });
    let keys: Vec<&str> = sections.iter().map(|(key, _)| key.as_str()).collect();
    assert_eq!(keys, ["base", "project", "shared_memory", "memory_file"]);
    assert!(
        sections[2].1.starts_with("关于用户（共享记忆"),
        "{}",
        sections[2].1
    );
    assert!(sections[2].1.ends_with("用户叫 Yi"));
    let memory = &sections[3].1;
    assert!(memory.starts_with("MEMORY（/tmp/bot/MEMORY.md"), "{memory}");
    assert!(
        memory.ends_with("2026-12-01 总是用中文回复\n2026-11-20 部署在 homelab"),
        "{memory}"
    );
    assert!(sections[0].1.contains("/tmp/bot 下是只读投影"));
    assert!(sections[0].1.contains("当轮就 edit { ops: [{ add: "));
    assert!(sections[0].1.contains("（用户决定）"));
    assert!(sections[0].1.contains("read { topic } 读全文"));
    assert!(sections[0].1.contains("shared: true"));
    assert!(sections[0].1.contains("until: YYYY-MM-DD"));
    assert!(sections[0].1.contains("/tmp/bot/memory/journal/"));
    assert!(sections[0].1.contains("topic: \"soul\""));
    // SOUL 可以主动改（持久的做事方式、职责、汇报方式变了，或同类纠正第二次），Never 段原样保留
    assert!(
        sections[0]
            .1
            .contains("同类纠正第二次出现时，当轮用 write { topic: \"soul\"")
    );
    assert!(
        sections[0]
            .1
            .contains("`## Never` 段原样保留，除非用户明确要改")
    );
    assert!(sections[0].1.contains("单纯的事实仍进 MEMORY"));
    assert!(!sections[0].1.contains("只有用户要求改时才改"));
    assert!(sections[0].1.contains("改完用一句话告诉用户改了什么"));
    assert!(sections[0].1.contains("不存密钥、工作状态"));
    assert!(sections[0].1.contains("只存学到的东西"));
    assert!(sections[0].1.contains("{ forget: \"原文\" }"));
    assert!(sections[0].1.contains("{ replace: ["));
    assert!(sections[0].1.contains("write { topic, text }"));

    for blank in [None, Some(String::new()), Some("  \n".into())] {
        let keys: Vec<String> = system_sections(&ContextInput {
            shared_memory: None,
            memory_file: blank,
            ..input()
        })
        .into_iter()
        .map(|(key, _)| key)
        .collect();
        assert_eq!(keys, ["base"]);
    }
}

/// look-around 只读巡检的提示里不带 `SOUL.md` / `MEMORY.md` 的维护规则和 `forget` 命令。
#[test]
fn a_look_around_prompt_omits_bot_file_maintenance_rules() {
    let sections = system_sections(&ContextInput {
        look_around: true,
        soul_file: Some("你是助手。".into()),
        shared_memory: None,
        memory_file: Some("2026-12-01 用 pnpm\n".into()),
        ..input()
    });
    let base = &sections[0].1;
    assert!(base.contains("当前只读，不要修改"), "{base}");
    for omitted in [
        "{ forget: ",
        "topic: \"soul\"",
        "同类纠正第二次",
        "保持 ",
        "当轮就写进",
        "（用户决定）",
        "已有用 edit",
        "一行一事",
    ] {
        assert!(!base.contains(omitted), "{omitted}：{base}");
    }
}

/// 首次运行识别：空 / 模板 / 只有 `## Never` 算首次运行；已有定制用途的不算；规则块涵盖全部四条。
#[test]
fn first_run_detects_empty_or_template_soul_and_renders_rules() {
    assert!(is_soul_empty_or_template(""));
    assert!(is_soul_empty_or_template("  \n\t "));
    assert!(is_soul_empty_or_template(DEFAULT_SOUL_TEMPLATE));
    assert!(is_soul_empty_or_template(&format!(
        "{DEFAULT_SOUL_TEMPLATE}\n"
    )));
    assert!(is_soul_empty_or_template("## Never\n- 不要自动合并\n"));
    assert!(!is_soul_empty_or_template("你是代码审查助手。\n"));
    assert!(!is_soul_empty_or_template(
        "你是周报助手。\n\n## How I work\n- 从 git log 看\n"
    ));

    let block = first_run_block(Path::new("/tmp/bot"));
    for needle in [
        "首次运行",
        "打招呼并问先从哪件事开始",
        "先做一小件真活",
        "/tmp/bot/SOUL.md",
        "## How I work",
        "## Never",
        "原样保留",
        "告诉用户你存了什么",
    ] {
        assert!(block.contains(needle), "{needle}：{block}");
    }
}

/// 补写判断：有用途但很短、没有 ## How I work 的才算；空的 / 模板归首次运行；有 How I work 或够长的不算。
#[test]
fn a_short_soul_without_how_i_work_needs_filling_in_once() {
    assert!(!soul_needs_how_i_work(""));
    assert!(!soul_needs_how_i_work(DEFAULT_SOUL_TEMPLATE));
    assert!(soul_needs_how_i_work(
        "你是我的个人助手，回答用中文，简洁直接，不寒暄。"
    ));
    // Never 段不算正文
    let never = format!(
        "你是周报助手。\n\n## Never\n- {}\n",
        "不要自动发出".repeat(40)
    );
    assert!(soul_needs_how_i_work(&never));
    assert!(!soul_needs_how_i_work(
        "你是周报助手。\n\n## How I work\n- 从 git log 看\n"
    ));
    assert!(!soul_needs_how_i_work("你是周报助手。\n\n## how i work\n"));
    assert!(!soul_needs_how_i_work(&"你是周报助手，".repeat(30)));

    let block = soul_fill_in_block(Path::new("/tmp/bot"));
    for needle in [
        "只出现这一次",
        "topic: \"soul\"",
        "/tmp/bot/SOUL.md",
        "## How I work",
        "## Never",
        "原样保留",
    ] {
        assert!(block.contains(needle), "{needle}：{block}");
    }
}
