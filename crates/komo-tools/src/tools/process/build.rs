//! 只识别命令位置上直接写出的构建，不执行 shell 展开。
const SEPARATORS: [char; 6] = [';', '|', '&', '\n', '(', ')'];

pub fn direct_build(script: &str) -> bool {
    let script = script.trim();
    !script.contains(SEPARATORS) && build_step(script)
}

fn build_step(step: &str) -> bool {
    let mut words = step
        .split_ascii_whitespace()
        .skip_while(|word| matches!(*word, "env" | "exec" | "time") || word.contains('='));
    let Some(program) = words.next() else {
        return false;
    };
    let program = program
        .trim_matches(['\'', '"'])
        .rsplit('/')
        .next()
        .unwrap_or_default();
    match program {
        "cargo" => matches!(
            words.find(|arg| !arg.starts_with(['+', '-'])),
            Some(
                "build"
                    | "b"
                    | "check"
                    | "c"
                    | "test"
                    | "t"
                    | "clippy"
                    | "bench"
                    | "nextest"
                    | "rustc"
                    | "install"
            )
        ),
        "pnpm" | "npm" | "bun" | "yarn" => match words.next() {
            Some("build") => true,
            Some("run") => words.next() == Some("build"),
            _ => false,
        },
        _ => false,
    }
}

pub(super) fn includes_build(script: &str) -> bool {
    let mut quote = None;
    let mut escaped = false;
    script
        .split(|ch| {
            if escaped {
                escaped = false;
            } else if ch == '\\' && quote != Some('\'') {
                escaped = true;
            } else if quote == Some(ch) {
                quote = None;
            } else if quote.is_none() {
                if matches!(ch, '\'' | '"') {
                    quote = Some(ch);
                } else {
                    return SEPARATORS.contains(&ch);
                }
            }
            false
        })
        .any(build_step)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_direct_builds_default_to_exit_delivery() {
        for command in [
            "cargo +stable test --workspace",
            "RUSTFLAGS=x /bin/cargo check",
            "pnpm build",
            "npm run build",
        ] {
            assert!(direct_build(command), "{command}");
            assert!(includes_build(command), "{command}");
        }
        for command in [
            "cd repo && cargo build",
            "cargo test | tail",
            "set -e\nbun run build",
        ] {
            assert!(includes_build(command), "{command}");
            assert!(!direct_build(command), "{command}");
        }
        for command in [
            "git status",
            "cargo fmt",
            "gh run watch",
            "echo 'a; cargo build'",
            "komo monitor start --title test -- cargo test",
            "rg 'cargo test'",
        ] {
            assert!(!includes_build(command), "{command}");
            assert!(!direct_build(command), "{command}");
        }
    }
}
