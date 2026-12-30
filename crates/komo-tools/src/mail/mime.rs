//! 草稿原文（RFC 5322 / MIME）：读头和正文，只改 To、Cc、Subject 和正文地写回去。
//! 没改到的字节原样保留。

use std::borrow::Cow;

use base64::Engine as _;
use base64::engine::DecodePaddingMode;
use base64::engine::general_purpose::{GeneralPurpose, GeneralPurposeConfig, STANDARD};

use super::{Address, html};

const MAX_DEPTH: usize = 20;
/// 编码字里放的字节数，拼上头名也不超过一行的上限。
const WORD_BYTES: usize = 39;

const LENIENT: GeneralPurposeConfig =
    GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent);

/// 不在意空白与补位。
pub(super) fn base64_lenient(data: &[u8], url_safe: bool) -> Option<Vec<u8>> {
    let alphabet = if url_safe {
        &base64::alphabet::URL_SAFE
    } else {
        &base64::alphabet::STANDARD
    };
    let clean: Vec<u8> = data
        .iter()
        .copied()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    GeneralPurpose::new(alphabet, LENIENT).decode(&clean).ok()
}

struct Header<'a> {
    name: String,
    /// 整个头（含续行和行尾），原样写回用。
    raw: &'a [u8],
}

impl Header<'_> {
    fn value(&self) -> String {
        let start = self
            .raw
            .iter()
            .position(|b| *b == b':')
            .map_or(0, |i| i + 1);
        let unfolded: Vec<u8> = self.raw[start..]
            .iter()
            .copied()
            .filter(|b| !matches!(b, b'\r' | b'\n'))
            .collect();
        String::from_utf8_lossy(&unfolded).trim().to_string()
    }
}

pub(super) struct Part<'a> {
    headers: Vec<Header<'a>>,
    /// 头和正文之间的空行。
    gap: &'a [u8],
    body: &'a [u8],
}

fn lines(data: &[u8]) -> impl Iterator<Item = &[u8]> {
    data.split_inclusive(|b| *b == b'\n')
}

fn is_blank(line: &[u8]) -> bool {
    matches!(line, b"\n" | b"\r\n")
}

impl<'a> Part<'a> {
    pub(super) fn parse(data: &'a [u8]) -> Self {
        let mut spans: Vec<(usize, usize)> = Vec::new();
        let mut at = 0;
        let mut gap = 0;
        for line in lines(data) {
            if is_blank(line) {
                gap = line.len();
                break;
            }
            match spans.last_mut() {
                Some(last) if line.starts_with(b" ") || line.starts_with(b"\t") => {
                    last.1 += line.len();
                }
                _ => spans.push((at, at + line.len())),
            }
            at += line.len();
        }
        let headers = spans
            .into_iter()
            .map(|(start, end)| {
                let raw = &data[start..end];
                let name = raw.split(|b| *b == b':').next().unwrap_or_default();
                Header {
                    name: String::from_utf8_lossy(name).trim().to_ascii_lowercase(),
                    raw,
                }
            })
            .collect();
        Self {
            headers,
            gap: &data[at..at + gap],
            body: &data[at + gap..],
        }
    }

    fn header(&self, name: &str) -> Option<String> {
        self.headers
            .iter()
            .find(|header| header.name == name)
            .map(Header::value)
    }

    pub(super) fn subject(&self) -> String {
        decode_words(&self.header("subject").unwrap_or_default())
    }

    pub(super) fn from(&self) -> Option<String> {
        self.addresses("from").into_iter().next()
    }

    /// 同名的头出现几次就并起来。
    pub(super) fn addresses(&self, name: &str) -> Vec<String> {
        self.headers
            .iter()
            .filter(|header| header.name == name)
            .flat_map(|header| split_addresses(&header.value()))
            .collect()
    }
}

