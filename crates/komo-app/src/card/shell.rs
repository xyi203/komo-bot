//! 哪些命令要先问用户（`docs/confirm.md` §2）。
//!
//! 防的是 Bot 做错事，不是防人故意绕：跑脚本文件、`python -c` 这类看不进去的一律放行。

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};

use super::lexer::{self, Command, Word};

/// 一条命令里要先问的一处。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Risk {
    pub title: String,
    /// 「以后都允许」记下的那条；`None` = 每次都要问。
    pub rule: Option<RuleKey>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RuleKey {
    pub key: String,
    pub label: String,
}

/// 判断时要知道的环境。
pub(crate) struct Place<'a> {
    pub cwd: &'a Path,
    /// 在这些目录里删东西不用问。
    pub roots: Vec<PathBuf>,
    pub home: Option<PathBuf>,
    /// Gateway 自己的端口：本机别的端口随便发，发给它要问。
    pub gateway_port: Option<u16>,
}

pub(crate) fn risks(command: &str, place: &Place) -> Vec<Risk> {
    let mut scan = Scan {
        place,
        cwd: Some(place.cwd.to_path_buf()),
        vars: HashMap::new(),
        found: Vec::new(),
    };
    scan.text(command, 0);
    scan.found
}

struct Scan<'a> {
    place: &'a Place<'a>,
    /// 走到这一段时在哪个目录；`cd` 到说不准的地方就是 `None`。
    cwd: Option<PathBuf>,
    vars: HashMap<String, String>,
    found: Vec<Risk>,
}

const KEYWORDS: [&str; 10] = [
    "if", "then", "else", "elif", "do", "while", "until", "!", "{", "time",
];
/// 只是换个方式跑后面那条命令。
const WRAPPERS: [&str; 10] = [
    "env", "nohup", "command", "exec", "builtin", "nice", "timeout", "stdbuf", "setsid", "xargs",
];
const TEMP_DIRS: [&str; 5] = [
    "/tmp",
    "/private/tmp",
    "/var/tmp",
    "/var/folders",
    "/private/var/folders",
];

