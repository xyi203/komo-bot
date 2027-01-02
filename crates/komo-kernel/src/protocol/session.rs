//! Pure wire types for session tree reads, fork and rename; no routes or execution state.

use serde::{Deserialize, Serialize};

use crate::session::SessionEntry;
use crate::types::ids::SessionId;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionTreeResponse {
    pub entries: Vec<SessionEntry>,
    pub leaf_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NavigateSessionResponse {
    pub leaf_id: Option<String>,
    pub editor_text: Option<String>,
    pub cancelled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ForkSessionResponse {
    pub session: SessionId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct NameSessionRequest {
    pub name: String,
}

/// `POST /v1/sessions/{id}/reactions`：给一条消息点表情，或收回。bot 下一轮读得到，不会因此被叫醒。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ReactRequest {
    /// 同一个键只记一次。
    pub request_key: String,
    /// 那条消息的事件 ID（`evt-…`）。
    pub event: String,
    pub emoji: String,
    /// `false` = 收回。
    pub on: bool,
    /// 点的是用户自己说的话，不是 bot 说的。
    pub mine: bool,
    /// 那条消息的开头，给 bot 认是哪一句。
    pub quote: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn session_responses_round_trip_through_public_reexports() {
        let response = crate::protocol::SessionTreeResponse {
            entries: Vec::new(),
            leaf_id: None,
        };
        let value = serde_json::to_value(&response).unwrap();
        assert_eq!(value, json!({"entries": [], "leafId": null}));
        assert_eq!(
            serde_json::from_value::<SessionTreeResponse>(value).unwrap(),
            response
        );
        let response = NavigateSessionResponse {
            leaf_id: Some("a".into()),
            editor_text: Some("edit me".into()),
            cancelled: false,
        };
        assert_eq!(
            serde_json::to_value(response).unwrap(),
            json!({
                "leafId": "a", "editorText": "edit me", "cancelled": false
            })
        );
        let response = ForkSessionResponse {
            session: SessionId::from_raw("fork"),
        };
        assert_eq!(
            serde_json::to_value(response).unwrap(),
            json!({"session": "fork"})
        );
    }
}
