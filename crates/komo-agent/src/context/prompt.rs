//! 系统提示正文的一处装配（`docs/agent.md` §10、§11）：主 Agent 与子代理共用一套 section，
//! 不再各写一份——重复的那几句（工作目录、工具名、`RULES`）漂了，模型真正照着做的那一条
//! 就是漂掉的那一条。
//!
//! 这里只管**正文本身**；`instructions`（最前）由 [`sections`] 一并按段交回，
//! [`super::system_sections`] 是对外入口。记忆不在系统提示里，也不自动注入（模型自己 `memory.recall`，
//! `docs/lean.md` §5.5）；每个 Run 只有一条目标块追加在输入之后（正文见 [`super::memory`]）。

use std::path::Path;

use komo_kernel::types::agent::ProjectFile;
use komo_kernel::types::delegate::{DelegateContract, DelegateSpec};
use komo_kernel::types::tool::ToolNamespace;

use super::InvocationContext;

/// 提示里每条 Run 都说的那几句行为约束。
///
/// **一处定义**：主对话与子代理两份提示各抄一份就会漂，而漂掉的那一条恰恰是模型真正照
/// 着做的那一条。
///
/// 学 pi（`system-prompt.ts`）：**规则跟着工具走**——没挂 `rg` 就不说"用 rg"，说了也
/// 用不上。工具名本身不再列：API 的 tool schema 里已经有一份。
fn rules(tools: &[String]) -> String {
    let has = |name: &str| tools.iter().any(|tool| tool == name);
    let mut lines = Vec::new();
    if has(RG_TOOL) {
        lines.push("- 找代码、文字和列文件用 rg（列文件设 list_files=true），别用 bash 拼 rg / grep / find / ls。");
    }
    // 2026-10 的统计：364 次 shell 里 126 次是 cat / head / ls 这类纯只读命令。
    // 2026-10-28：只说"别做"时三天里仍有 16 次 `sed -n 'a,bp'` 读行范围——补上换成什么、为什么。
    if has(READ_TOOL) && has(BASH_TOOL) {
        lines.push(
            "- 看文件用 read，别用 bash 跑 cat / head / tail / sed：要几行就给 start_line/line_count，\
             read 会写明未读范围，还能和别的读同一轮并行。",
        );
    }
    // 2026-10-28 的统计：101 次重复 read 里 55 次读的范围前面已经读过、文件也没改；
    // 不带 line_count 的整文件 read 单条 30–45 KB。
    if has(READ_TOOL) && has(RG_TOOL) {
        lines.push(
            "- 几百行以上的文件先用 rg 找到位置，再按行号读那一段；前面读过、后来只剩首尾摘录的内容，\
             也只按行号读回要的那段，别整份重读。",
        );
    }
    // 2026-10-28：查日志时 4 次 bash 把 38–51 KB 的原始日志整份打印出来。
    if has(BASH_TOOL) {
        lines.push(
            "- bash 的输出先在命令或脚本里聚合、过滤（计数、去重、只留命中行），\
             原始数据写进文件再按需查，别整份打印。",
        );
    }
    // 2026-10-15 的统计：Opus 88% 的回合只发一个调用，执行器早就能让同一轮的读同时跑。
    // 照 Claude Code：互不依赖的调用同一轮一起发。
    if has(READ_TOOL) || has(RG_TOOL) {
        lines.push(
            "- 互不依赖的调用（读几个文件、搜几个词）放在同一轮一起发，读和搜会同时执行；\
             只有后一个要用前一个的结果时才分轮。",
        );
    }
    // 2026-10-09 的统计：codemode 挂上了也几乎没人用，模型一轮一轮地 read → rg → read。
    // 多处读改由并行调用承担，codemode 留给要在脚本里筛、拼输出的情形。
    if has(CODEMODE_TOOL) {
        lines.push(
            "- 只想从大段输出里挑几行、或要把好几处的结果合起来处理时，\
             用 codemode 写一段脚本一次做完。",
        );
    }
    // 2026-10-15 的统计：edit 一次只改一处，约四分之一的改动被模型改用 bash 跑 python
    // 批量替换，绕过了版本核对。2026-10-21 起 edit 一次能改多处（`edits[]`，照 pi），
    // 每处都对原文件匹配，一次绑一个版本，不再连发。
    if has(EDIT_TOOL) {
        lines.push(
            "- 同一个文件要改好几处，用一次 edit 带多个 edits[]：每一处都对原文件匹配、\
             互不重叠，挨得近的改动合成一处；别连发几个 edit，也别用 bash 跑脚本替换。",
        );
    }
    lines.push("- 调用被拒绝就当作结果，不要换个工具绕过。");
    lines.push("- 如实报告做了什么、证据是什么；没有证据就说没有。");
    lines.join("\n")
}