impl Scan<'_> {
    fn text(&mut self, text: &str, depth: usize) {
        if depth > 4 {
            return;
        }
        for command in lexer::commands(text) {
            self.command(command, depth);
        }
    }

    fn add(&mut self, title: impl Into<String>, rule: Option<(String, String)>) {
        let risk = Risk {
            title: title.into(),
            rule: rule.map(|(key, label)| RuleKey { key, label }),
        };
        if !self.found.contains(&risk) {
            self.found.push(risk);
        }
    }

    /// 变量换成已知的值；还剩展开的说明说不准，返回 `None`。
    fn resolve(&self, word: &Word) -> Option<String> {
        if !word.expands {
            return Some(word.text.clone());
        }
        let mut text = word.text.clone();
        for (name, value) in &self.vars {
            text = text.replace(&format!("${{{name}}}"), value);
            text = replace_var(&text, name, value);
        }
        (!text.contains('$')).then_some(text)
    }

    fn command(&mut self, mut words: Command, depth: usize) {
        for (name, value) in [
            ("HOME", self.place.home.as_deref()),
            ("PWD", self.cwd.as_deref()),
        ] {
            if let Some(value) = value.and_then(Path::to_str) {
                self.vars.insert(name.into(), value.into());
            }
        }
        let mut wrapped = false;
        let program = loop {
            let Some(first) = words.first() else { return };
            if let Some((name, value)) = assignment(first) {
                let value = Word {
                    text: value.into(),
                    expands: first.expands,
                };
                match self.resolve(&value) {
                    Some(value) => self.vars.insert(name.into(), value),
                    None => self.vars.remove(name),
                };
                words.remove(0);
                continue;
            }
            let name = first.text.rsplit('/').next().unwrap_or("").to_owned();
            if KEYWORDS.contains(&name.as_str()) {
                words.remove(0);
                continue;
            }
            if wrapped && (name.starts_with('-') || is_duration(&name)) {
                words.remove(0);
                continue;
            }
            if WRAPPERS.contains(&name.as_str()) {
                wrapped = true;
                words.remove(0);
                if name == "xargs" {
                    // 参数从管道来，看不到。
                    words.push(Word {
                        text: "$".into(),
                        expands: true,
                    });
                }
                continue;
            }
            break name;
        };
        let args = &words[1..];
        let plain: Vec<&str> = args.iter().map(|word| word.text.as_str()).collect();
        match program.as_str() {
            "cd" => self.cwd = args.first().and_then(|to| self.path(to)),
            "sh" | "bash" | "zsh" | "dash" => {
                if let Some(at) = plain
                    .iter()
                    .position(|word| is_short(word) && word.contains('c'))
                    && let Some(script) = args.get(at + 1)
                {
                    self.text(&script.text, depth + 1);
                } else {
                    self.reinstall(&plain);
                }
            }
            "eval" => self.text(&plain.join(" "), depth + 1),
            "sudo" | "doas" => self.add("用管理员权限执行", None),
            "git" => self.git(args),
            "gh" => self.gh(&plain),
            "npm" | "pnpm" | "yarn" | "cargo" if plain.first() == Some(&"publish") => {
                self.add("发布到公开的包仓库", once(format!("{program} publish")));
            }
            "curl" | "wget" => self.http(&program, args),
            "docker" | "podman" | "incus" | "lxc" => self.container(&program, &plain),
            "systemctl" | "service" | "launchctl" => self.service(&program, &plain),
            "ssh" | "scp" | "sftp" | "rsync" => self.remote(&program, args),
            "rm" | "shred" => {
                let recursive = plain.iter().any(|word| {
                    *word == "--recursive" || is_short(word) && word.contains(['r', 'R'])
                });
                let targets: Vec<&Word> = args
                    .iter()
                    .filter(|word| !word.text.starts_with('-'))
                    .collect();
                self.delete(&targets, recursive);
            }
            "find" => self.find(args, depth),
            "komo" if plain.first() == Some(&"gateway") => {
                if plain.get(1).is_some_and(|verb| *verb != "status") {
                    self.add("停止或重启 Komo", once("komo gateway".into()));
                }
            }
            _ => self.reinstall(&[&[program.as_str()], plain.as_slice()].concat()),
        }
    }

    fn reinstall(&mut self, words: &[&str]) {
        let Some(at) = words.iter().position(|word| !word.starts_with('-')) else {
            return;
        };
        let help = matches!(words[at + 1..], ["--help" | "-h"]);
        if !help
            && matches!(
                words[at].rsplit('/').next(),
                Some("install-local.sh" | "install-and-restart.sh" | "install.sh")
            )
        {
            self.add("安装或更新程序", None);
        }
    }

    fn path(&self, word: &Word) -> Option<PathBuf> {
        let text = self.resolve(word)?;
        let path = match text.strip_prefix('~') {
            Some(rest) if rest.is_empty() || rest.starts_with('/') => {
                self.place.home.clone()?.join(rest.trim_start_matches('/'))
            }
            Some(_) => return None,
            None if text.starts_with('/') => PathBuf::from(text),
            None => self.cwd.as_ref()?.join(text),
        };
        Some(normalize(&path))
    }

    fn delete(&mut self, targets: &[&Word], recursive: bool) {
        for target in targets {
            let inside = match self.path(target) {
                Some(path) => {
                    let inside = |root: &Path| path != root && path.starts_with(root);
                    self.place.roots.iter().any(|root| inside(root))
                        || TEMP_DIRS.iter().any(|root| inside(Path::new(root)))
                }
                None => !recursive,
            };
            if !inside {
                self.add("删除工作目录以外的文件", None);
                return;
            }
        }
    }

    fn find(&mut self, args: &[Word], depth: usize) {
        let paths: Vec<&Word> = args
            .iter()
            .take_while(|word| !word.text.starts_with(['-', '(', '!']))
            .collect();
        let here = Word {
            text: ".".into(),
            expands: false,
        };
        let paths = if paths.is_empty() { vec![&here] } else { paths };
        for (at, word) in args.iter().enumerate() {
            match word.text.as_str() {
                "-delete" => self.delete_under(&paths),
                "-exec" | "-execdir" => {
                    let mut inner: Command = args[at + 1..]
                        .iter()
                        .take_while(|word| !matches!(word.text.as_str(), ";" | "+"))
                        .filter(|word| word.text != "{}")
                        .cloned()
                        .collect();
                    inner.extend(paths.iter().map(|path| (*path).clone()));
                    // `find 目录 -exec rm {}` 删的是目录里面的东西，按目录本身判断会多问一次工作目录。
                    if inner.first().is_some_and(|word| word.text == "rm") {
                        self.delete_under(&paths);
                    } else {
                        self.command(inner, depth);
                    }
                }
                _ => {}
            }
        }
    }

    fn delete_under(&mut self, paths: &[&Word]) {
        let inside: Vec<Word> = paths
            .iter()
            .map(|word| Word {
                text: format!("{}/x", word.text),
                expands: word.expands,
            })
            .collect();
        self.delete(&inside.iter().collect::<Vec<_>>(), true);
    }

    fn git(&mut self, args: &[Word]) {
        let mut dir = self.cwd.clone();
        let mut rest = args;
        while let Some(first) = rest.first() {
            match first.text.as_str() {
                "-C" => {
                    dir = rest.get(1).and_then(|to| self.path(to));
                    rest = rest.get(2..).unwrap_or_default();
                }
                "-c" => rest = rest.get(2..).unwrap_or_default(),
                text if text.starts_with('-') => rest = &rest[1..],
                _ => break,
            }
        }
        let Some((verb, args)) = rest.split_first() else {
            return;
        };
        let has = |names: &[&str]| args.iter().any(|word| names.contains(&word.text.as_str()));
        let here = |what: &str| {
            let dir = dir.as_ref()?.to_str()?;
            Some((
                format!("{what}:{dir}"),
                format!("{what}（{}）", self.short(dir)),
            ))
        };
        match verb.text.as_str() {
            "push" if has(&["--dry-run", "-n"]) => {}
            "push" => {
                let forced = args.iter().any(|word| {
                    let text = word.text.as_str();
                    text.starts_with("--force")
                        || matches!(text, "--delete" | "--mirror" | "--prune")
                        || is_short(text) && text.contains(['f', 'd'])
                        || text.starts_with(['+', ':'])
                });
                if forced {
                    self.add("强制推送或删除远端分支", None);
                } else {
                    let rule = here("git push");
                    self.add("推送代码", rule);
                }
            }
            "reset" if has(&["--hard"]) => {
                let rule = here("git reset --hard");
                self.add("丢弃还没提交的改动", rule);
            }
            _ => {}
        }
    }

    fn short(&self, path: &str) -> String {
        let home = self.place.home.as_deref().and_then(Path::to_str);
        match home.and_then(|home| path.strip_prefix(home)) {
            Some(rest) => format!("~{rest}"),
            None => path.to_owned(),
        }
    }

    fn gh(&mut self, args: &[&str]) {
        match args {
            ["pr", "merge", ..] => self.add("合并 PR", once("gh pr merge".into())),
            ["release", verb, ..] if !matches!(*verb, "list" | "view" | "download") => {
                self.add("发布版本", once(format!("gh release {verb}")));
            }
            ["repo", "delete", ..] => self.add("删除仓库", None),
            ["api", rest @ ..] => {
                let method = rest.iter().enumerate().find_map(|(at, word)| match *word {
                    "-X" | "--method" => rest.get(at + 1).copied(),
                    word => word
                        .strip_prefix("-X")
                        .or_else(|| word.strip_prefix("--method=")),
                });
                let fields = rest.iter().any(|word| {
                    matches!(*word, "-f" | "-F" | "--field" | "--raw-field" | "--input")
                });
                let writes = match method {
                    Some(method) => !method.eq_ignore_ascii_case("GET"),
                    None => fields && rest.first() != Some(&"graphql"),
                };
                if writes {
                    self.add("在 GitHub 上改数据", once("gh api".into()));
                }
            }
            _ => {}
        }
    }

    fn http(&mut self, program: &str, args: &[Word]) {
        let (method, data) = if program == "curl" {
            curl_request(args)
        } else {
            wget_request(args)
        };
        let writes = match method.as_deref() {
            Some(method) => !matches!(
                method.to_ascii_uppercase().as_str(),
                "GET" | "HEAD" | "OPTIONS"
            ),
            None => data,
        };
        if !writes {
            return;
        }
        let mut urls: Vec<Option<(String, Option<u16>)>> = args
            .iter()
            .filter(|word| word.text.contains("://") || word.text.starts_with('$'))
            .map(|word| self.resolve(word).as_deref().and_then(host))
            .collect();
        if urls.is_empty() {
            urls.push(None);
        }
        for url in urls {
            match url {
                Some((host, port))
                    if matches!(
                        host.as_str(),
                        "localhost" | "127.0.0.1" | "[::1]" | "0.0.0.0"
                    ) =>
                {
                    if port.is_some() && port == self.place.gateway_port {
                        self.add("改 Komo 自己的设置", None);
                    }
                }
                Some((host, _)) => self.add(
                    format!("向 {host} 发送数据"),
                    Some((format!("http:{host}"), format!("向 {host} 发送数据"))),
                ),
                None => self.add("向网络发送数据", None),
            }
        }
    }

    fn container(&mut self, program: &str, args: &[&str]) {
        let words: Vec<&str> = args
            .iter()
            .copied()
            .filter(|word| !word.starts_with('-'))
            .collect();
        let read = |verb: &str| {
            matches!(
                verb,
                "ps" | "ls"
                    | "list"
                    | "logs"
                    | "log"
                    | "images"
                    | "inspect"
                    | "show"
                    | "info"
                    | "version"
                    | "stats"
                    | "top"
                    | "port"
                    | "diff"
                    | "history"
                    | "events"
                    | "search"
                    | "config"
                    | "help"
                    | "monitor"
            )
        };
        let (verb, reads) = match words.as_slice() {
            [] => return,
            [
                group @ ("compose" | "container" | "image" | "network" | "volume" | "system"
                | "context" | "config" | "storage" | "profile" | "snapshot" | "file"),
                verb,
                ..,
            ] if program != "docker" || *group != "config" => {
                (format!("{group} {verb}"), read(verb) || *verb == "df")
            }
            [verb, ..] => ((*verb).to_owned(), read(verb)),
        };
        if !reads {
            let what = format!("{program} {verb}");
            self.add("操作容器", once(what));
        }
    }

    fn service(&mut self, program: &str, args: &[&str]) {
        let words: Vec<&str> = args
            .iter()
            .copied()
            .filter(|word| !word.starts_with('-'))
            .collect();
        let verb = match program {
            "service" => words.get(1),
            _ => words.first(),
        };
        let Some(verb) = verb else { return };
        let changes = [
            "start",
            "stop",
            "restart",
            "reload",
            "try-restart",
            "reload-or-restart",
            "kill",
            "enable",
            "disable",
            "mask",
            "unmask",
            "daemon-reload",
            "daemon-reexec",
            "edit",
            "revert",
            "isolate",
            "reboot",
            "poweroff",
            "halt",
            "suspend",
            "kickstart",
            "bootstrap",
            "bootout",
            "load",
            "unload",
            "remove",
        ];
        if changes.contains(verb) {
            let what = format!("{program} {}", words.join(" "));
            self.add("改动系统服务", once(what));
        }
    }

    fn remote(&mut self, program: &str, args: &[Word]) {
        let mut hosts: Vec<Option<String>> = Vec::new();
        let mut rest = args.iter();
        while let Some(word) = rest.next() {
            let text = word.text.as_str();
            if text.starts_with('-') {
                let valued = if program == "rsync" {
                    "e"
                } else {
                    "bcDEeFIiJLlmOopPQRSWw"
                };
                if text.len() == 2 && valued.contains(&text[1..]) {
                    rest.next();
                }
                continue;
            }
            if program == "ssh" || program == "sftp" {
                hosts.push(self.resolve(word));
                break;
            }
            let remote = text
                .split_once(':')
                .is_some_and(|(host, _)| !host.is_empty() && !host.contains('/'));
            if remote {
                hosts.push(
                    self.resolve(word)
                        .map(|text| text.split(':').next().unwrap_or_default().to_owned()),
                );
            }
        }
        for host in hosts {
            match host {
                Some(host) => {
                    let host = host
                        .trim_start_matches("ssh://")
                        .rsplit('@')
                        .next()
                        .unwrap_or_default()
                        .to_owned();
                    self.add(
                        format!("连接到 {host}"),
                        Some((format!("ssh:{host}"), format!("连接到 {host}"))),
                    );
                }
                None => self.add("连接到别的机器", None),
            }
        }
    }
}

