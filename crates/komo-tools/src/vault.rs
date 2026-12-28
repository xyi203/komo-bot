//! 保险库在工具这一侧的两件事（`docs/vault.md` §3、§4）：命令按名字拿值（[`SecretSource`]），
//! 输出落盘和交给模型之前把值换掉（[`Masker`]）。
//!
//! 值放在哪、谁能用由 App 决定，这里只认接口。

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use komo_kernel::traits::{ChildStarted, OutputWriter, StoreError};
use komo_kernel::types::refs::{AttemptRef, ImageRef};
use komo_kernel::types::tool::{ToolContext, ToolError, ToolOutput};

/// 多行的值（私钥文件）里，单独一行至少这么长才也当成要遮的：再短的会误伤普通文字。
const MIN_LINE: usize = 16;
/// 输出断在一个值的中间时，露出来这么多字节就遮掉。
const MIN_PARTIAL: usize = 8;

/// 交给一条命令的环境变量。`Debug` 只印名字。
#[derive(Clone, Default, PartialEq, Eq)]
pub struct SecretEnv(BTreeMap<String, String>);

impl SecretEnv {
    pub fn new(values: impl IntoIterator<Item = (String, String)>) -> Self {
        Self(values.into_iter().collect())
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = (&String, &String)> {
        self.0.iter()
    }

    pub fn get(&self, name: &str) -> Option<&str> {
        self.0.get(name).map(String::as_str)
    }
}

impl std::fmt::Debug for SecretEnv {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_set().entries(self.0.keys()).finish()
    }
}

/// 值从哪来。App 实现。
#[async_trait]
pub trait SecretSource: Send + Sync {
    /// 按名字取值。这次调用所属的 Bot 或任务不能用、没有这一条、打不开，都是 `Err`（给模型看的原因）。
    async fn reveal(&self, ctx: &ToolContext, names: &[String]) -> Result<SecretEnv, String>;

    /// 保险库里此刻全部的值，都要遮：没点名要的命令也可能从别处读到它。
    fn masker(&self) -> Arc<Masker>;
}

struct Needle {
    bytes: Vec<u8>,
    /// 换成什么。
    label: Arc<str>,
}

/// 把保险库里的值换成 `［名字 已遮掉］`。
///
/// 只认原样出现的值（外加它在 JSON 字符串里的写法，和多行值的每一长行）。编码过、切碎了、倒过来
/// 打印的认不出来。
#[derive(Default)]
pub struct Masker {
    /// 长的在前：一个值是另一个的开头时，先认长的。
    needles: Vec<Needle>,
}

impl std::fmt::Debug for Masker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Masker")
            .field("needles", &self.needles.len())
            .finish()
    }
}

impl Masker {
    pub fn new(values: &[(String, String)]) -> Self {
        let mut needles = Vec::new();
        for (name, value) in values {
            let label: Arc<str> = format!("［{name} 已遮掉］").into();
            let mut add = |text: &str| {
                if !text.is_empty() {
                    needles.push(Needle {
                        bytes: text.as_bytes().to_vec(),
                        label: Arc::clone(&label),
                    });
                }
            };
            add(value);
            add(value.trim_end());
            let quoted = serde_json::to_string(value.trim_end()).unwrap_or_default();
            add(quoted.trim_matches('"'));
            if value.trim_end().contains('\n') {
                value
                    .lines()
                    .map(str::trim)
                    .filter(|line| line.len() >= MIN_LINE && !line.starts_with("-----"))
                    .for_each(&mut add);
            }
        }
        needles.sort_by(|a, b| (b.bytes.len(), &a.bytes).cmp(&(a.bytes.len(), &b.bytes)));
        needles.dedup_by(|a, b| a.bytes == b.bytes);
        Self { needles }
    }

    pub fn is_empty(&self) -> bool {
        self.needles.is_empty()
    }

    /// 处理 `input`，返回换好的部分和还不能定的尾巴从哪开始。`last` = 后面没有了。
    fn scan(&self, input: &[u8], last: bool) -> (Vec<u8>, usize) {
        let mut out = Vec::with_capacity(input.len());
        let mut at = 0;
        while at < input.len() {
            let rest = &input[at..];
            let mut step = 1;
            let mut label = None;
            for needle in &self.needles {
                if rest.starts_with(&needle.bytes) {
                    step = needle.bytes.len();
                    label = Some(&needle.label);
                    break;
                }
                if rest.len() < needle.bytes.len() && needle.bytes.starts_with(rest) {
                    if !last {
                        return (out, at);
                    }
                    // 只露出 `-----BEGIN …-----` 这种开头行的不算。
                    let header = rest.starts_with(b"-----") && !rest.contains(&b'\n');
                    if rest.len() >= MIN_PARTIAL && !header {
                        step = rest.len();
                        label = Some(&needle.label);
                        break;
                    }
                }
            }
            match label {
                Some(label) => out.extend_from_slice(label.as_bytes()),
                None => out.push(rest[0]),
            }
            at += step;
        }
        (out, at)
    }

