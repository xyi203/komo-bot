//! 系统提示正文：工作目录、skills 目录的位置、子代理共用的 [`rules`]、主 Agent 的 lean `base`。

use std::path::Path;

use komo_kernel::types::delegate::DelegateSpec;
use komo_kernel::types::ids::{RunId, ToolCallId};

use super::*;

/// 不带 instructions 的整段系统提示：各段用 `"\n\n"` 连起来。
fn build(
    workspace: &Path,
    tools: &[String],
    mcp_servers: &[ToolNamespace],
    invocation: &InvocationContext,
    project_files: &[ProjectFile],
    skills_dirs: &[String],
) -> String {
    sections(
        None,
        workspace,
        tools,
        mcp_servers,
        invocation,
        false,
        project_files,
        skills_dirs,
        Path::new("/home/yi/.komo/agents/assistant"),
        None,
    )
    .into_iter()
    .map(|(_, text)| text)
    .collect::<Vec<_>>()
    .join("\n\n")
}

/// 子代理的提示（带 `rules`）：规则测试都走它，主 Agent 的 lean 提示不带规则。
fn sub(tools: &[&str]) -> String {
    let spec = DelegateSpec::new(
        RunId::from_raw("run-1"),
        ToolCallId::from_raw("call-1"),
        "查一下调用方",
    );
    build(
        Path::new("/tmp/w"),
        &tools
            .iter()
            .map(|tool| tool.to_string())
            .collect::<Vec<_>>(),
        &[],
        &InvocationContext::Delegated(spec),
        &[],
        &[],
    )
}

fn main_prompt(tools: &[&str]) -> String {
    build(
        Path::new("/tmp/w"),
        &tools
            .iter()
            .map(|tool| tool.to_string())
            .collect::<Vec<_>>(),
        &[],
        &InvocationContext::Main,
        &[],
        &[],
    )
}

/// lean `base`（`docs/lean.md` §4.2）不随工具表、MCP 服务器、skills 目录行变——只随工作目录与
/// skills 目录的位置，所以一个 head 内逐字节不变。
#[test]
fn the_lean_base_does_not_depend_on_tools_or_servers() {
    let servers = [namespace("mcp__alpha", Some("说明"), None)];
    let one = build(
        Path::new("/tmp/w"),
        &["read".to_string(), "bash".to_string()],
        &[],
        &InvocationContext::Main,
        &[],
        &[],
    );
    let two = build(
        Path::new("/tmp/w"),
        &["codemode".to_string()],
        &servers,
        &InvocationContext::Main,
        &[],
        &[],
    );
    assert_eq!(one, two);
    assert!(one.contains("/tmp/w"), "{one}");
    assert!(!one.contains("mcp__alpha"), "{one}");
    // 规则跟着子代理走，主 Agent 不带。
    for rule in ["别用 bash 拼 rg", "看文件用 read", "用一次 edit 带多个"] {
        assert!(!one.contains(rule), "{rule}：{one}");
    }
}

/// 验收：lean `base`（带两个 skills 目录）小于 400 token（字节 / 4，与压缩的估价同一把尺子）。
#[test]
fn the_lean_base_stays_under_400_tokens() {
    let base = build(
        Path::new("/home/yi/work/komo"),
        &[],
        &[],
        &InvocationContext::Main,
        &[],
        &["/home/yi/.komo/skills".to_string()],
    );
    let tokens = komo_kernel::compaction::estimate_tokens(&base);
    assert!(tokens < 400, "{tokens} token：{base}");
    // 段快照：命令表与行为约定都在。
    for needle in [
        "工具只有一个：codemode",
        "komo item",
        "komo worker start",
        "komo automation create",
        "komo monitor start",
        "komo memory recall",
        "komo context show / drop / replace",
        "/home/yi/.komo/agents/assistant：SOUL.md 是你的身份",
        "komo memory forget",
        "NO_REPLY",
        "完整内容在给出的路径里",
        "每轮之后 komo 追加一行用量",
        "skills 在 /home/yi/.komo/skills",
    ] {
        assert!(base.contains(needle), "{needle}：{base}");
    }
    assert!(!base.contains("komo bot"), "bot 之间交接是第二版：{base}");
}