/// `a, "B, C" <b@c>` 按最外层的逗号分开，组语法的组名丢掉。
fn split_addresses(value: &str) -> Vec<String> {
    let mut items = Vec::new();
    let mut item = String::new();
    let (mut quoted, mut escaped, mut angle) = (false, false, false);
    for c in value.chars() {
        match c {
            _ if escaped => escaped = false,
            '\\' if quoted => escaped = true,
            '"' => quoted = !quoted,
            '<' if !quoted => angle = true,
            '>' if !quoted => angle = false,
            ':' if !quoted && !angle => {
                item.clear();
                continue;
            }
            ',' | ';' if !quoted && !angle => {
                items.push(std::mem::take(&mut item));
                continue;
            }
            _ => {}
        }
        item.push(c);
    }
    items.push(item);
    items.iter().filter_map(|item| show_address(item)).collect()
}

fn show_address(item: &str) -> Option<String> {
    let item = item.trim();
    if item.is_empty() {
        return None;
    }
    let (name, email) = match item.rsplit_once('<') {
        Some((name, rest)) => (
            name.trim(),
            rest.split('>').next().unwrap_or_default().trim(),
        ),
        // `a@b (名字)` 的老写法。
        None => match item.split_once('(') {
            Some((email, name)) => (name.trim_end_matches(')').trim(), email.trim()),
            None => ("", item),
        },
    };
    let name = match name.strip_prefix('"').and_then(|n| n.strip_suffix('"')) {
        Some(inner) => unquote(inner),
        None => name.to_string(),
    };
    let name = decode_words(&name).replace(['<', '>'], "");
    Some(Address::show(name.trim(), email))
}

fn unquote(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => out.extend(chars.next()),
            _ => out.push(c),
        }
    }
    out
}

/// 认不出的字符集按 UTF-8 尽力解。
fn decode_charset<'a>(charset: &str, bytes: &'a [u8]) -> Cow<'a, str> {
    match charset.to_ascii_lowercase().as_str() {
        "iso-8859-1" | "latin1" | "windows-1252" => {
            Cow::Owned(bytes.iter().map(|b| char::from(*b)).collect())
        }
        _ => String::from_utf8_lossy(bytes),
    }
}

/// RFC 2047。相邻编码字之间的空白不算内容；同一字符集的先拼字节再解，免得半个字被拆开。
fn decode_words(value: &str) -> String {
    let mut out = String::new();
    let mut pending: Option<(String, Vec<u8>)> = None;
    let mut rest = value;
    let flush = |out: &mut String, pending: &mut Option<(String, Vec<u8>)>| {
        if let Some((charset, bytes)) = pending.take() {
            out.push_str(&decode_charset(&charset, &bytes));
        }
    };
    while let Some(at) = rest.find("=?") {
        let Some((charset, bytes, after)) = encoded_word(&rest[at..]) else {
            flush(&mut out, &mut pending);
            out.push_str(&rest[..at + 2]);
            rest = &rest[at + 2..];
            continue;
        };
        let between = &rest[..at];
        if pending.is_none() || !between.trim().is_empty() {
            flush(&mut out, &mut pending);
            out.push_str(between);
        }
        match &mut pending {
            Some((same, buffer)) if same.eq_ignore_ascii_case(&charset) => buffer.extend(bytes),
            _ => {
                flush(&mut out, &mut pending);
                pending = Some((charset, bytes));
            }
        }
        rest = after;
    }
    flush(&mut out, &mut pending);
    out.push_str(rest);
    out
}

fn encoded_word(text: &str) -> Option<(String, Vec<u8>, &str)> {
    let (charset, rest) = text.strip_prefix("=?")?.split_once('?')?;
    let (encoding, rest) = rest.split_once('?')?;
    let (data, after) = rest.split_once("?=")?;
    let bytes = match encoding {
        "B" | "b" => base64_lenient(data.as_bytes(), false)?,
        "Q" | "q" => quoted_printable(data.replace('_', " ").as_bytes()),
        _ => return None,
    };
    // RFC 2231 允许 `utf-8*zh`。
    let charset = charset.split('*').next().unwrap_or_default();
    Some((charset.to_string(), bytes, after))
}