const RG_TOOL: &str = "rg";
const READ_TOOL: &str = "read";
const CODEMODE_TOOL: &str = "codemode";
const EDIT_TOOL: &str = "edit";

/// 系统段的 key（新存储的 `komo.system` entry 按名字补丁，`docs/storage-durable-d5.md` §6）。
pub const SECTION_INSTRUCTIONS: &str = "instructions";
pub const SECTION_BASE: &str = "base";
pub const SECTION_PROJECT: &str = "project";
pub const SECTION_MEMORY_FILE: &str = "memory_file";
pub const SECTION_SKILLS: &str = "skills";

/// 按段交回 `(key, 正文)`：`instructions`（最前，已 trim）→ `base`（主 Agent 是 [`lean_base`]，
/// 与会话内的任何事实变化无关；子代理是它那份提示）→ `project`（项目规范）→ `memory_file`
/// （`MEMORY.md` 的正文，`docs/lean.md` §7.9）。空的段不出现。
/// **用 `\n\n` 连起来就是完整的系统提示**。
///
/// 没有 `skills` 段：skills 只在 `base` 里留一句目录位置（`skills_dirs`），模型自己 `ls`、`cat`。
/// [`SECTION_SKILLS`] 只留给升级前钉着它的会话（网关按已展示的原样沿用，下一个 head 才消失）。
#[allow(clippy::too_many_arguments)]
pub(crate) fn sections(
    instructions: Option<&str>,
    workspace: &Path,
    tools: &[String],
    mcp_servers: &[ToolNamespace],
    invocation: &InvocationContext,
    background_task: bool,
    project_files: &[ProjectFile],
    skills_dirs: &[String],
    bot_dir: &Path,
    memory_file: Option<&str>,
) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let mut push = |key: &str, text: String| {
        if !text.is_empty() {
            out.push((key.to_owned(), text));
        }
    };
    if let Some(text) = instructions.map(str::trim) {
        push(SECTION_INSTRUCTIONS, text.to_owned());
    }
    match invocation {
        InvocationContext::Main => {
            push(
                SECTION_BASE,
                lean_base(workspace, bot_dir, skills_dirs, background_task),
            );
            if let Some(block) = project_block(project_files) {
                push(SECTION_PROJECT, block);
            }
            if let Some(block) = memory_block(bot_dir, memory_file) {
                push(SECTION_MEMORY_FILE, block);
            }
        }
        InvocationContext::Delegated(spec) => {
            let mut rules = rules(tools);
            if let Some(block) = servers_block(mcp_servers) {
                rules.push_str("\n\n");
                rules.push_str(&block);
            }
            push(SECTION_BASE, subagent_prompt(workspace, &rules, spec));
        }
    }
    out
}

/// 服务器段里一台服务器的说明最多这么多字（pi 的 `MAX_SERVER_DESCRIPTION_CHARS`）。
const MAX_SERVER_DESCRIPTION_CHARS: usize = 250;

/// 整段的字数上限（pi 的 `MAX_SERVERS_SECTION_CHARS`）：说明先缩短；只列名字都放不下时，
/// 后面的服务器不列，最后一行说还有几台。
const MAX_SERVERS_SECTION_CHARS: usize = 4096;

const SERVERS_INTRO: &str = "MCP 服务器（工具没有声明给你，在 codemode 脚本里调用；用 searchTools / \
                             describeTool / describeNamespace 找工具、看参数与服务器的说明）：";

/// 只在 codemode 里调的工具所属的服务器，每台一行（照 pi 的 `renderServersSection`）。
/// 一台都没有就不出这一段。
fn servers_block(servers: &[ToolNamespace]) -> Option<String> {
    if servers.is_empty() {
        return None;
    }
    let mut listed: Vec<&ToolNamespace> = servers.iter().collect();
    listed.sort_by(|a, b| a.name.cmp(&b.name));
    let heads: Vec<String> = listed
        .iter()
        .map(|server| format!("- {}", server.name))
        .collect();
    let omitted = |count: usize| -> Vec<String> {
        match count {
            0 => Vec::new(),
            n => vec![format!("- …还有 {n} 台，用 searchTools() 找它们的工具")],
        }
    };
    let size = |kept: usize| -> usize {
        std::iter::once(SERVERS_INTRO.to_string())
            .chain(heads[..kept].iter().cloned())
            .chain(omitted(listed.len() - kept))
            .collect::<Vec<_>>()
            .join("\n")
            .chars()
            .count()
    };
    let mut kept = listed.len();
    while kept > 0 && size(kept) > MAX_SERVERS_SECTION_CHARS {
        kept -= 1;
    }
    // 每条说明前还有一个「：」。
    let per_server = match kept {
        0 => 0,
        _ => MAX_SERVER_DESCRIPTION_CHARS
            .min((MAX_SERVERS_SECTION_CHARS.saturating_sub(size(kept)) / kept).saturating_sub(1)),
    };
    let mut lines = vec![SERVERS_INTRO.to_string()];
    for (server, head) in listed.iter().zip(&heads).take(kept) {
        let summary = truncate(&server.summary(), per_server);
        lines.push(match summary.is_empty() {
            true => head.clone(),
            false => format!("{head}：{summary}"),
        });
    }
    lines.extend(omitted(listed.len() - kept));
    Some(lines.join("\n"))
}

