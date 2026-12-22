//! Hindsight（vectorize-io/hindsight，自建服务）：komo 唯一的记忆后端（`docs/lean.md` §5）。
//!
//! 用到它的四个接口（按 1.2.1 的 HTTP API，本机实测过形状）：
//!
//! - 召回 `POST /v1/default/banks/{bank}/memories/recall`：`results[]` 里有 `id / text / tags / scores.final`；
//! - 清单 `GET …/memories/list?state=valid&limit&offset&q`：`items[]`（多带 `fact_type / date`）与 `total`，记忆页只读展示；
//!   `q` 是正文子串筛选，它自己说是扫全 bank 的，只给人翻看用；
//! - 写入 `POST …/memories`：交一段正文，`document_id` 是幂等键（同一个键再交是覆盖），`async = true`
//!   让它排队提取、立刻返回。bank 不存在时先 `PUT …/banks/{bank}` 建一个（建过的再 PUT 只是更新名字）。
//!
//! 作用域用标签表示：`scope:personal`、`scope:agent:<id>`……写入时打一个；召回时按放行的作用域转成标签、任一命中
//! 即可。会话放行列表为空（共享、没写 `memory_scope`）时只查 `scope:personal`——共享写入的都是它，`agent:*` 本来
//! 就不该被看到；操作者（[`Scopes::All`]）不带标签筛。

use std::str::FromStr;
use std::time::Duration;

use async_trait::async_trait;
use jiff::Timestamp;
use komo_kernel::protocol::config::HindsightConfig;
use komo_kernel::types::memory::MemoryScope;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::OnceCell;

use super::backend::{Backend, BackendError, Fact, Page, Retain, Scopes};

/// 单次请求的上限。
const CALL_TIMEOUT: Duration = Duration::from_secs(15);
/// 召回给它的 token 预算：只取前几条，不必让它多拼。
const RECALL_TOKENS: u32 = 2048;

pub(crate) struct Hindsight {
    http: reqwest::Client,
    /// `{url}/v1/default/banks/{bank}`。
    base: String,
    bank: String,
    bank_ready: OnceCell<()>,
    /// 召回的重排分数下限（`HindsightConfig::min_reranker`）。
    min_reranker: f64,
}

impl std::fmt::Debug for Hindsight {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Hindsight")
            .field("base", &self.base)
            .finish_non_exhaustive()
    }
}

impl Hindsight {
    pub(crate) fn new(config: &HindsightConfig) -> Self {
        Hindsight {
            http: reqwest::Client::new(),
            base: format!(
                "{}/v1/default/banks/{}",
                config.url.trim_end_matches('/'),
                config.bank
            ),
            bank: config.bank.clone(),
            bank_ready: OnceCell::new(),
            min_reranker: config.min_reranker,
        }
    }

    async fn send(
        &self,
        request: reqwest::RequestBuilder,
    ) -> Result<reqwest::Response, BackendError> {
        request
            .timeout(CALL_TIMEOUT)
            .send()
            .await
            .map_err(|error| BackendError(format!("hindsight 连不上：{error}")))
    }

    async fn json(response: reqwest::Response) -> Result<Value, BackendError> {
        let status = response.status();
        let body = response
            .bytes()
            .await
            .map_err(|error| BackendError(format!("hindsight 响应读不完：{error}")))?;
        if !status.is_success() {
            return Err(BackendError(format!(
                "hindsight 回了 {status}：{}",
                String::from_utf8_lossy(&body)
                    .chars()
                    .take(200)
                    .collect::<String>()
            )));
        }
        serde_json::from_slice(&body)
            .map_err(|error| BackendError(format!("hindsight 响应解析不了：{error}")))
    }

    /// bank 不存在就建；建过的 PUT 只是更新名字。每个进程只做一次。
    async fn ensure_bank(&self) -> Result<(), BackendError> {
        self.bank_ready
            .get_or_try_init(|| async {
                let response = self
                    .send(
                        self.http
                            .put(&self.base)
                            .json(&json!({ "name": format!("komo {}", self.bank) })),
                    )
                    .await?;
                Self::json(response).await.map(|_| ())
            })
            .await
            .map(|_| ())
    }
}

