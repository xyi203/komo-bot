//! 只读的 Bot 能跑哪些命令（`docs/confirm.md` §1.1）：名单里的查看命令放行，认不出来的一律不跑。
//!
//! 和 [`super::shell`] 反过来：那边看不进去的放行，这边看不进去的拒绝。命令照样可能往外发 GET，
//! 对方拿 GET 当写用的拦不住。

use super::lexer::{self, Word};

/// 怎么写参数都改不了东西的。
const ANY_ARGS: &[&str] = &[
    "arch",
    "basename",
    "cat",
    "cksum",
    "cmp",
    "column",
    "comm",
    "cut",
    "df",
    "diff",
    "dig",
    "dirname",
    "du",
    "echo",
    "egrep",
    "false",
    "fgrep",
    "fold",
    "free",
    "getent",
    "grep",
    "groups",
    "head",
    "hexdump",
    "host",
    "id",
    "join",
    "jq",
    "locale",
    "ls",
    "lsblk",
    "lscpu",
    "md5sum",
    "netstat",
    "nl",
    "nproc",
    "nslookup",
    "od",
    "paste",
    "pgrep",
    "printenv",
    "ps",
    "pwd",
    "readlink",
    "realpath",
    "seq",
    "sha1sum",
    "sha256sum",
    "shasum",
    "sleep",
    "stat",
    "strings",
    "tac",
    "tail",
    "tr",
    "true",
    "type",
    "uname",
    "uptime",
    "vmstat",
    "w",
    "wc",
    "which",
    "who",
    "whoami",
];
/// 只改 shell 自己、管流程的词。
const SHELL_ONLY: &[&str] = &[
    "cd", "exit", "break", "continue", ":", "done", "fi", "}", "wait",
];
const KEYWORDS: &[&str] = &[
    "if", "then", "else", "elif", "do", "while", "until", "!", "{", "time",
];

/// 整条命令只是查看就放行；`Err` 是不放行的那一段，给模型看。
pub(crate) fn check(command: &str) -> Result<(), String> {
    let script = lexer::script(command);
    if script.writes {
        return Err("把输出写进文件".into());
    }
    if script.unread {
        return Err("heredoc、$'…' 或套得太深的写法".into());
    }
    for words in &script.commands {
        if !reads(words) {
            let text: Vec<&str> = words.iter().map(|word| word.text.as_str()).collect();
            let text: String = text.join(" ").chars().take(120).collect();
            return Err(format!("`{text}`"));
        }
    }
    Ok(())
}

