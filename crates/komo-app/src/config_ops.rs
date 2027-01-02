//! 从 Web / CLI 改配置的应用层入口：每个 `/v1/config/*`、`/v1/models` 端点一个方法。
//!
//! 属于最上层装配（与 [`crate::reload`] 同级）：改完要重载并重建模型后端，所以依赖 [`App`]；
//! 因此不能放进 `config/`（那里必须保持不依赖 `App` 的叶子）。HTTP 层只剩解析请求 → 调一个
//! 方法 → 编码响应。

use std::sync::Arc;

use komo_kernel::protocol::config::{ConfigIssue, IssueSeverity, KeyPath};
use komo_kernel::protocol::http::{
    AcpAgentRequest, AcpAgentView, AcpAgentsResponse, AcpCheckResponse, ConfigCheckResponse,
    ConfigEditResponse, ConfigEnvResponse, ConfigModelsResponse, ConfigReloadResponse,
    ConfigSettingsResponse, ConfigVersionRequest, EnvSetRequest, ErrorCode, McpServersResponse,
    ModelMenuEntry, ModelsResponse, ProviderModelsRequest, ProviderModelsResponse,
    ProviderUpsertRequest, SettingRequest, ToolPermission,
};
use komo_kernel::types::model::{CatalogModel, ModelConfig};

use crate::App;
use crate::config::{CatalogRow, EditError, ProviderFields};
use crate::error::{OperationError, OperationResult};

impl App {
    pub fn config_ops(self: &Arc<Self>) -> ConfigOps {
        ConfigOps {
            app: Arc::clone(self),
        }
    }
}

/// 配置相关的操作门面。
pub struct ConfigOps {
    app: Arc<App>,
}

impl ConfigOps {
    /// `GET /v1/models`：可选模型清单。
    ///
    /// 清单来自 `model.<alias>` 目录中的 completion 项。调用者提交的是 alias，不是上游模型
    /// id；这样一次选择会带上该项完整的端点、协议与凭证引用。
    pub fn models(&self) -> ModelsResponse {
        let snapshot = self.app.snapshot();
        let default_model = snapshot.agent.default_profile().model.as_str();
        let models = snapshot
            .model_catalog
            .completions()
            .map(|(alias, model)| self.menu_entry(alias, model, alias == default_model))
            .collect();
        ModelsResponse { models }
    }

    fn menu_entry(&self, alias: &str, model: &CatalogModel, default: bool) -> ModelMenuEntry {
        let config = model.completion().expect("调用方只遍历 completion 目录项");
        ModelMenuEntry {
            id: alias.to_string(),
            name: model.name().to_string(),
            model: config.model.clone(),
            provider: model.model_provider().unwrap_or("standalone").to_string(),
            api_backend: config.provider.clone(),
            context_window: self.app.chats().windows.effective(config),
            efforts: config
                .efforts
                .clone()
                .or_else(|| {
                    self.app
                        .caps
                        .support(config)
                        .map(|support| support.levels().to_vec())
                })
                .unwrap_or_default(),
            price: config.price,
            default,
        }
    }

    /// `GET /v1/config/check`：只读，**不改变运行中的 Gateway**（§3 的命令表）。
    pub fn check(&self) -> ConfigCheckResponse {
        let app = &self.app;
        let snapshot = app.snapshot();
        let mut issues = crate::config::validate_with(&snapshot, &app.caps);
        // 加载时的警告也要看得见（被忽略的键、还留着的 `policy.toml`，§3 / §7）：它们不在快照
        // 上，校验那一步看不到。`policy.toml` 那一条按文件**此刻**在不在：删掉之后不必等一次
        // 重载才不报。
        let retired = app.home.join(crate::config::RETIRED_POLICY_FILE);
        for warning in app.config.warnings() {
            let stale =
                warning.key.as_str() == crate::config::RETIRED_POLICY_FILE && !retired.exists();
            if !stale && !issues.contains(&warning) {
                issues.push(warning);
            }
        }
        // 没配登录是合法的，但别的设备因此登不了——提一句，免得操作者以为是网页坏了。
        if snapshot.start_only.oidc.is_none() {
            issues.push(ConfigIssue {
                key: KeyPath::new("auth.oidc"),
                severity: IssueSeverity::Warning,
                message: "未配置登录：只能用 `komo gateway start` 给的一次性链接在这台机器上登录；要从别的设备登录请写 [auth.oidc]，见 docs/clients.md「操作者怎么实测」".into(),
            });
        }
        ConfigCheckResponse {
            issues,
            loaded_at: snapshot.loaded_at,
            // 「显示当前生效配置的加载时间与来源文件 mtime，两者不一致就是
            // "文件改了但没装上"」——所以这里给的是**文件此刻**的 mtime。
            sources: app.config.sources().stamps(),
            model_windows: snapshot
                .model_catalog
                .completions()
                .filter_map(|(alias, model)| {
                    model
                        .completion()
                        .filter(|config| config.driver().is_none())
                        .map(|config| app.chats().windows.describe(alias, config))
                })
                .collect(),
        }
    }