#[derive(Debug, Deserialize)]
struct Wire {
    id: String,
    text: String,
    #[serde(default)]
    tags: Option<Vec<String>>,
    #[serde(default)]
    scores: Option<Scores>,
    /// 清单带 `fact_type`，召回带 `type`：`world` / `experience` / `observation`。
    #[serde(default, alias = "type")]
    fact_type: Option<String>,
    /// 清单带：它记下的事发生的时刻（RFC 3339）。
    #[serde(default)]
    date: Option<String>,
    /// 召回可能带的事件起点（1.2.1 文档里有，未对真服务核实，读不出来就当没有）。
    #[serde(default)]
    occurred_start: Option<String>,
}

#[derive(Debug, Deserialize)]
struct Scores {
    #[serde(default, rename = "final")]
    total: Option<f64>,
}

impl Wire {
    /// 写入时打的作用域标签；没有或读不出来按 Personal。
    fn scope(&self) -> MemoryScope {
        self.tags
            .iter()
            .flatten()
            .find_map(|tag| tag.strip_prefix("scope:"))
            .and_then(|raw| MemoryScope::from_str(raw).ok())
            .unwrap_or(MemoryScope::Personal)
    }

    fn into_fact(self) -> Fact {
        Fact {
            scope: self.scope(),
            at: self
                .date
                .as_deref()
                .or(self.occurred_start.as_deref())
                .and_then(|at| at.parse::<Timestamp>().ok()),
            score: self.scores.and_then(|scores| scores.total),
            kind: self.fact_type,
            id: self.id,
            text: self.text,
        }
    }
}

pub(crate) fn scope_tag(scope: &MemoryScope) -> String {
    format!("scope:{scope}")
}

/// 放行的作用域 → 召回时的标签（任一命中）；`None` = 不筛。
fn recall_tags(scopes: &Scopes) -> Option<Vec<String>> {
    match scopes {
        Scopes::All => None,
        Scopes::Only(scopes) if scopes.is_empty() => Some(vec![scope_tag(&MemoryScope::Personal)]),
        Scopes::Only(scopes) => Some(scopes.iter().map(scope_tag).collect()),
    }
}

#[async_trait]
impl Backend for Hindsight {
    fn name(&self) -> &str {
        "hindsight"
    }

    async fn recall(
        &self,
        text: &str,
        scopes: &Scopes,
        limit: u32,
    ) -> Result<Vec<Fact>, BackendError> {
        #[derive(Deserialize)]
        struct Recalled {
            results: Vec<Wire>,
        }
        let mut body = json!({
            "query": text,
            "max_tokens": RECALL_TOKENS,
            "min_scores": { "reranker": self.min_reranker },
        });
        if let Some(tags) = recall_tags(scopes) {
            body["tags"] = json!(tags);
            body["tags_match"] = json!("any");
        }
        let response = self
            .send(
                self.http
                    .post(format!("{}/memories/recall", self.base))
                    .json(&body),
            )
            .await?;
        let recalled: Recalled = serde_json::from_value(Self::json(response).await?)
            .map_err(|error| BackendError(format!("hindsight 召回结果解析不了：{error}")))?;
        Ok(recalled
            .results
            .into_iter()
            .take(limit as usize)
            .map(Wire::into_fact)
            .collect())
    }

    async fn retain(&self, item: &Retain<'_>) -> Result<(), BackendError> {
        self.ensure_bank().await?;
        let mut tags = vec![scope_tag(&item.scope)];
        tags.extend(item.tags.iter().cloned());
        let metadata: serde_json::Map<String, Value> = item
            .metadata
            .iter()
            .map(|(key, value)| (key.clone(), Value::from(value.clone())))
            .collect();
        let response = self
            .send(
                self.http
                    .post(format!("{}/memories", self.base))
                    .json(&json!({
                        "items": [{
                            "content": item.text,
                            "timestamp": item.at.to_string(),
                            "context": item.context,
                            "document_id": item.key,
                            "tags": tags,
                            "metadata": metadata,
                        }],
                        "async": true,
                    })),
            )
            .await?;
        Self::json(response).await.map(|_| ())
    }

