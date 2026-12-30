//! Graph 回复草稿的正文：自己写的在前，引用的原邮件在后，中间有固定的标记。

use crate::mail::html;

/// Outlook 放在引文开头的元素。
const MARKERS: [&str; 2] = ["id=\"appendonsend\"", "id=\"divrplyfwdmsg\""];

pub(super) struct Split<'a> {
    content: &'a str,
    /// `<body …>` 开标签之后。
    start: usize,
    /// 引文（连同它前面的分隔线）开头。
    cut: usize,
}

/// 没有引文时是 `None`。
pub(super) fn split(content: &str) -> Option<Split<'_>> {
    let lower = content.to_ascii_lowercase();
    let mut cut = MARKERS
        .iter()
        .filter_map(|marker| {
            lower.match_indices(marker).find_map(|(at, _)| {
                let open = lower[..at].rfind('<')?;
                // 正文里照抄的文字不算：得是某个标签的属性。
                (!lower[open..at].contains('>')).then_some(open)
            })
        })
        .min()?;
    if let Some(rule) = lower[..cut].rfind("<hr")
        && lower[rule..cut]
            .find('>')
            .is_some_and(|end| lower[rule + end + 1..cut].trim().is_empty())
    {
        cut = rule;
    }
    Some(Split {
        content,
        start: body_start(&lower).min(cut),
        cut,
    })
}

fn body_start(lower: &str) -> usize {
    lower
        .find("<body")
        .and_then(|start| lower[start..].find('>').map(|end| start + end + 1))
        .unwrap_or(0)
}

impl Split<'_> {
    pub(super) fn own(&self) -> &str {
        &self.content[self.start..self.cut]
    }

    /// 只换自己写的部分，开头和引文原样。
    pub(super) fn replace(&self, body: &str) -> String {
        format!(
            "{}{}{}",
            &self.content[..self.start],
            block(body),
            &self.content[self.cut..]
        )
    }
}

fn block(body: &str) -> String {
    format!("<div>{}</div><br>", html::escape(body))
}

pub(super) fn insert_before_quote(body: &str, quoted: &str) -> String {
    let at = body_start(&quoted.to_ascii_lowercase());
    format!("{}{}{}", &quoted[..at], block(body), &quoted[at..])
}