    /// `POST /v1/config/reload`：校验通过才装，装完报告差异。
    ///
    /// **校验不过走 `ErrorBody` 的 `config_invalid`，旧快照原样保留**（§3 第 1 步）。
    pub async fn reload(&self) -> OperationResult<ConfigReloadResponse> {
        crate::reload::reload_from_disk(&self.app).await
    }

    // ------------------------------------------------------------ 从 Web 改模型配置

    /// `GET /v1/config/models`：文件里写着的 provider 与 completion 模型，凭证只报在不在。
    pub fn model_settings(&self) -> OperationResult<ConfigModelsResponse> {
        let (config, env) = self.read_texts()?;
        self.models_view(&config, &env)
    }

    /// `PUT /v1/config/model-providers/{id}`
    pub async fn put_provider(
        &self,
        id: &str,
        request: &ProviderUpsertRequest,
    ) -> OperationResult<ConfigEditResponse> {
        self.edit(&request.version, |config, env| {
            let fields = ProviderFields {
                name: request.name.as_deref(),
                base_url: request.base_url.as_deref(),
                api_backend: request.api_backend.as_deref(),
                env_key: request.env_key.as_deref(),
                auth: request.auth.as_deref(),
                timeout_secs: request.timeout_secs,
                api_key: request.api_key.as_deref(),
            };
            let (config, id) = match request.rename.as_deref().filter(|to| *to != id) {
                Some(to) => (crate::config::rename_provider(config, id, to)?, to),
                None => (config.to_string(), id),
            };
            let (mut config, env) = crate::config::upsert_provider(&config, env, id, &fields)?;
            if let Some(models) = &request.models {
                let rows: Vec<CatalogRow<'_>> = models
                    .iter()
                    .map(|m| CatalogRow {
                        alias: &m.alias,
                        model: &m.model,
                        name: m.name.as_deref(),
                        context_window: m.context_window,
                        effort: m.effort.as_deref(),
                        efforts: m.efforts.as_deref(),
                        price: m.price,
                    })
                    .collect();
                let agents = self.app.snapshot().agent.clone();
                config = crate::config::set_provider_models(&config, &agents, id, &rows)?;
            }
            Ok((Some(config), env))
        })
        .await
    }