fn reads(mut words: &[Word]) -> bool {
    if words.iter().any(evaluates) {
        return false;
    }
    while let Some(first) = words.first() {
        if !KEYWORDS.contains(&first.text.as_str()) {
            break;
        }
        words = &words[1..];
    }
    // 只给变量赋值。带着赋值跑命令的不放行：`GIT_PAGER=…`、`PATH=…` 能换掉实际跑的程序。
    if words.iter().all(assigns) {
        return true;
    }
    let (first, args) = words.split_first().expect("空的在上一步放行了");
    if first.expands {
        return false;
    }
    let program = match first.text.rsplit_once('/') {
        Some(("/bin" | "/usr/bin" | "/usr/local/bin", name)) => name,
        Some(_) => return false,
        None => first.text.as_str(),
    };
    if ANY_ARGS.contains(&program) || SHELL_ONLY.contains(&program) {
        return true;
    }
    match program {
        "for" => return args.first().is_some_and(|name| is_name(&name.text)),
        "[" | "test" | "printf" => return args.iter().all(|word| word.text != "-v"),
        "xargs" => return xargs(args),
        "timeout" => {
            let known = |word: &Word| !word.expands && word.text.starts_with(char::is_numeric);
            return args.first().is_some_and(known) && nested(&args[1..]);
        }
        "command" if args.first().is_some_and(|word| word.text == "-v") => return true,
        "command" => return nested(args),
        "find" => return find(args),
        _ => {}
    }
    // 往下都要看参数：展开会变出别的参数来，看不准就不放行。
    if args.iter().any(|word| word.expands) {
        return false;
    }
    let args: Vec<&str> = args.iter().map(|word| word.text.as_str()).collect();
    if args == ["--version"] {
        return true;
    }
    match program {
        "set" => args.iter().all(|arg| {
            *arg == "pipefail"
                || arg
                    .strip_prefix('-')
                    .is_some_and(|flags| flags.chars().all(|flag| "euxo".contains(flag)))
        }),
        "env" => args.is_empty(),
        "hostname" => args.iter().all(|arg| matches!(*arg, "-I" | "-f" | "-s")),
        "date" => date(&args),
        "file" => flags(&args).all(|flag| matches!(flag, "-b" | "-i" | "-L" | "--mime-type")),
        "rg" => flags(&args).all(|flag| !flag.starts_with("--pre") && !flag.starts_with("--host")),
        "tree" => flags(&args).all(|flag| flag.starts_with("--") || !flag.contains(['o', 'R'])),
        "sort" => flags(&args).all(|flag| {
            let short = !flag.starts_with("--") && !flag.contains(['o', 'T']);
            short || flag.starts_with("--key=") || matches!(flag, "--reverse" | "--unique")
        }),
        // 第二个文件是写到哪里。
        "uniq" => args.iter().all(|arg| is_short(arg)),
        "sed" => sed(&args),
        "awk" | "gawk" | "mawk" => awk(&args),
        "ip" => args.iter().all(|arg| {
            matches!(
                *arg,
                "a" | "addr" | "address" | "r" | "route" | "l" | "link" | "neigh" | "show"
            ) || matches!(*arg, "-4" | "-6" | "-br" | "-brief" | "-j" | "-json")
        }),
        "git" => git(&args),
        "gh" => gh(&args),
        "curl" => curl(&args),
        "docker" | "podman" | "incus" => container(&args),
        "systemctl" => {
            let mut rest = args.iter();
            let verb = rest.find(|arg| !matches!(**arg, "--user" | "--no-pager" | "--all"));
            verb.is_none_or(|verb| {
                matches!(
                    *verb,
                    "status"
                        | "show"
                        | "cat"
                        | "is-active"
                        | "is-enabled"
                        | "is-failed"
                        | "list-units"
                        | "list-timers"
                        | "list-unit-files"
                )
            })
        }
        "journalctl" => journalctl(&args),
        _ => false,
    }
}

/// 展开时会当成算式或命令再算一遍的写法。
fn evaluates(word: &Word) -> bool {
    word.expands
        && (word.text.contains("$[")
            || word.text.split("${").skip(1).any(|rest| {
                let body = rest.split('}').next().unwrap_or_default();
                body.contains(['[', '@', ':', '!'])
            }))
}

/// 小写的变量名。大写的多半是给程序看的设置（`PATH`、`IFS`、`BASH_ENV`），不让改。
fn is_name(name: &str) -> bool {
    name.starts_with(|ch: char| ch.is_ascii_lowercase() || ch == '_')
        && name
            .chars()
            .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '_')
}

fn assigns(word: &Word) -> bool {
    word.text
        .split_once('=')
        .is_some_and(|(name, _)| is_name(name))
}

fn is_short(arg: &str) -> bool {
    arg.starts_with('-') && !arg.starts_with("--")
}