/// 截到 `max` 个字，截了就以「…」结尾。
fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    if max <= 1 {
        return String::new();
    }
    let head: String = text.chars().take(max - 1).collect();
    format!("{}…", head.trim_end())
}

/// 主 Agent 的 `base`：一段短的环境描述（`docs/lean.md` §4.2）。**不含任何会变的事实**——不列
/// MCP 服务器、不列 skills、不列工具名——所以一个 head 内逐字节不变，提示缓存不会因为它被打掉；
/// `{cwd}` 与 skills 目录在这个 head 开始时定下。规则不写在这里，写在命令的校验和报错里。
fn lean_base(
    workspace: &Path,
    bot_dir: &Path,
    skills_dirs: &[String],
    background_task: bool,
) -> String {
    let mut prompt = format!(
        "你是 komo，跑在用户自己机器上的常驻助手。工作目录 {}。\n\
         工具只有一个：codemode，写 TS 脚本，description 写一句人话。\
         $`命令` 跑 shell，read/edit 读写文件（read 能看图），tools.* 调外部服务（用 searchTools 找）。\n\
         脚本默认 120 秒超时（timeout_s 可调，有上限）；更久的用 komo monitor start --on-exit，\
         跑完叫醒你。\n\
         komo 自己的状态和能力都是命令，`komo --help` 列出全部。常用：\n  \
         komo item …      你答应要做的事：状态、完成标准、向主人提问\n  \
         komo worker start  派一个看不到这段对话的后台 worker，派完这一轮可以结束\n  \
         komo automation create   到点或定时叫醒你（--after|--at 一次，--every|--cron 重复）\n  \
         komo monitor start       盯一个命令的输出，有输出或退出时叫醒你\n  \
         komo memory recall / retain   长期记忆（觉得以前聊过时先查）\n  \
         komo context show / drop / replace   看和精简自己的上下文（meter 显示占用）\n\
         被叫醒时开头会写明原因；不值得转告就只回 NO_REPLY。命令被拒时，报错会说下一步。\n\
         工具输出太长时中间会被截掉，完整内容在给出的路径里，需要就用 sed/rg 读。\n\
         每轮之后 komo 追加一行用量。\n",
        workspace.display(),
    );
    let bot_dir = bot_dir.display();
    prompt.push_str(&format!(
        "{bot_dir}：SOUL.md 是你的身份，MEMORY.md 是主人的长期规则（见 MEMORY 段）；\
         新增直接写进去，删改用 komo memory forget。\n"
    ));
    if !skills_dirs.is_empty() {
        prompt.push_str(&format!(
            "skills 在 {}，用到时自己 ls、cat。\n",
            skills_dirs.join("、")
        ));
    }
    prompt.push_str("做完了就直接回复，不再调工具。");
    if background_task {
        prompt.push_str("\n\n");
        prompt.push_str(TASK_MODE_BLOCK);
    }
    prompt
}

/// `MEMORY.md` 那一段：文件正文原样，开头一句说明它是这个 head 开始时的样子。空白正文不出现。
fn memory_block(bot_dir: &Path, content: Option<&str>) -> Option<String> {
    let content = content.map(str::trim).filter(|text| !text.is_empty())?;
    Some(format!(
        "MEMORY（{}/MEMORY.md，本会话开始时的内容，之后改过的以文件为准）：\n{content}",
        bot_dir.display()
    ))
}

/// 任务会话（`worker` / `task` 派出的 fresh 任务）追加的一句：中途没人能回答。
///
/// 压缩自原来那一大段（2026-10-28 的实际会话：同一天四个任务里三个第一轮就问了一句话把事停在
/// 一半交回）。`report.rs` 按末行的「状态：完成」「状态：受阻：原因」决定交回的标题和是否续跑，
/// 这两种写法必须留在这里（写法以 kernel 的常量为准）。fork 任务的系统提示是父那份，同样的话写在
/// 输入开头的 `FORK_NOTICE` 里。
pub const TASK_MODE_BLOCK: &str = "你是后台 worker，没人能回答你；需要主人决定的事用 komo item ask <事项ID> --question … --option …，\
                                   答复会唤醒你，问完这一轮就可以结束；\
                                   最后一行写「状态：完成」或「状态：受阻：原因」（带结果契约时只给 JSON，\
                                   不写这一行）。";

