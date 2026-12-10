//! SSE 帧的拆分。
//!
//! Responses API 的每一帧带一个 `event:` 名字和一行 `data:` 负载，**终止帧是
//! `response.completed`**（不是 `[DONE]`）。所以这个解码器只做协议无关的那一半：把字节
//! 流切成 `(事件名, 负载)`。"收齐了没有"由读帧的人判断——把"结束"和"完整"分开，是这里
//! 唯一要做对的事（§6：参数未收齐时不能开始执行）。

/// 从字节流里一段一段喂进来，吐出一帧一帧的事件。
#[derive(Debug, Default)]
pub struct SseDecoder {
    buffer: String,
    /// 上一段末尾没收齐的 UTF-8 字节（一个汉字 3 字节，网络分段可能把它切成两半）。
    /// 留到下一段拼上再解码；按段各自 `from_utf8_lossy` 会把半个字变成 U+FFFD。
    pending: Vec<u8>,
    /// `buffer` 里这个位置之前已经找过、没有分隔符（留了 3 字节的余量给跨段的分隔符）。
    /// 一帧很长、分很多段到时，每段只扫新来的那点，不从头再扫。
    scanned: usize,
}

/// 一帧。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SseEvent {
    /// `event:` 行；有些实现只在负载的 `type` 字段里给名字，那时这里是 `None`。
    pub name: Option<String>,
    pub data: String,
}

impl SseDecoder {
    pub fn new() -> Self {
        Self::default()
    }

    /// 喂一段字节，取出这段里已经完整的帧。
    pub fn push(&mut self, chunk: &[u8]) -> Vec<SseEvent> {
        self.pending.extend_from_slice(chunk);
        self.decode_pending();
        let mut frames = Vec::new();
        // SSE 的事件以空行分隔；一个事件里可以有多条 `data:` 行，按协议要拼起来。
        // 一段里的几帧都取完了再一次性挪掉，不每帧挪一遍剩下的。
        let mut start = 0;
        let mut from = self.scanned;
        while let Some((at, separator)) = find_event_boundary(&self.buffer, from) {
            if let Some(frame) = decode_event(&self.buffer[start..at]) {
                frames.push(frame);
            }
            start = at + separator;
            from = start;
        }
        self.buffer.drain(..start);
        self.scanned = self.buffer.len().saturating_sub(3);
        frames
    }

    /// 流结束了，缓冲区里还剩着没有以空行收尾的东西吗。诊断用：没有终止帧时，它区分
    /// 得开"断在一帧中间"和"最后一帧完整但没有终止事件"。
    pub fn has_trailing_bytes(&self) -> bool {
        !self.buffer.trim().is_empty() || !self.pending.is_empty()
    }

    /// 把 `pending` 里已经完整的字符移进 `buffer`；末尾没收齐的留着等下一段。
    /// 真正坏掉的字节（不是被截断，而是本身不合法）照旧换成 U+FFFD，不卡住流。
    fn decode_pending(&mut self) {
        loop {
            match std::str::from_utf8(&self.pending) {
                Ok(text) => {
                    self.buffer.push_str(text);
                    self.pending.clear();
                    return;
                }
                Err(error) => {
                    let valid = error.valid_up_to();
                    let head = std::str::from_utf8(&self.pending[..valid])
                        .expect("valid_up_to 之前都是合法 UTF-8");
                    self.buffer.push_str(head);
                    match error.error_len() {
                        // 末尾被截断：留着，等下一段。
                        None => {
                            self.pending.drain(..valid);
                            return;
                        }
                        Some(bad) => {
                            self.buffer.push(char::REPLACEMENT_CHARACTER);
                            self.pending.drain(..valid + bad);
                        }
                    }
                }
            }
        }
    }
}