/// 没有 skills 目录就不说这一句；有就列出，按优先级。
#[test]
fn the_skills_line_names_the_directories_in_search_order() {
    let none = build(
        Path::new("/tmp/w"),
        &[],
        &[],
        &InvocationContext::Main,
        &[],
        &[],
    );
    assert!(!none.contains("skills 在"), "{none}");
    let two = build(
        Path::new("/tmp/w"),
        &[],
        &[],
        &InvocationContext::Main,
        &[],
        &["/a/skills".to_string(), "/b/skills".to_string()],
    );
    assert!(two.contains("skills 在 /a/skills、/b/skills"), "{two}");
    assert!(!two.contains("Skills（"), "不再列目录行：{two}");
}

/// 「搜代码、列文件用 rg，别用 bash 拼 rg / grep / find / ls」是子代理提示的规则（[`rules`]）；
/// 没挂 `rg` 时不说。
#[test]
fn the_subagent_prompt_tells_the_model_to_search_with_rg() {
    let with_rg = sub(&["rg"]);
    assert!(with_rg.contains("别用 bash 拼 rg / grep"), "{with_rg}");
    assert!(with_rg.contains("list_files=true"), "{with_rg}");
    let without_rg = sub(&["read"]);
    assert!(!without_rg.contains("rg"), "{without_rg}");
}

/// 主 Agent 的 lean 提示教的是 komo 命令，不是旧的 `komo` 工具动作。
#[test]
fn the_main_prompt_teaches_komo_commands_not_tool_actions() {
    let prompt = main_prompt(&["read", "bash", "komo"]);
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
        main_prompt(&["read", "bash", "komo"]),
        "同一份输入逐字相同"
    );
}

/// 子代理只拿任务里写的东西（§4）：不教它 komo 命令。
#[test]
fn the_subagent_prompt_carries_no_komo_commands() {
    let prompt = sub(&["bash", "komo"]);
    assert!(!prompt.contains("komo item"), "{prompt}");
    assert!(!prompt.contains("komo worker"), "{prompt}");
}

/// 挂了 `codemode` 才说"多处读、搜用 codemode 一次做完"（子代理共用 [`rules`]）。
#[test]
fn the_subagent_steers_batched_reads_to_codemode_only_when_it_is_mounted() {
    let with = sub(&["read", "codemode"]);
    assert!(with.contains("用 codemode 写一段脚本一次做完"), "{with}");
    let without = sub(&["read", "rg"]);
    assert!(!without.contains("codemode"), "{without}");
}

/// "看文件用 read 别用 cat"只在 `read` 与 `bash` 都挂着时出现：缺了哪一个这句都是空话。
#[test]
fn the_read_over_cat_rule_needs_both_read_and_shell() {
    let both = sub(&["read", "bash"]);
    assert!(both.contains("看文件用 read"), "{both}");
    for tools in [["read"], ["bash"]] {
        let prompt = sub(&tools);
        assert!(!prompt.contains("看文件用 read"), "{prompt}");
    }
}

/// "先 rg 定位再按行号读"要 read 与 rg 都在；"bash 输出先聚合"只跟着 bash。
#[test]
fn the_output_size_rules_follow_their_tools() {
    assert!(sub(&["read", "rg"]).contains("先用 rg 找到位置"));
    assert!(!sub(&["read"]).contains("先用 rg 找到位置"));
    assert!(sub(&["bash"]).contains("别整份打印"));
    assert!(!sub(&["read", "rg"]).contains("别整份打印"));
}

/// "互不依赖的调用同一轮一起发"跟着 read / rg 走：能同时跑的只有它们。
#[test]
fn the_parallel_calls_rule_needs_read_or_rg() {
    for tools in [["read"], ["rg"]] {
        let prompt = sub(&tools);
        assert!(prompt.contains("放在同一轮一起发"), "{prompt}");
    }
    let without = sub(&["bash"]);
    assert!(!without.contains("放在同一轮一起发"), "{without}");
}

