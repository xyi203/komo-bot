//! 邮件 HTML 到纯文本，以及"改成纯文本会不会丢东西"。

/// Outlook 与 Gmail 镜像都会丢的结构。
pub(crate) const STRUCTURE: &[&str] = &["img", "table", "ul", "ol", "li"];
/// 字体样式：Outlook 把纯文本转成 HTML 时自己就会加，只对 Gmail 算数。
pub(crate) const STYLING: &[&str] = &[
    "b",
    "strong",
    "i",
    "em",
    "u",
    "s",
    "strike",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "blockquote",
    "pre",
    "code",
    "font",
    "hr",
];

const BLOCKS: &[&str] = &[
    "p",
    "div",
    "li",
    "tr",
    "ul",
    "ol",
    "table",
    "blockquote",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
];

enum Token<'a> {
    Text(&'a str),
    /// 小写标签名、是否结束标签、整个标签原文。
    Tag(String, bool, &'a str),
}

fn tokens(mut html: &str) -> Vec<Token<'_>> {
    let mut out = Vec::new();
    while !html.is_empty() {
        let Some(at) = html.find('<') else {
            out.push(Token::Text(html));
            break;
        };
        if at > 0 {
            out.push(Token::Text(&html[..at]));
            html = &html[at..];
        }
        if html.starts_with("<!--") {
            html = html.find("-->").map_or("", |end| &html[end + 3..]);
            continue;
        }
        let next = html[1..].chars().next();
        if !next.is_some_and(|c| c.is_ascii_alphabetic() || c == '/' || c == '!' || c == '?') {
            out.push(Token::Text(&html[..1]));
            html = &html[1..];
            continue;
        }
        let mut quote = None;
        let end = html.char_indices().find_map(|(index, c)| match quote {
            Some(open) => {
                if c == open {
                    quote = None;
                }
                None
            }
            None if c == '"' || c == '\'' => {
                quote = Some(c);
                None
            }
            None => (c == '>').then_some(index + 1),
        });
        let (tag, rest) = html.split_at(end.unwrap_or(html.len()));
        let inner = &tag[1..];
        let closing = inner.starts_with('/');
        let name: String = inner
            .trim_start_matches('/')
            .chars()
            .take_while(char::is_ascii_alphanumeric)
            .map(|c| c.to_ascii_lowercase())
            .collect();
        out.push(Token::Tag(name, closing, tag));
        html = rest;
    }
    out
}

pub(crate) fn to_text(html: &str) -> String {
    let mut out = String::new();
    let mut hidden: Option<String> = None;
    let mut after_break = false;
    for token in tokens(html) {
        if let Some(until) = &hidden {
            if matches!(&token, Token::Tag(name, true, _) if name == until) {
                hidden = None;
            }
            continue;
        }
        match token {
            Token::Text(text) => {
                if push_text(&mut out, text) {
                    after_break = false;
                }
            }
            Token::Tag(name, closing, _) => {
                if !closing && matches!(name.as_str(), "head" | "style" | "script" | "title") {
                    hidden = Some(name);
                } else if name == "br" {
                    out.push('\n');
                    after_break = true;
                } else if BLOCKS.contains(&name.as_str()) {
                    let open_line = !out.is_empty() && !out.ends_with('\n');
                    if open_line || (closing && !after_break) {
                        out.push('\n');
                    }
                    after_break = false;
                }
            }
        }
    }
    let lines: Vec<&str> = out.split('\n').map(str::trim_end).collect();
    unescape(lines.join("\n").trim_matches('\n'))
}

/// 源码里的换行只是空白，不是正文的换行。交回有没有写进看得见的字。
fn push_text(out: &mut String, text: &str) -> bool {
    let mut space = String::new();
    let mut wrote = false;
    for c in text.chars() {
        if matches!(c, ' ' | '\t' | '\r' | '\n') {
            space.push(c);
            continue;
        }
        flush_space(out, &space);
        space.clear();
        out.push(c);
        wrote = true;
    }
    flush_space(out, &space);
    wrote
}

fn flush_space(out: &mut String, space: &str) {
    if !space.contains(['\r', '\n']) {
        out.push_str(space);
    } else if !out.is_empty() && !out.ends_with(['\n', ' ']) {
        out.push(' ');
    }
}

pub(crate) fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace("\r\n", "\n")
        .replace('\n', "<br>")
}

fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let entity = rest
            .find(';')
            .filter(|end| *end <= 10)
            .and_then(|end| Some((entity(&rest[1..end])?, end)));
        match entity {
            Some((c, end)) => {
                out.push(c);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn entity(name: &str) -> Option<char> {
    Some(match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => ' ',
        _ => {
            let number = name.strip_prefix('#')?;
            let code = match number.strip_prefix(['x', 'X']) {
                Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                None => number.parse().ok()?,
            };
            match char::from_u32(code)? {
                '\u{a0}' => ' ',
                c => c,
            }
        }
    })
}

/// 有 `tags` 里的标签，或有链接的文字和地址不一样：转成纯文本会丢东西。
pub(crate) fn loses(html: &str, tags: &[&str]) -> bool {
    let mut link: Option<(String, String)> = None;
    for token in tokens(html) {
        match token {
            Token::Text(text) => {
                if let Some((_, label)) = &mut link {
                    label.push_str(text);
                }
            }
            Token::Tag(name, closing, tag) => {
                if !closing && tags.contains(&name.as_str()) {
                    return true;
                }
                if name != "a" {
                    continue;
                }
                if !closing {
                    link = href(tag).map(|href| (href, String::new()));
                } else if let Some((href, label)) = link.take() {
                    let bare = |text: &str| {
                        unescape(text.trim())
                            .trim_start_matches("mailto:")
                            .trim_start_matches("https://")
                            .trim_start_matches("http://")
                            .trim_end_matches('/')
                            .to_string()
                    };
                    if bare(&href) != bare(&label) {
                        return true;
                    }
                }
            }
        }
    }
    false
}

fn href(tag: &str) -> Option<String> {
    let at = tag.to_ascii_lowercase().find("href=")?;
    let value = &tag[at + 5..];
    Some(match value.chars().next()? {
        quote @ ('"' | '\'') => value[1..].split(quote).next()?.to_string(),
        _ => value
            .split(|c: char| c.is_whitespace() || c == '>')
            .next()?
            .to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_becomes_the_text_the_user_reads() {
        let html = "<html><head><style>p{}</style></head>\r\n<body dir=\"ltr\">\r\n<div>1 &lt; 2<br>\r\n好&#x21;</div><div><br></div>\r\n<p>hello\r\n<span>world</span>&nbsp;&#65;</p><br>\r\n</body></html>";
        assert_eq!(to_text(html), "1 < 2\n好!\n\nhello world A");
    }

    #[test]
    fn odd_input_does_not_panic() {
        for html in ["<", "a < b", "<div", "&#xffffffff;", "<a href=", "&;é"] {
            to_text(html);
            loses(html, STRUCTURE);
        }
    }

    #[test]
    fn links_that_hide_their_address_count_as_loss() {
        assert!(!loses("<a href=\"http://x.io/\">x.io</a>", STRUCTURE));
        assert!(loses("<a href=\"http://x.io/a\">here</a>", STRUCTURE));
        assert!(loses("<div><img src=x></div>", STRUCTURE));
    }
}