fn once(what: String) -> Option<(String, String)> {
    Some((what.clone(), what))
}

fn is_short(word: &str) -> bool {
    word.starts_with('-') && !word.starts_with("--")
}

fn is_duration(word: &str) -> bool {
    word.starts_with(|ch: char| ch.is_ascii_digit())
        && word
            .trim_end_matches(['s', 'm', 'h', 'd'])
            .chars()
            .all(|ch| ch.is_ascii_digit() || ch == '.')
}

fn assignment(word: &Word) -> Option<(&str, &str)> {
    let (name, value) = word.text.split_once('=')?;
    let valid = name.starts_with(|ch: char| ch.is_ascii_alphabetic() || ch == '_')
        && name
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_');
    valid.then_some((name, value))
}

fn replace_var(text: &str, name: &str, value: &str) -> String {
    let needle = format!("${name}");
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find(&needle) {
        let after = &rest[at + needle.len()..];
        let longer = after.starts_with(|ch: char| ch.is_ascii_alphanumeric() || ch == '_');
        out.push_str(&rest[..at]);
        out.push_str(if longer { &needle } else { value });
        rest = after;
    }
    out.push_str(rest);
    out
}

fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            part => out.push(part),
        }
    }
    out
}

fn host(url: &str) -> Option<(String, Option<u16>)> {
    let rest = url.split_once("://")?.1;
    let authority = rest.split(['/', '?', '#']).next()?;
    let authority = authority.rsplit('@').next()?;
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, port)) if !host.is_empty() && port.chars().all(|ch| ch.is_ascii_digit()) => {
            (host, port.parse().ok())
        }
        _ => (authority, None),
    };
    (!host.is_empty()).then(|| (host.to_ascii_lowercase(), port))
}