/// 从 `from` 起（在它之前的分隔符已经找过）最早的 `\n\n` 或 `\r\n\r\n`：
/// 返回 (分隔符起点, 分隔符长度)。
///
/// 只扫一遍：两种分隔符都含 `\n`，挨个看换行——`\n\n` 从这个换行起，`\r\n\r\n` 从它前一个字节
/// 起。换行按位置升序看，第一个对上的就是两者中最早的（两者不会同起点）。
fn find_event_boundary(buffer: &str, from: usize) -> Option<(usize, usize)> {
    let bytes = buffer.as_bytes();
    // 换行是 ASCII，不会落在多字节字符中间：往后挪到字符边界不会漏掉。
    let mut at = from.min(bytes.len());
    while !buffer.is_char_boundary(at) {
        at += 1;
    }
    while let Some(offset) = buffer[at..].find('\n') {
        let newline = at + offset;
        if bytes.get(newline + 1) == Some(&b'\n') {
            return Some((newline, 2));
        }
        if newline >= 1
            && bytes[newline - 1] == b'\r'
            && bytes.get(newline + 1..newline + 3) == Some(b"\r\n".as_slice())
        {
            return Some((newline - 1, 4));
        }
        at = newline + 1;
    }
    None
}

fn decode_event(event: &str) -> Option<SseEvent> {
    let mut name = None;
    let mut data = String::new();
    for line in event.lines() {
        let line = line.trim_end_matches('\r');
        if let Some(rest) = line.strip_prefix("event:") {
            name = Some(rest.trim().to_string());
        } else if let Some(rest) = line.strip_prefix("data:") {
            if !data.is_empty() {
                data.push('\n');
            }
            data.push_str(rest.trim_start());
        }
        // `id:` / `retry:` / 注释行对这个协议没有意义，丢掉。
    }
    if data.is_empty() {
        return None;
    }
    Some(SseEvent { name, data })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 改写前的解码器（每帧从头找两种分隔符、每帧挪一次），用来对照。
    #[derive(Default)]
    struct Reference {
        buffer: String,
    }

    impl Reference {
        fn push(&mut self, chunk: &str) -> Vec<SseEvent> {
            self.buffer.push_str(chunk);
            let mut frames = Vec::new();
            loop {
                let lf = self.buffer.find("\n\n").map(|at| (at, 2));
                let crlf = self.buffer.find("\r\n\r\n").map(|at| (at, 4));
                let found = match (lf, crlf) {
                    (Some(a), Some(b)) if a.0 <= b.0 => Some(a),
                    (Some(_), Some(b)) => Some(b),
                    (a, b) => a.or(b),
                };
                let Some((length, separator)) = found else {
                    return frames;
                };
                let event = self.buffer[..length].to_string();
                self.buffer.drain(..length + separator);
                frames.extend(decode_event(&event));
            }
        }
    }

    /// 随便拼的流（`\n` / `\r\n` 混着、空行、汉字），随便切段：与旧实现逐帧一样，剩下的也一样。
    #[test]
    fn any_chunking_of_any_stream_matches_the_reference() {
        let pieces = [
            "event: a\n",
            "data: 你好\n",
            "\n",
            "\r\n",
            "data: x\r\n",
            "\r",
            "\n",
            ": c\n",
            "data:{\"k\":1}",
            "\n\n",
            "\r\n\r\n",
            "event: 完\r\n",
            "data: y",
            "z",
        ];
        let mut seed: u64 = 0x9e37_79b9_7f4a_7c15;
        let mut next = |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % n as u64) as usize
        };
        for _ in 0..2000 {
            let stream: String = (0..next(40)).map(|_| pieces[next(pieces.len())]).collect();
            let mut decoder = SseDecoder::new();
            let mut reference = Reference::default();
            let (mut got, mut want) = (Vec::new(), Vec::new());
            let bytes = stream.as_bytes();
            let mut at = 0;
            while at < bytes.len() {
                let end = (at + 1 + next(9)).min(bytes.len());
                got.extend(decoder.push(&bytes[at..end]));
                at = end;
            }
            want.extend(reference.push(&stream));
            assert_eq!(got, want, "{stream:?}");
            assert_eq!(decoder.buffer, reference.buffer, "{stream:?}");
        }
    }

    /// 计时（`--ignored`）：一帧 4 MB 分 1 KB 到；一段里 2 万个小帧。
    #[test]
    #[ignore]
    fn perf_bench_sse() {
        let big = format!("data: {}\n\n", "x".repeat(4 << 20));
        let start = std::time::Instant::now();
        let mut decoder = SseDecoder::new();
        let mut n = 0;
        for chunk in big.as_bytes().chunks(1024) {
            n += decoder.push(chunk).len();
        }
        assert_eq!(n, 1);
        eprintln!(
            "BENCH sse one 4MB frame in 1KB chunks {:?}",
            start.elapsed()
        );
        let start = std::time::Instant::now();
        let mut reference = Reference::default();
        for chunk in big.as_bytes().chunks(1024) {
            reference.push(std::str::from_utf8(chunk).unwrap());
        }
        eprintln!(
            "BENCH sse (old) one 4MB frame in 1KB chunks {:?}",
            start.elapsed()
        );

        let many: String = (0..20_000)
            .map(|i| format!("event: response.output_text.delta\ndata: {{\"delta\":\"{i}\"}}\n\n"))
            .collect();
        let start = std::time::Instant::now();
        let mut decoder = SseDecoder::new();
        assert_eq!(decoder.push(many.as_bytes()).len(), 20_000);
        eprintln!(
            "BENCH sse 20k frames in one chunk ({} KB) {:?}",
            many.len() >> 10,
            start.elapsed()
        );
        let start = std::time::Instant::now();
        assert_eq!(Reference::default().push(&many).len(), 20_000);
        eprintln!(
            "BENCH sse (old) 20k frames in one chunk {:?}",
            start.elapsed()
        );

        let start = std::time::Instant::now();
        let mut decoder = SseDecoder::new();
        let mut n = 0;
        for chunk in many.as_bytes().chunks(16 << 10) {
            n += decoder.push(chunk).len();
        }
        assert_eq!(n, 20_000);
        eprintln!("BENCH sse 20k frames in 16KB chunks {:?}", start.elapsed());
        let start = std::time::Instant::now();
        let mut reference = Reference::default();
        let mut n = 0;
        for chunk in many.as_bytes().chunks(16 << 10) {
            n += reference.push(std::str::from_utf8(chunk).unwrap()).len();
        }
        assert_eq!(n, 20_000);
        eprintln!(
            "BENCH sse (old) 20k frames in 16KB chunks {:?}",
            start.elapsed()
        );
    }

    fn event(name: &str, data: &str) -> SseEvent {
        SseEvent {
            name: Some(name.to_string()),
            data: data.to_string(),
        }
    }

    #[test]
    fn frames_arrive_whole_even_when_the_bytes_do_not() {
        let mut decoder = SseDecoder::new();
        assert!(
            decoder
                .push(b"event: response.output_text.delta\ndata: {\"delta\":")
                .is_empty(),
            "半帧不吐出来"
        );
        let frames = decoder.push("\"好\"}\n\nevent: response.completed\ndata: {}\n\n".as_bytes());
        assert_eq!(
            frames,
            vec![
                event("response.output_text.delta", "{\"delta\":\"好\"}"),
                event("response.completed", "{}"),
            ]
        );
    }

    #[test]
    fn a_character_split_across_chunks_is_not_garbled() {
        let bytes = "event: e\ndata: {\"delta\":\"定时清理\"}\n\n".as_bytes();
        // 每一个切口都试一遍，包括切在汉字的第 1、2 个字节之后。
        for cut in 1..bytes.len() {
            let mut decoder = SseDecoder::new();
            let mut frames = decoder.push(&bytes[..cut]);
            frames.extend(decoder.push(&bytes[cut..]));
            assert_eq!(
                frames,
                vec![event("e", "{\"delta\":\"定时清理\"}")],
                "切在第 {cut} 个字节"
            );
            assert!(!decoder.has_trailing_bytes());
        }
    }

    #[test]
    fn one_byte_at_a_time_still_decodes() {
        let bytes = "data: 靓仔，worker 全部清理完了\n\n".as_bytes();
        let mut decoder = SseDecoder::new();
        let mut frames = Vec::new();
        for byte in bytes {
            frames.extend(decoder.push(std::slice::from_ref(byte)));
        }
        assert_eq!(frames[0].data, "靓仔，worker 全部清理完了");
    }

    #[test]
    fn truly_invalid_bytes_become_a_replacement_and_do_not_stall() {
        let mut decoder = SseDecoder::new();
        let frames = decoder.push(b"data: a\xffb\n\n");
        assert_eq!(frames[0].data, "a\u{FFFD}b");
        assert!(!decoder.has_trailing_bytes());
    }

    #[test]
    fn a_half_character_left_at_the_end_is_visible() {
        let mut decoder = SseDecoder::new();
        decoder.push(&"data: 好".as_bytes()[..7]);
        assert!(decoder.has_trailing_bytes());
    }

    #[test]
    fn a_frame_without_an_event_line_still_carries_its_payload() {
        let mut decoder = SseDecoder::new();
        let frames = decoder.push(b"data: {\"type\":\"response.completed\"}\n\n");
        assert_eq!(
            frames,
            vec![SseEvent {
                name: None,
                data: "{\"type\":\"response.completed\"}".into()
            }]
        );
    }

    #[test]
    fn crlf_and_comment_lines_are_handled() {
        let mut decoder = SseDecoder::new();
        let frames = decoder.push(b": keep-alive\r\n\r\nevent: error\r\ndata: x\r\n\r\n");
        assert_eq!(frames, vec![event("error", "x")]);
    }

    #[test]
    fn a_multi_line_data_event_is_joined() {
        let mut decoder = SseDecoder::new();
        let frames = decoder.push(b"event: e\ndata: one\ndata: two\n\n");
        assert_eq!(frames, vec![event("e", "one\ntwo")]);
    }

    #[test]
    fn a_trailing_done_frame_is_left_for_the_protocol_adapter() {
        let mut decoder = SseDecoder::new();
        assert_eq!(
            decoder.push(b"data: [DONE]\n\n"),
            vec![SseEvent {
                name: None,
                data: "[DONE]".into(),
            }]
        );
    }

    #[test]
    fn a_half_frame_left_in_the_buffer_is_visible() {
        let mut decoder = SseDecoder::new();
        decoder.push(b"event: response.completed\ndata: {\"a\":");
        assert!(decoder.has_trailing_bytes());
    }
}