fn flags<'a>(args: &'a [&'a str]) -> impl Iterator<Item = &'a str> {
    args.iter().copied().filter(|arg| arg.starts_with('-'))
}

fn nested(words: &[Word]) -> bool {
    !words.is_empty() && !assigns(&words[0]) && reads(words)
}

/// 从管道或查找结果来的参数，看不到是什么。
fn unseen() -> Word {
    Word {
        text: "$".into(),
        expands: true,
    }
}

fn xargs(mut args: &[Word]) -> bool {
    while let Some((first, rest)) = args.split_first() {
        args = match first.text.as_str() {
            "-n" | "-I" | "-L" | "-P" | "-d" => rest.get(1..).unwrap_or_default(),
            "-0" | "-r" | "-0r" | "-r0" | "-n1" | "-I{}" => rest,
            _ => break,
        };
    }
    let mut inner = args.to_vec();
    inner.push(unseen());
    nested(&inner)
}

fn find(args: &[Word]) -> bool {
    let mut rest = args;
    while let Some((first, after)) = rest.split_first() {
        rest = after;
        if first.expands {
            return false;
        }
        match first.text.as_str() {
            "-exec" | "-execdir" => {
                let end = after
                    .iter()
                    .position(|word| matches!(word.text.as_str(), ";" | "+"));
                let Some(end) = end else { return false };
                let inner: Vec<Word> = after[..end]
                    .iter()
                    .map(|word| match word.text.contains("{}") {
                        true => unseen(),
                        false => word.clone(),
                    })
                    .collect();
                if !nested(&inner) {
                    return false;
                }
                rest = &after[end + 1..];
            }
            "-delete" | "-ok" | "-okdir" | "-fls" => return false,
            text if text.starts_with("-fprint") => return false,
            _ => {}
        }
    }
    true
}

fn date(args: &[&str]) -> bool {
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        match *arg {
            "-d" | "--date" | "-r" => {
                rest.next();
            }
            "-u" | "-R" => {}
            arg if arg.starts_with('+') || arg.starts_with("-I") => {}
            arg if arg.starts_with("--date=") => {}
            _ => return false,
        }
    }
    true
}

/// 只认打印、删行、退出和替换这几种脚本；`w`、`e` 和认不出来的不放行。
fn sed(args: &[&str]) -> bool {
    let mut scripts = Vec::new();
    let mut rest = args.iter().copied();
    let mut first = None;
    while let Some(arg) = rest.next() {
        if is_short(arg) {
            let letters = &arg[1..];
            let (plain, script) = match letters.strip_suffix('e') {
                Some(plain) => (plain, true),
                None => (letters, false),
            };
            if plain.is_empty() && !script || !plain.chars().all(|ch| "nEru".contains(ch)) {
                return false;
            }
            if script {
                scripts.push(rest.next().unwrap_or_default());
            }
        } else if arg.starts_with("--") {
            return false;
        } else if first.is_none() {
            first = Some(arg);
        }
    }
    if scripts.is_empty() {
        scripts.extend(first);
    }
    !scripts.is_empty() && scripts.iter().all(|script| sed_reads(script).is_some())
}

fn sed_reads(script: &str) -> Option<()> {
    /// 读到分隔符为止。方括号里又出现分隔符的，各家的读法不一样，不认。
    fn section(chars: &mut std::iter::Peekable<std::str::Chars>, end: char) -> Option<()> {
        let mut bracket = false;
        loop {
            match chars.next()? {
                '\n' => return None,
                '\\' => {
                    chars.next()?;
                }
                ch if ch == end => return (!bracket).then_some(()),
                '[' => bracket = true,
                ']' => bracket = false,
                _ => {}
            }
        }
    }
    let mut chars = script.chars().peekable();
    loop {
        while chars
            .next_if(|ch| ch.is_whitespace() || *ch == ';')
            .is_some()
        {}
        if chars.peek().is_none() {
            return Some(());
        }
        loop {
            match *chars.peek()? {
                '/' => {
                    chars.next();
                    section(&mut chars, '/')?;
                }
                ch if ch.is_ascii_digit() || "$,+~! ".contains(ch) => {
                    chars.next();
                }
                _ => break,
            }
        }
        match chars.next()? {
            'p' | 'd' | 'q' | '=' => {}
            's' => {
                let end = chars.next().filter(|ch| "/|#,:@".contains(*ch))?;
                section(&mut chars, end)?;
                section(&mut chars, end)?;
                while chars
                    .next_if(|ch| ch.is_ascii_digit() || "gpI".contains(*ch))
                    .is_some()
                {}
            }
            _ => return None,
        }
        if !matches!(chars.peek(), None | Some(';' | '\n' | ' ')) {
            return None;
        }
    }
}

