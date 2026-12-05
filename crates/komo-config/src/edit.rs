//! 在 `config.toml` / `.env` 的**原文**上改模型配置（§3「从 Web 改模型配置」）。
//!
//! 这里只做文本到文本：读进 `toml_edit` 的文档、改几个键、交回新文本；注释、空行、键序
//! 原样保留。校验与落盘不在这里——调用方拿新文本走 [`super::check_candidate`]（与加载同一
//! 个函数），过了才写。`config.toml` 只碰三处：`[model_providers.<id>]`、completion 类的
//! `[model.<alias>]`、`[models] default`；`.env` 按行改，只认名字、值只进不出。常用设置的
//! 白名单在 [`super::settings`]。

use std::collections::BTreeMap;

use komo_kernel::protocol::http::{
    ConfigEnvResponse, ConfigModelEntry, ConfigModelsResponse, EmbeddingModelEntry, EnvVarEntry,
    ProviderEntry,
};
use komo_kernel::types::agent::LookAroundFrequency;
use komo_kernel::types::digest::ContentHash;
use komo_kernel::types::model::ModelPrice;
use toml_edit::{Array, DocumentMut, InlineTable, Item, Table, value};

use komo_llm::Secrets;

/// 改不成的原因。HTTP 层按种类给状态码。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EditError {
    /// 请求本身不对：名字不合规、值里有换行……
    #[error("{0}")]
    Invalid(String),
    /// 要改的东西不在。
    #[error("{0}")]
    NotFound(String),
    /// 还有别的地方引用它，或它不归这里改。
    #[error("{0}")]
    InUse(String),
    /// 文件本身读不成 TOML（有人在编辑器里改坏了）：先去文件里修。
    #[error("config.toml 现在不是合法的 TOML，先在文件里改好：{0}")]
    Unreadable(String),
}

/// 两份文件此刻内容的版本：写的时候带回来，对不上说明中间有人改过。
pub fn config_version(config_text: &str, env_text: &str) -> String {
    ContentHash::of_str(&format!("{config_text}\u{0}{env_text}"))
        .as_str()
        .to_string()
}

fn parse(text: &str) -> Result<DocumentMut, EditError> {
    text.parse::<DocumentMut>()
        .map_err(|e| EditError::Unreadable(e.to_string()))
}

fn str_of(table: &Table, key: &str) -> Option<String> {
    table.get(key).and_then(Item::as_str).map(str::to_string)
}

fn int_of(table: &Table, key: &str) -> Option<u64> {
    table
        .get(key)
        .and_then(Item::as_integer)
        .and_then(|n| u64::try_from(n).ok())
}

/// `env_key` 与旧拼法 `api_key_env` 都认（`ModelProviderSection` 同一个别名）。
fn env_key_of(table: &Table) -> Option<String> {
    str_of(table, "env_key").or_else(|| str_of(table, "api_key_env"))
}

fn sub_table<'a>(doc: &'a DocumentMut, section: &str, name: &str) -> Option<&'a Table> {
    doc.get(section)?.as_table()?.get(name)?.as_table()
}

/// 文件里写着的模型配置。`secrets` 是按**同一份** `.env` 读出来的，凭证只报在不在。
pub fn models_view(
    config_text: &str,
    secrets: &Secrets,
    version: String,
    config_path: String,
    env_path: String,
) -> Result<ConfigModelsResponse, EditError> {
    let doc = parse(config_text)?;
    let mut providers = Vec::new();
    if let Some(table) = doc.get("model_providers").and_then(Item::as_table) {
        for (id, item) in table.iter() {
            let Some(t) = item.as_table() else { continue };
            let env_key = env_key_of(t);
            let auth = str_of(t, "auth");
            providers.push(ProviderEntry {
                id: id.to_string(),
                name: str_of(t, "name"),
                base_url: str_of(t, "base_url"),
                api_backend: str_of(t, "api_backend"),
                key_set: auth.is_some() || env_key.as_deref().is_some_and(|k| secrets.has(k)),
                env_key,
                auth,
                timeout_secs: int_of(t, "timeout_secs"),
            });
        }
    }
    let mut models = Vec::new();
    let mut embeddings = Vec::new();
    if let Some(table) = doc.get("model").and_then(Item::as_table) {
        for (alias, item) in table.iter() {
            let Some(t) = item.as_table() else { continue };
            if str_of(t, "type").as_deref() == Some("embedding") {
                embeddings.push(embedding_entry(alias, t, &providers, secrets));
                continue;
            }
            if str_of(t, "type").as_deref() != Some("completion") {
                continue;
            }
            let provider = str_of(t, "model_provider");
            models.push(ConfigModelEntry {
                alias: alias.to_string(),
                standalone: provider.is_none(),
                provider,
                model: str_of(t, "model").unwrap_or_default(),
                name: str_of(t, "name"),
                effort: str_of(t, "effort"),
                efforts: t.get("efforts").and_then(Item::as_array).map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect()
                }),
                context_window: int_of(t, "context_window"),
                price: price_of(t),
            });
        }
    }
    let default = sub_table_value(&doc, "models", "default");
    Ok(ConfigModelsResponse {
        version,
        providers,
        models,
        default,
        config_path,
        env_path,
        embeddings,
    })
}

/// 一个 embedding 模型项。凭证变量名没写就继承它挂的 provider；两边都没有的（本机端点）算就绪。
fn embedding_entry(
    alias: &str,
    t: &Table,
    providers: &[ProviderEntry],
    secrets: &Secrets,
) -> EmbeddingModelEntry {
    let provider = str_of(t, "model_provider");
    let parent = provider
        .as_deref()
        .and_then(|id| providers.iter().find(|p| p.id == id));
    let env_key = env_key_of(t).or_else(|| parent.and_then(|p| p.env_key.clone()));
    let key_set = match (&env_key, parent) {
        (Some(key), _) => secrets.has(key),
        (None, Some(p)) => p.key_set,
        (None, None) => true,
    };
    EmbeddingModelEntry {
        alias: alias.to_string(),
        model: str_of(t, "model").unwrap_or_default(),
        name: str_of(t, "name"),
        api_backend: str_of(t, "api_backend")
            .or_else(|| parent.and_then(|p| p.api_backend.clone())),
        base_url: str_of(t, "base_url").or_else(|| parent.and_then(|p| p.base_url.clone())),
        provider,
        env_key,
        key_set,
        dimensions: int_of(t, "dimensions"),
    }
}

fn price_of(t: &Table) -> Option<ModelPrice> {
    let p = t.get("price")?.as_table_like()?;
    let num = |k: &str| {
        p.get(k)?
            .as_value()
            .and_then(|v| v.as_float().or_else(|| v.as_integer().map(|n| n as f64)))
    };
    Some(ModelPrice {
        input: num("input")?,
        cached_input: num("cached_input"),
        cache_write: num("cache_write"),
        output: num("output")?,
    })
}

fn sub_table_value(doc: &DocumentMut, section: &str, key: &str) -> Option<String> {
    doc.get(section)?
        .as_table()?
        .get(key)?
        .as_str()
        .map(str::to_string)
}

/// provider id 与模型 alias：表名里放得下、URL 里也放得下的那些字符。
fn check_name(what: &str, name: &str) -> Result<(), EditError> {
    let ok = !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    if ok {
        Ok(())
    } else {
        Err(EditError::Invalid(format!(
            "{what} `{name}` 只能用字母、数字、`-`、`_`、`.`，最长 64 个字符"
        )))
    }
}

fn check_env_name(name: &str) -> Result<(), EditError> {
    let mut chars = name.chars();
    let ok = chars
        .next()
        .is_some_and(|c| c.is_ascii_uppercase() || c == '_')
        && chars.all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_');
    if ok {
        Ok(())
    } else {
        Err(EditError::Invalid(format!(
            "变量名 `{name}` 只能用大写字母、数字与 `_`，且不以数字开头"
        )))
    }
}

/// 一行文字值：去首尾空白，空串当没写；不许换行（一个键一行）。
fn line(what: &str, text: Option<&str>) -> Result<Option<String>, EditError> {
    let Some(text) = text.map(str::trim).filter(|t| !t.is_empty()) else {
        return Ok(None);
    };
    if text.contains(['\n', '\r']) {
        return Err(EditError::Invalid(format!("{what} 不能有换行")));
    }
    Ok(Some(text.to_string()))
}

