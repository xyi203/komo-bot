//! 一个 conversation 此刻能用保险库里的哪些密钥（`docs/vault.md` §3）。每次都现算：
//! 用户改了权限、删了密钥，下一条命令就按新的来。

use komo_kernel::durable::ConversationId;
use komo_kernel::protocol::http::{VaultPutRequest, VaultResponse};
use komo_kernel::types::ids::SessionId;
use komo_store::vault::Entry;
use komo_tools::vault::SecretEnv;

use crate::base::Base;
use crate::error::{OperationError, OperationResult};

/// 一个会话能用的密钥，和它是不是沙箱里的任务（那里没有 `komo` 命令，报错要换个说法）。
pub(crate) struct Usable {
    entries: Vec<Entry>,
    task: bool,
}

/// 平时跟着 Bot 走；在自己的代码副本里干活的任务默认一个都没有，只有派出时点了名的。
pub(crate) async fn usable(base: &Base, conversation: ConversationId) -> OperationResult<Usable> {
    let core = base.core()?;
    let snapshot = base.snapshot();
    let resolved = super::resolve(base, &*core.storage, conversation, &snapshot)
        .await
        .map_err(|error| OperationError::invalid(format!("认不出是哪个 Bot 在用：{error}")))?;
    let task =
        komo_tools::jail::root_of(&snapshot.start_only.data_dir, &resolved.workspace).is_some();
    let granted = resolved.task.map(|doc| doc.secrets).unwrap_or_default();
    let entries = base.vault.entries()?.into_iter().filter(|entry| {
        let bot = entry
            .bots
            .as_ref()
            .is_none_or(|bots| bots.contains(&resolved.agent_id));
        bot && (!task || granted.contains(&entry.name))
    });
    Ok(Usable {
        entries: entries.collect(),
        task,
    })
}

impl Usable {
    pub(crate) fn get(&self, name: &str) -> Option<&Entry> {
        self.entries.iter().find(|entry| entry.name == name)
    }

    /// 名字都能用才行；`Err` 是给模型看的原因和下一步。
    pub(crate) fn check(&self, base: &Base, names: &[String]) -> Result<(), String> {
        for name in names {
            let next = if self.task {
                "这个任务自己要不到，写清缺什么，用「状态：受阻」交回"
            } else {
                "用 tools.item({ action: \"ask\", id, question: 为什么要, secret: 名字 }) 向用户要，别让用户把密钥发在对话里"
            };
            let known = base
                .vault
                .list()
                .is_ok_and(|vault| vault.secrets.iter().any(|secret| &secret.name == name));
            match self.get(name) {
                Some(entry) if !entry.sealed => {}
                Some(_) => return Err(format!("{name} 打不开了，要用户重新填一次：{next}")),
                None if known && self.task => {
                    return Err(format!("派这个任务时没准它用 {name}：{next}"));
                }
                None if known => {
                    return Err(format!(
                        "保险库里有 {name}，但没准这个 Bot 用：请用户在设置的「保险库」里改"
                    ));
                }
                None if base.config.secrets().has(name) => {
                    return Err(format!("{name} 是 Komo 自己用的密钥，命令里用不了"));
                }
                None => return Err(format!("保险库里没有 {name}：{next}")),
            }
        }
        Ok(())
    }

    /// 给被派出去的任务看的：每个一行「名字：说明」。
    pub(crate) fn describe(&self, names: &[String]) -> Vec<String> {
        names
            .iter()
            .filter_map(|name| self.get(name))
            .map(|entry| match entry.note.as_str() {
                "" => format!("- {}", entry.name),
                note => format!("- {}：{note}", entry.name),
            })
            .collect()
    }

    pub(crate) fn reveal(&self, base: &Base, names: &[String]) -> Result<SecretEnv, String> {
        self.check(base, names)?;
        // 刚核对过又没了，是用户正好在删。
        let value = |name: &String| {
            let value = base.vault.value(name);
            value
                .map(|value| (name.clone(), value))
                .ok_or_else(|| format!("保险库里没有 {name}"))
        };
        Ok(SecretEnv::new(
            names.iter().map(value).collect::<Result<Vec<_>, _>>()?,
        ))
    }
}

/// `GET /v1/vault`：带 `session` 的（Run 里的 `context.secrets`）只列那个会话能用的。
pub async fn list(base: &Base, session: Option<&SessionId>) -> OperationResult<VaultResponse> {
    let Some(session) = session else {
        return base.vault.list();
    };
    let session = base.core()?.session(session.as_str()).await?;
    let usable = usable(base, session.current_branch).await?;
    Ok(crate::vault::respond(usable.entries))
}

/// `PUT /v1/vault/{name}`：点名的 Bot 要真的有。
pub fn put(base: &Base, name: &str, request: VaultPutRequest) -> OperationResult<VaultResponse> {
    let snapshot = base.snapshot();
    let missing = request
        .bots
        .iter()
        .flatten()
        .find(|bot| !snapshot.agent.agents.contains_key(*bot));
    if let Some(bot) = missing {
        return Err(OperationError::not_found(format!("Bot {bot}")));
    }
    base.vault.put(name, request, base.clock.now())
}