/// `(方法, 有没有带数据)`。
fn curl_request(args: &[Word]) -> (Option<String>, bool) {
    let (mut method, mut data, mut get) = (None, false, false);
    let mut rest = args.iter();
    while let Some(word) = rest.next() {
        let text = word.text.as_str();
        if let Some(long) = text.strip_prefix("--") {
            let (name, value) = match long.split_once('=') {
                Some((name, value)) => (name, Some(value.to_owned())),
                None => (long, None),
            };
            match name {
                "request" => {
                    method = value.or_else(|| rest.next().map(|word| word.text.clone()));
                }
                "get" => get = true,
                "json" | "upload-file" => data = true,
                name if name.starts_with("data") || name.starts_with("form") => data = true,
                _ => {}
            }
        } else if is_short(text) {
            for (at, flag) in text.char_indices().skip(1) {
                match flag {
                    'G' => get = true,
                    'I' => method = Some("HEAD".into()),
                    'd' | 'F' | 'T' => data = true,
                    _ => {}
                }
                if "XdFTHoubcAemwxKrYyzCEDPQtU".contains(flag) {
                    let value = &text[at + 1..];
                    let value = if value.is_empty() {
                        rest.next().map(|word| word.text.clone())
                    } else {
                        Some(value.to_owned())
                    };
                    if flag == 'X' {
                        method = value;
                    }
                    break;
                }
            }
        }
    }
    (method, data && !get)
}