    async fn list(&self, query: &str, limit: u32, offset: u32) -> Result<Page, BackendError> {
        #[derive(Deserialize)]
        struct Listed {
            items: Vec<Wire>,
            #[serde(default)]
            total: u64,
        }
        let mut params = vec![
            ("state", "valid".to_string()),
            ("limit", limit.to_string()),
            ("offset", offset.to_string()),
        ];
        if !query.trim().is_empty() {
            params.push(("q", query.trim().to_string()));
        }
        let url = reqwest::Url::parse_with_params(&format!("{}/memories/list", self.base), &params)
            .map_err(|error| BackendError(format!("hindsight 地址拼不成：{error}")))?;
        let response = self.send(self.http.get(url)).await?;
        let listed: Listed = serde_json::from_value(Self::json(response).await?)
            .map_err(|error| BackendError(format!("hindsight 清单解析不了：{error}")))?;
        Ok(Page {
            items: listed.items.into_iter().map(Wire::into_fact).collect(),
            total: listed.total,
        })
    }

    async fn rewrite_tag(&self, old_tag: &str, new_tag: &str) -> Result<usize, BackendError> {
        if old_tag == new_tag {
            return Ok(0);
        }
        #[derive(Deserialize)]
        struct DocItem {
            id: String,
        }
        #[derive(Deserialize)]
        struct DocPage {
            #[serde(default)]
            items: Vec<DocItem>,
        }
        let mut updated = 0usize;
        let mut seen = std::collections::BTreeSet::new();
        loop {
            let url = reqwest::Url::parse_with_params(
                &format!("{}/documents", self.base),
                &[
                    ("tags", old_tag),
                    ("tags_match", "any"),
                    ("limit", "200"),
                    ("offset", "0"),
                ],
            )
            .map_err(|error| BackendError(format!("hindsight 地址拼不成：{error}")))?;
            let response = self.send(self.http.get(url)).await?;
            let page: DocPage = serde_json::from_value(Self::json(response).await?)
                .map_err(|error| BackendError(format!("hindsight 文档列表解析不了：{error}")))?;
            let mut progressed = false;
            for item in page.items {
                if !seen.insert(item.id.clone()) {
                    continue;
                }
                let patch_url = format!("{}/documents/{}", self.base, item.id);
                let resp = self
                    .send(self.http.patch(patch_url).json(&json!({
                        "remove_tags": [old_tag],
                        "add_tags": [new_tag],
                    })))
                    .await?;
                Self::json(resp).await?;
                updated += 1;
                progressed = true;
            }
            if !progressed {
                break;
            }
        }
        Ok(updated)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};

    use super::*;

    /// 假的 Hindsight：记下请求体，按固定数据回话。纯 `tokio::net::TcpListener`。
    #[derive(Clone, Default)]
    struct Fake {
        seen: Arc<Mutex<Vec<(String, Value)>>>,
    }