    /// `POST /v1/config/provider-models`：设置页的"获取可用模型"。端点、协议、key 用请求里的，
    /// 没给就用 `provider` 那一项的；什么都不写。
    pub async fn provider_models(
        &self,
        request: &ProviderModelsRequest,
    ) -> OperationResult<ProviderModelsResponse> {
        const PROBE_KEY: &str = "KOMO_PROVIDER_MODELS_KEY";
        let existing = match &request.provider {
            Some(id) => {
                let (config, env) = self.read_texts()?;
                self.models_view(&config, &env)?
                    .providers
                    .into_iter()
                    .find(|p| p.id == *id)
            }
            None => None,
        };
        let base_url = pick(
            request.base_url.as_deref(),
            existing.as_ref().and_then(|p| p.base_url.as_deref()),
        )
        .ok_or_else(|| OperationError::invalid("先填 API 地址"))?;
        let backend = pick(
            request.api_backend.as_deref(),
            existing.as_ref().and_then(|p| p.api_backend.as_deref()),
        )
        .ok_or_else(|| OperationError::invalid("先选 API 协议"))?;
        // 表单里刚粘的 key 只进这一次请求用的凭证表，不碰 `.env`
        let typed = request
            .api_key
            .as_deref()
            .map(str::trim)
            .filter(|k| !k.is_empty());
        let (secrets, key_env) = match typed {
            Some(key) => (
                Arc::new(komo_llm::Secrets::from_pairs([(PROBE_KEY, key)])),
                PROBE_KEY.to_string(),
            ),
            None => (
                self.app.config.secrets(),
                pick(
                    request.env_key.as_deref(),
                    existing.as_ref().and_then(|p| p.env_key.as_deref()),
                )
                .unwrap_or_default(),
            ),
        };
        let factory = komo_llm::LlmFactory::new(secrets, self.app.caps.clone())
            .with_chatgpt_credentials_path(komo_llm::codex_auth::credentials_path(
                &self.app.snapshot().start_only.data_dir,
            ));
        let config = ModelConfig {
            provider: backend.to_ascii_lowercase(),
            base_url: base_url.trim_end_matches('/').to_string(),
            model: String::new(),
            api_key_env: key_env,
            auth: if typed.is_some() {
                None
            } else {
                existing.and_then(|p| p.auth)
            },
            effort: None,
            efforts: None,
            timeout_secs: 10,
            context_window: None,
            price: None,
        };
        let models = komo_llm::list_models(&factory, &config)
            .await
            .map_err(|e| OperationError::invalid(format!("没取到模型列表：{e}")))?;
        Ok(ProviderModelsResponse { models })
    }

    /// `DELETE /v1/config/model-providers/{id}`
    pub async fn delete_provider(
        &self,
        id: &str,
        request: &ConfigVersionRequest,
    ) -> OperationResult<ConfigEditResponse> {
        self.edit(&request.version, |config, _| {
            Ok((Some(crate::config::remove_provider(config, id)?), None))
        })
        .await
    }

    // ------------------------------------------------------------ 常用设置与环境变量

    /// `GET /v1/config/settings`：常用设置白名单。
    pub fn settings(&self) -> OperationResult<ConfigSettingsResponse> {
        let (config, env) = self.read_texts()?;
        self.settings_view(&config, &env)
    }

    /// `PUT /v1/config/settings/{key}`
    pub async fn put_setting(
        &self,
        key: &str,
        request: &SettingRequest,
    ) -> OperationResult<ConfigEditResponse> {
        let snapshot = self.app.snapshot();
        self.edit(&request.version, |config, _| {
            Ok((
                Some(crate::config::set_setting(
                    config,
                    &snapshot,
                    key,
                    request.value.as_ref(),
                )?),
                None,
            ))
        })
        .await
    }

    /// `GET /v1/config/env`：变量名与状态，不带值。
    pub fn env(&self) -> OperationResult<ConfigEnvResponse> {
        let (config, env) = self.read_texts()?;
        self.env_view(&config, &env)
    }

    /// `PUT /v1/config/env`
    pub async fn put_env(&self, request: &EnvSetRequest) -> OperationResult<ConfigEditResponse> {
        self.edit(&request.version, |_, env| {
            let vars = request
                .vars
                .iter()
                .map(|v| (v.name.as_str(), v.value.as_str()));
            Ok((None, Some(crate::config::set_env_values(env, vars)?)))
        })
        .await
    }

    /// `DELETE /v1/config/env/{name}`
    pub async fn delete_env(
        &self,
        name: &str,
        request: &ConfigVersionRequest,
    ) -> OperationResult<ConfigEditResponse> {
        self.edit(&request.version, |config, env| {
            Ok((
                None,
                Some(crate::config::remove_env_value(config, env, name)?),
            ))
        })
        .await
    }

    // ------------------------------------------------------------ MCP 的两个持久开关

    /// `PUT /v1/mcp/{name}`：整台开 / 关（持久，写 `[mcp.servers.<name>] enabled`，热重载生效）。
    /// 不比版本：重复写同一个值无害。交回所有服务器此刻的样子。
    pub async fn set_mcp_server_enabled(
        &self,
        name: &str,
        enabled: bool,
    ) -> OperationResult<McpServersResponse> {
        self.write_config(None, |config, _| {
            Ok((
                Some(crate::config::set_mcp_server_enabled(
                    config, name, enabled,
                )?),
                None,
            ))
        })
        .await?;
        self.apps().await
    }

