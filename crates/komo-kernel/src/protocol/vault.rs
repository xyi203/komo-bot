//! 保险库的线格式（`docs/vault.md` §5）：`GET /v1/vault`、`PUT|DELETE /v1/vault/{name}`。
//!
//! 值只从 `PUT` 进来，没有任何一个回应带值。

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::types::ids::SessionId;

/// 填写卡的两种答复。要密钥的问题只收这两句，别的一律拒绝：免得有人把密钥本身当答复发进来。
pub const SECRET_SAVED: &str = "已存进保险库";
pub const SECRET_DECLINED: &str = "先不给";

/// 清单里的一条密钥，不带值。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct VaultSecret {
    /// 也是命令里的环境变量名。
    pub name: String,
    /// 做什么用，Bot 看得到。没写是空串。
    pub note: String,
    /// 能用它的 Bot 的 id；空 = 全部。
    pub bots: Vec<String>,
    #[cfg_attr(feature = "ts", ts(type = "string"))]
    pub updated_at: Timestamp,
    /// 打不开了（解锁用的文件不在），要重新填一次。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>"))]
    pub sealed: bool,
}

/// `GET /v1/vault`，也是改动之后的回应。按名字排好。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct VaultResponse {
    pub secrets: Vec<VaultSecret>,
}

/// `GET /v1/vault` 的查询：带 `session` 时只列那个会话能用的。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultListQuery {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionId>,
}

/// `PUT /v1/vault/{name}`：存一条，同名的换掉。没给的字段不动。`Debug` 不印值。
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(optional_fields))]
pub struct VaultPutRequest {
    /// 新建时必给。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// 空 = 全部。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bots: Option<Vec<String>>,
}

impl std::fmt::Debug for VaultPutRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VaultPutRequest")
            .field("value", &self.value.as_ref().map(|_| "…"))
            .field("note", &self.note)
            .field("bots", &self.bots)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_never_prints_the_value() {
        let request = VaultPutRequest {
            value: Some("fake-secret".into()),
            ..Default::default()
        };
        assert!(!format!("{request:?}").contains("fake-secret"));
    }
}