/// 程序里能写文件、跑命令的写法都不放行，比较用的 `>` 也跟着不行。
fn awk(args: &[&str]) -> bool {
    let mut rest = args.iter().copied();
    while let Some(arg) = rest.next() {
        match arg {
            "-F" | "-v" => {
                rest.next();
            }
            arg if arg.starts_with("-F") => {}
            arg if arg.starts_with('-') => return false,
            program => {
                return !program.contains(['>', '|', '@']) && !program.contains("system");
            }
        }
    }
    false
}

fn git(mut args: &[&str]) -> bool {
    loop {
        args = match args {
            ["-C", _, rest @ ..] | ["--no-pager" | "-P", rest @ ..] => rest,
            _ => break,
        };
    }
    let Some((verb, args)) = args.split_first() else {
        return false;
    };
    // 长参数可以缩写，所以按开头认；`-O` 是 git grep 的「用程序打开」。
    let safe = flags(args).all(|flag| {
        !flag.starts_with("--ou")
            && !flag.starts_with("--ext")
            && !flag.starts_with("--op")
            && !(*verb == "grep" && is_short(flag) && flag.contains('O'))
    });
    let listing = |known: &[&str]| {
        let lists = args.iter().any(|arg| {
            matches!(
                *arg,
                "-l" | "--list" | "--contains" | "--merged" | "--no-merged" | "--points-at"
            )
        });
        args.iter().all(|arg| match arg.starts_with('-') {
            true => {
                known.contains(arg) || arg.starts_with("--sort=") || arg.starts_with("--format=")
            }
            false => lists,
        })
    };
    let lists = ["-l", "--list", "--contains", "--merged", "--no-merged"];
    safe && match *verb {
        "status" | "log" | "show" | "diff" | "blame" | "shortlog" | "describe" | "rev-parse"
        | "rev-list" | "ls-files" | "ls-tree" | "cat-file" | "merge-base" | "grep"
        | "for-each-ref" | "show-ref" | "count-objects" | "diff-tree" | "name-rev" => true,
        "branch" => listing(
            &[
                &lists[..],
                &["-a", "-r", "-v", "-vv", "-av", "-avv", "-rv"],
                &["--all", "--remotes", "--show-current"],
            ]
            .concat(),
        ),
        "tag" => listing(&[&lists[..], &["-n", "--points-at"]].concat()),
        "stash" => matches!(args, ["list" | "show", ..]),
        "worktree" => matches!(args, ["list", ..]),
        "reflog" => matches!(args, [] | ["show", ..]),
        "remote" => matches!(args, [] | ["-v"] | ["show" | "get-url", ..]),
        "config" => matches!(
            args,
            ["--get" | "--get-all" | "--get-regexp" | "--list" | "-l", ..]
        ),
        _ => false,
    }
}

fn gh(args: &[&str]) -> bool {
    match args {
        ["api", rest @ ..] => gh_api(rest),
        ["search", ..] | ["status", ..] => true,
        // 会把登录凭证打出来的不行。
        ["auth", "status"] => true,
        [
            "pr" | "issue" | "run" | "release" | "workflow" | "repo" | "label" | "gist" | "cache",
            "view" | "list" | "checks" | "diff" | "status",
            ..,
        ] => true,
        _ => false,
    }
}