    /// `GET /v1/acp`：配置里的，加上这台机器上装了、还没写进配置的常见几个（算关着）。
    pub fn agents(&self) -> AcpAgentsResponse {
        use komo_tools::acp::{find, line};
        let config = self.app.snapshot();
        let mut agents: Vec<AcpAgentView> = config
            .acp
            .iter()
            .map(|(name, agent)| AcpAgentView {
                name: name.clone(),
                command: line(&agent.command, &agent.args),
                description: agent.description.clone(),
                env: agent.env.clone(),
                models: agent.models.clone(),
                enabled: agent.enabled,
                installed: find(&agent.command).is_some(),
                configured: true,
            })
            .collect();
        for (name, args, about) in crate::config::KNOWN_AGENTS {
            if !config.acp.contains_key(*name) && find(name).is_some() {
                agents.push(AcpAgentView {
                    name: (*name).into(),
                    command: line(name, args),
                    description: Some((*about).into()),
                    env: Vec::new(),
                    models: Vec::new(),
                    enabled: false,
                    installed: true,
                    configured: false,
                });
            }
        }
        AcpAgentsResponse { agents }
    }

    /// `PUT /v1/acp/{name}`：加一个外部 agent 或者改几项（持久，热重载生效）。不比版本，同上。
    pub async fn put_agent(
        &self,
        name: &str,
        change: &AcpAgentRequest,
    ) -> OperationResult<AcpAgentsResponse> {
        self.agent_models_free(name, |model| {
            change.enabled == Some(false)
                || change
                    .models
                    .as_ref()
                    .is_some_and(|left| !model.is_empty() && !left.iter().any(|id| id == model))
        })?;
        self.write_config(None, |config, _| {
            Ok((Some(crate::config::put_agent(config, name, change)?), None))
        })
        .await?;
        Ok(self.agents())
    }

    /// 要拿掉的模型（空串是 agent 自己的默认模型）还有 Bot 在用就不拿。
    fn agent_models_free(&self, name: &str, goes: impl Fn(&str) -> bool) -> OperationResult<()> {
        let config = self.app.snapshot();
        let uses = |alias: &str| {
            let model = config.model_catalog.completion(alias);
            model.is_some_and(|model| model.driver() == Some(name) && goes(&model.model))
        };
        let users: Vec<String> = (config.agent.agents.values())
            .filter(|profile| uses(&profile.model))
            .map(|profile| format!("「{}」", config.agent.display_name(profile)))
            .collect();
        if users.is_empty() {
            return Ok(());
        }
        Err(OperationError::invalid(format!(
            "{} 正在用它，先给 Bot 换个模型",
            users.join("")
        )))
    }

    /// `DELETE /v1/acp/{name}`
    pub async fn remove_agent(&self, name: &str) -> OperationResult<AcpAgentsResponse> {
        self.agent_models_free(name, |_| true)?;
        self.write_config(None, |config, _| {
            Ok((Some(crate::config::remove_agent(config, name)?), None))
        })
        .await?;
        Ok(self.agents())
    }

    /// `POST /v1/acp/{name}/check`：真的起一次，不说话。
    pub async fn check_agent(&self, name: &str) -> OperationResult<AcpCheckResponse> {
        if !self.app.snapshot().acp.contains_key(name) {
            return Err(OperationError::not_found(format!("agent `{name}`")));
        }
        Ok(crate::runtime::agents::check(&self.app, name).await)
    }

    /// `POST /v1/mcp/{name}/disconnect`：整台关掉，并删掉存着的登录。
    pub async fn disconnect_app(&self, name: &str) -> OperationResult<McpServersResponse> {
        self.set_mcp_server_enabled(name, false).await?;
        let data_dir = &self.app.snapshot().start_only.data_dir;
        komo_tools::mcp_auth::forget(data_dir, name).map_err(io_failure)?;
        self.apps().await
    }