fn quoted_printable(data: &[u8]) -> Vec<u8> {
    let hex = |b: u8| char::from(b).to_digit(16);
    let mut out = Vec::with_capacity(data.len());
    for line in lines(data) {
        let ending = if line.ends_with(b"\n") { "\r\n" } else { "" };
        let mut text = line;
        while let [head @ .., b'\r' | b'\n' | b' ' | b'\t'] = text {
            text = head;
        }
        let soft = text.ends_with(b"=");
        if soft {
            text = &text[..text.len() - 1];
        } else if ending.is_empty() {
            // 编码字里结尾的空格是内容。
            text = line;
        }
        let mut i = 0;
        while i < text.len() {
            if text[i] == b'='
                && let (Some(high), Some(low)) = (
                    text.get(i + 1).and_then(|b| hex(*b)),
                    text.get(i + 2).and_then(|b| hex(*b)),
                )
            {
                out.push((high * 16 + low) as u8);
                i += 3;
                continue;
            }
            out.push(text[i]);
            i += 1;
        }
        if !soft {
            out.extend_from_slice(ending.as_bytes());
        }
    }
    out
}

/// `value; a=b; c*=utf-8''%E4` → 小写主值与参数。
fn parameters(value: &str) -> (String, Vec<(String, String)>) {
    let mut pieces = Vec::new();
    let mut piece = String::new();
    let (mut quoted, mut escaped) = (false, false);
    for c in value.chars() {
        match c {
            _ if escaped => escaped = false,
            '\\' if quoted => escaped = true,
            '"' => quoted = !quoted,
            ';' if !quoted => {
                pieces.push(std::mem::take(&mut piece));
                continue;
            }
            _ => {}
        }
        piece.push(c);
    }
    pieces.push(piece);
    let main = pieces.remove(0).trim().to_ascii_lowercase();
    let params = pieces
        .iter()
        .filter_map(|piece| {
            let (name, value) = piece.split_once('=')?;
            let value = value.trim();
            let value = match value.strip_prefix('"').and_then(|v| v.strip_suffix('"')) {
                Some(inner) => unquote(inner),
                None => value.to_string(),
            };
            Some((name.trim().to_ascii_lowercase(), value))
        })
        .collect();
    (main, params)
}

/// 参数值，含 RFC 2231 的编码与分段。
fn parameter(params: &[(String, String)], name: &str) -> Option<String> {
    let find = |key: &str| {
        params
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    };
    if let Some(value) = find(name) {
        return Some(decode_words(value));
    }
    if let Some(value) = find(&format!("{name}*")) {
        return Some(extended(value, true));
    }
    let mut joined = String::new();
    let mut charset = false;
    for index in 0..100 {
        if let Some(value) = find(&format!("{name}*{index}*")) {
            charset |= index == 0;
            joined.push_str(value);
        } else if let Some(value) = find(&format!("{name}*{index}")) {
            joined.push_str(value);
        } else {
            break;
        }
    }
    (!joined.is_empty()).then(|| extended(&joined, charset))
}

/// `utf-8''%E4%BD%A0`。
fn extended(value: &str, with_charset: bool) -> String {
    let mut parts = value.splitn(3, '\'');
    let (charset, data) = match (with_charset, parts.next(), parts.next(), parts.next()) {
        (true, Some(charset), Some(_), Some(data)) => (charset, data),
        _ => ("utf-8", value),
    };
    let bytes = quoted_printable(data.replace('=', "=3D").replace('%', "=").as_bytes());
    decode_charset(charset, &bytes).into_owned()
}

#[derive(Default)]
struct Found {
    plain: Option<String>,
    html: Option<String>,
    attachments: Vec<String>,
    /// 正文和附件之外、换成纯文本会丢的部分。
    other: bool,
    /// 字符集认不出，解出来有乱码。
    garbled: bool,
}