fn gh_api(args: &[&str]) -> bool {
    let graphql = args.first() == Some(&"graphql");
    let (mut method, mut fields) = (None, Vec::new());
    let mut rest = args.iter().copied();
    while let Some(arg) = rest.next() {
        let (name, joined) = match arg.split_once('=') {
            Some((name, value)) if arg.starts_with("--") => (name, Some(value)),
            _ if is_short(arg) && arg.len() > 2 && arg.is_char_boundary(2) => {
                (&arg[..2], Some(arg[2..].trim_start_matches('=')))
            }
            _ => (arg, None),
        };
        match name {
            "--paginate" | "--slurp" | "--include" | "-i" if joined.is_none() => {}
            "-q" | "--jq" | "-t" | "--template" | "-H" | "--header" | "--cache" => {
                if joined.is_none() {
                    rest.next();
                }
            }
            "-X" | "--method" => method = joined.or_else(|| rest.next()),
            "-f" | "-F" | "--field" | "--raw-field" => {
                fields.extend(joined.or_else(|| rest.next()));
            }
            name if name.starts_with('-') => return false,
            _ => {}
        }
    }
    if graphql {
        // `=@文件` 的内容看不到。
        return method.is_none()
            && fields.iter().any(|field| field.starts_with("query="))
            && fields
                .iter()
                .all(|field| !field.contains("=@") && !field.contains("mutation"));
    }
    match method {
        Some(method) => method.eq_ignore_ascii_case("GET"),
        None => fields.is_empty(),
    }
}

fn curl(args: &[&str]) -> bool {
    let (mut get, mut data) = (false, false);
    let mut rest = args.iter().copied();
    while let Some(arg) = rest.next() {
        if let Some(long) = arg.strip_prefix("--") {
            match long {
                "silent" | "show-error" | "location" | "fail" | "fail-with-body" | "insecure"
                | "include" | "head" | "verbose" | "compressed" | "globoff" | "ipv4" | "ipv6" => {}
                "get" => get = true,
                "data-urlencode" | "data" => {
                    data = true;
                    rest.next();
                }
                "max-time" | "connect-timeout" | "retry" | "retry-delay" | "header"
                | "user-agent" | "referer" | "user" => {
                    rest.next();
                }
                "request" if reading(rest.next()) => {}
                "output" if discards(rest.next()) => {}
                "write-out" if shows(rest.next()) => {}
                "url" if web(rest.next().unwrap_or_default()) => {}
                _ => return false,
            }
        } else if is_short(arg) {
            for (at, flag) in arg.char_indices().skip(1) {
                if "sSLfkiIvg46#".contains(flag) {
                    continue;
                }
                if flag == 'G' {
                    get = true;
                    continue;
                }
                let joined = &arg[at + flag.len_utf8()..];
                let value = match joined.is_empty() {
                    true => rest.next(),
                    false => Some(joined),
                };
                match flag {
                    'd' => data = true,
                    'm' | 'H' | 'A' | 'e' | 'u' => {}
                    'X' if reading(value) => {}
                    'o' if discards(value) => {}
                    'w' if shows(value) => {}
                    _ => return false,
                }
                break;
            }
        } else if !web(arg) {
            return false;
        }
    }
    get || !data
}

fn reading(method: Option<&str>) -> bool {
    matches!(method, Some("GET" | "HEAD" | "OPTIONS"))
}

fn discards(file: Option<&str>) -> bool {
    matches!(file, Some("/dev/null" | "-"))
}

/// `-w` 的格式里能用 `%output{文件}` 改写到文件。
fn shows(format: Option<&str>) -> bool {
    format.is_some_and(|format| !format.contains("output{") && !format.starts_with('@'))
}

/// `gopher://`、`smtp://` 这些能往任意端口发东西。
fn web(url: &str) -> bool {
    match url.split_once("://") {
        Some((scheme, _)) => matches!(scheme, "http" | "https"),
        None => true,
    }
}

fn container(args: &[&str]) -> bool {
    match args {
        ["system", "df", ..] | ["compose", "ps" | "logs" | "ls" | "images" | "top", ..] => true,
        [
            "container" | "image" | "network" | "volume" | "config" | "profile" | "storage",
            "ls" | "list" | "inspect" | "logs" | "show" | "history" | "info",
            ..,
        ] => true,
        [
            "ps" | "images" | "logs" | "inspect" | "version" | "info" | "list" | "stats" | "top"
            | "port" | "diff" | "history",
            ..,
        ] => true,
        _ => false,
    }
}