    /// `PUT /v1/mcp/{name}/permissions`：这几个工具都改成这一档（`docs/confirm.md` §1）。
    /// 不许用写 `disabled_tools`（不重连服务器），另外三档记在 `durable.db`，Bot 改不了。
    pub async fn set_tool_permission(
        &self,
        name: &str,
        tools: &[String],
        permission: ToolPermission,
    ) -> OperationResult<McpServersResponse> {
        let views = self.app.mcp.views();
        let server = views
            .iter()
            .find(|server| server.name == name)
            .ok_or_else(|| OperationError::not_found(format!("MCP 服务器 `{name}`")))?;
        let mut switch = false;
        let enabled = permission != ToolPermission::Off;
        for tool in tools {
            let listed = server.tools.iter().find(|listed| listed.name == *tool);
            let listed = listed.ok_or_else(|| {
                OperationError::invalid(format!(
                    "MCP 服务器 `{name}` 没有列出过工具 `{tool}`（还没连上，或名字不对）"
                ))
            })?;
            switch |= listed.enabled != enabled;
        }
        // 先收紧再放开：打开一个工具之前，它要不要问已经记下了。
        if enabled {
            self.app.cards().set_tools(name, tools, permission).await?;
        }
        if switch {
            self.write_config(None, |config, _| {
                let next = crate::config::set_mcp_tools_enabled(config, name, tools, enabled)?;
                Ok((Some(next), None))
            })
            .await?;
        }
        if !enabled {
            self.app.cards().set_tools(name, tools, permission).await?;
        }
        self.apps().await
    }

    /// `GET /v1/mcp`，也是上面几个改完之后的回应。
    pub async fn apps(&self) -> OperationResult<McpServersResponse> {
        Ok(McpServersResponse {
            servers: self.app.cards().apps().await?,
        })
    }

    // ------------------------------------------------------------ 写入主体

    /// 每次写都走这一段：拿锁 → 比版本 → 改文本 → 与加载同一个校验 → 落盘 → 重载。
    /// 校验不过文件一个字节不动；重载仍失败（两步之间文件被外部改了）就写回改前的原文。
    async fn edit<F>(&self, version: &str, change: F) -> OperationResult<ConfigEditResponse>
    where
        F: FnOnce(&str, &str) -> Result<(Option<String>, Option<String>), EditError>,
    {
        let (config_after, env_after, reload) = self.write_config(Some(version), change).await?;
        // 生效值从重载后的快照读，三份视图共用这个新 version
        Ok(ConfigEditResponse {
            models: self.models_view(&config_after, &env_after)?,
            settings: self.settings_view(&config_after, &env_after)?,
            env: self.env_view(&config_after, &env_after)?,
            reload,
        })
    }

    /// [`Self::edit`] 的主体，返回改后的两份文本与重载报告。`version = None` 不比版本：给"设成某个值"
    /// 这种一项开关用（MCP 的整台 / 逐个工具开关），重复写同一个值无害，不必先 GET 一个 version 回来。
    pub async fn write_config<F>(
        &self,
        version: Option<&str>,
        change: F,
    ) -> OperationResult<(String, String, ConfigReloadResponse)>
    where
        F: FnOnce(&str, &str) -> Result<(Option<String>, Option<String>), EditError>,
    {
        let holder = &self.app.config;
        // 编辑锁一直持有到重载与写回完成，别的写入者不会插进两步之间。
        let _writing = holder.edit_lock().lock().await;
        // 收不走就不能改：留在 `.env` 里的旧值会盖过新写的。
        holder.import_env().map_err(io_failure)?;
        let (config, env) = holder.read_texts().map_err(io_failure)?;
        if let Some(version) = version
            && crate::config::config_version(&config, &env) != version
        {
            return Err(OperationError::new(
                ErrorCode::VersionConflict,
                "配置文件在你打开之后被改过了（编辑器里，或另一个窗口）：刷新再改",
            ));
        }
        let (next_config, next_env) = change(&config, &env).map_err(edit_failure)?;
        let config_after = next_config.as_deref().unwrap_or(&config);
        let env_after = next_env.as_deref().unwrap_or(&env);
        holder
            .check_texts(config_after, env_after)
            .map_err(crate::reload::config_failure)?;
        holder
            .write_texts(next_config.as_deref(), next_env.as_deref())
            .map_err(io_failure)?;
        let reload = match crate::reload::reload(&self.app).await {
            Ok(report) => report,
            Err(failure) => {
                let restore_env = next_env.is_some().then_some(env.as_str());
                if let Err(error) = holder.write_texts(Some(&config), restore_env) {
                    tracing::error!(%error, "改配置后重载失败，写回原文也失败了");
                }
                return Err(failure);
            }
        };
        Ok((config_after.to_string(), env_after.to_string(), reload))
    }