fn walk(part: &Part<'_>, depth: usize, found: &mut Found) {
    let (mut mime, params) = parameters(&part.header("content-type").unwrap_or_default());
    if mime.is_empty() {
        mime = "text/plain".into();
    }
    let (disposition, extra) = parameters(&part.header("content-disposition").unwrap_or_default());
    let filename = parameter(&extra, "filename").or_else(|| parameter(&params, "name"));
    if let Some(name) = filename {
        found.attachments.push(name);
        return;
    }
    if disposition == "attachment" {
        found.attachments.push("未命名附件".into());
        return;
    }
    if mime.starts_with("multipart/") {
        let children = parameter(&params, "boundary")
            .map(|boundary| split_parts(part.body, &boundary))
            .unwrap_or_default();
        found.other |= children.is_empty()
            || depth >= MAX_DEPTH
            || matches!(mime.as_str(), "multipart/signed" | "multipart/encrypted");
        if depth < MAX_DEPTH {
            for child in children {
                walk(&Part::parse(child), depth + 1, found);
            }
        }
        return;
    }
    let slot = match mime.as_str() {
        "text/plain" => &mut found.plain,
        "text/html" => &mut found.html,
        _ => {
            found.other = true;
            return;
        }
    };
    if slot.is_some() {
        found.other = true;
        return;
    }
    let encoding = part
        .header("content-transfer-encoding")
        .unwrap_or_default()
        .to_ascii_lowercase();
    let bytes = match encoding.as_str() {
        "base64" => Cow::Owned(base64_lenient(part.body, false).unwrap_or_else(|| {
            found.garbled = true;
            Vec::new()
        })),
        "quoted-printable" => Cow::Owned(quoted_printable(part.body)),
        _ => Cow::Borrowed(part.body),
    };
    let charset = parameter(&params, "charset").unwrap_or_default();
    let text = decode_charset(&charset, &bytes).replace("\r\n", "\n");
    found.garbled |= text.contains('\u{fffd}');
    *slot = Some(text);
}

fn split_parts<'a>(body: &'a [u8], boundary: &str) -> Vec<&'a [u8]> {
    let delimiter = format!("--{boundary}");
    let mut parts = Vec::new();
    let mut start = None;
    let mut at = 0;
    for line in lines(body) {
        if let Some(rest) = line.strip_prefix(delimiter.as_bytes()) {
            let rest = rest.trim_ascii_end();
            if rest.is_empty() || rest == b"--" {
                if let Some(start) = start {
                    // 分隔行前面的换行属于分隔行。
                    let part = &body[start..at];
                    let part = part.strip_suffix(b"\n").unwrap_or(part);
                    parts.push(part.strip_suffix(b"\r").unwrap_or(part));
                }
                start = Some(at + line.len());
                if rest == b"--" {
                    return parts;
                }
            }
        }
        at += line.len();
    }
    // 没有结束分隔行：剩下的算最后一段。
    if let Some(start) = start {
        parts.push(&body[start.min(body.len())..]);
    }
    parts
}

pub(super) struct Content {
    /// 自己写的部分。
    pub body: String,
    /// 纯文本里的引文，改正文时接回去。
    pub quote: Option<String>,
    pub attachments: Vec<String>,
    pub locked: Option<String>,
}

impl Part<'_> {
    pub(super) fn content(&self) -> Content {
        let mut found = Found::default();
        walk(self, 0, &mut found);
        let rich = match (&found.plain, &found.html) {
            (None, Some(_)) => true,
            (Some(plain), Some(markup)) => !mirrors(markup, plain),
            _ => false,
        };
        let locked = if !found.attachments.is_empty() {
            Some("带附件，正文要改请在 Gmail 里改")
        } else if found.garbled {
            Some("正文编码认不全，要改请在 Gmail 里改")
        } else if rich || found.other {
            Some("带格式，正文要改请在 Gmail 里改")
        } else {
            None
        };
        let text = match (found.plain, found.html) {
            (Some(plain), _) => plain,
            (None, Some(markup)) => html::to_text(&markup),
            (None, None) => String::new(),
        };
        let (body, quote) = split_quote(&text);
        Content {
            body,
            quote,
            attachments: found.attachments,
            locked: locked.map(str::to_string),
        }
    }
}

/// HTML 部分只是纯文本的翻版：字一样，也没有格式。
fn mirrors(markup: &str, plain: &str) -> bool {
    let squeeze = |text: &str| text.split_whitespace().collect::<String>();
    !html::loses(markup, html::STRUCTURE)
        && !html::loses(markup, html::STYLING)
        && !markup.to_ascii_lowercase().contains("style=")
        && squeeze(&html::to_text(markup)) == squeeze(plain)
}

