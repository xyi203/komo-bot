//! komo-app 内部的分层检查：顶层模块之间的依赖只能指向更低的层（`docs/crate.md` §3–§4）。
//!
//! 只用 `std::fs` 扫 `src/` 下的 `.rs`，找 `crate::<模块>` 的引用，不依赖编译器，也不引入新依赖：
//!
//! - 跳过注释行、测试文件（`tests.rs`、`*_tests.rs`、`tests/`、`test_support/`、`test_driver.rs`）与文件
//!   末尾的 `#[cfg(test)] mod xxx {`（它从第一处这样的声明起整段不看，所以测试模块要写在文件末尾）。
//! - 装配层（[`ASSEMBLY`]）可以用任何模块；其余模块只许引用层号不大于自己的模块。
//! - 新加的顶层模块必须先在 [`LAYERS`] 或 [`ASSEMBLY`] 里登记，否则 [`every_top_level_module_is_registered`]
//!   失败并提示登记。
//!
//! `crate::App`（含 `AppAssembly` 等 `lib.rs` 里 re-export 的 app 成员，见 [`APP_REEXPORTS`]）就是 `app` 模块，
//! 属于装配层：业务层与叶子引用它一律算违规。下层各子系统要的东西由 `Base` 与各自的结构体（`Chats`、
//! `Workers` …）提供，不再收整个 `App`。

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

/// 分层表：层号越小越靠下。`0` 是叶子（互相之间可以引用，但都不许引用上层）。
const LAYERS: &[(&str, u8)] = &[
    // 0：叶子
    ("base", 0),
    ("llm", 0),
    ("config", 0),
    ("agent", 0),
    ("durable", 0),
    ("telemetry", 0),
    ("bot_files", 0),
    ("owner_time", 0),
    ("item_manager", 0),
    ("builtin_jobs", 0),
    ("read_cache", 0),
    ("events", 0),
    ("notify", 0),
    ("error", 0),
    ("secrets", 0),
    ("vault", 0),
    ("evidence", 0),
    ("idempotency", 0),
    ("attachment", 0),
    // 1..7：业务层，自下而上
    ("chat", 1),
    ("worker", 2),
    ("library", 2),
    ("automation", 3),
    ("memory", 4),
    ("item", 5),
    ("card", 5),
    ("bot", 6),
    ("activity", 7),
];

/// 装配层：可以引用任何模块，也不许被业务层引用（含 `crate::App`）。
const ASSEMBLY: &[&str] = &["app", "boot", "reload", "config_ops", "runtime"];

/// 不参与检查、也不需要登记层号的顶层条目（入口、测试支撑）。
const EXEMPT: &[&str] = &["lib", "layering", "test_driver", "test_support"];

/// `lib.rs` 里 `pub use app::…` re-export 到 crate 根的名字：`crate::App` 实际是 `app` 模块。
const APP_REEXPORTS: &[&str] = &[
    "App",
    "AppAssembly",
    "AUX_DB_FILE",
    "SystemClock",
    "ConfiguredStream",
    "enable_auto_title",
    "protected_paths",
];

fn src_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src")
}

fn layer_of(module: &str) -> Option<u8> {
    LAYERS
        .iter()
        .find(|(name, _)| *name == module)
        .map(|(_, layer)| *layer)
}

fn is_assembly(module: &str) -> bool {
    ASSEMBLY.contains(&module)
}

/// 这个路径（相对 `src/`）是测试文件吗。
fn is_test_file(relative: &str) -> bool {
    let name = relative.rsplit('/').next().unwrap_or(relative);
    name == "tests.rs"
        || name == "test.rs"
        || name.ends_with("_tests.rs")
        || name.ends_with("_test.rs")
        || relative
            .split('/')
            .any(|part| part == "tests" || part == "test_support")
        || relative.starts_with("test_driver")
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let mut entries: Vec<PathBuf> = fs::read_dir(dir)
        .unwrap_or_else(|error| panic!("读不了目录 {}：{error}", dir.display()))
        .map(|entry| entry.expect("目录项").path())
        .collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
}

/// 去掉注释行和行尾注释，以及第一处 `#[cfg(test)] mod xxx {` 之后的全部内容；保留换行，行号不变。
fn production_code(source: &str) -> String {
    let lines: Vec<&str> = source.lines().collect();
    let mut out = String::with_capacity(source.len());
    let mut index = 0;
    let mut in_tests = false;
    while index < lines.len() {
        let line = lines[index];
        let trimmed = line.trim();
        if !in_tests && trimmed == "#[cfg(test)]" {
            let next = lines[index + 1..]
                .iter()
                .map(|line| line.trim())
                .find(|line| !line.is_empty());
            if next.is_some_and(|next| next.starts_with("mod ") && next.ends_with('{')) {
                in_tests = true;
            }
        }
        if in_tests || trimmed.starts_with("//") {
            out.push('\n');
        } else {
            let code = match line.find("//") {
                Some(at) => &line[..at],
                None => line,
            };
            out.push_str(code);
            out.push('\n');
        }
        index += 1;
    }
    out
}

fn ident_at(text: &str) -> &str {
    let end = text
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .unwrap_or(text.len());
    &text[..end]
}