    pub fn text(&self, text: &str) -> String {
        if self.is_empty() {
            return text.to_owned();
        }
        // 值都是完整的 UTF-8，换掉它们之后还是；末尾露半个值时切在哪由 `from_utf8_lossy` 兜住。
        String::from_utf8_lossy(&self.scan(text.as_bytes(), true).0).into_owned()
    }

    pub fn json(&self, value: &mut serde_json::Value) {
        use serde_json::Value;
        if self.is_empty() {
            return;
        }
        match value {
            Value::String(text) => *text = self.text(text),
            Value::Array(items) => items.iter_mut().for_each(|item| self.json(item)),
            Value::Object(map) => {
                *map = std::mem::take(map)
                    .into_iter()
                    .map(|(key, mut value)| {
                        self.json(&mut value);
                        (self.text(&key), value)
                    })
                    .collect();
            }
            _ => {}
        }
    }

    /// 一次工具调用的结局：正文、预览、报错。
    pub fn outcome(&self, result: Result<ToolOutput, ToolError>) -> Result<ToolOutput, ToolError> {
        if self.is_empty() {
            return result;
        }
        match result {
            Ok(mut output) => {
                self.json(&mut output.result);
                output.preview = output.preview.map(|text| self.text(&text));
                Ok(output)
            }
            Err(mut error) => {
                match &mut error {
                    ToolError::InvalidArguments { message }
                    | ToolError::Uncertain { message }
                    | ToolError::Failed { message } => *message = self.text(message),
                    ToolError::VersionConflict { path } | ToolError::NoMatch { path } => {
                        *path = self.text(path);
                    }
                    ToolError::Denied { reason } => *reason = self.text(reason),
                    ToolError::Timeout { .. } | ToolError::Cancelled => {}
                }
                Err(error)
            }
        }
    }
}

/// 一路输出的遮挡状态。值可能被拆在两次读取里：末尾像是某个值的开头时先压住，等下一段来了再定。
#[derive(Default)]
pub struct MaskStream {
    masker: Arc<Masker>,
    held: Vec<u8>,
}

impl std::fmt::Debug for MaskStream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MaskStream")
            .field("held", &self.held.len())
            .finish_non_exhaustive()
    }
}

impl MaskStream {
    pub fn new(masker: Arc<Masker>) -> Self {
        Self {
            masker,
            held: Vec::new(),
        }
    }

    /// 收一段，返回现在就能放出去的。
    pub fn push(&mut self, chunk: &[u8]) -> Vec<u8> {
        if self.masker.is_empty() {
            return chunk.to_vec();
        }
        self.held.extend_from_slice(chunk);
        let (out, from) = self.masker.scan(&self.held, false);
        self.held.drain(..from);
        out
    }

    /// 后面没有了：放出压着的。
    pub fn finish(&mut self) -> Vec<u8> {
        let held = std::mem::take(&mut self.held);
        self.masker.scan(&held, true).0
    }
}

/// 包在输出写入器外面，给自己写输出的工具用（`bash` 在读管道时已经遮过）。
pub struct MaskedWriter<'a> {
    inner: &'a mut dyn OutputWriter,
    stdout: MaskStream,
    stderr: MaskStream,
}

impl<'a> MaskedWriter<'a> {
    pub fn new(inner: &'a mut dyn OutputWriter, masker: &Arc<Masker>) -> Self {
        Self {
            inner,
            stdout: MaskStream::new(Arc::clone(masker)),
            stderr: MaskStream::new(Arc::clone(masker)),
        }
    }

    pub async fn finish(mut self) -> Result<(), StoreError> {
        let (stdout, stderr) = (self.stdout.finish(), self.stderr.finish());
        if !stdout.is_empty() {
            self.inner.write_stdout(&stdout).await?;
        }
        if !stderr.is_empty() {
            self.inner.write_stderr(&stderr).await?;
        }
        Ok(())
    }
}

