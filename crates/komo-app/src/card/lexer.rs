//! 把一条 shell 命令拆成一个个简单命令，给 [`super::shell`] 看里面有没有要先问的。
//!
//! 不是完整的 shell 语法：认引号、替换、重定向、heredoc 与连接符，拆不准的地方宁可多拆一段。

use std::iter::Peekable;
use std::str::Chars;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Word {
    pub text: String,
    /// 里面有展开（`$X`、`$(…)`、`{a,b}`），`text` 不是运行时的样子。
    pub expands: bool,
}

pub(super) type Command = Vec<Word>;

/// 嵌套太深的不再往里看。
const MAX_DEPTH: usize = 8;

#[derive(Debug, Default)]
pub(super) struct Script {
    pub commands: Vec<Command>,
    /// 有重定向写到了文件。
    pub writes: bool,
    /// 有没往里看的一段：套得太深、heredoc、`$'…'`。
    pub unread: bool,
}

pub(super) fn commands(text: &str) -> Vec<Command> {
    script(text).commands
}

pub(super) fn script(text: &str) -> Script {
    let mut out = Script::default();
    parse(&mut text.chars().peekable(), false, 0, &mut out);
    out
}

struct Heredoc {
    end: String,
    tabs: bool,
}

#[derive(Default)]
struct Current {
    command: Command,
    word: Word,
    open: bool,
    /// 下一个词是重定向的目标，不是参数。
    redirect: Option<Redirect>,
}

struct Redirect {
    writes: bool,
    /// `>&`、`<&`：目标可以是另一个文件描述符。
    dup: bool,
}

impl Redirect {
    fn changes(&self, target: &Word) -> bool {
        let text = target.text.as_str();
        let descriptor = text == "-" || text.chars().all(|ch| ch.is_ascii_digit());
        self.writes
            && !(self.dup && descriptor)
            && !matches!(text, "/dev/null" | "/dev/stdout" | "/dev/stderr")
    }
}

impl Current {
    fn push(&mut self, ch: char) {
        self.word.text.push(ch);
        self.open = true;
    }

    fn end_word(&mut self, out: &mut Script) {
        if !std::mem::take(&mut self.open) {
            return;
        }
        let word = std::mem::take(&mut self.word);
        match self.redirect.take() {
            Some(redirect) => out.writes |= redirect.changes(&word),
            None => self.command.push(word),
        }
    }

    fn end_command(&mut self, out: &mut Script) {
        self.end_word(out);
        self.redirect = None;
        if !self.command.is_empty() {
            out.commands.push(std::mem::take(&mut self.command));
        }
    }
}

fn parse(chars: &mut Peekable<Chars>, nested: bool, depth: usize, out: &mut Script) {
    let mut now = Current::default();
    let mut heredocs: Vec<Heredoc> = Vec::new();
    let mut parens = 0usize;
    while let Some(ch) = chars.next() {
        match ch {
            '\'' => {
                now.open = true;
                for ch in chars.by_ref() {
                    if ch == '\'' {
                        break;
                    }
                    now.push(ch);
                }
            }
            '"' => {
                now.open = true;
                while let Some(ch) = chars.next() {
                    match ch {
                        '"' => break,
                        '\\' => match chars.next() {
                            Some('\n') | None => {}
                            Some(next) => {
                                if !matches!(next, '"' | '\\' | '$' | '`') {
                                    now.push('\\');
                                }
                                now.push(next);
                            }
                        },
                        '$' => dollar(chars, &mut now, depth, out),
                        '`' => backtick(chars, &mut now, depth, out),
                        _ => now.push(ch),
                    }
                }
            }
            '\\' => match chars.next() {
                Some('\n') | None => {}
                Some(next) => now.push(next),
            },
            '$' => dollar(chars, &mut now, depth, out),
            '`' => backtick(chars, &mut now, depth, out),
            '#' if !now.open => {
                while chars.peek().is_some_and(|ch| *ch != '\n') {
                    chars.next();
                }
            }
            '\n' => {
                now.end_command(out);
                for heredoc in heredocs.drain(..) {
                    skip_heredoc(chars, &heredoc);
                }
            }
            '&' if chars.peek() == Some(&'>') => {
                chars.next();
                now.end_word(out);
                now.redirect = Some(Redirect {
                    writes: true,
                    dup: false,
                });
            }
            ';' | '|' | '&' => now.end_command(out),
            '(' => {
                now.end_command(out);
                parens += 1;
            }
            ')' => {
                now.end_command(out);
                if parens > 0 {
                    parens -= 1;
                } else if nested {
                    return;
                }
            }
            '<' | '>' => {
                // `2>` 里的数字是文件描述符，不是参数。
                if now.word.text.chars().all(|ch| ch.is_ascii_digit()) {
                    now.word = Word::default();
                    now.open = false;
                }
                now.end_word(out);
                let mut redirect = Redirect {
                    writes: ch == '>',
                    dup: false,
                };
                match chars.peek() {
                    Some('(') => {
                        chars.next();
                        nest(chars, true, depth, out);
                        now.word.expands = true;
                        now.push('$');
                        continue;
                    }
                    Some('<') if ch == '<' => {
                        chars.next();
                        if chars.peek() == Some(&'<') {
                            chars.next();
                        } else {
                            out.unread = true;
                            heredocs.push(heredoc(chars));
                            continue;
                        }
                    }
                    Some(next @ ('>' | '&' | '|')) => {
                        redirect.writes |= *next == '>';
                        redirect.dup = *next == '&';
                        chars.next();
                    }
                    _ => {}
                }
                now.redirect = Some(redirect);
            }
            ch if ch.is_whitespace() => now.end_word(out),
            ',' | '.' if now.word.text.contains('{') => {
                now.word.expands |= ch == ',' || now.word.text.ends_with('.');
                now.push(ch);
            }
            ch => now.push(ch),
        }
    }
    now.end_command(out);
}

