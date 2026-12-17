//! codemode 的 `store` / `load`（`docs/codemode.md` §6「store / load」）：同一会话跨脚本保存的小状态，照 pi codemode。
//!
//! 存成会话（conversation）作用域的一个 document `komo.codemode.store`：`{ "values": { 键: JSON 文本 } }`。
//! 每个对话会话、每个 worker 各一份；Gateway 重启后仍在；会话永久删除（purge）时随会话的行一起删。
//!
//! 脚本开始时把整份交给 worker（脚本里 `load()` 读的是这份快照加上本脚本自己的写入），脚本**成功结束**
//! 才把它的写入（同一个键只留最后一次）按键合并进当前值提交——失败、被停、被 Gateway 重启打断的一个都
//! 不提交。同一会话里并发的脚本（比如一段已让出的还在跑）按键后写的赢。

use std::collections::BTreeMap;

use komo_kernel::durable::{ConversationId, DocumentAddress, DocumentScope};
use serde_json::{Value, json};

use crate::durable::error::DurableError;
use crate::durable::runtime::DetachedRuntime;

pub const STORE_DOC: &str = "komo.codemode.store";
const STORE_VERSION: u32 = 1;
/// 全部键与 JSON 文本合计的字符数上限（JS 字符串长度，UTF-16）。脚本里写入时已查过；并发脚本合并后
/// 仍可能越过，提交时再查一次。单值上限 256Ki 只在脚本里查。
pub const STORE_TOTAL_MAX: usize = 1 << 20;

pub fn address(conversation: ConversationId) -> DocumentAddress {
    DocumentAddress {
        kind: STORE_DOC.to_owned(),
        scope: DocumentScope::Conversation { conversation },
        key: None,
    }
}

fn decode(value: Value) -> BTreeMap<String, String> {
    value
        .get("values")
        .and_then(Value::as_object)
        .map(|values| {
            values
                .iter()
                .filter_map(|(key, json)| Some((key.clone(), json.as_str()?.to_owned())))
                .collect()
        })
        .unwrap_or_default()
}

fn chars(text: &str) -> usize {
    text.encode_utf16().count()
}

/// 这个会话现在存着的（键 → JSON 文本）。
pub async fn load(host: &DetachedRuntime) -> Result<BTreeMap<String, String>, DurableError> {
    let address = address(host.conversation());
    host.commit(move |tx| {
        Box::pin(async move {
            Ok(tx
                .document(&address)
                .await?
                .map(|(_, value)| decode(value))
                .unwrap_or_default())
        })
    })
    .await
}

/// 提交一段成功结束的脚本的写入（`None` = 删键）。合并后超总量就整笔不提交，返回说明。
pub async fn commit(
    host: &DetachedRuntime,
    writes: BTreeMap<String, Option<String>>,
) -> Result<(), String> {
    if writes.is_empty() {
        return Ok(());
    }
    let address = address(host.conversation());
    host.commit(move |tx| {
        Box::pin(async move {
            let mut values = tx
                .document(&address)
                .await?
                .map(|(_, value)| decode(value))
                .unwrap_or_default();
            for (key, json) in writes {
                match json {
                    Some(json) => values.insert(key, json),
                    None => values.remove(&key),
                };
            }
            let total: usize = values.iter().map(|(k, v)| chars(k) + chars(v)).sum();
            if total > STORE_TOTAL_MAX {
                return Err(DurableError::rejected(format!(
                    "和同一会话里别的脚本的写入合起来超过 {STORE_TOTAL_MAX} 个字符"
                )));
            }
            if values.is_empty() {
                tx.retire_document(&address).await?;
            } else {
                tx.put_document(address, STORE_VERSION, json!({ "values": values }))
                    .await?;
            }
            Ok(())
        })
    })
    .await
    .map_err(|error| error.to_string())
}