/// 拿到（没有就建）`[section.name]`。父表是隐式的：文件里不多出一个空的 `[section]`。
fn table_mut<'a>(doc: &'a mut DocumentMut, section: &str, name: &str) -> &'a mut Table {
    if doc.get(section).and_then(Item::as_table).is_none() {
        let mut parent = Table::new();
        parent.set_implicit(true);
        doc.insert(section, Item::Table(parent));
    }
    let parent = doc[section].as_table_mut().expect("刚确认过是表");
    if parent.get(name).and_then(Item::as_table).is_none() {
        parent.insert(name, Item::Table(Table::new()));
    }
    parent[name].as_table_mut().expect("刚确认过是表")
}

fn set_or_remove(table: &mut Table, key: &str, text: Option<String>) {
    match text {
        Some(text) => {
            table[key] = value(text);
        }
        None => {
            table.remove(key);
        }
    }
}

fn set_or_remove_int(table: &mut Table, key: &str, number: Option<u64>) -> Result<(), EditError> {
    match number {
        Some(n) => {
            let n = i64::try_from(n).map_err(|_| EditError::Invalid(format!("{key} 太大了")))?;
            table[key] = value(n);
        }
        None => {
            table.remove(key);
        }
    }
    Ok(())
}

/// provider 没写 `env_key` 又要存 key 时用的变量名：`<ID 大写>_API_KEY`。
fn default_env_key(id: &str) -> String {
    let stem: String = id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_uppercase()
            } else {
                '_'
            }
        })
        .collect();
    format!("{stem}_API_KEY")
}

/// 一个 provider 要写的东西（`ProviderUpsertRequest` 去掉版本）。
#[derive(Debug, Clone, Default)]
pub struct ProviderFields<'a> {
    pub name: Option<&'a str>,
    pub base_url: Option<&'a str>,
    pub api_backend: Option<&'a str>,
    pub env_key: Option<&'a str>,
    pub auth: Option<&'a str>,
    pub timeout_secs: Option<u64>,
    pub api_key: Option<&'a str>,
}

/// 新建或整份改 `[model_providers.<id>]` 的这几个键；给了 `api_key` 就同时改 `.env`。
///
/// 返回新的 `config.toml` 文本，与（要改的话）新的 `.env` 文本。
pub fn upsert_provider(
    config_text: &str,
    env_text: &str,
    id: &str,
    fields: &ProviderFields<'_>,
) -> Result<(String, Option<String>), EditError> {
    check_name("provider", id)?;
    let name = line("name", fields.name)?;
    let base_url = line("base_url", fields.base_url)?;
    let api_backend = line("api_backend", fields.api_backend)?;
    let auth = line("auth", fields.auth)?;
    let mut env_key = line("env_key", fields.env_key)?;
    let api_key = fields
        .api_key
        .map(str::trim)
        .filter(|k| !k.is_empty())
        .map(str::to_string);
    if let Some(key) = &env_key {
        check_env_name(key)?;
    }
    if auth.is_some() && (env_key.is_some() || api_key.is_some()) {
        return Err(EditError::Invalid(
            "`auth` 与 env_key / API key 只能二选一：auth 的凭证不走 .env".into(),
        ));
    }
    if api_key.is_some() && env_key.is_none() {
        env_key = Some(default_env_key(id));
    }

    let mut doc = parse(config_text)?;
    let table = table_mut(&mut doc, "model_providers", id);
    set_or_remove(table, "name", name);
    set_or_remove(table, "base_url", base_url);
    set_or_remove(table, "api_backend", api_backend);
    set_or_remove(table, "auth", auth);
    // 原来用的是哪种拼法就写回哪种，另一种删掉，免得两个键各说各的。
    let spelling = if table.contains_key("api_key_env") && !table.contains_key("env_key") {
        "api_key_env"
    } else {
        "env_key"
    };
    table.remove(if spelling == "env_key" {
        "api_key_env"
    } else {
        "env_key"
    });
    set_or_remove(table, spelling, env_key.clone());
    set_or_remove_int(table, "timeout_secs", fields.timeout_secs)?;

    let env = match (api_key, env_key) {
        (Some(key), Some(name)) => Some(set_env_value(env_text, &name, &key)?),
        _ => None,
    };
    Ok((doc.to_string(), env))
}

/// 删 `[model_providers.<id>]`；还有模型挂在它上面就不删。
pub fn remove_provider(config_text: &str, id: &str) -> Result<String, EditError> {
    let mut doc = parse(config_text)?;
    if sub_table(&doc, "model_providers", id).is_none() {
        return Err(EditError::NotFound(format!("provider `{id}`")));
    }
    let users: Vec<String> = doc
        .get("model")
        .and_then(Item::as_table)
        .map(|models| {
            models
                .iter()
                .filter(|(_, item)| {
                    item.as_table()
                        .and_then(|t| str_of(t, "model_provider"))
                        .as_deref()
                        == Some(id)
                })
                .map(|(alias, _)| alias.to_string())
                .collect()
        })
        .unwrap_or_default();
    if !users.is_empty() {
        return Err(EditError::InUse(format!(
            "还有模型用着 provider `{id}`：{}。先删掉或改挂别的 provider",
            users.join("、")
        )));
    }
    doc["model_providers"]
        .as_table_mut()
        .expect("刚确认过有这一项")
        .remove(id);
    Ok(doc.to_string())
}

/// 一个 completion 模型要写的东西（`ModelUpsertRequest` 去掉版本）。
#[derive(Debug, Clone, Default)]
pub struct ModelFields<'a> {
    pub provider: &'a str,
    pub model: &'a str,
    pub name: Option<&'a str>,
    pub effort: Option<&'a str>,
    pub efforts: Option<&'a [String]>,
    pub context_window: Option<u64>,
    pub price: Option<ModelPrice>,
}

/// 新建或整份改 completion 类的 `[model.<alias>]` 这几个键。
pub fn upsert_model(
    config_text: &str,
    alias: &str,
    fields: &ModelFields<'_>,
) -> Result<String, EditError> {
    check_name("模型", alias)?;
    let model = line("model", Some(fields.model))?
        .ok_or_else(|| EditError::Invalid("要写上游的模型 id（`model`）".into()))?;
    let name = line("name", fields.name)?;
    let effort = line("effort", fields.effort)?;
    let mut doc = parse(config_text)?;
    if sub_table(&doc, "model_providers", fields.provider).is_none() {
        return Err(EditError::NotFound(format!(
            "provider `{}`（先建 provider 再挂模型）",
            fields.provider
        )));
    }
    if let Some(existing) = sub_table(&doc, "model", alias)
        && str_of(existing, "type").as_deref() != Some("completion")
    {
        return Err(EditError::InUse(format!(
            "`{alias}` 不是 completion 模型（向量模型走 embedding 那一组）"
        )));
    }
    let table = table_mut(&mut doc, "model", alias);
    table["type"] = value("completion");
    table["model_provider"] = value(fields.provider);
    table["model"] = value(model);
    set_or_remove(table, "name", name);
    set_or_remove(table, "effort", effort);
    match fields.efforts {
        Some(levels) => {
            let mut array = Array::new();
            for level in levels {
                if let Some(level) = line("efforts", Some(level))? {
                    array.push(level);
                }
            }
            table["efforts"] = value(array);
        }
        None => {
            table.remove("efforts");
        }
    }
    set_or_remove_int(table, "context_window", fields.context_window)?;
    set_or_remove_price(table, fields.price)?;
    Ok(doc.to_string())
}

fn set_or_remove_price(table: &mut Table, price: Option<ModelPrice>) -> Result<(), EditError> {
    let Some(price) = price else {
        table.remove("price");
        return Ok(());
    };
    for (name, val) in [
        ("input", Some(price.input)),
        ("cached_input", price.cached_input),
        ("cache_write", price.cache_write),
        ("output", Some(price.output)),
    ] {
        if let Some(v) = val
            && (!v.is_finite() || v < 0.0)
        {
            return Err(EditError::Invalid(format!("price.{name} 要是有限的非负数")));
        }
    }
    let mut inline = InlineTable::new();
    inline.insert("input", price.input.into());
    if let Some(cached) = price.cached_input {
        inline.insert("cached_input", cached.into());
    }
    if let Some(write) = price.cache_write {
        inline.insert("cache_write", write.into());
    }
    inline.insert("output", price.output.into());
    table["price"] = value(inline);
    Ok(())
}

