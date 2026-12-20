//! 凭证粗筛与遮挡：事项、记忆（retain 泵、Tidy-up、bot 文档）、网页文档写入前都过一遍。
//! 2026-12-18 随 komo-items 并入 gateway 从那个 crate 的 lib.rs 搬来。

const SECRET_MARKERS: [&str; 6] = [
    "sk-",
    "bearer ",
    "-----begin",
    "api_key=",
    "apikey=",
    "password=",
];

/// 一串 32 个以上的字母数字：十六进制 / base64 样的东西。
fn is_opaque_token(word: &str) -> bool {
    word.len() >= 32 && word.chars().all(|c| c.is_ascii_alphanumeric())
}

/// 粗筛"看起来像凭证"的正文。宁可丢掉一句话，也不把一把密钥存成长期事实。
pub fn looks_like_secret(text: &str) -> bool {
    let lower = text.to_lowercase();
    if SECRET_MARKERS.iter().any(|marker| lower.contains(marker)) {
        return true;
    }
    text.split(|c: char| !c.is_ascii_alphanumeric())
        .any(is_opaque_token)
}

/// 交给外部服务之前把凭证样的片段遮掉，其余照旧。判定口径同 [`looks_like_secret`]：
/// 带标记的那个词连同它的值（`sk-…`、`Bearer <令牌>`、`password=…`）、长串字母数字、
/// `-----BEGIN` 起的整块都换成 [`REDACTED`]。
pub fn redact_secrets(text: &str) -> String {
    if !looks_like_secret(text) {
        return text.to_string();
    }
    // 只做 ASCII 小写：标记全是 ASCII，而完整的小写化会改变字节长度（开尔文符号 3 字节 → `k`
    // 1 字节），拿它的下标切原文会切到字符中间。
    let lower = text.to_ascii_lowercase();
    if let Some(at) = lower.find("-----begin") {
        // 私钥块：从起头到文本尾（块可能跨很多行，没必要找 END）。
        let head = redact_secrets(&text[..at]);
        return format!("{head}{REDACTED}");
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    let mut after_bearer = false;
    while !rest.is_empty() {
        let end = rest
            .find(char::is_whitespace)
            .map(|i| {
                i + rest[i..]
                    .chars()
                    .take_while(|c| c.is_whitespace())
                    .map(char::len_utf8)
                    .sum::<usize>()
            })
            .unwrap_or(rest.len());
        let (chunk, tail) = rest.split_at(end);
        let word = chunk.trim_end();
        let spaces = &chunk[word.len()..];
        let word_lower = word.to_lowercase();
        let marked = SECRET_MARKERS
            .iter()
            .any(|marker| marker.trim_end() != "bearer" && word_lower.contains(marker));
        let opaque = word
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(is_opaque_token);
        if after_bearer || marked || opaque {
            out.push_str(REDACTED);
        } else {
            out.push_str(word);
        }
        out.push_str(spaces);
        // `Bearer` 可能粘在前一个词上：`"Bearer`、`Authorization:Bearer`、`(Bearer`。
        after_bearer = word_lower
            .split(|c: char| !c.is_ascii_alphanumeric())
            .rfind(|part| !part.is_empty())
            == Some("bearer");
        rest = tail;
    }
    out
}

/// 被遮掉的片段的占位。
pub const REDACTED: &str = "［已遮掉］";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_are_masked_in_place_and_the_rest_of_the_line_survives() {
        let text = "[evt-1 seq=3 工具结果] curl -H 'Authorization: Bearer abc.def' https://x password=hunter2 ok";
        let masked = redact_secrets(text);
        assert!(!masked.contains("abc.def"), "{masked}");
        assert!(!masked.contains("hunter2"), "{masked}");
        assert!(
            masked.contains("https://x") && masked.ends_with("ok"),
            "{masked}"
        );
        let long = format!("token {} end", "a1B2".repeat(10));
        let masked = redact_secrets(&long);
        assert_eq!(masked, format!("token {REDACTED} end"));
        assert_eq!(redact_secrets("空调设 26 度"), "空调设 26 度");
    }

    #[test]
    fn a_private_key_block_is_cut_from_its_header_on() {
        let masked =
            redact_secrets("key: -----BEGIN PRIVATE KEY-----\nabc\n-----END PRIVATE KEY-----");
        assert!(!masked.contains("abc"));
        assert!(masked.starts_with("key: "));
    }
}

