//! 应用里每个工具的四档权限：直接做是「不用问」里的一条规则，每次先问另记一份，不许用是配置里的 `disabled_tools`。

use komo_kernel::protocol::config::app_of;
use komo_kernel::protocol::http::{McpServerView, McpToolView, PermissionKind, ToolPermission};

use super::store::{self, NewRule};
use super::{Cards, app_title, failed};
use crate::error::OperationResult;

/// 应用里的工具按名字认出来的动作。
const VERBS: [(&[&str], &str); 3] = [
    (
        &[
            "delete", "remove", "trash", "purge", "destroy", "wipe", "erase",
        ],
        "删除内容",
    ),
    (&["send", "publish", "forward"], "发送内容"),
    (
        &[
            "pay",
            "purchase",
            "buy",
            "checkout",
            "transfer",
            "refund",
            "charge",
            "subscribe",
        ],
        "花钱",
    ),
];

/// 按工具名认动作。`memo_delete_memo`、`HassListRemoveItem` 都拆成词比。
pub(crate) fn verb(tool: &str) -> Option<&'static str> {
    let mut words: Vec<String> = Vec::new();
    let mut upper = false;
    for ch in tool.chars() {
        if !ch.is_ascii_alphanumeric() {
            words.push(String::new());
        } else {
            if words.is_empty() || ch.is_ascii_uppercase() && !upper {
                words.push(String::new());
            }
            let word = words.last_mut().expect("上面放了一个");
            word.push(ch.to_ascii_lowercase());
        }
        upper = ch.is_ascii_uppercase();
    }
    VERBS
        .iter()
        .find(|(names, _)| words.iter().any(|word| names.contains(&word.as_str())))
        .map(|(_, title)| *title)
}

/// 允许一个工具直接做的那条规则。
pub(crate) fn tool_rule(server: &str, tool: &str) -> NewRule {
    NewRule {
        kind: PermissionKind::App,
        key: tool_key(server, tool),
        label: format!("{}：{tool}", app_title(server)),
    }
}

fn tool_key(server: &str, tool: &str) -> String {
    // 各个 bot 自己连的那几份和全局那份是同一套权限
    format!("{}/{tool}", app_of(server))
}

/// 只是查看。服务器自称只读、做的却是要先问的事，照会修改的算。
fn reads(tool: &McpToolView) -> bool {
    tool.read_only || tool.reads && !tool.outward && verb(&tool.name).is_none()
}

impl Cards {
    /// 这个工具只是查看：只读的 Bot 能用。
    pub(crate) fn only_reads(&self, server: &str, tool: &str) -> bool {
        let views = self.mcp.views();
        let view = views.iter().find(|view| view.name == server);
        view.is_some_and(|view| {
            let mut tools = view.tools.iter();
            tools.any(|listed| listed.name == tool && reads(listed))
        })
    }

    /// 用户把这个工具设成了每次先问。
    pub(crate) async fn always_asks(&self, server: &str, tool: &str) -> OperationResult<bool> {
        let core = self.base.core()?;
        let rules = store::read_rules(&*core.storage).await.map_err(failed)?;
        Ok(rules.ask.contains(&tool_key(server, tool)))
    }

    /// 每台应用此刻的样子，带上每个工具是哪一档。
    pub async fn apps(&self) -> OperationResult<Vec<McpServerView>> {
        let core = self.base.core()?;
        let rules = store::read_rules(&*core.storage).await.map_err(failed)?;
        let mut views = self.mcp.views();
        for view in &mut views {
            for tool in &mut view.tools {
                tool.reads = reads(tool);
                tool.permission = if !tool.enabled {
                    ToolPermission::Off
                } else if rules.ask.contains(&tool_key(&view.name, &tool.name)) {
                    ToolPermission::Ask
                } else if tool.reads || rules.cover(&[tool_rule(&view.name, &tool.name)]) {
                    ToolPermission::Allow
                } else {
                    ToolPermission::Risky
                };
            }
        }
        Ok(views)
    }

    /// 改这几个工具要不要问；「不许用」由调用方写进配置，这里清掉它们别的设置。
    pub(crate) async fn set_tools(
        &self,
        server: &str,
        tools: &[String],
        permission: ToolPermission,
    ) -> OperationResult<()> {
        let core = self.base.core()?;
        let apps = self.apps().await?;
        let reads = |tool: &str| {
            let app = apps.iter().find(|app| app.name == server);
            app.is_some_and(|app| {
                let mut listed = app.tools.iter();
                listed.any(|listed| listed.name == tool && listed.reads)
            })
        };
        let rules: Vec<(NewRule, bool)> = tools
            .iter()
            .map(|tool| {
                let allow = permission == ToolPermission::Allow && !reads(tool);
                (tool_rule(server, tool), allow)
            })
            .collect();
        core.engine
            .commit(move |tx| {
                Box::pin(async move {
                    let mut known = store::load_rules(tx).await?;
                    let now = tx.now();
                    for (rule, allow) in rules {
                        if permission == ToolPermission::Ask {
                            known.ask.insert(rule.key.clone());
                        } else {
                            known.ask.remove(&rule.key);
                        }
                        if allow {
                            known.add(vec![rule], now);
                        } else {
                            known.rules.retain(|stored| {
                                stored.rule.kind != rule.kind || stored.key != rule.key
                            });
                        }
                    }
                    store::save_rules(tx, &known).await
                })
            })
            .await
            .map_err(failed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_tools_are_judged_by_the_words_in_their_names() {
        for (tool, title) in [
            ("memo_delete_memo", Some("删除内容")),
            ("todo__HassListRemoveItem", Some("删除内容")),
            ("send_message", Some("发送内容")),
            ("payInvoice", Some("花钱")),
            ("list_senders", None),
            ("memo_create_memo", None),
            ("homeassistant__call_action", None),
        ] {
            assert_eq!(verb(tool), title, "{tool}");
        }
    }
}