/// 一个 embedding 模型项要写的东西（`EmbeddingUpsertRequest` 去掉版本）。
#[derive(Debug, Clone, Default)]
pub struct EmbeddingFields<'a> {
    pub model: &'a str,
    pub name: Option<&'a str>,
    pub provider: Option<&'a str>,
    pub api_backend: Option<&'a str>,
    pub base_url: Option<&'a str>,
    pub env_key: Option<&'a str>,
    pub dimensions: Option<u64>,
    pub api_key: Option<&'a str>,
}

/// 新建或整份改 `type = "embedding"` 的 `[model.<alias>]` 这几个键；给了 `api_key` 就同时改
/// `.env`。`revision`、前缀这些键不在表单上，原样留着。
pub fn upsert_embedding_model(
    config_text: &str,
    env_text: &str,
    alias: &str,
    fields: &EmbeddingFields<'_>,
) -> Result<(String, Option<String>), EditError> {
    check_name("模型", alias)?;
    let model = line("model", Some(fields.model))?
        .ok_or_else(|| EditError::Invalid("要写上游的模型 id（`model`）".into()))?;
    let provider = line("model_provider", fields.provider)?;
    let api_backend = line("api_backend", fields.api_backend)?;
    if let Some(backend) = &api_backend
        && ![
            komo_llm::embedding::OLLAMA,
            komo_llm::embedding::OPENAI_COMPATIBLE,
        ]
        .contains(&backend.as_str())
    {
        return Err(EditError::Invalid(format!(
            "向量协议只认 `{}` 与 `{}`，不认 `{backend}`",
            komo_llm::embedding::OLLAMA,
            komo_llm::embedding::OPENAI_COMPATIBLE
        )));
    }
    let name = line("name", fields.name)?;
    let base_url = line("base_url", fields.base_url)?;
    let mut env_key = line("env_key", fields.env_key)?;
    if let Some(key) = &env_key {
        check_env_name(key)?;
    }
    let api_key = fields
        .api_key
        .map(str::trim)
        .filter(|k| !k.is_empty())
        .map(str::to_string);
    if api_key.is_some() && env_key.is_none() {
        env_key = Some(default_env_key(alias));
    }

    let mut doc = parse(config_text)?;
    if let Some(id) = &provider
        && sub_table(&doc, "model_providers", id).is_none()
    {
        return Err(EditError::NotFound(format!("provider `{id}`")));
    }
    if let Some(existing) = sub_table(&doc, "model", alias)
        && str_of(existing, "type").as_deref() != Some("embedding")
    {
        return Err(EditError::InUse(format!(
            "`{alias}` 已经是一个 completion 模型，换个名字"
        )));
    }
    let table = table_mut(&mut doc, "model", alias);
    table["type"] = value("embedding");
    set_or_remove(table, "model_provider", provider);
    table["model"] = value(model);
    set_or_remove(table, "name", name);
    set_or_remove(table, "api_backend", api_backend);
    set_or_remove(table, "base_url", base_url);
    let spelling = if table.contains_key("api_key_env") && !table.contains_key("env_key") {
        "api_key_env"
    } else {
        "env_key"
    };
    table.remove(if spelling == "env_key" {
        "api_key_env"
    } else {
        "env_key"
    });
    set_or_remove(table, spelling, env_key.clone());
    set_or_remove_int(table, "dimensions", fields.dimensions)?;

    let env = match (api_key, env_key) {
        (Some(key), Some(name)) => Some(set_env_value(env_text, &name, &key)?),
        _ => None,
    };
    Ok((doc.to_string(), env))
}

/// 把 `[section.from]` 搬到 `[section.to]`：整张表连同它的位置与上方注释一起走。
fn move_sub_table(
    doc: &mut DocumentMut,
    section: &str,
    what: &str,
    from: &str,
    to: &str,
) -> Result<(), EditError> {
    let Some(parent) = doc.get_mut(section).and_then(Item::as_table_mut) else {
        return Err(EditError::NotFound(format!("{what} `{from}`")));
    };
    if parent.get(from).and_then(Item::as_table).is_none() {
        return Err(EditError::NotFound(format!("{what} `{from}`")));
    }
    if parent.contains_key(to) {
        return Err(EditError::InUse(format!(
            "已经有叫 `{to}` 的{what}，换个名字"
        )));
    }
    let item = parent.remove(from).expect("刚确认过有这一项");
    parent.insert(to, item);
    Ok(())
}

/// 把 `table.key` 的字符串值换掉，行尾注释留着。
fn replace_str(table: &mut Table, key: &str, to: &str) {
    if let Some(slot) = table.get_mut(key).and_then(Item::as_value_mut) {
        let decor = slot.decor().clone();
        *slot = to.into();
        *slot.decor_mut() = decor;
    }
}

/// provider 表单模型目录里的一行（`ProviderModelRequest`）。
#[derive(Debug, Clone, Default)]
pub struct CatalogRow<'a> {
    pub alias: &'a str,
    pub model: &'a str,
    pub name: Option<&'a str>,
    pub context_window: Option<u64>,
    pub effort: Option<&'a str>,
    pub efforts: Option<&'a [String]>,
    pub dimensions: Option<u64>,
    pub price: Option<ModelPrice>,
}