fn nest(chars: &mut Peekable<Chars>, nested: bool, depth: usize, out: &mut Script) {
    if depth < MAX_DEPTH {
        parse(chars, nested, depth + 1, out);
    } else {
        out.unread = true;
    }
}

/// `$` 后面：命令替换里的命令也要看；`$(mktemp)` 当作临时目录里的路径。
fn dollar(chars: &mut Peekable<Chars>, now: &mut Current, depth: usize, out: &mut Script) {
    if chars.peek() != Some(&'(') {
        out.unread |= chars.peek() == Some(&'\'');
        now.word.expands = true;
        now.push('$');
        return;
    }
    chars.next();
    let from = out.commands.len();
    nest(chars, true, depth, out);
    substituted(now, out.commands.get(from));
}

fn backtick(chars: &mut Peekable<Chars>, now: &mut Current, depth: usize, out: &mut Script) {
    let mut inner = String::new();
    while let Some(ch) = chars.next() {
        match ch {
            '`' => break,
            '\\' => inner.extend(chars.next()),
            _ => inner.push(ch),
        }
    }
    let from = out.commands.len();
    nest(&mut inner.chars().peekable(), false, depth, out);
    substituted(now, out.commands.get(from));
}

fn substituted(now: &mut Current, first: Option<&Command>) {
    let temp = first
        .and_then(|command| command.first())
        .is_some_and(|word| word.text == "mktemp");
    if temp {
        now.word.text.push_str("/tmp/mktemp");
    } else {
        now.word.expands = true;
        now.word.text.push('$');
    }
    now.open = true;
}

fn heredoc(chars: &mut Peekable<Chars>) -> Heredoc {
    let tabs = chars.next_if_eq(&'-').is_some();
    while chars.next_if(|ch| *ch == ' ' || *ch == '\t').is_some() {}
    let mut end = String::new();
    while let Some(ch) = chars.next_if(|ch| !ch.is_whitespace() && !";|&<>()".contains(*ch)) {
        if !matches!(ch, '\'' | '"' | '\\') {
            end.push(ch);
        }
    }
    Heredoc { end, tabs }
}

fn skip_heredoc(chars: &mut Peekable<Chars>, heredoc: &Heredoc) {
    while chars.peek().is_some() {
        let line: String = chars.by_ref().take_while(|ch| *ch != '\n').collect();
        let line = if heredoc.tabs {
            line.trim_start_matches('\t')
        } else {
            &line
        };
        if line == heredoc.end {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn split(text: &str) -> Vec<String> {
        commands(text)
            .iter()
            .map(|command| {
                let words: Vec<_> = command.iter().map(|word| word.text.as_str()).collect();
                words.join("|")
            })
            .collect()
    }

    #[test]
    fn connectors_quotes_and_redirections_split_into_simple_commands() {
        assert_eq!(
            split(
                "cd 'a b' && git push origin main 2>&1 | tail -5 >out.txt; echo \"x;y\" &> /dev/null &"
            ),
            ["cd|a b", "git|push|origin|main", "tail|-5", "echo|x;y"]
        );
    }

    #[test]
    fn commands_inside_substitutions_and_subshells_are_found() {
        assert_eq!(
            split("(echo \"$(git push)\"); x=`rm -r a` y"),
            ["git|push", "echo|$", "rm|-r|a", "x=$|y"]
        );
    }

    #[test]
    fn heredoc_bodies_and_comments_are_not_commands() {
        let text = "git commit -F - <<'EOF'\nfix: git push\nrm -rf /\nEOF\n# git push\nls <<-E\n\tgit push\n\tE\necho done";
        assert_eq!(split(text), ["git|commit|-F|-", "ls", "echo|done"]);
    }

    #[test]
    fn a_temp_dir_is_known_and_other_expansions_are_marked() {
        let found = commands("D=$(mktemp -d) rm $X '$Y'");
        let words = &found[1];
        assert_eq!(words[0].text, "D=/tmp/mktemp");
        assert!(!words[0].expands && words[2].expands && !words[3].expands);
    }

    #[test]
    fn broken_input_does_not_panic() {
        for text in ["'", "\"$(", "`", "<<", "a <<EOF\nb", "$", "\\", ")", "((("] {
            commands(text);
        }
    }
}