/// 结尾是"某某写道"加一串 `>` 行时，分成自己写的和引文。
fn split_quote(text: &str) -> (String, Option<String>) {
    let all: Vec<&str> = text.trim_end().split('\n').collect();
    let mut start = all.len();
    while start > 0 && (all[start - 1].starts_with('>') || all[start - 1].trim().is_empty()) {
        start -= 1;
    }
    let has_quote = all[start..].iter().any(|line| line.starts_with('>'));
    let attribution = start.checked_sub(1).filter(|i| {
        let line = all[*i].trim_end();
        ["wrote:", "写道：", "写道:"]
            .iter()
            .any(|end| line.ends_with(end))
    });
    let Some(mut at) = attribution.filter(|_| has_quote) else {
        return (text.trim_end().to_string(), None);
    };
    // Gmail 会把长的那行折成两行。
    if !all[at].starts_with("On ") && at > 0 && all[at - 1].starts_with("On ") {
        at -= 1;
    }
    let own = all[..at].join("\n").trim_end().to_string();
    (own, Some(all[at..].join("\n")))
}

/// 要换掉的东西；`None` = 原样。
#[derive(Default)]
pub(super) struct Changes<'a> {
    pub to: Option<&'a [Address]>,
    pub cc: Option<&'a [Address]>,
    pub subject: Option<&'a str>,
    pub body: Option<&'a str>,
}

pub(super) fn rewrite(data: &[u8], changes: &Changes<'_>) -> Vec<u8> {
    let part = Part::parse(data);
    let eol = match lines(data).next() {
        Some(line) if !line.ends_with(b"\r\n") => "\n",
        _ => "\r\n",
    };
    let mut replaced: Vec<(&str, Option<String>)> = Vec::new();
    for (name, list) in [("To", changes.to), ("Cc", changes.cc)] {
        if let Some(list) = list {
            let value = (!list.is_empty()).then(|| {
                list.iter()
                    .map(encode_address)
                    .collect::<Vec<_>>()
                    .join(&format!(",{eol} "))
            });
            replaced.push((name, value));
        }
    }
    if let Some(subject) = changes.subject {
        replaced.push(("Subject", Some(encode_text(subject, "Subject", eol))));
    }
    if changes.body.is_some() {
        replaced.push(("Content-Type", Some("text/plain; charset=utf-8".into())));
        replaced.push(("Content-Transfer-Encoding", Some("base64".into())));
        replaced.push(("Content-Disposition", None));
        if part.header("mime-version").is_none() {
            replaced.push(("MIME-Version", Some("1.0".into())));
        }
    }

    let mut out = Vec::with_capacity(data.len());
    let line = |out: &mut Vec<u8>, name: &str, value: &str| {
        out.extend_from_slice(format!("{name}: {value}{eol}").as_bytes());
    };
    let mut written = vec![false; replaced.len()];
    for header in &part.headers {
        match replaced
            .iter()
            .position(|(name, _)| name.eq_ignore_ascii_case(&header.name))
        {
            // 写在原来的位置；重复的同名头丢掉。
            Some(index) => {
                if let (false, (name, Some(value))) = (written[index], &replaced[index]) {
                    line(&mut out, name, value);
                }
                written[index] = true;
            }
            None => {
                out.extend_from_slice(header.raw);
                if !header.raw.ends_with(b"\n") {
                    out.extend_from_slice(eol.as_bytes());
                }
            }
        }
    }
    for (index, (name, value)) in replaced.iter().enumerate() {
        if let (false, Some(value)) = (written[index], value) {
            line(&mut out, name, value);
        }
    }
    match changes.body {
        None => {
            out.extend_from_slice(part.gap);
            out.extend_from_slice(part.body);
        }
        Some(body) => {
            out.extend_from_slice(eol.as_bytes());
            let text = body.replace("\r\n", "\n").replace('\n', "\r\n");
            let encoded = STANDARD.encode(text);
            for chunk in encoded.as_bytes().chunks(76) {
                out.extend_from_slice(chunk);
                out.extend_from_slice(eol.as_bytes());
            }
        }
    }
    out
}

fn encoded_words(text: &str, eol: &str) -> String {
    let mut words = Vec::new();
    let mut chunk = String::new();
    for c in text.chars() {
        if chunk.len() + c.len_utf8() > WORD_BYTES {
            words.push(std::mem::take(&mut chunk));
        }
        chunk.push(c);
    }
    words.push(chunk);
    words
        .iter()
        .map(|word| format!("=?UTF-8?B?{}?=", STANDARD.encode(word)))
        .collect::<Vec<_>>()
        .join(&format!("{eol} "))
}