    // ------------------------------------------------------------ 视图

    fn read_texts(&self) -> OperationResult<(String, String)> {
        self.app.config.read_texts().map_err(io_failure)
    }

    fn secrets(&self, env: &str) -> OperationResult<komo_llm::Secrets> {
        crate::config::secrets_from_text(Some(env), &self.app.config.sources().env)
            .map_err(io_failure)
    }

    fn settings_view(&self, config: &str, env: &str) -> OperationResult<ConfigSettingsResponse> {
        crate::config::settings_view(
            config,
            &self.app.config.current(),
            crate::config::config_version(config, env),
        )
        .map_err(edit_failure)
    }

    fn env_view(&self, config: &str, env: &str) -> OperationResult<ConfigEnvResponse> {
        crate::config::env_view(
            config,
            env,
            &self.secrets(env)?,
            crate::config::config_version(config, env),
        )
        .map_err(edit_failure)
    }

    fn models_view(&self, config: &str, env: &str) -> OperationResult<ConfigModelsResponse> {
        let sources = self.app.config.sources();
        let secrets = self.secrets(env)?;
        crate::config::models_view(
            config,
            &secrets,
            crate::config::config_version(config, env),
            sources.config.display().to_string(),
            sources.env.display().to_string(),
        )
        .map_err(edit_failure)
    }
}

/// 请求里给的值优先（去首尾空白，空串算没给），否则用文件里已存的。
fn pick(given: Option<&str>, stored: Option<&str>) -> Option<String> {
    given
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .or(stored)
        .map(str::to_string)
}

/// 编辑器的错误翻成线上错误码：请求不对 400、找不到 404、被引用 409、文件本身坏了 422。
pub fn edit_failure(error: EditError) -> OperationError {
    match &error {
        EditError::Invalid(message) => OperationError::invalid(message.clone()),
        EditError::NotFound(what) => OperationError::not_found(what),
        EditError::InUse(message) => OperationError::new(ErrorCode::Conflict, message.clone()),
        EditError::Unreadable(_) => OperationError::config_invalid(error.to_string(), Vec::new()),
    }
}

fn io_failure(error: std::io::Error) -> OperationError {
    OperationError::new(ErrorCode::Internal, format!("读写配置文件失败：{error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_value_wins_over_stored() {
        assert_eq!(
            pick(Some("https://a"), Some("https://b")).as_deref(),
            Some("https://a")
        );
    }

    #[test]
    fn blank_request_value_counts_as_missing() {
        assert_eq!(pick(Some("  "), Some("stored")).as_deref(), Some("stored"));
        assert_eq!(pick(Some(""), None), None);
    }

    #[test]
    fn request_value_is_trimmed() {
        assert_eq!(pick(Some("  x \n"), None).as_deref(), Some("x"));
    }

    #[test]
    fn falls_back_to_stored_when_not_given() {
        assert_eq!(pick(None, Some("stored")).as_deref(), Some("stored"));
        assert_eq!(pick(None, None), None);
    }

    #[test]
    fn edit_errors_keep_their_wire_codes() {
        let code = |e: EditError| edit_failure(e).code();
        assert_eq!(
            code(EditError::Invalid("x".into())),
            ErrorCode::InvalidRequest
        );
        assert_eq!(code(EditError::NotFound("x".into())), ErrorCode::NotFound);
        assert_eq!(code(EditError::InUse("x".into())), ErrorCode::Conflict);
        let unreadable = edit_failure(EditError::Unreadable("bad".into()));
        assert_eq!(unreadable.code(), ErrorCode::ConfigInvalid);
        assert!(unreadable.api_error().keys.is_empty());
    }

    #[test]
    fn io_failure_is_internal_with_the_original_text() {
        let error = io_failure(std::io::Error::other("磁盘满"));
        assert_eq!(error.code(), ErrorCode::Internal);
        assert_eq!(error.api_error().message, "读写配置文件失败：磁盘满");
    }
}