#[async_trait]
impl OutputWriter for MaskedWriter<'_> {
    async fn write_stdout(&mut self, chunk: &[u8]) -> Result<(), StoreError> {
        let chunk = self.stdout.push(chunk);
        self.inner.write_stdout(&chunk).await
    }

    async fn write_stderr(&mut self, chunk: &[u8]) -> Result<(), StoreError> {
        let chunk = self.stderr.push(chunk);
        self.inner.write_stderr(&chunk).await
    }

    async fn write_image(&mut self, mime: &str, bytes: &[u8]) -> Result<ImageRef, StoreError> {
        self.inner.write_image(mime, bytes).await
    }

    fn attempt(&self) -> &AttemptRef {
        self.inner.attempt()
    }

    fn bytes_written(&self) -> u64 {
        self.inner.bytes_written()
    }

    fn child_started(&mut self, child: ChildStarted) {
        self.inner.child_started(child);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn masker(values: &[(&str, &str)]) -> Arc<Masker> {
        let values: Vec<(String, String)> = values
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect();
        Arc::new(Masker::new(&values))
    }

    #[test]
    fn a_value_is_replaced_by_its_name() {
        let masker = masker(&[("TOKEN", "fake-0123456789")]);
        assert_eq!(
            masker.text("Authorization: fake-0123456789。"),
            "Authorization: ［TOKEN 已遮掉］。"
        );
        assert_eq!(masker.text("别的 fake-01 照旧"), "别的 fake-01 照旧");
    }

    #[test]
    fn the_longer_of_two_overlapping_values_wins() {
        let masker = masker(&[("SHORT", "fake-0123"), ("LONG", "fake-0123456789")]);
        assert_eq!(masker.text("fake-0123456789"), "［LONG 已遮掉］");
        assert_eq!(masker.text("fake-0123 x"), "［SHORT 已遮掉］ x");
    }

    #[test]
    fn json_quoting_and_single_lines_of_a_key_file_are_caught() {
        let pem = "-----BEGIN KEY-----\nQUJDREVGR0hJSktMTU5PUFFS\nshort\n-----END KEY-----\n";
        let masker = masker(&[("PEM", pem), ("QUOTED", "p\"ss\\word-01")]);
        assert_eq!(
            masker.text("x QUJDREVGR0hJSktMTU5PUFFS y"),
            "x ［PEM 已遮掉］ y"
        );
        assert_eq!(masker.text("-----BEGIN KEY-----"), "-----BEGIN KEY-----");
        let mut value = serde_json::json!({ "p\"ss\\word-01": [pem, 1], "ok": "短" });
        masker.json(&mut value);
        assert_eq!(
            value,
            serde_json::json!({ "［QUOTED 已遮掉］": ["［PEM 已遮掉］", 1], "ok": "短" })
        );
        let dumped = serde_json::to_string("p\"ss\\word-01").unwrap();
        assert_eq!(masker.text(&dumped), "\"［QUOTED 已遮掉］\"");
    }

    /// 命令在打印值的中途被杀掉。
    #[test]
    fn output_cut_off_inside_a_value_does_not_leak_the_first_half() {
        let mut stream = MaskStream::new(masker(&[("TOKEN", "fake-0123456789")]));
        assert_eq!(stream.push(b"a fake-01234"), b"a ");
        assert_eq!(
            String::from_utf8(stream.finish()).unwrap(),
            "［TOKEN 已遮掉］"
        );
        assert_eq!(stream.push(b"b fake"), b"b ");
        assert_eq!(stream.finish(), b"fake");
    }

    #[test]
    fn debug_never_prints_a_value() {
        let values = [("TOKEN".to_owned(), "fake-0123456789".to_owned())];
        let mut stream = MaskStream::new(Arc::new(Masker::new(&values)));
        stream.push(b"fake-0123");
        let text = format!(
            "{:?} {:?} {stream:?}",
            SecretEnv::new(values),
            stream.masker
        );
        assert!(text.contains("TOKEN") && !text.contains("fake"), "{text}");
    }

    proptest! {
        /// 怎么切块，结果都和一次给全一样，而且不含原值。
        #[test]
        fn splitting_the_output_changes_nothing(
            parts in prop::collection::vec(prop_oneof![
                Just("fake-0123456789".to_owned()), Just("fake-".to_owned()), "[a-f0-9-]{0,6}"
            ], 0..12),
            cuts in prop::collection::vec(1usize..7, 1..8),
        ) {
            let text = parts.concat();
            let masker = masker(&[("T", "fake-0123456789"), ("U", "fake-0123")]);
            let mut stream = MaskStream::new(Arc::clone(&masker));
            let mut out = Vec::new();
            let mut rest = text.as_bytes();
            for cut in cuts.iter().cycle() {
                if rest.is_empty() { break; }
                let (head, tail) = rest.split_at((*cut).min(rest.len()));
                out.extend(stream.push(head));
                rest = tail;
            }
            out.extend(stream.finish());
            let out = String::from_utf8(out).unwrap();
            prop_assert_eq!(&out, &masker.text(&text));
            prop_assert!(!out.contains("fake-0123"));
        }
    }
}