    fn install_crypto() {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            #[allow(deprecated)]
            let _ = rustls::crypto::ring::default_provider().install_default();
        });
    }

    async fn start() -> (Fake, Hindsight) {
        install_crypto();
        let fake = Fake::default();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server_fake = fake.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let fake = server_fake.clone();
                tokio::spawn(async move {
                    let _ = handle_connection(stream, fake).await;
                });
            }
        });
        let hindsight = Hindsight::new(&HindsightConfig {
            url,
            bank: "komo".into(),
            min_reranker: 0.4,
        });
        (fake, hindsight)
    }

    async fn handle_connection(mut stream: TcpStream, fake: Fake) -> std::io::Result<()> {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        let header_end = loop {
            let n = stream.read(&mut chunk).await?;
            if n == 0 {
                return Ok(());
            }
            buf.extend_from_slice(&chunk[..n]);
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos + 4;
            }
        };
        let header_text = String::from_utf8_lossy(&buf[..header_end]);
        let mut lines = header_text.split("\r\n");
        let request_line = lines.next().unwrap_or_default();
        let mut parts = request_line.split_whitespace();
        let method = parts.next().unwrap_or_default();
        let target = parts.next().unwrap_or_default();
        let mut content_length = 0usize;
        for line in lines {
            if let Some((name, value)) = line.split_once(':')
                && name.trim().eq_ignore_ascii_case("content-length")
            {
                content_length = value.trim().parse().unwrap_or(0);
            }
        }
        let mut body = buf[header_end..].to_vec();
        while body.len() < content_length {
            let n = stream.read(&mut chunk).await?;
            if n == 0 {
                break;
            }
            body.extend_from_slice(&chunk[..n]);
        }
        body.truncate(content_length);

        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        let base = "/v1/default/banks/komo";
        let response = match (method, path) {
            ("PUT", p) if p == base => {
                let json_body: Value = serde_json::from_slice(&body).unwrap();
                Some(bank(&fake, json_body))
            }
            ("POST", p) if p == format!("{base}/memories") => {
                let json_body: Value = serde_json::from_slice(&body).unwrap();
                Some(retain(&fake, json_body))
            }
            ("POST", p) if p == format!("{base}/memories/recall") => {
                let json_body: Value = serde_json::from_slice(&body).unwrap();
                Some(recall(&fake, json_body))
            }
            ("GET", p) if p == format!("{base}/memories/list") => {
                Some(list(&fake, parse_query(query)))
            }
            ("GET", p) if p == format!("{base}/documents") => {
                Some(list_docs(&fake, parse_query(query)))
            }
            ("PATCH", p) => p
                .strip_prefix(&format!("{base}/documents/"))
                .filter(|id| !id.is_empty() && !id.contains('/'))
                .map(|id| {
                    let json_body: Value = serde_json::from_slice(&body).unwrap();
                    patch_doc(&fake, id.to_owned(), json_body)
                }),
            _ => None,
        };
        let (status, payload) = match response {
            Some(value) => ("200 OK", serde_json::to_vec(&value).unwrap()),
            None => ("404 Not Found", b"{}".to_vec()),
        };
        let head = format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            payload.len()
        );
        stream.write_all(head.as_bytes()).await?;
        stream.write_all(&payload).await?;
        stream.flush().await
    }

    fn parse_query(query: &str) -> HashMap<String, String> {
        let mut out = HashMap::new();
        for pair in query.split('&').filter(|p| !p.is_empty()) {
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            out.insert(percent_decode(key), percent_decode(value));
        }
        out
    }

    fn percent_decode(raw: &str) -> String {
        let bytes = raw.as_bytes();
        let mut out = Vec::with_capacity(bytes.len());
        let mut i = 0;
        while i < bytes.len() {
            match bytes[i] {
                b'+' => {
                    out.push(b' ');
                    i += 1;
                }
                b'%' if i + 2 < bytes.len() => {
                    let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok();
                    if let Some(byte) = hex.and_then(|s| u8::from_str_radix(s, 16).ok()) {
                        out.push(byte);
                        i += 3;
                    } else {
                        out.push(bytes[i]);
                        i += 1;
                    }
                }
                byte => {
                    out.push(byte);
                    i += 1;
                }
            }
        }
        String::from_utf8_lossy(&out).into_owned()
    }

    fn bank(fake: &Fake, body: Value) -> Value {
        fake.seen.lock().unwrap().push(("bank".into(), body));
        json!({ "bank_id": "komo" })
    }

    fn retain(fake: &Fake, body: Value) -> Value {
        fake.seen.lock().unwrap().push(("retain".into(), body));
        json!({ "success": true, "bank_id": "komo", "items_count": 1, "async": true })
    }

    fn recall(fake: &Fake, body: Value) -> Value {
        fake.seen.lock().unwrap().push(("recall".into(), body));
        json!({ "results": [
            { "id": "a", "text": "发布工单 Platform 选 saas", "type": "world",
              "tags": ["scope:personal"], "scores": { "final": 1.2 }, "brand_new": 1 },
            { "id": "b", "text": "私有的", "tags": ["scope:agent:helper"] },
            { "id": "c", "text": "第三条" },
        ]})
    }

    fn list(fake: &Fake, params: HashMap<String, String>) -> Value {
        fake.seen
            .lock()
            .unwrap()
            .push(("list".into(), json!(params)));
        json!({ "items": [
            { "id": "a", "text": "发布工单 Platform 选 saas", "fact_type": "world",
              "date": "2026-11-18T08:08:00.030000+00:00", "tags": ["scope:personal"], "state": "valid" },
            { "id": "b", "text": "助手的私事", "fact_type": "observation", "date": "不是时间",
              "tags": ["scope:agent:helper"] },
        ], "total": 42, "limit": 2, "offset": 10 })
    }

    fn helper() -> MemoryScope {
        MemoryScope::Agent {
            agent_id: "helper".into(),
        }
    }

    #[tokio::test]
    async fn recall_maps_scopes_to_tags_and_reads_scores_and_scopes_back() {
        let (fake, hindsight) = start().await;
        let hits = hindsight
            .recall("发布工单", &Scopes::Only(vec![]), 2)
            .await
            .unwrap();
        assert_eq!(hits.len(), 2, "按 limit 截");
        assert_eq!(hits[0].id, "a");
        assert_eq!(hits[0].score, Some(1.2));
        assert_eq!(hits[0].kind.as_deref(), Some("world"));
        assert_eq!(hits[0].scope, MemoryScope::Personal);
        assert_eq!(hits[1].scope, helper());
        hindsight
            .recall("x", &Scopes::Only(vec![helper()]), 5)
            .await
            .unwrap();
        hindsight.recall("x", &Scopes::All, 5).await.unwrap();
        let seen = fake.seen.lock().unwrap().clone();
        assert_eq!(
            seen[0].1["tags"],
            json!(["scope:personal"]),
            "共享召回只查 personal"
        );
        assert_eq!(seen[1].1["tags"], json!(["scope:agent:helper"]));
        assert_eq!(seen[1].1["tags_match"], "any");
        assert_eq!(
            seen[1].1["min_scores"]["reranker"],
            json!(0.4),
            "重排下限取自配置"
        );
        assert!(
            seen[2].1.get("tags").is_none(),
            "操作者不按作用域筛：{}",
            seen[2].1
        );
    }

    #[tokio::test]
    async fn retain_creates_the_bank_once_and_keys_the_item() {
        let (fake, hindsight) = start().await;
        for _ in 0..2 {
            hindsight
                .retain(&Retain {
                    key: "sess-1:run-1".into(),
                    text: "[用户] 以后都选 saas",
                    scope: MemoryScope::Personal,
                    tags: vec!["origin:builtin".into()],
                    context: "一段会话".into(),
                    at: jiff::Timestamp::UNIX_EPOCH,
                    metadata: vec![("session".into(), "sess-1".into())],
                })
                .await
                .unwrap();
        }
        let seen = fake.seen.lock().unwrap().clone();
        let kinds: Vec<&str> = seen.iter().map(|(kind, _)| kind.as_str()).collect();
        assert_eq!(kinds, vec!["bank", "retain", "retain"], "bank 只建一次");
        let item = &seen[1].1["items"][0];
        assert_eq!(item["document_id"], "sess-1:run-1");
        assert_eq!(item["tags"], json!(["scope:personal", "origin:builtin"]));
        assert_eq!(item["content"], "[用户] 以后都选 saas");
        assert_eq!(item["context"], "一段会话");
        assert_eq!(item["metadata"]["session"], "sess-1");
        assert_eq!(seen[1].1["async"], true);
    }

    #[tokio::test]
    async fn list_asks_for_valid_facts_and_reads_kind_time_and_scope() {
        let (fake, hindsight) = start().await;
        let page = hindsight.list(" saas ", 2, 10).await.unwrap();
        assert_eq!(page.total, 42, "总数是全部符合的，不只这一页");
        assert_eq!(page.items.len(), 2);
        assert_eq!(page.items[0].kind.as_deref(), Some("world"));
        assert_eq!(
            page.items[0].at.map(|at| at.as_second()),
            Some(1_794_989_280)
        );
        assert_eq!(page.items[1].at, None, "读不出来的时间不编");
        assert_eq!(page.items[1].scope, helper());
        hindsight.list("  ", 50, 0).await.unwrap();
        let seen = fake.seen.lock().unwrap().clone();
        assert_eq!(
            seen[0].1,
            json!({ "state": "valid", "limit": "2", "offset": "10", "q": "saas" })
        );
        assert!(seen[1].1.get("q").is_none(), "空查询不带 q");
    }

    #[tokio::test]
    async fn a_dead_server_reports_unreachable() {
        install_crypto();
        let hindsight = Hindsight::new(&HindsightConfig {
            url: "http://127.0.0.1:9".into(),
            bank: "komo".into(),
            min_reranker: 0.3,
        });
        let error = hindsight.recall("x", &Scopes::All, 3).await.unwrap_err();
        assert!(error.0.contains("连不上"), "{error}");
    }

    fn list_docs(fake: &Fake, params: HashMap<String, String>) -> Value {
        let count = fake
            .seen
            .lock()
            .unwrap()
            .iter()
            .filter(|(k, _)| k == "patch_doc")
            .count();
        fake.seen
            .lock()
            .unwrap()
            .push(("list_docs".into(), json!(params)));
        if count == 0 {
            json!({ "items": [{ "id": "doc-1" }, { "id": "doc-2" }], "total": 2 })
        } else {
            json!({ "items": [], "total": 0 })
        }
    }

    fn patch_doc(fake: &Fake, id: String, body: Value) -> Value {
        fake.seen
            .lock()
            .unwrap()
            .push(("patch_doc".into(), json!({ "id": id, "body": body })));
        json!({ "success": true, "document_id": id, "tags": body["add_tags"] })
    }

    #[tokio::test]
    async fn rewrite_tag_patches_matching_documents() {
        let (fake, hindsight) = start().await;
        let count = hindsight
            .rewrite_tag("scope:agent:assistant", "scope:agent:019a-uuid")
            .await
            .unwrap();
        assert_eq!(count, 2);
        let seen = fake.seen.lock().unwrap().clone();
        let patches: Vec<_> = seen
            .iter()
            .filter(|(k, _)| k == "patch_doc")
            .map(|(_, v)| v.clone())
            .collect();
        assert_eq!(patches.len(), 2);
        assert_eq!(patches[0]["id"], "doc-1");
        assert_eq!(
            patches[0]["body"]["remove_tags"],
            json!(["scope:agent:assistant"])
        );
        assert_eq!(
            patches[0]["body"]["add_tags"],
            json!(["scope:agent:019a-uuid"])
        );
    }

    /// 对一台真的 Hindsight 走一遍：`KOMO_TEST_HINDSIGHT_URL=http://localhost:8888 cargo test -p komo-app
    /// --lib hindsight -- --ignored`。用一个临时 bank，跑完删掉。写入是排队提取的，召回最多等一分钟。
    #[tokio::test]
    #[ignore = "要一台在跑的 Hindsight"]
    async fn against_a_real_server() {
        install_crypto();
        let Ok(url) = std::env::var("KOMO_TEST_HINDSIGHT_URL") else {
            return;
        };
        let bank = format!("komo-test-{}", std::process::id());
        let hindsight = Hindsight::new(&HindsightConfig {
            url: url.clone(),
            bank: bank.clone(),
            min_reranker: 0.0,
        });
        hindsight
            .retain(&Retain {
                key: "sess-live:run-1".into(),
                text: "[用户] 以后发布工单 Platform 都选 saas。\n[助手] 好的。",
                scope: MemoryScope::Personal,
                tags: Vec::new(),
                context: "komo 会话的一段".into(),
                at: jiff::Timestamp::now(),
                metadata: Vec::new(),
            })
            .await
            .unwrap();
        let mut hits = Vec::new();
        for _ in 0..60 {
            hits = hindsight
                .recall("发布工单选哪个平台", &Scopes::Only(vec![]), 5)
                .await
                .unwrap();
            if !hits.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        let private = hindsight
            .recall("发布工单选哪个平台", &Scopes::Only(vec![helper()]), 5)
            .await
            .unwrap();
        let _ = reqwest::Client::new()
            .delete(format!(
                "{}/v1/default/banks/{bank}",
                url.trim_end_matches('/')
            ))
            .send()
            .await;
        assert!(!hits.is_empty(), "一分钟内没召回到");
        assert!(hits[0].text.contains("saas"), "{hits:?}");
        assert_eq!(hits[0].scope, MemoryScope::Personal);
        assert!(private.is_empty(), "别的作用域查不到：{private:?}");
    }
}