/// `crate::` 后面跟的顶层名字：`crate::chat::x` → `chat`；`crate::{a::b, c}` → `a`、`c`。
fn targets_after(rest: &str) -> Vec<String> {
    if let Some(group) = rest.strip_prefix('{') {
        let mut names = Vec::new();
        let mut depth = 0usize;
        let mut part_start = 0usize;
        let bytes = group.as_bytes();
        for (at, byte) in bytes.iter().enumerate() {
            match byte {
                b'{' => depth += 1,
                b'}' if depth == 0 => {
                    push_part(&group[part_start..at], &mut names);
                    return names;
                }
                b'}' => depth -= 1,
                b',' if depth == 0 => {
                    push_part(&group[part_start..at], &mut names);
                    part_start = at + 1;
                }
                _ => {}
            }
        }
        push_part(&group[part_start..], &mut names);
        names
    } else {
        let name = ident_at(rest);
        if name.is_empty() {
            Vec::new()
        } else {
            vec![name.to_owned()]
        }
    }
}

fn push_part(part: &str, names: &mut Vec<String>) {
    let name = ident_at(part.trim_start());
    if !name.is_empty() && name != "self" {
        names.push(name.to_owned());
    }
}

/// 顶层模块名（`chat/watch.rs` → `chat`，`app.rs` → `app`）。
fn module_of(relative: &str) -> String {
    let first = relative.split('/').next().unwrap_or(relative);
    first.strip_suffix(".rs").unwrap_or(first).to_owned()
}

fn violations_in(relative: &str, source: &str) -> Vec<String> {
    let module = module_of(relative);
    if is_assembly(&module) {
        return Vec::new();
    }
    let Some(own_layer) = layer_of(&module) else {
        return Vec::new();
    };
    let code = production_code(source);
    let mut found = Vec::new();
    let mut from = 0;
    while let Some(at) = code[from..].find("crate::") {
        let start = from + at;
        let rest = &code[start + "crate::".len()..];
        // `komo_crate::x`、`my_crate::x` 这类前面还连着标识符的不算。
        let glued = code[..start]
            .chars()
            .next_back()
            .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
        from = start + "crate::".len();
        if glued {
            continue;
        }
        let line = code[..start].matches('\n').count() + 1;
        for name in targets_after(rest) {
            let target = if APP_REEXPORTS.contains(&name.as_str()) {
                "app".to_owned()
            } else {
                name
            };
            if target == module {
                continue;
            }
            let upward = if is_assembly(&target) {
                true
            } else {
                match layer_of(&target) {
                    Some(layer) => layer > own_layer,
                    // 未登记的名字由 `every_top_level_module_is_registered` 报，这里不重复。
                    None => false,
                }
            };
            if upward {
                found.push(format!(
                    "src/{relative}:{line}：`{module}`（第 {own_layer} 层）引用了更高层的 `{target}`"
                ));
            }
        }
    }
    found
}

#[test]
fn every_top_level_module_is_registered() {
    let mut unregistered = BTreeSet::new();
    let mut entries: Vec<PathBuf> = fs::read_dir(src_dir())
        .expect("读 src 目录")
        .map(|entry| entry.expect("目录项").path())
        .collect();
    entries.sort();
    for path in entries {
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("");
        let module = if path.is_dir() {
            name.to_owned()
        } else if let Some(stem) = name.strip_suffix(".rs") {
            stem.to_owned()
        } else {
            continue;
        };
        if EXEMPT.contains(&module.as_str()) || is_assembly(&module) || layer_of(&module).is_some()
        {
            continue;
        }
        unregistered.insert(module);
    }
    assert!(
        unregistered.is_empty(),
        "这些顶层模块还没有登记层号，请在 src/layering.rs 的 LAYERS（业务层 / 叶子）或 ASSEMBLY（装配层）里加上：{unregistered:?}"
    );
}

#[test]
fn modules_only_depend_on_lower_layers() {
    let root = src_dir();
    let mut files = Vec::new();
    rust_files(&root, &mut files);
    let mut violations = Vec::new();
    for path in files {
        let relative = path
            .strip_prefix(&root)
            .expect("在 src 下")
            .to_string_lossy()
            .replace('\\', "/");
        if is_test_file(&relative) || EXEMPT.contains(&module_of(&relative).as_str()) {
            continue;
        }
        let source = fs::read_to_string(&path)
            .unwrap_or_else(|error| panic!("读不了 {}：{error}", path.display()));
        violations.extend(violations_in(&relative, &source));
    }
    assert!(
        violations.is_empty(),
        "komo-app 的模块依赖违反了分层（表在 src/layering.rs）：\n{}",
        violations.join("\n")
    );
}

#[test]
fn the_scanner_sees_grouped_and_nested_references() {
    assert_eq!(targets_after("chat::watch::ensure"), ["chat"]);
    assert_eq!(
        targets_after("{chat::{A, B}, error::X, self}"),
        ["chat", "error"]
    );
    let code = "use crate::{bot::x, item::y};\n// crate::activity::z\nlet _ = crate::memory::w;\n";
    let found = violations_in("chat/example.rs", code);
    assert_eq!(found.len(), 3, "{found:?}");
    assert!(found[0].contains(":1：") && found[0].contains("`bot`"));
    assert!(found[2].contains(":3：") && found[2].contains("`memory`"));
    // 测试模块与同层 / 下层引用不报
    let ok = "use crate::error::X;\n#[cfg(test)]\nmod tests {\n    use crate::bot::Y;\n}\n";
    assert!(violations_in("chat/example.rs", ok).is_empty());
    // 下层引用 `App`（含 re-export 的名字）就是违规；装配层自己不受限
    let app = "fn f(app: &crate::App) {}\nuse crate::AppAssembly;\n";
    let found = violations_in("worker/example.rs", app);
    assert_eq!(found.len(), 2, "{found:?}");
    assert!(found[0].contains("`app`"));
    assert!(violations_in("boot.rs", app).is_empty());
}