/// "同一个文件改好几处就用一次 edit 带多个 edits[]"只在挂了 `edit` 时出现。
#[test]
fn the_multi_edit_rule_needs_edit() {
    let with = sub(&["edit"]);
    assert!(with.contains("用一次 edit 带多个 edits[]"), "{with}");
    let without = sub(&["read", "write"]);
    assert!(!without.contains("edits[]"), "{without}");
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

    let prompt = build(
        Path::new("/code/repo"),
        &[],
        &[],
        &InvocationContext::Main,
        &files,
        &[],
    );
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

/// 子代理只看得见任务（§4）：给了也不渲染。没有、或者正文全是空白时，主 Agent 的提示里
/// 也一个字都不多。
#[test]
fn project_files_reach_only_the_main_prompt_and_only_when_non_blank() {
    let tools = vec!["read".to_string()];
    let files = [project_file("/w/AGENTS.md", "先读再改。")];
    let spec = DelegateSpec::new(
        RunId::from_raw("run-1"),
        ToolCallId::from_raw("call-1"),
        "查一下调用方",
    );
    let sub = build(
        Path::new("/w"),
        &tools,
        &[],
        &InvocationContext::Delegated(spec),
        &files,
        &[],
    );
    assert!(!sub.contains("先读再改"), "{sub}");
    assert!(!sub.contains("project_instructions"), "{sub}");

    let bare = build(
        Path::new("/w"),
        &tools,
        &[],
        &InvocationContext::Main,
        &[],
        &[],
    );
    let blank = build(
        Path::new("/w"),
        &tools,
        &[],
        &InvocationContext::Main,
        &[project_file("/w/AGENTS.md", " \n\n")],
        &[],
    );
    assert_eq!(blank, bare, "空白的规范文件不留空标题");
    assert!(!bare.contains("项目规范"), "{bare}");
}

fn namespace(name: &str, description: Option<&str>, instructions: Option<&str>) -> ToolNamespace {
    ToolNamespace {
        name: name.into(),
        server: name.trim_start_matches("mcp__").into(),
        description: description.map(str::to_string),
        instructions: instructions.map(str::to_string),
    }
}

/// 只在 codemode 里调的 MCP 服务器每台一行（照 pi 的 `mcp_servers` 段）：配置的说明优先，
/// 没有就是 instructions 的第一行；只有子代理的提示说，主 Agent 的 lean 提示不列；一台都没有就不出这一段。
#[test]
fn codemode_mcp_servers_get_one_line_each() {
    let tools = vec!["read".to_string(), "codemode".to_string()];
    let servers = vec![
        namespace("mcp__zeta", Some("发布与配置"), Some("不该出现")),
        namespace("mcp__alpha", None, Some("先查规范。\n第二行不进提示")),
    ];
    let main = build(
        Path::new("/w"),
        &tools,
        &servers,
        &InvocationContext::Main,
        &[],
        &[],
    );
    // 主 Agent 的 lean 提示不列服务器（会变的事实不进 `base`），模型用 searchTools 找。
    assert!(!main.contains("MCP 服务器"), "{main}");
    assert!(!main.contains("mcp__alpha"), "{main}");

    let spec = DelegateSpec::new(
        RunId::from_raw("run-1"),
        ToolCallId::from_raw("call-1"),
        "查一件事",
    );
    let sub = build(
        Path::new("/w"),
        &tools,
        &servers,
        &InvocationContext::Delegated(spec),
        &[],
        &[],
    );
    assert!(sub.contains("- mcp__zeta：发布与配置"), "{sub}");

    let none = build(
        Path::new("/w"),
        &tools,
        &[],
        &InvocationContext::Main,
        &[],
        &[],
    );
    assert!(!none.contains("MCP 服务器"), "{none}");
}

/// 整段超出预算时先缩短说明，名字都放不下时后面的服务器只计数。
#[test]
fn the_servers_section_stays_within_its_budget() {
    let long = "很长的说明".repeat(200);
    let servers: Vec<ToolNamespace> = (0..400)
        .map(|index| namespace(&format!("mcp__server_{index:03}"), Some(&long), None))
        .collect();
    let block = servers_block(&servers).expect("有服务器");
    assert!(
        block.chars().count() <= MAX_SERVERS_SECTION_CHARS,
        "{}",
        block.chars().count()
    );
    assert!(block.contains("- …还有"), "{block}");

    let few = servers_block(&servers[..2]).expect("有服务器");
    let line = few.lines().nth(1).expect("第一台");
    assert!(line.ends_with('…'), "{line}");
    assert!(
        line.chars().count()
            <= "- mcp__server_000：".chars().count() + MAX_SERVER_DESCRIPTION_CHARS
    );
}