fn wget_request(args: &[Word]) -> (Option<String>, bool) {
    let method = args
        .iter()
        .find_map(|word| word.text.strip_prefix("--method=").map(str::to_owned));
    let data = args
        .iter()
        .any(|word| word.text.starts_with("--post-") || word.text.starts_with("--body-"));
    (method, data)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(command: &str) -> Vec<(String, Option<String>)> {
        let place = Place {
            cwd: Path::new("/home/me/code/app"),
            roots: vec![
                "/home/me/code/app".into(),
                "/home/me/.komo/artifacts".into(),
            ],
            home: Some("/home/me".into()),
            gateway_port: Some(7777),
        };
        risks(command, &place)
            .into_iter()
            .map(|risk| (risk.title, risk.rule.map(|rule| rule.label)))
            .collect()
    }

    fn asks(command: &str, title: &str, label: Option<&str>) {
        assert_eq!(
            check(command),
            [(title.to_owned(), label.map(str::to_owned))],
            "{command}"
        );
    }

    #[test]
    fn ordinary_work_is_never_asked_about() {
        for command in [
            "ls -la && cat README.md | head",
            "git status; git add -A; git commit -m 'git push later'; git fetch; git reset HEAD~1",
            "git push --dry-run origin main",
            "python -c 'import os; os.remove(\"/etc/x\")' && node build.js && bash scripts/check.sh",
            "cargo test --workspace && pnpm install && npm run build",
            "rm -rf target ./dist \"$PWD/out\" /home/me/code/app/x && rm $f",
            "D=$(mktemp -d); cp a $D; rm -rf \"$D\"; T=/tmp/x && rm -rf ${T}/y",
            "find . -name '*.o' -delete; find . -name '*.o' -exec rm {} \\;",
            "curl -s https://api.example.com/x -H 'X-Method: POST' -o out.json",
            "curl -G -d q=1 https://api.example.com/search",
            "curl -X POST http://localhost:3000/api -d '{}'",
            "docker ps -a; docker logs -f web; docker compose logs web; incus list; incus config show dev",
            "systemctl status komo; systemctl --user list-units; service nginx status",
            "rsync -a src/ dist/; gh pr view 3; gh release list; gh api repos/a/b",
            "echo 'ssh host rm -rf /'",
            "cat > notes.md <<'EOF'\ngit push --force\nsudo rm -rf /\nEOF",
            "komo gateway status",
        ] {
            assert_eq!(check(command), [], "{command}");
        }
    }

    #[test]
    fn pushing_asks_and_can_be_allowed_per_repository() {
        asks(
            "git add . && git commit -m x && git push origin main 2>&1 | tail -3",
            "推送代码",
            Some("git push（~/code/app）"),
        );
        asks(
            "cd ../other && git push",
            "推送代码",
            Some("git push（~/code/other）"),
        );
        asks("git -C /srv/x push", "推送代码", Some("git push（/srv/x）"));
        asks("cd $WHERE && git push", "推送代码", None);
        for command in [
            "git push -f",
            "git push --force-with-lease origin main",
            "git push origin +main",
            "git push origin :old",
            "git push origin --delete old",
        ] {
            asks(command, "强制推送或删除远端分支", None);
        }
        asks(
            "git reset --hard HEAD~1",
            "丢弃还没提交的改动",
            Some("git reset --hard（~/code/app）"),
        );
    }

    #[test]
    fn the_dangerous_part_is_found_wherever_it_hides() {
        for command in [
            "bash -c 'git push'",
            "bash -lc \"cd /home/me/code/app; git push\"",
            "echo $(git push)",
            "if true; then git push; fi",
            "GIT_TRACE=1 timeout 30 nohup /usr/bin/git push",
            "for i in 1 2; do git push; done",
            "eval 'git push'",
        ] {
            asks(command, "推送代码", Some("git push（~/code/app）"));
        }
    }

    #[test]
    fn sudo_and_deleting_elsewhere_can_never_be_allowed_for_good() {
        asks("sudo apt install jq", "用管理员权限执行", None);
        for command in [
            "rm /home/me/.zshrc",
            "rm -rf ~/Documents/x",
            "rm -rf ..",
            "rm -rf .",
            "rm -rf $SOMEWHERE",
            "cd / && rm -rf data",
            "find /home/me -name x -delete",
            "find ~ -name x -exec rm {} +",
            "find ~/other -delete",
            "cd /srv && find -name x -delete",
            "ls | xargs rm -rf",
        ] {
            asks(command, "删除工作目录以外的文件", None);
        }
    }

    #[test]
    fn sending_data_asks_per_host() {
        let label = "向 api.example.com 发送数据";
        for command in [
            "curl -X POST https://api.example.com/x",
            "curl -sSXDELETE https://user@api.example.com:8443/x",
            "curl --json '{}' https://API.example.com",
            "curl -s https://api.example.com/x -d a=1",
            "U=https://api.example.com; curl -X PUT $U/x",
            "wget --post-data=a https://api.example.com/x",
        ] {
            asks(command, label, Some(label));
        }
        asks("curl -X POST \"$URL\"", "向网络发送数据", None);
        asks(
            "curl -X POST http://127.0.0.1:7777/v1/cards/c1",
            "改 Komo 自己的设置",
            None,
        );
    }

    #[test]
    fn machines_services_and_containers_ask() {
        asks(
            "ssh -p 22 me@homelab 'systemctl restart x'",
            "连接到 homelab",
            Some("连接到 homelab"),
        );
        asks(
            "scp a.txt me@homelab:/tmp/",
            "连接到 homelab",
            Some("连接到 homelab"),
        );
        asks(
            "docker compose up -d",
            "操作容器",
            Some("docker compose up"),
        );
        asks("docker restart web", "操作容器", Some("docker restart"));
        asks(
            "systemctl --user restart komo",
            "改动系统服务",
            Some("systemctl restart komo"),
        );
        asks("gh pr merge 3 --squash", "合并 PR", Some("gh pr merge"));
        asks(
            "gh release create v1",
            "发布版本",
            Some("gh release create"),
        );
        asks(
            "gh api -X DELETE repos/a/b",
            "在 GitHub 上改数据",
            Some("gh api"),
        );
        asks("cargo publish", "发布到公开的包仓库", Some("cargo publish"));
        asks(
            "komo gateway restart",
            "停止或重启 Komo",
            Some("komo gateway"),
        );
        asks(
            "./scripts/install-local.sh --web-only",
            "安装或更新程序",
            None,
        );
        asks(
            "bash scripts/install-and-restart.sh",
            "安装或更新程序",
            None,
        );
    }

    #[test]
    fn only_reading_an_install_scripts_help_does_not_ask() {
        for command in [
            "bash scripts/install-local.sh --help",
            "./scripts/install.sh -h",
            "ls ~/.local/bin; scripts/install-and-restart.sh --help | head -40",
        ] {
            assert_eq!(check(command), [], "{command}");
        }
        for command in [
            "./scripts/install-local.sh --web-only --help",
            "bash scripts/install-and-restart.sh --help --rollback x",
            "scripts/install-local.sh --help; scripts/install-local.sh",
            "echo --web-only | xargs scripts/install-local.sh",
        ] {
            asks(command, "安装或更新程序", None);
        }
    }

    #[test]
    fn several_dangerous_parts_are_all_reported() {
        assert_eq!(check("git push && docker restart web && git push").len(), 2);
    }
}