fn printable(text: &str) -> bool {
    text.bytes().all(|b| (b' '..=b'~').contains(&b)) && !text.contains("=?")
}

/// 短的可打印 ASCII 原样写，其余用编码字（自带折行）。
fn encode_text(text: &str, name: &str, eol: &str) -> String {
    if printable(text) && name.len() + 2 + text.len() <= 78 {
        text.to_string()
    } else {
        encoded_words(text, eol)
    }
}

fn encode_address(address: &Address) -> String {
    let Address { name, email } = address;
    if name.is_empty() || name == email {
        return email.clone();
    }
    let plain = |c: char| c.is_ascii_alphanumeric() || " !#$%&'*+-/=?^_`{|}~".contains(c);
    let name = if !printable(name) || name.len() > 60 {
        encoded_words(name, "\r\n")
    } else if name.chars().all(plain) {
        name.clone()
    } else {
        format!("\"{}\"", name.replace('\\', "\\\\").replace('"', "\\\""))
    };
    format!("{name} <{email}>")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encoded_words_in_b_and_q_decode_and_join() {
        for (encoded, expected) in [
            ("=?UTF-8?B?5oql?= =?utf-8?b?5Lu3?=", "报价"),
            ("=?utf-8?Q?=E6=8A?= =?utf-8?Q?=A5_x?=", "报 x"),
            ("Re: =?ISO-8859-1?Q?Andr=E9?= ok", "Re: André ok"),
            ("=?x-unknown?Q?abc?=", "abc"),
            ("=? broken", "=? broken"),
        ] {
            assert_eq!(decode_words(encoded), expected, "{encoded}");
        }
    }

    #[test]
    fn a_long_chinese_subject_round_trips_through_folded_words() {
        let subject = "关于下个季度报价单与交付时间安排的再次确认".repeat(4);
        let out = rewrite(
            b"Subject: x\r\n\r\nbody",
            &Changes {
                subject: Some(&subject),
                ..Changes::default()
            },
        );
        let text = String::from_utf8(out.clone()).unwrap();
        assert!(text.lines().all(|line| line.len() <= 78), "{text}");
        assert_eq!(Part::parse(&out).subject(), subject);
    }

    #[test]
    fn address_lists_keep_commas_inside_names() {
        assert_eq!(
            split_addresses(r#""Doe, John" <j@x.com>, a@x.com (Ann), list: b@x.com;"#),
            ["Doe, John <j@x.com>", "Ann <a@x.com>", "b@x.com"]
        );
    }

    #[test]
    fn rfc2231_filenames_are_joined_and_decoded() {
        let (_, params) =
            parameters("attachment; filename*0*=utf-8''%E6%8A%A5; filename*1*=%E4%BB%B7.pdf");
        assert_eq!(parameter(&params, "filename").unwrap(), "报价.pdf");
    }

    #[test]
    fn a_trailing_quote_is_split_off() {
        let (own, quote) = split_quote("好的\n\nOn Tue, Ann <a@x> wrote:\n> 在吗\n>\n> 急\n");
        assert_eq!(own, "好的");
        assert_eq!(quote.unwrap(), "On Tue, Ann <a@x> wrote:\n> 在吗\n>\n> 急");
        assert_eq!(split_quote("> 只是引用").1, None);
    }

    #[test]
    fn odd_input_does_not_panic() {
        for data in [
            &b""[..],
            b"\r\n",
            b"no colon",
            b"Content-Type: multipart/mixed; boundary=b\r\n\r\n--b",
            b"Content-Type: multipart/mixed\r\n\r\nx",
            b"Content-Transfer-Encoding: quoted-printable\r\n\r\n=\r\n=Z",
            b"Subject: =?utf-8?B?!!!?=\r\nTo: <<>\r\n\r\n\xff",
        ] {
            let part = Part::parse(data);
            part.subject();
            part.addresses("to");
            part.content();
            rewrite(data, &Changes::default());
        }
    }
}