/// 解码与网络分段无关（docs/invariants.md D-1）：同一串字节任意切开喂进去，吐出的帧和剩下的
/// 尾巴都与一口气喂进去相同。
#[cfg(test)]
mod props {
    use proptest::prelude::*;

    use super::*;

    /// 由 SSE 碎片拼成的字节流：换行、回车、字段、汉字、坏字节（0xFF）、半个汉字。
    fn stream() -> impl Strategy<Value = Vec<u8>> {
        let pieces: Vec<&'static [u8]> = vec![
            b"\n",
            b"\r\n",
            b"\r",
            b"data: ",
            b"data:x",
            b"event: e",
            b"id: 7",
            b": ping",
            "好".as_bytes(),
            b"\xff",
            b"\xe5\xa5",
            b"{\"a\":1}",
            b" ",
        ];
        proptest::collection::vec(proptest::sample::select(pieces), 0..40)
            .prop_map(|parts| parts.concat())
    }

    /// 在任意位置切开。
    fn split(bytes: &[u8], mut cuts: Vec<usize>) -> Vec<&[u8]> {
        cuts.iter_mut().for_each(|cut| *cut %= bytes.len() + 1);
        cuts.sort_unstable();
        let mut out = Vec::new();
        let mut from = 0;
        for cut in cuts {
            out.push(&bytes[from..cut]);
            from = cut;
        }
        out.push(&bytes[from..]);
        out
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(2000))]

        #[test]
        fn any_chunking_decodes_the_same_frames(
            bytes in stream(),
            cuts in proptest::collection::vec(any::<usize>(), 0..8),
        ) {
            let mut whole = SseDecoder::new();
            let expected = whole.push(&bytes);
            let mut chunked = SseDecoder::new();
            let mut frames = Vec::new();
            for chunk in split(&bytes, cuts) {
                frames.extend(chunked.push(chunk));
            }
            prop_assert_eq!(frames, expected);
            prop_assert_eq!(chunked.has_trailing_bytes(), whole.has_trailing_bytes());
        }
    }
}