fn journalctl(args: &[&str]) -> bool {
    let mut rest = args.iter().copied();
    while let Some(arg) = rest.next() {
        let name = arg.split('=').next().unwrap_or(arg);
        match name {
            "-u" | "-n" | "-S" | "-U" | "-p" | "-g" | "-o" | "-t" => {
                rest.next();
            }
            "--unit" | "--user-unit" | "--lines" | "--since" | "--until" | "--priority"
            | "--grep" | "--output" | "--identifier" => {
                if name == arg {
                    rest.next();
                }
            }
            "-f" | "-r" | "-b" | "-k" | "-x" | "-e" | "-q" | "-a" | "-xe" | "-xeu"
            | "--no-pager" | "--reverse" | "--boot" | "--user" | "--system" | "--list-boots"
            | "--disk-usage" => {}
            // `-n50`、`-b-1` 这样连着写的。
            name if name.starts_with("-n") || name.starts_with("-b") => {}
            _ => return false,
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::check;

    #[test]
    fn commands_that_only_look_are_allowed() {
        for command in [
            "ls -la ~/code && cat README.md | head -20",
            "cd /srv/app; pwd; git status -sb; git --no-pager log --oneline -5 | cat",
            "git -C ~/code/komo diff --stat HEAD~1 && git show HEAD:src/main.rs",
            "git branch -a; git branch --show-current; git tag --list 'v*' --sort=-v:refname",
            "git remote -v; git stash list; git config --get user.name; git grep -n foo",
            "rg -n 'fn main' src 2>/dev/null | wc -l",
            "grep -rn \"TODO > later\" . 2>&1 | sort -u | uniq -c | sort -rn",
            "find . -name '*.rs' -not -path './target/*' -mtime -1",
            r"find . -name '*.md' -exec grep -l foo {} \;",
            "git ls-files | xargs -n 1 wc -l",
            "sed -n '10,80p' src/main.rs",
            "sed -n '/^fn/,/^}/p;$p' a.rs | sed -e 's/foo/bar/g' -e 's|a|b|'",
            "awk -F: '{print $1, $NF}' /etc/passwd",
            "for f in $(git ls-files); do echo \"$f\"; wc -l < \"$f\"; done",
            "x=$(date +%F); echo \"$x ${x%-*}\"",
            "if [ -f a.txt ]; then cat a.txt; fi",
            "set -euo pipefail; timeout 10 cat log; /usr/bin/stat a",
            "gh pr view 12 --json title; gh pr list; gh issue list --search 'a > b'; gh search prs x",
            "gh api repos/o/r/pulls --paginate --jq '.[].title'; gh api -XGET search/issues -f q=x",
            "gh api graphql -f query='{ viewer { login } }'",
            "curl -sSL https://example.com/a | jq .name",
            "curl -s -o /dev/null -w '%{http_code}' https://example.com",
            "curl -sG http://localhost:9090/api/v1/query --data-urlencode 'query=up'",
            "docker ps -a; docker logs --tail 50 web; docker compose ps; incus list",
            "systemctl --user status komo; systemctl list-timers; journalctl -u komo -n 50 --since=today",
            "python3 --version; command -v cargo; ip -br addr; date -u +%s -d yesterday",
            "ls missing || echo none; cat <(ls) <<< hi",
        ] {
            assert_eq!(check(command), Ok(()), "{command}");
        }
    }

    #[test]
    fn anything_that_changes_or_cannot_be_read_is_refused() {
        for command in [
            "rm a",
            "touch a",
            "mkdir -p a",
            "mv a b",
            "tee a",
            "echo hi > a",
            "echo hi >> a",
            "ls &> a",
            "ls >& a",
            "ls >| a",
            "cat <> a",
            "ls > $x",
            "ls; rm a",
            "ls\nrm a",
            "ls | xargs rm",
            "echo \"$(rm a)\"",
            "echo `rm a`",
            "(rm a)",
            "cat <(rm a)",
            "cat <<E\n$(rm a)\nE",
            r"echo $'\'' ; rm a #'",
            "$x a",
            "./cat a",
            "/tmp/ls",
            "bash -c ls",
            "sh a.sh",
            "python3 -c 1",
            "node a.js",
            "make",
            "cargo test",
            "npm ci",
            "sudo ls",
            "ssh nas ls",
            "eval ls",
            "source a",
            "PATH=/tmp ls",
            "PATH=/tmp",
            "IFS=x",
            "GIT_PAGER=x git log",
            "x=1 ls",
            "for PATH in a; do ls; done",
            "env x=1 ls",
            "ls() { rm a; }; ls",
            "[[ $x -eq 1 ]]",
            "echo $((x))",
            "echo ${x@P}",
            "echo $[x]",
            "printf -v x y",
            "test -v x",
            "kill 1",
            "systemctl restart komo",
            "docker rm web",
            "docker exec web ls",
            "incus exec dev -- ls",
            "incus config set a b",
            "journalctl --vacuum-size=1M",
            "journalctl --rotate",
            "date -s 12:00",
            "hostname x",
            "git commit -m x",
            "git push",
            "git pull",
            "git fetch",
            "git checkout a",
            "git -c a=b log",
            "git branch new",
            "git branch -D a",
            "git tag v1",
            "git stash",
            "git stash drop",
            "git remote add a b",
            "git config user.name x",
            "git log --output=a",
            "git diff --ext-diff",
            "git grep -Ovi x",
            "git log $x",
            "git worktree add a",
            "git reflog expire",
            "gh pr merge 1",
            "gh pr create",
            "gh issue comment 1",
            "gh auth token",
            "gh auth status -t",
            "gh api -X POST a",
            "gh api -XDELETE a",
            "gh api a -f x=y",
            "gh api a --input b",
            "gh api graphql -f query='mutation { x }'",
            "gh api graphql -F query=@a",
            "curl -d x https://a.b",
            "curl -X POST https://a.b",
            "curl -XDELETE https://a.b",
            "curl -O https://a.b/c",
            "curl -o c https://a.b",
            "curl -sT c https://a.b",
            "curl --json x https://a.b",
            "curl -K c",
            "curl gopher://a.b/x",
            "curl -w '%output{a}' https://a.b",
            "wget https://a.b",
            "curl $x",
            "find . -delete",
            "find . $x",
            "find . -exec rm {} +",
            "find . {-delete,-print}",
            "find . -fprint a",
            r"find . -exec sort {} \;",
            "sort -o a b",
            "sort -uo a b",
            "sort --output=a b",
            "uniq a b",
            "tree -o a",
            "sed -i s/a/b/ f",
            "sed -n 'w a' f",
            "sed 's/a/b/w c' f",
            "sed 's/a/b/e' f",
            "sed -n 1e f",
            "sed 's/[/]/w a/' f",
            "sed '1!e' f",
            "sed -f a b",
            "sed --in-place s/a/b/ f",
            "awk '{print > \"a\"}' f",
            "awk 'BEGIN{system(\"rm a\")}'",
            "awk '{print | \"sh\"}' f",
            "awk -f a b",
            "rg --pre x y",
            "file -C",
            "xargs",
            "timeout 5",
            "timeout 5 rm a",
            "command rm a",
        ] {
            assert!(check(command).is_err(), "{command}");
        }
    }

    #[test]
    fn broken_input_does_not_panic() {
        for text in [
            "",
            "'",
            "\"$(",
            "<<",
            ")",
            "}",
            "then",
            "gh api -é",
            "curl -é",
            "sed -é",
            "x=",
            "-",
        ] {
            let _ = check(text);
        }
    }
}