/// 把 provider 的模型目录写成整份：每一行按 alias 增改（对话 provider 写 completion，嵌入
/// provider——协议是向量那两种——写 embedding），原来挂在它上面、同一类、不在目录里的删掉，
/// 删的时候照常过引用守卫（默认模型、记忆、Agent 用着的删不掉）。别的 provider 的 alias
/// 不让抢；挂在它上面的另一类模型（旧配置里对话 provider 下的向量模型）不动。
pub fn set_provider_models(
    config_text: &str,
    provider: &str,
    rows: &[CatalogRow<'_>],
) -> Result<String, EditError> {
    let doc = parse(config_text)?;
    let Some(table) = sub_table(&doc, "model_providers", provider) else {
        return Err(EditError::NotFound(format!("provider `{provider}`")));
    };
    let embedding = str_of(table, "api_backend").is_some_and(|backend| {
        [
            komo_llm::embedding::OLLAMA,
            komo_llm::embedding::OPENAI_COMPATIBLE,
        ]
        .contains(&backend.as_str())
    });
    let kind = if embedding { "embedding" } else { "completion" };
    let mut seen = std::collections::BTreeSet::new();
    for row in rows {
        if !seen.insert(row.alias) {
            return Err(EditError::Invalid(format!(
                "模型目录里 `{}` 写了两次",
                row.alias
            )));
        }
        if let Some(existing) = sub_table(&doc, "model", row.alias)
            && let Some(owner) = str_of(existing, "model_provider")
            && owner != provider
        {
            return Err(EditError::InUse(format!(
                "`{}` 已经是 provider `{owner}` 的模型，换个名字",
                row.alias
            )));
        }
    }
    let stale: Vec<String> = doc
        .get("model")
        .and_then(Item::as_table)
        .map(|models| {
            models
                .iter()
                .filter_map(|(alias, item)| {
                    let t = item.as_table()?;
                    (str_of(t, "model_provider").as_deref() == Some(provider)
                        && str_of(t, "type").as_deref() == Some(kind)
                        && !seen.contains(alias))
                    .then(|| alias.to_string())
                })
                .collect()
        })
        .unwrap_or_default();
    let mut text = config_text.to_string();
    for row in rows {
        text = if embedding {
            upsert_embedding_model(
                &text,
                "",
                row.alias,
                &EmbeddingFields {
                    model: row.model,
                    name: row.name,
                    provider: Some(provider),
                    dimensions: row.dimensions,
                    ..EmbeddingFields::default()
                },
            )?
            .0
        } else {
            upsert_model(
                &text,
                row.alias,
                &ModelFields {
                    provider,
                    model: row.model,
                    name: row.name,
                    effort: row.effort,
                    efforts: row.efforts,
                    context_window: row.context_window,
                    price: row.price,
                },
            )?
        };
    }
    for alias in stale {
        text = if embedding {
            remove_embedding_model(&text, &alias)?
        } else {
            remove_model(&text, &alias)?
        };
    }
    Ok(text)
}

/// 给 provider 改名：表搬到新名字下，挂在它上面的模型（`model_provider`）一并改指新名字。
/// 凭证变量名不跟着改——`.env` 里的值还在原来的名字下。
pub fn rename_provider(config_text: &str, from: &str, to: &str) -> Result<String, EditError> {
    check_name("provider", to)?;
    let mut doc = parse(config_text)?;
    if from == to {
        return Ok(doc.to_string());
    }
    move_sub_table(&mut doc, "model_providers", "provider", from, to)?;
    if let Some(models) = doc.get_mut("model").and_then(Item::as_table_mut) {
        for (_, item) in models.iter_mut() {
            if let Some(model) = item.as_table_mut()
                && str_of(model, "model_provider").as_deref() == Some(from)
            {
                replace_str(model, "model_provider", to);
            }
        }
    }
    Ok(doc.to_string())
}

/// 给向量模型改名；`[memory] embedding` 指着它就一并改。只认 embedding 项：completion 的
/// alias 被默认模型、记忆、Agent 到处引用，不在这里改。
pub fn rename_embedding_model(
    config_text: &str,
    from: &str,
    to: &str,
) -> Result<String, EditError> {
    check_name("模型", to)?;
    let mut doc = parse(config_text)?;
    if from == to {
        return Ok(doc.to_string());
    }
    match sub_table(&doc, "model", from) {
        None => return Err(EditError::NotFound(format!("向量模型 `{from}`"))),
        Some(t) if str_of(t, "type").as_deref() != Some("embedding") => {
            return Err(EditError::InUse(format!("`{from}` 不是向量模型")));
        }
        Some(_) => {}
    }
    move_sub_table(&mut doc, "model", "模型", from, to)?;
    if sub_table_value(&doc, "memory", "embedding").as_deref() == Some(from)
        && let Some(memory) = doc.get_mut("memory").and_then(Item::as_table_mut)
    {
        replace_str(memory, "embedding", to);
    }
    Ok(doc.to_string())
}

/// 删 embedding 模型项；记忆正用着它就不删。
pub fn remove_embedding_model(config_text: &str, alias: &str) -> Result<String, EditError> {
    let mut doc = parse(config_text)?;
    let Some(existing) = sub_table(&doc, "model", alias) else {
        return Err(EditError::NotFound(format!("向量模型 `{alias}`")));
    };
    if str_of(existing, "type").as_deref() != Some("embedding") {
        return Err(EditError::InUse(format!("`{alias}` 不是向量模型")));
    }
    if sub_table_value(&doc, "memory", "embedding").as_deref() == Some(alias) {
        return Err(EditError::InUse(format!(
            "记忆正用着 `{alias}`（[memory] embedding）；先让记忆换一个向量模型"
        )));
    }
    doc["model"]
        .as_table_mut()
        .expect("刚确认过有这一项")
        .remove(alias);
    Ok(doc.to_string())
}

/// 删 completion 模型；是默认模型、或被记忆、某个 Agent 指着就不删。
pub fn remove_model(config_text: &str, alias: &str) -> Result<String, EditError> {
    let mut doc = parse(config_text)?;
    let Some(existing) = sub_table(&doc, "model", alias) else {
        return Err(EditError::NotFound(format!("模型 `{alias}`")));
    };
    if str_of(existing, "type").as_deref() != Some("completion") {
        return Err(EditError::InUse(format!(
            "`{alias}` 不是 completion 模型（向量模型走 embedding 那一组）"
        )));
    }
    let mut users = Vec::new();
    if sub_table_value(&doc, "models", "default").as_deref() == Some(alias) {
        users.push("默认模型（[models] default）".to_string());
    }
    if sub_table_value(&doc, "models", "main").as_deref() == Some(alias) {
        users.push("主对话的模型（[models] main）".to_string());
    }
    for key in ["model", "embedding"] {
        if sub_table_value(&doc, "memory", key).as_deref() == Some(alias) {
            users.push(format!("[memory] {key}"));
        }
    }
    if let Some(agents) = doc.get("agents").and_then(Item::as_table) {
        for (id, item) in agents.iter() {
            if item.as_table().and_then(|t| str_of(t, "model")).as_deref() == Some(alias) {
                users.push(format!("Agent `{id}`"));
            }
        }
    }
    if !users.is_empty() {
        return Err(EditError::InUse(format!(
            "`{alias}` 还被用着：{}。先换掉再删",
            users.join("、")
        )));
    }
    doc["model"]
        .as_table_mut()
        .expect("刚确认过有这一项")
        .remove(alias);
    Ok(doc.to_string())
}

/// 改 `[models] default`。只能指向一个 completion 模型。
pub fn set_default_model(config_text: &str, alias: &str) -> Result<String, EditError> {
    let mut doc = parse(config_text)?;
    match sub_table(&doc, "model", alias) {
        None => return Err(EditError::NotFound(format!("模型 `{alias}`"))),
        Some(t) if str_of(t, "type").as_deref() != Some("completion") => {
            return Err(EditError::Invalid(format!(
                "`{alias}` 不是 completion 模型，不能当默认"
            )));
        }
        Some(_) => {}
    }
    if doc.get("models").and_then(Item::as_table).is_none() {
        doc.insert("models", Item::Table(Table::new()));
    }
    doc["models"]["default"] = value(alias);
    Ok(doc.to_string())
}

/// `[mcp.servers.<name>]` 那一项（表或内联表）；不在就是 `NotFound`。
fn mcp_server_mut<'a>(
    doc: &'a mut DocumentMut,
    name: &str,
) -> Result<&'a mut dyn toml_edit::TableLike, EditError> {
    doc.get_mut("mcp")
        .and_then(|mcp| mcp.get_mut("servers"))
        .and_then(|servers| servers.get_mut(name))
        .and_then(Item::as_table_like_mut)
        .ok_or_else(|| EditError::NotFound(format!("MCP 服务器 `{name}`")))
}

/// 整台开 / 关一台 MCP 服务器：`[mcp.servers.<name>] enabled`。开 = 删掉这个键（默认就是开），
/// 文件里不留一串 `enabled = true`；关 = 写 `enabled = false`。
pub fn set_mcp_server_enabled(
    config_text: &str,
    name: &str,
    enabled: bool,
) -> Result<String, EditError> {
    let mut doc = parse(config_text)?;
    let server = mcp_server_mut(&mut doc, name)?;
    if enabled {
        server.remove("enabled");
    } else {
        server.insert("enabled", value(false));
    }
    Ok(doc.to_string())
}

/// 开 / 关一个 Agent 的 Tidy-up：`[agents.<id>] tidy_up`。开 = 删掉这个键（默认就是开）。
pub fn set_agent_tidy_up(
    config_text: &str,
    agent: &str,
    enabled: bool,
) -> Result<String, EditError> {
    let mut doc = parse(config_text)?;
    let section = doc
        .get_mut("agents")
        .and_then(|agents| agents.get_mut(agent))
        .and_then(Item::as_table_like_mut)
        .ok_or_else(|| EditError::NotFound(format!("Agent `{agent}`（[agents.{agent}]）")))?;
    if enabled {
        section.remove("tidy_up");
    } else {
        section.insert("tidy_up", value(false));
    }
    Ok(doc.to_string())
}