/// 凭证遮挡的不变量（docs/invariants.md S-1…S-3）：任意文本不 panic；不像凭证的原样返回；
/// 遮过的再遮一次不变；遮完的每个词都不再带标记或长串；`Bearer` 后面那个词总被遮掉。
#[cfg(test)]
mod props {
    use proptest::prelude::*;

    use super::*;

    fn piece() -> impl Strategy<Value = String> {
        prop_oneof![
            4 => "[a-zA-Z0-9]{1,6}",
            2 => "[ \n\t\u{3000}]",
            1 => "[\"'(:={}]",
            1 => "[a-zA-Z0-9]{32,40}",
            1 => Just("sk-".to_string()),
            1 => Just("Bearer ".to_string()),
            1 => Just("-----BEGIN".to_string()),
            1 => Just("password=".to_string()),
            1 => Just("\u{212A}".to_string()),
            1 => Just("\u{130}".to_string()),
            1 => "[é中😀]",
        ]
    }

    fn text() -> impl Strategy<Value = String> {
        proptest::collection::vec(piece(), 0..16).prop_map(|pieces| pieces.concat())
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(4000))]

        #[test]
        fn redaction_is_total_idempotent_and_leaves_no_marked_word(text in text()) {
            let once = redact_secrets(&text);
            if !looks_like_secret(&text) {
                prop_assert_eq!(&once, &text);
            }
            // 再遮一次不变——相邻的占位可能并成一个（`Bearer` 后面那个词本身就是两个占位），不算变化。
            let squash = |text: &str| {
                let double = format!("{REDACTED}{REDACTED}");
                let mut text = text.to_string();
                while text.contains(&double) {
                    text = text.replace(&double, REDACTED);
                }
                text
            };
            prop_assert_eq!(squash(&redact_secrets(&once)), squash(&once), "遮过的再遮一次不变");
            prop_assert!(!once.to_lowercase().contains("-----begin"));
            for word in once.split(char::is_whitespace) {
                let lower = word.to_lowercase();
                for marker in SECRET_MARKERS.iter().filter(|m| !m.starts_with("bearer")) {
                    prop_assert!(!lower.contains(marker), "{:?} 里还留着 {:?}", word, marker);
                }
                prop_assert!(
                    !word.split(|c: char| !c.is_ascii_alphanumeric()).any(is_opaque_token),
                    "{:?} 是长串", word
                );
            }
        }

        #[test]
        fn the_word_after_bearer_is_always_redacted(
            // 前面可以粘着别的词，但要用标点隔开：`aBearer` 是另一个词。
            before in "([\"'(:={ ]{0,2}[a-zA-Z]{0,6}[\":({ ])?",
            token in "[a-z0-9]{3,10}",
        ) {
            let text = format!("{before}Bearer {token}");
            // 看最后那个词被换掉，不看令牌还在不在：`are`、`ear` 这类令牌本来就是 `Bearer` 的一部分。
            let redacted = redact_secrets(&text);
            prop_assert!(
                redacted.ends_with(&format!(" {REDACTED}")),
                "{:?} → {:?}", text, redacted
            );
        }
    }

    /// 反例（docs/invariants.md S-1）：小写化会改变字节长度（开尔文符号 K 3 字节 → k 1 字节），
    /// 拿小写串里的下标去切原文，切到字符中间就 panic——记忆泵遮挡每一句用户原话时会走到这里。
    #[test]
    fn a_case_folding_that_changes_byte_length_does_not_panic() {
        for text in ["\u{212A}-----BEGIN KEY", "\u{130}\u{130}-----BEGIN KEY abc"] {
            let out = redact_secrets(text);
            assert!(out.ends_with(REDACTED), "{out:?}");
            assert!(!out.contains("KEY"), "{out:?}");
        }
    }

    /// 反例（docs/invariants.md S-2）：`Bearer` 粘在前一个词上（JSON 头、`Authorization:Bearer`）
    /// 时后面的令牌原样交给外部的记忆服务。
    #[test]
    fn a_token_after_a_glued_bearer_is_redacted() {
        for text in [
            "\"Authorization\": \"Bearer abc123\"",
            "Authorization:Bearer abc123",
            "(Bearer abc123)",
        ] {
            assert!(!redact_secrets(text).contains("abc123"), "{text}");
        }
    }
}
