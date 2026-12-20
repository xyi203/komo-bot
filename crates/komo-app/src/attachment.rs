//! 附件说明行的纯文本解析（不碰 HTTP / 磁盘 / 邮箱目录）。

/// 正文里的一行如果是附件说明（`image_note`、`file_note`），给它一个短名字：
/// `图片` / `文件 {文件名}`。不是说明就是 `None`。起临时标题时用它跳过这些行（整段路径当标题没法看）。
pub fn attachment_label(line: &str) -> Option<String> {
    let line = line.trim();
    if line.starts_with("[用户发来一张图片") && line.ends_with(']') {
        return Some("图片".into());
    }
    let rest = line.strip_prefix("[用户发来一个文件 ")?;
    let (name, _) = rest.split_once("，已存到 ")?;
    line.ends_with(']').then(|| format!("文件 {name}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_image_and_file_notes() {
        assert_eq!(
            attachment_label("[用户发来一张图片，已存到 /w/a.png，用 read 查看]").as_deref(),
            Some("图片")
        );
        assert_eq!(
            attachment_label("[用户发来一个文件 a.md，已存到 /w/abc/a.md，用 read 查看]")
                .as_deref(),
            Some("文件 a.md")
        );
        assert_eq!(attachment_label("在吗"), None);
    }
}