/// 能跑命令的那个工具：子代理提示的规则按它挑。
const BASH_TOOL: &str = "bash";

/// 项目规范（`AGENTS.md` / `CLAUDE.md`）那一块：开头一句说清顺序与冲突怎么办，每份文件
/// 原样包在 `<project_instructions path="…">` 里（标签照 pi，`system-prompt.ts`）。
/// 正文全是空白的那份不出现；一份都不剩就整块不出现（不留空标题）。
pub(crate) fn project_block(files: &[ProjectFile]) -> Option<String> {
    let rendered: Vec<String> = files
        .iter()
        .filter(|file| !file.content.trim().is_empty())
        .map(|file| {
            format!(
                "<project_instructions path=\"{}\">\n{}\n</project_instructions>",
                file.path,
                file.content.trim_end()
            )
        })
        .collect();
    if rendered.is_empty() {
        return None;
    }
    let mut block = String::from(
        "项目规范（从工作目录往上找到的 AGENTS.md / CLAUDE.md，外层在前；冲突时以靠后的为准）：",
    );
    for file in rendered {
        block.push_str("\n\n");
        block.push_str(&file);
    }
    Some(block)
}

/// [`project_update_block`] 的开头一句；网关凭它在上下文里认出最近补过的那一块。
pub const PROJECT_UPDATE_HEAD: &str =
    "（项目规范在本会话中改过。系统提示里的是早先的版本，下面是现在的；冲突时以这里为准。）";

/// 会话里规范改过之后补在任务后面的那一块：系统提示里那份是本会话早先的版本，冲突时以
/// 这里为准。一份都不剩就明说删掉了，不然模型会一直照着系统提示里的旧规范做。
pub(crate) fn project_update_block(files: &[ProjectFile]) -> String {
    let head = PROJECT_UPDATE_HEAD;
    match project_block(files) {
        Some(block) => format!("{head}\n\n{block}"),
        None => format!("{head}\n\n项目规范文件现在都不在了，系统提示里那份不再适用。"),
    }
}

/// 子代理的系统提示（§4）。
///
/// **它不共享父那份正文**：子代理拿不到父的对话历史、记忆与 Skills，只拿得到这一条任务。
/// 所以提示必须自己把三件事说清：这是被派出来的、干完要交什么、以及"任务里没写的东西
/// 就是没给你"——最后这句不是客套，它把"自包含"从一句设计口号变成对子代理可执行的要求。
fn subagent_prompt(workspace: &Path, rules: &str, spec: &DelegateSpec) -> String {
    let mut prompt = format!(
        "你是 komo 派出的子代理，只做下面这件事。你看不到主对话、记忆和 Skills：\
         任务里没写的就是没给，缺什么用工具查，查不到如实说。\n\
         任务：{}\n\
         工作目录：{}\n\
         {rules}",
        spec.task,
        workspace.display(),
    );
    prompt.push_str("\n\n");
    prompt.push_str(FINAL_REPLY);
    match &spec.contract {
        Some(contract) => {
            prompt.push_str(
                "\n一个满足下面 schema 的 JSON 对象（父侧用同一份校验，不合规会退回）：\n",
            );
            prompt.push_str(&contract_schema(contract));
        }
        None => prompt.push_str("\n一段能独立读懂的结论（父侧只拿走这段文本）。"),
    }
    prompt
}

/// 结果契约的开头一句：子代理的系统提示与 `task` 的契约段共用。
const FINAL_REPLY: &str = "最后一条回复只放结果，不调工具、不寒暄：";

fn contract_schema(contract: &DelegateContract) -> String {
    serde_json::to_string_pretty(&contract.schema).unwrap_or_else(|_| "{}".into())
}

/// `task` 带契约时补在任务后面的那一段（`docs/komo_bot.md` §4）：与子代理的 Result Contract
/// 同一套说法，但交回不退回——复验结论随结果一起交回派它的会话。
pub(crate) fn task_contract_block(contract: &DelegateContract) -> String {
    format!(
        "（结果契约）{FINAL_REPLY}\n一个满足下面 schema 的 JSON 对象（交回之前用同一份校验复验，\
         复验结论随结果一起交回）：\n{}",
        contract_schema(contract)
    )
}

#[cfg(test)]
mod tests;