/// 开 / 关一台 MCP 服务器上的一个工具：增删 `[mcp.servers.<name>] disabled_tools` 里那个原名。
/// 全开时把空数组也删掉。`tool` 是不是服务器真有的名字这里不管（config 层看不到握手），调用方核对。
pub fn set_mcp_tool_enabled(
    config_text: &str,
    name: &str,
    tool: &str,
    enabled: bool,
) -> Result<String, EditError> {
    if tool.trim().is_empty() {
        return Err(EditError::Invalid("工具名不能是空的".into()));
    }
    let mut doc = parse(config_text)?;
    let server = mcp_server_mut(&mut doc, name)?;
    let mut disabled: Vec<String> = match server.get("disabled_tools") {
        None => Vec::new(),
        Some(item) => item
            .as_array()
            .ok_or_else(|| {
                EditError::Invalid(format!(
                    "[mcp.servers.{name}] disabled_tools 不是数组，先在文件里改"
                ))
            })?
            .iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect(),
    };
    disabled.retain(|existing| existing != tool);
    if !enabled {
        disabled.push(tool.to_string());
    }
    disabled.sort();
    if disabled.is_empty() {
        server.remove("disabled_tools");
    } else {
        let array: Array = disabled.iter().map(String::as_str).collect();
        server.insert("disabled_tools", value(array));
    }
    Ok(doc.to_string())
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LookAroundPatch {
    pub enabled: Option<bool>,
    pub every: Option<LookAroundFrequency>,
    pub weekdays_only: Option<bool>,
    /// `Some("")` clears focus; `None` leaves unchanged.
    pub focus: Option<String>,
}

pub fn set_look_around(
    config_text: &str,
    agent_id: &str,
    patch: &LookAroundPatch,
) -> Result<String, EditError> {
    let mut doc = parse(config_text)?;
    let Some(agent_item) = doc
        .get_mut("agents")
        .and_then(|agents| agents.get_mut(agent_id))
    else {
        return Err(EditError::NotFound(format!("Agent `{agent_id}`")));
    };
    let Some(agent_table) = agent_item.as_table_like_mut() else {
        return Err(EditError::Invalid(format!(
            "[agents.{agent_id}] 不是表，先在文件里改"
        )));
    };
    if !agent_table.contains_key("look_around") {
        let mut t = Table::new();
        t.set_implicit(false);
        agent_table.insert("look_around", Item::Table(t));
    }
    let Some(look) = agent_table
        .get_mut("look_around")
        .and_then(Item::as_table_like_mut)
    else {
        return Err(EditError::Invalid(format!(
            "[agents.{agent_id}.look_around] 不是表，先在文件里改"
        )));
    };
    if let Some(enabled) = patch.enabled {
        if enabled {
            look.remove("enabled");
        } else {
            look.insert("enabled", value(false));
        }
    }
    if let Some(every) = patch.every {
        if every == LookAroundFrequency::TwiceDaily {
            look.remove("every");
        } else {
            look.insert("every", value(every.as_str()));
        }
    }
    if let Some(weekdays_only) = patch.weekdays_only {
        if weekdays_only {
            look.insert("weekdays_only", value(true));
        } else {
            look.remove("weekdays_only");
        }
    }
    if let Some(focus) = &patch.focus {
        let trimmed = focus.trim();
        if trimmed.is_empty() {
            look.remove("focus");
        } else {
            look.insert("focus", value(trimmed));
        }
    }
    if look.is_empty() {
        agent_table.remove("look_around");
    }
    Ok(doc.to_string())
}

/// 在 `.env` 原文里把 `name` 改成 `secret`：已有的那一行就地换掉（重复的只留第一行），
/// 没有就追加。值用单引号原样保存，所以不许含单引号与换行。别的行一个字节不动。
pub fn set_env_value(env_text: &str, name: &str, secret: &str) -> Result<String, EditError> {
    check_env_name(name)?;
    if secret.contains(['\'', '\n', '\r']) {
        return Err(EditError::Invalid(format!(
            "`{name}` 的值里不能有单引号或换行"
        )));
    }
    let wanted = format!("{name}='{secret}'");
    let names_it = |l: &str| assigns(l, name);
    let mut out = String::with_capacity(env_text.len() + wanted.len() + 1);
    let mut placed = false;
    for l in env_text.split_inclusive('\n') {
        let body = l.strip_suffix('\n').unwrap_or(l);
        if names_it(body) {
            if !placed {
                out.push_str(&wanted);
                out.push('\n');
                placed = true;
            }
            continue;
        }
        out.push_str(l);
    }
    if !placed {
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(&wanted);
        out.push('\n');
    }
    Ok(out)
}

/// 一行是不是在给 `name` 赋值（`NAME=`、`export NAME =` 都算）。
fn assigns(line: &str, name: &str) -> bool {
    let l = line.trim_start();
    let l = l.strip_prefix("export ").map(str::trim_start).unwrap_or(l);
    l.strip_prefix(name)
        .is_some_and(|rest| rest.trim_start().starts_with('='))
}

/// 一次设一批。每个值都要非空：空值等于没配，要去掉就删那一行。
pub fn set_env_values<'a, I>(env_text: &str, vars: I) -> Result<String, EditError>
where
    I: IntoIterator<Item = (&'a str, &'a str)>,
{
    let mut out = env_text.to_string();
    let mut any = false;
    for (name, secret) in vars {
        if secret.trim().is_empty() {
            return Err(EditError::Invalid(format!(
                "`{name}` 的值是空的；不要这个变量就删掉它"
            )));
        }
        out = set_env_value(&out, name, secret)?;
        any = true;
    }
    if !any {
        return Err(EditError::Invalid("没有要设的变量".into()));
    }
    Ok(out)
}

/// 删掉给 `name` 赋值的行（重复的一起删）。还被配置引用就不删，说出引用方。
pub fn remove_env_value(
    config_text: &str,
    env_text: &str,
    name: &str,
) -> Result<String, EditError> {
    check_env_name(name)?;
    let users = env_references(&parse(config_text)?)
        .remove(name)
        .unwrap_or_default();
    if !users.is_empty() {
        return Err(EditError::InUse(format!(
            "`{name}` 还在被用：{}",
            users.join("、")
        )));
    }
    let mut out = String::with_capacity(env_text.len());
    let mut found = false;
    for l in env_text.split_inclusive('\n') {
        if assigns(l.strip_suffix('\n').unwrap_or(l), name) {
            found = true;
            continue;
        }
        out.push_str(l);
    }
    if !found {
        return Err(EditError::NotFound(format!(".env 里没有 `{name}`")));
    }
    Ok(out)
}

/// `.env` 里的变量名（按文件顺序），再补上配置引用了、文件里却没有的。**不带任何值**。
/// `secrets` 按同一份 `.env` 读出（含进程环境），只用来答"有没有值"。
pub fn env_view(
    config_text: &str,
    env_text: &str,
    secrets: &Secrets,
    version: String,
) -> Result<ConfigEnvResponse, EditError> {
    let mut refs = env_references(&parse(config_text)?);
    let mut vars = Vec::new();
    for entry in dotenvy::from_read_iter(env_text.as_bytes()) {
        let (name, _) = entry
            .map_err(|e| EditError::Invalid(format!(".env 现在读不成，先在文件里改好：{e}")))?;
        if vars.iter().any(|v: &EnvVarEntry| v.name == name) {
            continue;
        }
        vars.push(EnvVarEntry {
            set: secrets.has(&name),
            used_by: refs.remove(&name).unwrap_or_default(),
            in_file: true,
            name,
        });
    }
    for (name, used_by) in refs {
        vars.push(EnvVarEntry {
            set: secrets.has(&name),
            in_file: false,
            name,
            used_by,
        });
    }
    Ok(ConfigEnvResponse { version, vars })
}

/// 配置里按名字指向 `.env` 的地方：provider / 模型的凭证变量、MCP 的 `bearer_token_env`
/// 与 `env`。名字 → 引用方（"provider magpie" 这样的短语）。
fn env_references(doc: &DocumentMut) -> BTreeMap<String, Vec<String>> {
    let mut refs: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut add = |name: &str, who: String| {
        if !name.trim().is_empty() {
            refs.entry(name.to_string()).or_default().push(who);
        }
    };
    let tables = |section: &str| -> Vec<(String, Table)> {
        doc.get(section)
            .and_then(Item::as_table)
            .into_iter()
            .flat_map(|t| t.iter())
            .filter_map(|(k, item)| item.as_table().map(|t| (k.to_string(), t.clone())))
            .collect()
    };
    for (id, t) in tables("model_providers") {
        if t.get("auth").is_none()
            && let Some(name) = env_key_of(&t)
        {
            add(&name, format!("provider {id}"));
        }
    }
    for (alias, t) in tables("model") {
        if t.get("auth").is_none()
            && let Some(name) = env_key_of(&t)
        {
            add(&name, format!("模型 {alias}"));
        }
    }
    if let Some(servers) = doc
        .get("mcp")
        .and_then(|m| m.get("servers"))
        .and_then(Item::as_table)
    {
        for (server, item) in servers.iter() {
            let Some(t) = item.as_table() else { continue };
            if let Some(name) = str_of(t, "bearer_token_env") {
                add(&name, format!("MCP {server}"));
            }
            for name in t.get("env").and_then(Item::as_array).into_iter().flatten() {
                if let Some(name) = name.as_str() {
                    add(name, format!("MCP {server}"));
                }
            }
        }
    }
    refs
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONFIG: &str = r#"default_agent = "assistant"

[agents.assistant]
instructions = "hi"

# 本机代理
[model_providers.magpie]
base_url = "http://127.0.0.1:3425/v1"
api_backend = "responses"
env_key = "MAGPIE_API_KEY"
# 大上下文会被掐断
timeout_secs = 600

[model."magpie-sol"]
type = "completion"
model_provider = "magpie"
model = "codex/gpt-6.1-sol"
name = "Sol"

[model.embedding]
type = "embedding"
api_backend = "ollama_embeddings"
base_url = "http://127.0.0.1:11434"
model = "qwen3-embedding:0.6b"

[models]
default = "magpie-sol"
"#;

    fn secrets(pairs: &[(&str, &str)]) -> Secrets {
        Secrets::from_pairs(pairs.iter().copied())
    }

    #[test]
    fn the_view_lists_what_the_file_says_and_only_whether_a_key_is_set() {
        let view = models_view(
            CONFIG,
            &secrets(&[("MAGPIE_API_KEY", "sk-secret")]),
            "v".into(),
            "c".into(),
            "e".into(),
        )
        .unwrap();
        assert_eq!(view.providers.len(), 1);
        let p = &view.providers[0];
        assert_eq!(p.env_key.as_deref(), Some("MAGPIE_API_KEY"));
        assert!(p.key_set);
        assert_eq!(p.timeout_secs, Some(600));
        assert_eq!(view.models.len(), 1, "embedding 不混进 completion");
        assert_eq!(view.models[0].alias, "magpie-sol");
        assert_eq!(view.default.as_deref(), Some("magpie-sol"));
        assert_eq!(
            view.embeddings,
            vec![EmbeddingModelEntry {
                alias: "embedding".into(),
                model: "qwen3-embedding:0.6b".into(),
                api_backend: Some("ollama_embeddings".into()),
                base_url: Some("http://127.0.0.1:11434".into()),
                key_set: true,
                ..EmbeddingModelEntry::default()
            }],
            "没写凭证变量的本机端点算就绪"
        );
        assert!(!serde_json::to_string(&view).unwrap().contains("sk-secret"));

        let unset = models_view(CONFIG, &secrets(&[]), "v".into(), "c".into(), "e".into()).unwrap();
        assert!(!unset.providers[0].key_set);
    }

    /// 显示名称只是 provider 上的 `name`；模型目录整份写：增改每一行，删掉目录外原来挂着的
    /// 同类模型（引用守卫照常），别的 provider 的 alias 抢不到，嵌入 provider 写 embedding。
    #[test]
    fn a_provider_carries_a_display_name_and_its_whole_catalog() {
        let (config, _) = upsert_provider(
            CONFIG,
            "",
            "magpie",
            &ProviderFields {
                name: Some("Magpie 代理"),
                base_url: Some("http://127.0.0.1:3425/v1"),
                api_backend: Some("responses"),
                env_key: Some("MAGPIE_API_KEY"),
                timeout_secs: Some(600),
                ..ProviderFields::default()
            },
        )
        .unwrap();
        assert!(config.contains("name = \"Magpie 代理\""), "{config}");
        let view = models_view(&config, &secrets(&[]), "v".into(), "c".into(), "e".into()).unwrap();
        assert_eq!(view.providers[0].name.as_deref(), Some("Magpie 代理"));

        let row = |alias, model| CatalogRow {
            alias,
            model,
            ..CatalogRow::default()
        };
        // magpie-sol 是默认模型：目录里去掉它就删不掉
        assert!(matches!(
            set_provider_models(&config, "magpie", &[row("opus", "claude/opus")]),
            Err(EditError::InUse(_))
        ));
        let config = set_provider_models(
            &config,
            "magpie",
            &[
                CatalogRow {
                    name: Some("Sol 新"),
                    ..row("magpie-sol", "codex/gpt-6.1-sol")
                },
                row("opus", "claude/opus"),
            ],
        )
        .unwrap();
        assert!(config.contains("[model.opus]"), "{config}");
        assert!(config.contains("name = \"Sol 新\""), "{config}");
        let config =
            set_provider_models(&config, "magpie", &[row("magpie-sol", "codex/gpt-6.1-sol")])
                .unwrap();
        assert!(!config.contains("[model.opus]"), "目录外的删掉：{config}");
        assert!(
            config.contains("[model.embedding]"),
            "没挂这个 provider 的不动"
        );
        assert!(matches!(
            set_provider_models(&config, "magpie", &[row("a", "x"), row("a", "y")]),
            Err(EditError::Invalid(_))
        ));

        let (config, _) = upsert_provider(
            &config,
            "",
            "ollama",
            &ProviderFields {
                base_url: Some("http://127.0.0.1:11434"),
                api_backend: Some("ollama_embeddings"),
                ..ProviderFields::default()
            },
        )
        .unwrap();
        assert!(matches!(
            set_provider_models(&config, "ollama", &[row("magpie-sol", "x")]),
            Err(EditError::InUse(_))
        ));
        let config = set_provider_models(&config, "ollama", &[row("bge", "bge-m3")]).unwrap();
        let view = models_view(&config, &secrets(&[]), "v".into(), "c".into(), "e".into()).unwrap();
        assert!(
            view.embeddings
                .iter()
                .any(|e| e.alias == "bge" && e.provider.as_deref() == Some("ollama")),
            "嵌入 provider 写的是 embedding"
        );
    }

    /// 改名搬的是整张表：位置、上方注释跟着走，引用它的地方一并改，撞名与改错类型被拒。
    #[test]
    fn renaming_moves_the_table_and_its_references() {
        let config = rename_provider(CONFIG, "magpie", "proxy").unwrap();
        assert!(
            config.contains("# 本机代理\n[model_providers.proxy]\nbase_url"),
            "注释与位置跟着走：{config}"
        );
        assert!(config.contains("# 大上下文会被掐断\ntimeout_secs = 600"));
        assert!(config.contains("model_provider = \"proxy\""), "{config}");
        assert!(!config.contains("magpie\""), "旧名字不留：{config}");
        assert!(
            config.find("[model_providers.proxy]") < config.find("[model.\"magpie-sol\"]"),
            "还在原来的位置"
        );
        assert!(matches!(
            rename_provider(CONFIG, "nope", "x"),
            Err(EditError::NotFound(_))
        ));
        let two = format!("{CONFIG}\n[model_providers.other]\nbase_url = \"http://x\"\n");
        assert!(matches!(
            rename_provider(&two, "magpie", "other"),
            Err(EditError::InUse(_))
        ));
        assert!(matches!(
            rename_provider(CONFIG, "magpie", "bad name"),
            Err(EditError::Invalid(_))
        ));

        let used = format!("{CONFIG}\n[memory]\nembedding = \"embedding\" # 检索用\n");
        let config = rename_embedding_model(&used, "embedding", "local").unwrap();
        assert!(config.contains("[model.local]"), "{config}");
        assert!(
            config.contains("embedding = \"local\" # 检索用"),
            "记忆的引用跟着改、行尾注释留着：{config}"
        );
        assert!(matches!(
            rename_embedding_model(CONFIG, "magpie-sol", "x"),
            Err(EditError::InUse(_))
        ));
    }

    /// 向量模型自成一组：整份写表单上的键、别的键原样留着，key 只进 `.env`；
    /// 记忆在用的删不掉，与 completion 那一组互不越界。
    #[test]
    fn an_embedding_model_is_written_whole_and_guarded() {
        let text = CONFIG.replace(
            "model = \"qwen3-embedding:0.6b\"\n",
            "model = \"qwen3-embedding:0.6b\"\nrevision = \"r1\" # 权重版本\n",
        ) + "\n[memory]\nembedding = \"embedding\"\n";
        let (config, env) = upsert_embedding_model(
            &text,
            "OTHER=1\n",
            "embedding",
            &EmbeddingFields {
                model: "qwen3-embedding:4b",
                api_backend: Some("ollama_embeddings"),
                base_url: Some("http://127.0.0.1:11434"),
                dimensions: Some(1024),
                api_key: Some("sk-embed"),
                ..EmbeddingFields::default()
            },
        )
        .unwrap();
        assert!(
            config.contains("model = \"qwen3-embedding:4b\""),
            "{config}"
        );
        assert!(config.contains("dimensions = 1024"), "{config}");
        assert!(
            config.contains("revision = \"r1\" # 权重版本"),
            "表单外的键与注释留着"
        );
        assert!(
            config.contains("env_key = \"EMBEDDING_API_KEY\""),
            "{config}"
        );
        assert!(!config.contains("sk-embed"));
        assert_eq!(
            env.as_deref(),
            Some("OTHER=1\nEMBEDDING_API_KEY='sk-embed'\n")
        );

        let (config, env) = upsert_embedding_model(
            &config,
            "",
            "remote",
            &EmbeddingFields {
                model: "text-embedding-3-small",
                provider: Some("magpie"),
                api_backend: Some("embeddings"),
                ..EmbeddingFields::default()
            },
        )
        .unwrap();
        assert!(env.is_none(), "没给 key 就不动 .env");
        assert!(
            config.contains("[model.remote]\ntype = \"embedding\"\nmodel_provider = \"magpie\""),
            "{config}"
        );

        let refused = |fields: EmbeddingFields<'_>, alias: &str| {
            upsert_embedding_model(&config, "", alias, &fields).unwrap_err()
        };
        assert!(matches!(
            refused(
                EmbeddingFields {
                    model: "m",
                    api_backend: Some("responses"),
                    ..EmbeddingFields::default()
                },
                "x"
            ),
            EditError::Invalid(_)
        ));
        assert!(matches!(
            refused(
                EmbeddingFields {
                    model: "m",
                    provider: Some("nope"),
                    ..EmbeddingFields::default()
                },
                "x"
            ),
            EditError::NotFound(_)
        ));
        assert!(matches!(
            refused(
                EmbeddingFields {
                    model: "m",
                    ..EmbeddingFields::default()
                },
                "magpie-sol"
            ),
            EditError::InUse(_)
        ));
        assert!(matches!(
            remove_embedding_model(&config, "embedding"),
            Err(EditError::InUse(_))
        ));
        assert!(matches!(
            remove_embedding_model(&config, "magpie-sol"),
            Err(EditError::InUse(_))
        ));
        let config = remove_embedding_model(&config, "remote").unwrap();
        assert!(!config.contains("[model.remote]"), "{config}");
        assert!(matches!(
            remove_embedding_model(&config, "remote"),
            Err(EditError::NotFound(_))
        ));
    }

    #[test]
    fn editing_a_provider_keeps_comments_and_writes_the_key_only_to_env() {
        let (config, env) = upsert_provider(
            CONFIG,
            "OTHER=1\nMAGPIE_API_KEY=old\n",
            "magpie",
            &ProviderFields {
                base_url: Some("http://127.0.0.1:9999/v1"),
                api_backend: Some("responses"),
                env_key: Some("MAGPIE_API_KEY"),
                timeout_secs: Some(900),
                api_key: Some("sk-new"),
                ..ProviderFields::default()
            },
        )
        .unwrap();
        assert!(config.contains("# 本机代理"), "{config}");
        assert!(config.contains("# 大上下文会被掐断"), "{config}");
        assert!(config.contains("http://127.0.0.1:9999/v1"));
        assert!(config.contains("timeout_secs = 900"));
        assert!(!config.contains("sk-new"), "凭证不进 config.toml");
        assert_eq!(env.unwrap(), "OTHER=1\nMAGPIE_API_KEY='sk-new'\n");
    }

    #[test]
    fn a_new_provider_with_a_key_gets_a_derived_variable_name() {
        let (config, env) = upsert_provider(
            CONFIG,
            "",
            "deep-seek",
            &ProviderFields {
                base_url: Some("https://api.deepseek.com"),
                api_backend: Some("chat_completions"),
                api_key: Some("sk-ds"),
                ..ProviderFields::default()
            },
        )
        .unwrap();
        assert!(config.contains("[model_providers.deep-seek]"), "{config}");
        assert!(
            config.contains("env_key = \"DEEP_SEEK_API_KEY\""),
            "{config}"
        );
        assert_eq!(env.unwrap(), "DEEP_SEEK_API_KEY='sk-ds'\n");
        assert!(!config.contains("[model_providers]\n"), "父表保持隐式");
    }

    #[test]
    fn the_old_spelling_of_the_variable_key_is_kept() {
        let text = CONFIG.replace(
            "env_key = \"MAGPIE_API_KEY\"",
            "api_key_env = \"MAGPIE_API_KEY\"",
        );
        let (config, env) = upsert_provider(
            &text,
            "",
            "magpie",
            &ProviderFields {
                env_key: Some("MAGPIE_KEY"),
                ..ProviderFields::default()
            },
        )
        .unwrap();
        assert!(config.contains("api_key_env = \"MAGPIE_KEY\""), "{config}");
        assert!(!config.contains("env_key = "), "{config}");
        assert!(env.is_none(), "没给 key 就不动 .env");
    }

    #[test]
    fn auth_and_a_key_are_refused_together() {
        let error = upsert_provider(
            CONFIG,
            "",
            "codex",
            &ProviderFields {
                auth: Some("chatgpt"),
                api_key: Some("sk"),
                ..ProviderFields::default()
            },
        )
        .unwrap_err();
        assert!(matches!(error, EditError::Invalid(_)));
    }

    #[test]
    fn a_provider_in_use_is_not_removed() {
        let error = remove_provider(CONFIG, "magpie").unwrap_err();
        assert!(
            matches!(error, EditError::InUse(ref m) if m.contains("magpie-sol")),
            "{error}"
        );
        assert!(matches!(
            remove_provider(CONFIG, "nope"),
            Err(EditError::NotFound(_))
        ));
    }

    #[test]
    fn models_are_added_edited_and_guarded() {
        let text = upsert_model(
            CONFIG,
            "magpie-terra",
            &ModelFields {
                provider: "magpie",
                model: "codex/gpt-6.1-terra",
                name: Some("Terra"),
                efforts: Some(&["low".into(), "high".into()]),
                context_window: Some(500_000),
                ..ModelFields::default()
            },
        )
        .unwrap();
        assert!(text.contains("[model.magpie-terra]"), "{text}");
        assert!(text.contains("efforts = [\"low\", \"high\"]"), "{text}");
        assert!(text.contains("context_window = 500000"), "{text}");

        let text = set_default_model(&text, "magpie-terra").unwrap();
        assert!(text.contains("default = \"magpie-terra\""));
        let text = remove_model(&text, "magpie-sol").unwrap();
        assert!(!text.contains("magpie-sol"), "{text}");

        assert!(matches!(
            remove_model(&text, "magpie-terra"),
            Err(EditError::InUse(_))
        ));
        assert!(matches!(
            remove_model(&text, "embedding"),
            Err(EditError::InUse(_))
        ));
        assert!(matches!(
            set_default_model(&text, "embedding"),
            Err(EditError::Invalid(_))
        ));
        assert!(matches!(
            upsert_model(
                &text,
                "x",
                &ModelFields {
                    provider: "nope",
                    model: "m",
                    ..ModelFields::default()
                }
            ),
            Err(EditError::NotFound(_))
        ));
    }

    #[test]
    fn an_agent_or_memory_using_a_model_blocks_its_removal() {
        let text = CONFIG
            .replace(
                "instructions = \"hi\"",
                "instructions = \"hi\"\nmodel = \"magpie-sol\"",
            )
            .replace("default = \"magpie-sol\"", "default = \"other\"");
        let error = remove_model(&text, "magpie-sol").unwrap_err();
        assert!(
            matches!(error, EditError::InUse(ref m) if m.contains("assistant")),
            "{error}"
        );
    }

    #[test]
    fn env_values_are_replaced_in_place_and_quoted_literally() {
        let text = "# keys\nexport A_KEY = \"x\"\nB=1\nA_KEY=dup";
        assert_eq!(
            set_env_value(text, "A_KEY", "s$k").unwrap(),
            "# keys\nA_KEY='s$k'\nB=1\n"
        );
        assert_eq!(set_env_value("B=1", "C", "v").unwrap(), "B=1\nC='v'\n");
        assert!(set_env_value("", "C", "it's").is_err());
        assert!(set_env_value("", "bad name", "v").is_err());
        let parsed: Vec<_> =
            dotenvy::from_read_iter(set_env_value("", "C", "s$k\\x").unwrap().as_bytes())
                .map(Result::unwrap)
                .collect();
        assert_eq!(
            parsed,
            vec![("C".to_string(), "s$k\\x".to_string())],
            "单引号里原样"
        );
    }

    #[test]
    fn names_that_do_not_fit_a_table_key_are_refused() {
        for bad in ["", "a b", "a/b", "中文"] {
            assert!(matches!(
                upsert_provider(CONFIG, "", bad, &ProviderFields::default()),
                Err(EditError::Invalid(_))
            ));
        }
    }

    #[test]
    fn the_env_view_lists_names_and_missing_references_but_never_values() {
        let config =
            format!("{CONFIG}\n[mcp.servers.gh]\ncommand = \"gh-mcp\"\nenv = [\"GH_TOKEN\"]\n");
        let env = "MAGPIE_API_KEY='sk-secret'\nOTHER=1\nMAGPIE_API_KEY=dup\n";
        let view = env_view(
            &config,
            env,
            &secrets(&[("MAGPIE_API_KEY", "sk-secret"), ("OTHER", "1")]),
            "v".into(),
        )
        .unwrap();
        let names: Vec<_> = view
            .vars
            .iter()
            .map(|v| (v.name.as_str(), v.in_file, v.set))
            .collect();
        assert_eq!(
            names,
            [
                ("MAGPIE_API_KEY", true, true),
                ("OTHER", true, true),
                ("GH_TOKEN", false, false),
            ]
        );
        assert_eq!(view.vars[0].used_by, ["provider magpie"]);
        assert_eq!(view.vars[2].used_by, ["MCP gh"]);
        assert!(view.vars[1].used_by.is_empty());
        let json = serde_json::to_string(&view).unwrap();
        assert!(!json.contains("sk-secret") && !json.contains("dup"));
    }

    #[test]
    fn env_values_are_set_in_a_batch_and_removed_unless_referenced() {
        let env = "# 凭证\nOTHER=1\n";
        let out = set_env_values(env, [("NEW_KEY", "a b"), ("OTHER", "2")]).unwrap();
        assert_eq!(out, "# 凭证\nOTHER='2'\nNEW_KEY='a b'\n");
        assert!(matches!(
            set_env_values(env, [("X", "  ")]),
            Err(EditError::Invalid(_))
        ));
        assert!(matches!(
            set_env_values(env, [("lower", "v")]),
            Err(EditError::Invalid(_))
        ));

        assert_eq!(
            remove_env_value(CONFIG, &out, "NEW_KEY").unwrap(),
            "# 凭证\nOTHER='2'\n"
        );
        assert!(matches!(
            remove_env_value(CONFIG, &out, "MISSING"),
            Err(EditError::NotFound(_))
        ));
        let used = remove_env_value(CONFIG, "MAGPIE_API_KEY=x\n", "MAGPIE_API_KEY");
        assert!(matches!(used, Err(EditError::InUse(m)) if m.contains("provider magpie")));
    }

    const MCP_CONFIG: &str = r#"default_agent = "assistant"

[agents.assistant]

# 内部搜索：别删
[mcp.servers.search]
command = "npx"  # 行尾注释
args = ["-y", "search-mcp"]
disabled_tools = ["zeta", "alpha"]

[mcp.servers.docs]
url = "https://docs.example.com/mcp"
enabled = false
"#;

    /// 整台开关：关 = 写 `enabled = false`，开 = 删键（文件里不留 `enabled = true`）；注释与别的键原样不动；
    /// 重复关不重复写；不存在的服务器是 NotFound。
    #[test]
    fn switching_a_server_off_writes_the_key_and_on_removes_it_keeping_comments() {
        let off = set_mcp_server_enabled(MCP_CONFIG, "search", false).unwrap();
        assert!(off.contains("[mcp.servers.search]"));
        assert_eq!(off.matches("enabled = false").count(), 2, "{off}");
        assert!(
            off.contains("# 内部搜索：别删") && off.contains("# 行尾注释"),
            "{off}"
        );
        assert_eq!(
            set_mcp_server_enabled(&off, "search", false).unwrap(),
            off,
            "幂等"
        );

        let on = set_mcp_server_enabled(&off, "search", true).unwrap();
        assert_eq!(on, MCP_CONFIG, "开回去就是原文，一个字节不多");
        let docs_on = set_mcp_server_enabled(MCP_CONFIG, "docs", true).unwrap();
        assert!(!docs_on.contains("enabled"), "{docs_on}");
        assert_eq!(
            set_mcp_server_enabled(&docs_on, "docs", true).unwrap(),
            docs_on,
            "本来就开着：不变"
        );
        assert!(matches!(
            set_mcp_server_enabled(MCP_CONFIG, "nope", false),
            Err(EditError::NotFound(message)) if message.contains("nope")
        ));
        assert!(matches!(
            set_mcp_server_enabled("= not toml", "search", false),
            Err(EditError::Unreadable(_))
        ));
    }

    /// 单个工具：关 = 加进 `disabled_tools`（去重、排序），开 = 摘掉，摘空了连键一起删；注释保留。
    #[test]
    fn switching_a_tool_off_and_on_edits_the_disabled_list_and_drops_it_when_empty() {
        let more = set_mcp_tool_enabled(MCP_CONFIG, "search", "mid", false).unwrap();
        assert!(
            more.contains(r#"disabled_tools = ["alpha", "mid", "zeta"]"#),
            "{more}"
        );
        assert_eq!(
            set_mcp_tool_enabled(&more, "search", "mid", false).unwrap(),
            more,
            "不重复加"
        );
        assert!(more.contains("# 内部搜索：别删") && more.contains("# 行尾注释"));

        let less = set_mcp_tool_enabled(&more, "search", "alpha", true).unwrap();
        assert!(
            less.contains(r#"disabled_tools = ["mid", "zeta"]"#),
            "{less}"
        );
        let none = set_mcp_tool_enabled(&less, "search", "zeta", true).unwrap();
        let none = set_mcp_tool_enabled(&none, "search", "mid", true).unwrap();
        assert!(!none.contains("disabled_tools"), "摘空了连键一起删：{none}");
        assert_eq!(
            set_mcp_tool_enabled(&none, "search", "mid", true).unwrap(),
            none,
            "本来就开着"
        );

        // 第一个关着的工具：键从无到有。
        let first = set_mcp_tool_enabled(MCP_CONFIG, "docs", "fetch", false).unwrap();
        assert!(first.contains(r#"disabled_tools = ["fetch"]"#), "{first}");

        assert!(matches!(
            set_mcp_tool_enabled(MCP_CONFIG, "nope", "x", false),
            Err(EditError::NotFound(_))
        ));
        assert!(matches!(
            set_mcp_tool_enabled(MCP_CONFIG, "search", "  ", false),
            Err(EditError::Invalid(_))
        ));
        let broken = MCP_CONFIG.replace(
            r#"disabled_tools = ["zeta", "alpha"]"#,
            "disabled_tools = 3",
        );
        assert!(matches!(
            set_mcp_tool_enabled(&broken, "search", "x", false),
            Err(EditError::Invalid(message)) if message.contains("不是数组")
        ));
    }

    #[test]
    fn set_look_around_updates_and_cleans_default_keys() {
        let cfg = r#"
default_agent = "assistant"

[agents.assistant]
instructions = "hi"
"#;
        let updated = set_look_around(
            cfg,
            "assistant",
            &LookAroundPatch {
                enabled: Some(false),
                every: Some(LookAroundFrequency::Mornings),
                weekdays_only: Some(true),
                focus: Some("PR reviews".into()),
            },
        )
        .unwrap();
        assert!(updated.contains("enabled = false"), "{updated}");
        assert!(updated.contains(r#"every = "mornings""#), "{updated}");
        assert!(updated.contains("weekdays_only = true"), "{updated}");
        assert!(updated.contains(r#"focus = "PR reviews""#), "{updated}");

        let reset = set_look_around(
            &updated,
            "assistant",
            &LookAroundPatch {
                enabled: Some(true),
                every: Some(LookAroundFrequency::TwiceDaily),
                weekdays_only: Some(false),
                focus: Some(String::new()),
            },
        )
        .unwrap();
        assert!(!reset.contains("look_around"), "{reset}");

        assert!(matches!(
            set_look_around(cfg, "missing", &LookAroundPatch::default()),
            Err(EditError::NotFound(_))
        ));
    }

    #[test]
    fn tidy_up_is_a_key_that_exists_only_while_it_is_off() {
        let off = set_agent_tidy_up(CONFIG, "assistant", false).unwrap();
        assert!(off.contains("tidy_up = false"), "{off}");
        assert!(off.contains("# 本机代理"), "注释原样留着");

        let on = set_agent_tidy_up(&off, "assistant", true).unwrap();
        assert!(!on.contains("tidy_up"), "开 = 删掉这个键：{on}");

        assert!(matches!(
            set_agent_tidy_up(CONFIG, "ghost", false),
            Err(EditError::NotFound(message)) if message.contains("ghost")
        ));
    }
}
