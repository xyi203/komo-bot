//! 按扩展名认文件：网页里怎么看，用什么类型发。

use komo_kernel::protocol::library::LibraryPreview;

fn extension(name: &str) -> String {
    name.rsplit_once('.')
        .map(|(_, extension)| extension.to_ascii_lowercase())
        .unwrap_or_default()
}

pub fn preview(name: &str) -> Option<LibraryPreview> {
    Some(match extension(name).as_str() {
        "html" | "htm" => LibraryPreview::Page,
        "pdf" => LibraryPreview::Pdf,
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" => LibraryPreview::Image,
        "md" | "markdown" => LibraryPreview::Markdown,
        "txt" | "csv" | "tsv" | "json" | "yaml" | "yml" | "toml" | "xml" => LibraryPreview::Text,
        _ => return None,
    })
}

pub fn content_type(name: &str) -> &'static str {
    match extension(name).as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "pdf" => "application/pdf",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        _ => match preview(name) {
            Some(_) => "text/plain; charset=utf-8",
            None => "application/octet-stream",
        },
    }
}
