use super::{ContentBlock, EntryId, EntryRecord, Message};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkingMemory {
    pub goal: String,
    #[serde(default)]
    pub constraints: Vec<String>,
    #[serde(default)]
    pub facts: Vec<Evidence>,
    #[serde(default)]
    pub decisions: Vec<String>,
    #[serde(default)]
    pub todo: Vec<String>,
    #[serde(default)]
    pub next: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Evidence {
    pub entry: EntryId,
    pub quote: String,
}

impl WorkingMemory {
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.goal.trim().is_empty() {
            return Err("工作记忆需要非空 goal");
        }
        if serde_json::to_vec(self).unwrap().len() > 4096 || self.facts.len() > 16 {
            return Err("工作记忆最多 4096 字节、16 条事实");
        }
        Ok(())
    }
}

impl Evidence {
    pub fn matches(&self, record: &EntryRecord) -> bool {
        self.entry == record.id
            && !self.quote.trim().is_empty()
            && record.kind == "komo.tool-result"
            && record
                .data
                .as_ref()
                .and_then(|v| v.get("harness"))
                .is_none()
            && matches!(record.model.as_deref(), Some([Message::ToolResult(result)])
                if !result.is_error && result.content.iter().any(|block|
                    matches!(block, ContentBlock::Text { text, .. } if text.contains(&self.quote))))
    }
}
