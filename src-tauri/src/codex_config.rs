mod managed_auth;
pub(crate) use managed_auth::*;

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use std::path::PathBuf;

use crate::config::{
    atomic_write, delete_file, home_dir, read_json_file, sanitize_provider_name, write_json_file,
    write_text_file,
};
use crate::error::AppError;
use crate::model_capabilities::{image_input_capability_from_modalities, ImageInputCapability};
use serde_json::{json, Value};
use std::fs;
use std::path::Path;
use std::process::Command;
use toml_edit::DocumentMut;

pub const CC_SWITCH_CODEX_MODEL_PROVIDER_ID: &str = "custom";
pub const CC_SWITCH_CODEX_MODEL_CATALOG_FILENAME: &str = "cc-switch-model-catalog.json";
const CODEX_MODEL_CATALOG_TEMPLATE_SLUG: &str = "gpt-5.5";

/// Which Codex tool surface the generated model catalog should target.
///
/// - `ProxyChat`: cc-switch's proxy takes over and converts Responses<->Chat,
///   so the catalog keeps Codex's default tool set (incl. the freeform
///   `apply_patch` custom tool, which the proxy rewrites to a function tool).
/// - `NativeResponses`: Codex talks directly to a provider's native
///   `/responses` endpoint (no proxy). Such gateways (e.g. Xiaomi MiMo,
///   MiniMax) reject `type=="custom"` tools, so the catalog must suppress the
///   freeform `apply_patch` and rely on `shell_type="shell_command"` for edits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodexCatalogToolProfile {
    ProxyChat,
    NativeResponses,
    /// Codex talks through cc-switch's proxy to an Anthropic Messages gateway.
    /// Like native Responses it cannot use Codex's freeform custom tools, and
    /// the hosted web-search tool must be disabled because the bridge drops it.
    Anthropic,
}

impl CodexCatalogToolProfile {
    pub fn from_api_format(api_format: Option<&str>) -> Self {
        match api_format {
            Some("anthropic") => Self::Anthropic,
            Some("openai_responses") => Self::NativeResponses,
            _ => Self::ProxyChat,
        }
    }
}

/// Native Responses gateways used by the migrated presets that reject Codex's
/// hosted web-search tool.
const CODEX_WEB_SEARCH_REJECT_HOSTS: &[&str] = &["xiaomimimo.com", "minimaxi.com"];
const CODEX_WEB_SEARCH_REJECT_MODEL_PREFIXES: &[&str] =
    &["mimo", "longcat", "minimax", "qwen3-coder", "glm", "gemini"];

fn codex_top_level_model(config_text: &str) -> Option<String> {
    let doc = config_text.parse::<toml::Value>().ok()?;
    doc.get("model")
        .and_then(toml::Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

pub(crate) fn url_after_scheme(url: &str) -> &str {
    match url.split_once("://") {
        Some((scheme, rest))
            if scheme.starts_with(|c: char| c.is_ascii_alphabetic())
                && scheme
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')) =>
        {
            rest
        }
        _ => url,
    }
}

pub(crate) fn codex_url_host(url_or_host: &str) -> String {
    let rest = url_after_scheme(url_or_host.trim());
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host_port = authority.rsplit('@').next().unwrap_or(authority);
    let host = if let Some(ipv6) = host_port.strip_prefix('[') {
        ipv6.split(']').next().unwrap_or(ipv6)
    } else {
        host_port.split(':').next().unwrap_or(host_port)
    };
    host.trim_end_matches('.').to_ascii_lowercase()
}

pub(crate) fn codex_url_host_matches_any(url_or_host: &str, hosts: &[&str]) -> bool {
    let host = codex_url_host(url_or_host);
    if host.is_empty() {
        return false;
    }
    hosts.iter().any(|candidate| {
        let candidate = candidate.trim_start_matches('.').to_ascii_lowercase();
        host == candidate || host.ends_with(&format!(".{candidate}"))
    })
}

fn codex_native_gateway_rejects_web_search(config_text: &str) -> bool {
    if let Some(base_url) = extract_codex_base_url(config_text) {
        if codex_url_host_matches_any(&base_url, CODEX_WEB_SEARCH_REJECT_HOSTS) {
            return true;
        }
    }

    if let Some(model) = codex_top_level_model(config_text) {
        let model = model.to_ascii_lowercase();
        let model = model.rsplit('/').next().unwrap_or(model.as_str());
        if CODEX_WEB_SEARCH_REJECT_MODEL_PREFIXES
            .iter()
            .any(|prefix| model.starts_with(prefix))
        {
            return true;
        }
    }

    false
}

/// Reserved built-in provider IDs from OpenAI Codex's config/model-provider
/// catalog. Keep in sync with Codex `RESERVED_MODEL_PROVIDER_IDS` and legacy
/// removed provider aliases.
const CODEX_RESERVED_MODEL_PROVIDER_IDS: &[&str] = &[
    "amazon-bedrock",
    "openai",
    "ollama",
    "lmstudio",
    "oss",
    "ollama-chat",
];

/// 获取 Codex 配置目录路径
pub fn get_codex_config_dir() -> PathBuf {
    if let Some(custom) = crate::settings::get_codex_override_dir() {
        return custom;
    }

    if let Some(dir) = std::env::var_os("CODEX_HOME") {
        let dir = PathBuf::from(dir);
        if !dir.as_os_str().is_empty() && !dir.to_string_lossy().trim().is_empty() && dir.is_dir() {
            return dir;
        }
    }

    home_dir().expect("无法获取用户主目录").join(".codex")
}

/// 获取 Codex auth.json 路径
pub fn get_codex_auth_path() -> PathBuf {
    get_codex_config_dir().join("auth.json")
}

/// 获取 Codex config.toml 路径
pub fn get_codex_config_path() -> PathBuf {
    get_codex_config_dir().join("config.toml")
}

pub fn get_codex_model_catalog_path() -> PathBuf {
    get_codex_config_dir().join(CC_SWITCH_CODEX_MODEL_CATALOG_FILENAME)
}

/// 获取 Codex 供应商配置文件路径
pub fn get_codex_provider_paths(
    provider_id: &str,
    provider_name: Option<&str>,
) -> (PathBuf, PathBuf) {
    let base_name = provider_name
        .map(sanitize_provider_name)
        .unwrap_or_else(|| sanitize_provider_name(provider_id));

    let auth_path = get_codex_config_dir().join(format!("auth-{base_name}.json"));
    let config_path = get_codex_config_dir().join(format!("config-{base_name}.toml"));

    (auth_path, config_path)
}

/// 删除 Codex 供应商配置文件
pub fn delete_codex_provider_config(
    provider_id: &str,
    provider_name: &str,
) -> Result<(), AppError> {
    let (auth_path, config_path) = get_codex_provider_paths(provider_id, Some(provider_name));

    delete_file(&auth_path).ok();
    delete_file(&config_path).ok();

    Ok(())
}

/// 原子写 Codex 的 `auth.json` 与 `config.toml`，在第二步失败时回滚第一步
pub fn write_codex_live_atomic(
    auth: &Value,
    config_text_opt: Option<&str>,
) -> Result<(), AppError> {
    write_codex_live_atomic_optional_auth(Some(auth), config_text_opt)
}

pub fn write_codex_live_atomic_optional_auth(
    auth: Option<&Value>,
    config_text_opt: Option<&str>,
) -> Result<(), AppError> {
    let auth_path = get_codex_auth_path();
    let config_path = get_codex_config_path();

    if let Some(parent) = auth_path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| AppError::io(parent, e))?;
    }

    // 读取旧内容用于回滚
    let old_auth = if auth_path.exists() {
        Some(fs::read(&auth_path).map_err(|e| AppError::io(&auth_path, e))?)
    } else {
        None
    };
    let _old_config = if config_path.exists() {
        Some(fs::read(&config_path).map_err(|e| AppError::io(&config_path, e))?)
    } else {
        None
    };

    // 准备写入内容
    let cfg_text = match config_text_opt {
        Some(s) => s.to_string(),
        None => String::new(),
    };
    if !cfg_text.trim().is_empty() {
        toml::from_str::<toml::Table>(&cfg_text).map_err(|e| AppError::toml(&config_path, e))?;
    }

    // 第一步：写 auth.json
    if let Some(auth) = auth {
        write_json_file(&auth_path, auth)?;
    } else {
        delete_file(&auth_path)?;
    }

    // 第二步：写 config.toml（失败则回滚 auth.json）
    if let Err(e) = write_text_file(&config_path, &cfg_text) {
        // 回滚 auth.json
        if let Some(bytes) = old_auth {
            let _ = atomic_write(&auth_path, &bytes);
        } else {
            let _ = delete_file(&auth_path);
        }
        return Err(e);
    }

    Ok(())
}

/// 读取 `~/.codex/config.toml`，若不存在返回空字符串
pub fn read_codex_config_text() -> Result<String, AppError> {
    let path = get_codex_config_path();
    if path.exists() {
        std::fs::read_to_string(&path).map_err(|e| AppError::io(&path, e))
    } else {
        Ok(String::new())
    }
}

/// 对非空的 TOML 文本进行语法校验
pub fn validate_config_toml(text: &str) -> Result<(), AppError> {
    if text.trim().is_empty() {
        return Ok(());
    }
    toml::from_str::<toml::Table>(text)
        .map(|_| ())
        .map_err(|e| AppError::toml(Path::new("config.toml"), e))
}

/// Remove provider-specific Codex TOML keys and keep only shared/global settings.
///
/// This matches upstream "OpenAI Official" snapshot semantics where the official
/// provider does not persist a provider-local `base_url` / `model_provider`
/// section, but may still carry root-level shared settings.
pub fn strip_codex_provider_config_text(config_toml: &str) -> Result<String, AppError> {
    let config_toml = config_toml.trim();
    if config_toml.is_empty() {
        return Ok(String::new());
    }

    let mut doc = config_toml
        .parse::<toml_edit::DocumentMut>()
        .map_err(|e| AppError::Config(format!("TOML parse error: {e}")))?;
    let root = doc.as_table_mut();
    root.remove("model");
    root.remove("model_provider");
    root.remove("base_url");
    root.remove("model_providers");

    let mut cleaned = String::new();
    let mut blank_run = 0usize;
    for line in doc.to_string().lines() {
        if line.trim().is_empty() {
            blank_run += 1;
            if blank_run <= 1 {
                cleaned.push('\n');
            }
            continue;
        }
        blank_run = 0;
        cleaned.push_str(line);
        cleaned.push('\n');
    }

    Ok(cleaned.trim().to_string())
}

/// 读取并校验 `~/.codex/config.toml`，返回文本（可能为空）
pub fn read_and_validate_codex_config_text() -> Result<String, AppError> {
    let s = read_codex_config_text()?;
    validate_config_toml(&s)?;
    Ok(s)
}

fn active_codex_model_provider_id(doc: &DocumentMut) -> Option<String> {
    doc.get("model_provider")
        .and_then(|item| item.as_str())
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(str::to_string)
}

pub(crate) fn is_custom_codex_model_provider_id(id: &str) -> bool {
    let id = id.trim();
    !id.is_empty()
        && !CODEX_RESERVED_MODEL_PROVIDER_IDS
            .iter()
            .any(|reserved| reserved.eq_ignore_ascii_case(id))
}

/// Write only Codex `config.toml` for provider switching.
///
/// Codex login state lives in `auth.json`; provider routing, endpoint, model,
/// and provider-scoped bearer tokens live in `config.toml`. Provider switches
/// should not overwrite the user's ChatGPT login cache.
pub fn write_codex_live_config_atomic(config_text_opt: Option<&str>) -> Result<(), AppError> {
    let config_path = get_codex_config_path();
    let cfg_text = match config_text_opt {
        Some(config_text) => config_text.to_string(),
        None => String::new(),
    };

    if !cfg_text.trim().is_empty() {
        toml::from_str::<toml::Table>(&cfg_text).map_err(|e| AppError::toml(&config_path, e))?;
    }

    write_text_file(&config_path, &cfg_text)
}

pub fn extract_codex_auth_api_key(auth: &Value) -> Option<String> {
    auth.get("OPENAI_API_KEY")
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|key| !key.is_empty())
        .map(str::to_string)
}

pub fn extract_codex_api_key(auth: Option<&Value>, config_text: Option<&str>) -> Option<String> {
    auth.and_then(extract_codex_auth_api_key)
        .or_else(|| config_text.and_then(extract_codex_experimental_bearer_token))
}

/// Extract the upstream base URL from a Codex `config.toml` string.
///
/// Prefer the active `[model_providers.<model_provider>].base_url`. A top-level
/// `base_url` is accepted only when `model_provider` is absent, for legacy flat
/// configurations. Inactive provider sections and commented assignments are
/// never considered.
pub fn extract_codex_base_url(config_text: &str) -> Option<String> {
    let doc = config_text.parse::<toml::Value>().ok()?;

    if let Some(active_provider) = doc.get("model_provider") {
        return active_provider
            .as_str()
            .filter(|active_provider| !active_provider.trim().is_empty())
            .and_then(|active_provider| {
                doc.get("model_providers")
                    .and_then(|providers| providers.get(active_provider))
            })
            .and_then(|provider| provider.get("base_url"))
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|base_url| !base_url.is_empty())
            .map(str::to_string);
    }

    doc.get("base_url")
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|base_url| !base_url.is_empty())
        .map(str::to_string)
}

pub fn codex_auth_has_login_material(auth: &Value) -> bool {
    let Some(obj) = auth.as_object() else {
        return false;
    };

    obj.iter().any(|(key, value)| {
        if key == "auth_mode" {
            return false;
        }

        if key == "OPENAI_API_KEY" {
            return value
                .as_str()
                .map(str::trim)
                .is_some_and(|token| !token.is_empty());
        }

        match value {
            Value::Null => false,
            Value::String(text) => !text.trim().is_empty(),
            Value::Array(items) => !items.is_empty(),
            Value::Object(map) => !map.is_empty(),
            _ => true,
        }
    })
}

pub fn codex_auth_has_oauth_login_material(auth: &Value) -> bool {
    let Some(obj) = auth.as_object() else {
        return false;
    };

    obj.iter().any(|(key, value)| {
        if key == "auth_mode" || key == "OPENAI_API_KEY" {
            return false;
        }

        match value {
            Value::Null => false,
            Value::String(text) => !text.trim().is_empty(),
            Value::Array(items) => !items.is_empty(),
            Value::Object(map) => !map.is_empty(),
            _ => true,
        }
    })
}

pub fn should_restore_codex_provider_token_for_backfill(
    category: Option<&str>,
    template_settings: &Value,
) -> bool {
    if category == Some("official") {
        return false;
    }

    let Some(auth) = template_settings.get("auth") else {
        return true;
    };

    let has_provider_api_key = extract_codex_auth_api_key(auth).is_some();
    let has_oauth_login = codex_auth_has_oauth_login_material(auth);
    !has_oauth_login || has_provider_api_key
}

/// Reduce a Codex auth value to the third-party API-key credential, dropping any
/// ChatGPT OAuth login material.
///
/// Third-party (non-official) Codex providers authenticate with `OPENAI_API_KEY`.
/// A stray `codex login` can leave ChatGPT OAuth material (`tokens`,
/// `last_refresh`, `auth_mode = "chatgpt"`, ...) in the live `auth.json` while a
/// third-party provider is active. That material must never be attributed to,
/// stored on, or written back for a third-party provider, otherwise Codex keeps
/// authenticating through the official login against the third-party endpoint
/// (issue #328). The API key is sourced from `auth`/`config_text` first (an
/// `experimental_bearer_token` counts), then from the `fallback_*` pair so a key
/// that only survives in a stored snapshot is not lost when the live
/// `auth.json` was overwritten by an OAuth login.
pub fn sanitize_codex_third_party_auth(
    auth: Option<&Value>,
    config_text: Option<&str>,
    fallback_auth: Option<&Value>,
    fallback_config_text: Option<&str>,
) -> Value {
    let key = extract_codex_api_key(auth, config_text)
        .or_else(|| extract_codex_api_key(fallback_auth, fallback_config_text));
    let mut sanitized = serde_json::Map::new();
    if let Some(key) = key {
        sanitized.insert("OPENAI_API_KEY".to_string(), Value::String(key));
    }
    Value::Object(sanitized)
}

fn parse_codex_positive_u64(value: Option<&Value>) -> Option<u64> {
    match value {
        Some(Value::Number(n)) => n.as_u64().filter(|value| *value > 0),
        Some(Value::String(s)) => s.trim().parse::<u64>().ok().filter(|value| *value > 0),
        _ => None,
    }
}

fn extract_codex_top_level_u64(config_text: &str, field: &str) -> Option<u64> {
    let doc = config_text.parse::<toml::Value>().ok()?;
    doc.get(field)
        .and_then(|value| value.as_integer())
        .and_then(|value| u64::try_from(value).ok())
        .filter(|value| *value > 0)
}

fn codex_catalog_input_modalities(
    model: &str,
    declared_modalities: Option<&[String]>,
) -> Vec<String> {
    let modalities = match image_input_capability_from_modalities(model, declared_modalities) {
        ImageInputCapability::Unsupported => &["text"][..],
        ImageInputCapability::Supported | ImageInputCapability::Unknown => &["text", "image"][..],
    };
    modalities.iter().map(|item| (*item).to_string()).collect()
}

/// Canonical reasoning effort levels Codex understands, with the same
/// descriptions the official gpt-5.5 template uses. `none` disables thinking.
const CODEX_REASONING_LEVEL_DESCRIPTIONS: &[(&str, &str)] = &[
    ("none", "Disable Thinking"),
    ("minimal", "Minimal reasoning"),
    ("low", "Fast responses with lighter reasoning"),
    (
        "medium",
        "Balances speed and reasoning depth for everyday tasks",
    ),
    ("high", "Greater reasoning depth for complex problems"),
    ("xhigh", "Extra high reasoning depth for complex problems"),
    ("max", "Maximum reasoning depth for the hardest problems"),
    ("ultra", "Ultra reasoning depth"),
];

fn codex_reasoning_level_description(effort: &str) -> Option<&'static str> {
    CODEX_REASONING_LEVEL_DESCRIPTIONS
        .iter()
        .find(|(candidate, _)| *candidate == effort)
        .map(|(_, description)| *description)
}

/// User-declared levels reduced to the canonical efforts Codex understands,
/// in canonical (lowest → highest) order regardless of declaration order.
/// Unknown efforts are dropped so a typo can never produce an entry Codex
/// would reject.
fn codex_canonical_efforts(levels: &[String]) -> Vec<&str> {
    CODEX_REASONING_LEVEL_DESCRIPTIONS
        .iter()
        .filter(|(effort, _)| levels.iter().any(|candidate| candidate == effort))
        .map(|(effort, _)| *effort)
        .collect()
}

/// Build a `supported_reasoning_levels` array from user-declared effort values.
fn codex_supported_reasoning_levels(levels: &[String]) -> Value {
    let entries: Vec<Value> = codex_canonical_efforts(levels)
        .into_iter()
        .map(|effort| {
            let description = codex_reasoning_level_description(effort)
                .expect("canonical effort always has a description");
            json!({ "effort": effort, "description": description })
        })
        .collect();
    json!(entries)
}

/// Apply a per-model reasoning-level override onto a catalog entry. Returns
/// true when the override was applied (so callers can skip further work).
/// `template_default` is the base entry's `default_reasoning_level` used as the
/// fallback when the user did not declare one explicitly.
fn apply_codex_reasoning_level_override(
    entry_obj: &mut serde_json::Map<String, Value>,
    template_default: Option<&str>,
    spec: &CodexCatalogModelSpec,
) -> bool {
    let Some(levels) = spec.reasoning_levels.as_deref() else {
        return false;
    };
    let canonical = codex_canonical_efforts(levels);
    if canonical.is_empty() {
        return false;
    }

    let supported = codex_supported_reasoning_levels(levels);
    entry_obj.insert("supported_reasoning_levels".to_string(), supported);

    // Explicit value wins. Otherwise retain a still-supported template
    // default, then fall back to the highest canonical supported level.
    let default_level = spec
        .default_reasoning_level
        .as_deref()
        .filter(|level| canonical.contains(level))
        .or_else(|| template_default.filter(|level| canonical.contains(level)))
        .or_else(|| canonical.last().copied());
    if let Some(default_level) = default_level {
        entry_obj.insert("default_reasoning_level".to_string(), json!(default_level));
    }
    true
}

fn apply_catalog_base_instructions_override(
    entry: &mut serde_json::Map<String, Value>,
    spec: &CodexCatalogModelSpec,
) {
    let Some(base_instructions) = spec
        .base_instructions
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return;
    };
    entry.insert("base_instructions".to_string(), json!(base_instructions));
    if let Some(messages) = entry
        .get_mut("model_messages")
        .and_then(Value::as_object_mut)
    {
        messages.insert(
            "instructions_template".to_string(),
            json!(base_instructions),
        );
    }
}

fn codex_catalog_model_entry(
    template: &Value,
    spec: &CodexCatalogModelSpec,
    priority: usize,
    profile: CodexCatalogToolProfile,
) -> Value {
    let mut entry = template.clone();
    let Some(entry_obj) = entry.as_object_mut() else {
        return json!({});
    };

    entry_obj.insert("slug".to_string(), json!(spec.model));
    entry_obj.insert("display_name".to_string(), json!(spec.display_name));
    entry_obj.insert("description".to_string(), json!(spec.display_name));
    entry_obj.insert("context_window".to_string(), json!(spec.context_window));
    entry_obj.insert("max_context_window".to_string(), json!(spec.context_window));
    entry_obj.insert("priority".to_string(), json!(1000 + priority));
    entry_obj.insert("additional_speed_tiers".to_string(), json!([]));
    entry_obj.insert("service_tiers".to_string(), json!([]));
    entry_obj.insert("availability_nux".to_string(), Value::Null);
    entry_obj.insert("upgrade".to_string(), Value::Null);

    // Image support is a model capability, not a tool-profile capability.
    // Trust hidden preset metadata first, then the confirmed text-only registry;
    // every unknown model fails open so GPT/relay aliases are never declared
    // text-only merely because a template had a conservative default.
    entry_obj.insert(
        "input_modalities".to_string(),
        json!(codex_catalog_input_modalities(
            &spec.model,
            spec.input_modalities.as_deref(),
        )),
    );

    apply_catalog_base_instructions_override(entry_obj, spec);

    if profile != CodexCatalogToolProfile::ProxyChat {
        // Native `/responses` and Anthropic gateways reject or drop Codex's
        // freeform `apply_patch` (type=="custom") tool. Strip any key that would
        // make Codex emit a custom/freeform tool, and rely on shell_type for
        // edits. Defensive even though the native template is already clean
        // (guards against template drift / an accidental gpt-5.5 clone).
        //
        // NOTE: `base_instructions` is NOT stripped — Codex's catalog parser
        // treats it as a REQUIRED field and refuses to load the file without
        // it ("missing field `base_instructions`"). Explicit per-row overrides
        // were applied above; the template keeps its neutral identity default
        // otherwise.
        for key in [
            "apply_patch_tool_type",
            "web_search_tool_type",
            "tools",
            "model_messages",
        ] {
            entry_obj.remove(key);
        }
        entry_obj.insert("shell_type".to_string(), json!("shell_command"));

        if let Some(parallel) = spec.supports_parallel_tool_calls {
            entry_obj.insert("supports_parallel_tool_calls".to_string(), json!(parallel));
        }
    }

    let template_default = template
        .get("default_reasoning_level")
        .and_then(Value::as_str);
    apply_codex_reasoning_level_override(entry_obj, template_default, spec);

    entry
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct CodexCatalogModelSpec {
    model: String,
    display_name: String,
    context_window: u64,
    /// Per-row override for the native template's `supports_parallel_tool_calls`
    /// (e.g. MiniMax=true, MiMo=false). Only consulted for `NativeResponses`.
    supports_parallel_tool_calls: Option<bool>,
    /// Hidden per-row capability declaration from built-in provider metadata.
    /// When omitted, all catalog profiles consult the shared text-only model
    /// registry and otherwise default to `["text", "image"]`.
    input_modalities: Option<Vec<String>>,
    /// Per-row override for the native template's `base_instructions` (the
    /// model identity / system preamble). Carries each vendor's OFFICIAL value;
    /// falls back to the template default when absent. Only consulted for
    /// `NativeResponses`.
    base_instructions: Option<String>,
    /// Per-row override for the generated catalog's reasoning capabilities.
    /// Consulted for every profile.
    reasoning_levels: Option<Vec<String>>,
    /// Preferred effort within `reasoning_levels`.
    default_reasoning_level: Option<String>,
}

fn codex_catalog_model_specs(settings: &Value, config_text: &str) -> Vec<CodexCatalogModelSpec> {
    let Some(models) = settings
        .get("modelCatalog")
        .and_then(|catalog| catalog.get("models"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };

    let default_context_window =
        extract_codex_top_level_u64(config_text, "model_context_window").unwrap_or(128_000);
    let mut seen = std::collections::HashSet::new();
    let mut specs = Vec::new();

    for model_config in models {
        let Some(model) = model_config
            .get("model")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|model| !model.is_empty())
        else {
            continue;
        };

        if !seen.insert(model.to_string()) {
            continue;
        }

        let display_name = model_config
            .get("displayName")
            .or_else(|| model_config.get("display_name"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .unwrap_or(model);
        let context_window = parse_codex_positive_u64(
            model_config
                .get("contextWindow")
                .or_else(|| model_config.get("context_window")),
        )
        .unwrap_or(default_context_window);

        let supports_parallel_tool_calls = model_config
            .get("supportsParallelToolCalls")
            .or_else(|| model_config.get("supports_parallel_tool_calls"))
            .and_then(|value| value.as_bool());
        let input_modalities = model_config
            .get("inputModalities")
            .or_else(|| model_config.get("input_modalities"))
            .and_then(|value| value.as_array())
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.as_str())
                    .map(str::to_string)
                    .collect::<Vec<_>>()
            })
            .filter(|items| !items.is_empty());
        let base_instructions = model_config
            .get("baseInstructions")
            .or_else(|| model_config.get("base_instructions"))
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_string);
        let reasoning_levels = model_config
            .get("reasoningLevels")
            .or_else(|| model_config.get("reasoning_levels"))
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|level| !level.is_empty())
                    .map(str::to_string)
                    .collect::<Vec<_>>()
            })
            .filter(|levels| !levels.is_empty());
        let default_reasoning_level = model_config
            .get("defaultReasoningLevel")
            .or_else(|| model_config.get("default_reasoning_level"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|level| !level.is_empty())
            .map(str::to_string);

        specs.push(CodexCatalogModelSpec {
            model: model.to_string(),
            display_name: display_name.to_string(),
            context_window,
            supports_parallel_tool_calls,
            input_modalities,
            base_instructions,
            reasoning_levels,
            default_reasoning_level,
        });
    }

    specs
}

fn find_codex_model_template(catalog: &Value) -> Option<Value> {
    catalog
        .get("models")
        .and_then(Value::as_array)
        .and_then(|models| {
            models.iter().find(|model| {
                model.get("slug").and_then(Value::as_str) == Some(CODEX_MODEL_CATALOG_TEMPLATE_SLUG)
            })
        })
        .cloned()
}

fn load_codex_model_template_from_cache() -> Result<Option<Value>, AppError> {
    let path = get_codex_config_dir().join("models_cache.json");
    if !path.exists() {
        return Ok(None);
    }

    let text = fs::read_to_string(&path).map_err(|error| AppError::io(&path, error))?;
    let catalog: Value =
        serde_json::from_str(&text).map_err(|error| AppError::json(&path, error))?;
    Ok(find_codex_model_template(&catalog))
}

fn load_codex_model_template_from_bundled() -> Result<Option<Value>, AppError> {
    let output = match Command::new("codex")
        .args(["debug", "models", "--bundled"])
        .output()
    {
        Ok(output) => output,
        Err(error) => {
            log::debug!("failed to run `codex debug models --bundled`: {error}");
            return Ok(None);
        }
    };

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        log::debug!("`codex debug models --bundled` failed: {stderr}");
        return Ok(None);
    }

    let catalog: Value = serde_json::from_slice(&output.stdout).map_err(|error| {
        AppError::Message(format!(
            "Failed to parse `codex debug models --bundled` output: {error}"
        ))
    })?;
    Ok(find_codex_model_template(&catalog))
}

fn load_codex_model_template_static() -> Option<Value> {
    serde_json::from_str(include_str!("resources/gpt5_5_template.json"))
        .map_err(|error| {
            log::debug!("Failed to parse static Codex model template: {error}");
            error
        })
        .ok()
}

fn load_codex_model_catalog_template() -> Result<Value, AppError> {
    if let Some(template) = load_codex_model_template_from_cache()? {
        return Ok(template);
    }
    if let Some(template) = load_codex_model_template_from_bundled()? {
        return Ok(template);
    }
    if let Some(template) = load_codex_model_template_static() {
        return Ok(template);
    }

    Err(AppError::Message(format!(
        "Codex model catalog template `{CODEX_MODEL_CATALOG_TEMPLATE_SLUG}` not found."
    )))
}

/// Bundled clean template for native `/responses` providers. Unlike the
/// gpt-5.5 template it carries NO freeform `apply_patch` / `web_search` tool
/// declarations and no GPT-5 base_instructions, so Codex never emits a
/// `type=="custom"` tool that native gateways (MiMo/MiniMax/…) reject. Edits
/// flow through `shell_type="shell_command"` instead. We deliberately do NOT
/// fall back to `models_cache.json` here (that would reintroduce gpt-5.5's
/// freeform apply_patch).
fn load_codex_native_responses_template() -> Value {
    let text = include_str!("resources/codex_native_responses_template.json");
    serde_json::from_str(text).expect("bundled codex native responses template must be valid JSON")
}

fn codex_model_catalog_from_specs(
    specs: &[CodexCatalogModelSpec],
    template: &Value,
    profile: CodexCatalogToolProfile,
) -> Value {
    let entries: Vec<Value> = specs
        .iter()
        .enumerate()
        .map(|(index, spec)| codex_catalog_model_entry(template, spec, index, profile))
        .collect();

    json!({ "models": entries })
}

fn codex_model_catalog_from_settings(
    settings: &Value,
    config_text: &str,
    profile: CodexCatalogToolProfile,
) -> Result<Option<Value>, AppError> {
    let specs = codex_catalog_model_specs(settings, config_text);
    if specs.is_empty() {
        return Ok(None);
    }

    // Native providers use the bundled clean template (no freeform apply_patch,
    // no cache dependency); proxy-chat providers keep cloning Codex's gpt-5.5
    // entry so the proxy can rewrite custom<->function tools as before.
    let template = match profile {
        CodexCatalogToolProfile::NativeResponses | CodexCatalogToolProfile::Anthropic => {
            load_codex_native_responses_template()
        }
        CodexCatalogToolProfile::ProxyChat => load_codex_model_catalog_template()?,
    };
    Ok(Some(codex_model_catalog_from_specs(
        &specs, &template, profile,
    )))
}

fn set_codex_model_catalog_json_field(
    config_text: &str,
    catalog_path: Option<&Path>,
) -> Result<String, AppError> {
    let mut doc = config_text
        .parse::<DocumentMut>()
        .map_err(|error| AppError::Message(format!("Invalid Codex config.toml: {error}")))?;
    let generated_path = get_codex_model_catalog_path();

    match catalog_path {
        Some(_path) => {
            // Only claim the pointer when it is absent or already cc-switch-owned.
            // A user-managed external catalog file (custom filename or path) is
            // left untouched, mirroring the None arm's ownership rule that
            // `resolve_cc_switch_catalog_path` relies on.
            let is_cc_switch_owned = doc
                .get("model_catalog_json")
                .and_then(|item| item.as_str())
                .map(|path| {
                    Path::new(path).file_name().and_then(|name| name.to_str())
                        == Some(CC_SWITCH_CODEX_MODEL_CATALOG_FILENAME)
                })
                .unwrap_or(true);
            if is_cc_switch_owned {
                // 使用相对文件名而非绝对路径，保持与 Codex 自身引用方式一致
                doc["model_catalog_json"] =
                    toml_edit::value(CC_SWITCH_CODEX_MODEL_CATALOG_FILENAME);
            }
        }
        None => {
            let should_remove = doc
                .get("model_catalog_json")
                .and_then(|item| item.as_str())
                .map(|path| {
                    path == generated_path.to_string_lossy().as_ref()
                        || Path::new(path).file_name().and_then(|name| name.to_str())
                            == Some(CC_SWITCH_CODEX_MODEL_CATALOG_FILENAME)
                })
                .unwrap_or(false);
            if should_remove {
                doc.as_table_mut().remove("model_catalog_json");
            }
        }
    }

    Ok(doc.to_string())
}

pub(crate) const CODEX_WEB_SEARCH_FIELD: &str = "web_search";
pub(crate) const CODEX_WEB_SEARCH_DISABLED: &str = "disabled";

/// Disable the hosted web-search tool for protocol paths that cannot carry it.
/// Only remove values previously written by cc-switch, preserving user-owned
/// settings when switching formats.
fn set_codex_web_search_field(config_text: &str, disable: bool) -> Result<String, AppError> {
    let mut doc = config_text
        .parse::<DocumentMut>()
        .map_err(|error| AppError::Message(format!("Invalid Codex config.toml: {error}")))?;

    if disable {
        doc[CODEX_WEB_SEARCH_FIELD] = toml_edit::value(CODEX_WEB_SEARCH_DISABLED);
    } else if doc
        .get(CODEX_WEB_SEARCH_FIELD)
        .and_then(|item| item.as_str())
        == Some(CODEX_WEB_SEARCH_DISABLED)
    {
        doc.as_table_mut().remove(CODEX_WEB_SEARCH_FIELD);
    }

    Ok(doc.to_string())
}

#[derive(Clone, Debug)]
pub struct PreparedCodexConfigText {
    pub config_text: String,
    pub model_catalog: Option<Value>,
}

pub fn prepare_codex_config_text_with_model_catalog_payload(
    settings: &Value,
    config_text: &str,
    profile: CodexCatalogToolProfile,
) -> Result<PreparedCodexConfigText, AppError> {
    let catalog_path = get_codex_model_catalog_path();

    if let Some(catalog) = codex_model_catalog_from_settings(settings, config_text, profile)? {
        let config_text = set_codex_model_catalog_json_field(config_text, Some(&catalog_path))?;
        let disable_web_search = match profile {
            CodexCatalogToolProfile::Anthropic => true,
            CodexCatalogToolProfile::NativeResponses => {
                codex_native_gateway_rejects_web_search(&config_text)
            }
            CodexCatalogToolProfile::ProxyChat => false,
        };
        let config_text = set_codex_web_search_field(&config_text, disable_web_search)?;
        Ok(PreparedCodexConfigText {
            config_text,
            model_catalog: Some(catalog),
        })
    } else {
        let config_text = set_codex_model_catalog_json_field(config_text, None)?;
        Ok(PreparedCodexConfigText {
            config_text: set_codex_web_search_field(
                &config_text,
                profile == CodexCatalogToolProfile::Anthropic,
            )?,
            model_catalog: None,
        })
    }
}

pub fn write_prepared_codex_model_catalog(
    prepared: &PreparedCodexConfigText,
) -> Result<(), AppError> {
    if let Some(catalog) = &prepared.model_catalog {
        write_json_file(&get_codex_model_catalog_path(), catalog)?;
    }
    Ok(())
}

pub fn prepare_codex_config_text_with_model_catalog(
    settings: &Value,
    config_text: &str,
    profile: CodexCatalogToolProfile,
) -> Result<String, AppError> {
    let prepared =
        prepare_codex_config_text_with_model_catalog_payload(settings, config_text, profile)?;
    write_prepared_codex_model_catalog(&prepared)?;
    Ok(prepared.config_text)
}

/// Project an inline provider model catalog when one is present.
///
/// Settings without `modelCatalog` may already carry a live
/// `model_catalog_json` pointer, so their config text is preserved unchanged.
pub fn prepare_codex_live_config_text_with_optional_catalog(
    settings: &Value,
    config_text: &str,
    profile: CodexCatalogToolProfile,
) -> Result<String, AppError> {
    if settings.get("modelCatalog").is_some() {
        prepare_codex_config_text_with_model_catalog(settings, config_text, profile)
    } else {
        Ok(config_text.to_string())
    }
}

pub fn read_codex_model_catalog_simplified_from_live() -> Result<Option<Value>, AppError> {
    let config_text = read_codex_config_text()?;
    let generated_path = get_codex_model_catalog_path();
    let Some(catalog_path) = resolve_cc_switch_catalog_path(&config_text, &generated_path) else {
        return Ok(None);
    };
    if !catalog_path.exists() {
        return Ok(None);
    }
    let Ok(catalog_text) = fs::read_to_string(&catalog_path) else {
        return Ok(None);
    };
    Ok(build_simplified_catalog_from_texts(
        &config_text,
        &catalog_text,
    ))
}

pub fn read_codex_live_settings_with_model_catalog() -> Result<Value, AppError> {
    let mut settings = read_codex_live_settings()?;
    if let Ok(Some(model_catalog)) = read_codex_model_catalog_simplified_from_live() {
        if let Some(obj) = settings.as_object_mut() {
            obj.insert("modelCatalog".to_string(), model_catalog);
        }
    }
    Ok(settings)
}

pub(crate) fn resolve_cc_switch_catalog_path(
    config_text: &str,
    generated_path: &Path,
) -> Option<PathBuf> {
    if config_text.trim().is_empty() {
        return None;
    }
    let doc = config_text.parse::<DocumentMut>().ok()?;
    let catalog_path_str = doc
        .get("model_catalog_json")
        .and_then(|item| item.as_str())
        .map(str::trim)
        .filter(|path| !path.is_empty())?;

    let referenced_path = Path::new(catalog_path_str);
    let is_cc_switch_owned = catalog_path_str == generated_path.to_string_lossy().as_ref()
        || referenced_path.file_name().and_then(|name| name.to_str())
            == Some(CC_SWITCH_CODEX_MODEL_CATALOG_FILENAME);
    if !is_cc_switch_owned {
        return None;
    }

    if referenced_path.is_absolute() {
        Some(referenced_path.to_path_buf())
    } else {
        Some(generated_path.to_path_buf())
    }
}

fn build_simplified_catalog_from_texts(config_text: &str, catalog_text: &str) -> Option<Value> {
    let catalog: Value = serde_json::from_str(catalog_text).ok()?;
    let models = catalog.get("models").and_then(Value::as_array)?;

    let default_context_window =
        extract_codex_top_level_u64(config_text, "model_context_window").unwrap_or(128_000);

    let mut entries = Vec::with_capacity(models.len());
    for entry in models {
        let Some(model) = entry
            .get("slug")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|model| !model.is_empty())
        else {
            continue;
        };

        let mut obj = serde_json::Map::new();
        obj.insert("model".to_string(), json!(model));

        if let Some(display_name) = entry
            .get("display_name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|display_name| !display_name.is_empty() && *display_name != model)
        {
            obj.insert("displayName".to_string(), json!(display_name));
        }

        if let Some(context_window) =
            entry
                .get("context_window")
                .and_then(Value::as_u64)
                .filter(|context_window| {
                    *context_window > 0 && *context_window != default_context_window
                })
        {
            obj.insert("contextWindow".to_string(), json!(context_window));
        }

        // Preserve native-profile per-row overrides so a DB-SSOT-missing
        // fallback round-trip doesn't silently drop them.
        if let Some(parallel) = entry
            .get("supports_parallel_tool_calls")
            .and_then(|v| v.as_bool())
        {
            obj.insert("supportsParallelToolCalls".to_string(), json!(parallel));
        }
        if let Some(modalities) = entry.get("input_modalities").and_then(|v| v.as_array()) {
            let mods: Vec<String> = modalities
                .iter()
                .filter_map(|m| m.as_str())
                .map(str::to_string)
                .collect();
            let inferred = codex_catalog_input_modalities(model, None);
            if !mods.is_empty() && mods != inferred {
                obj.insert("inputModalities".to_string(), json!(mods));
            }
        }

        entries.push(Value::Object(obj));
    }

    if entries.is_empty() {
        return None;
    }

    Some(json!({ "models": entries }))
}

pub fn write_codex_provider_live_with_catalog(
    settings: &Value,
    category: Option<&str>,
    auth: &Value,
    config_text: Option<&str>,
    profile: CodexCatalogToolProfile,
) -> Result<(), AppError> {
    write_codex_provider_live_with_catalog_and_db(
        settings,
        category,
        auth,
        config_text,
        profile,
        None,
    )
}

pub(crate) fn write_codex_provider_live_with_catalog_and_db(
    settings: &Value,
    category: Option<&str>,
    auth: &Value,
    config_text: Option<&str>,
    profile: CodexCatalogToolProfile,
    db: Option<&crate::Database>,
) -> Result<(), AppError> {
    let prepared = prepare_codex_config_text_with_model_catalog_payload(
        settings,
        config_text.unwrap_or_default(),
        profile,
    )?;
    let rows = db
        .map(|db| db.get_all_providers("codex"))
        .transpose()?
        .map(|rows| rows.into_values().collect::<Vec<_>>())
        .unwrap_or_default();
    let mut plan = crate::services::provider::codex_live::prepare(
        category == Some("official"),
        auth,
        &prepared.config_text,
        &rows,
        None,
        None,
    )?;
    plan.config.catalog = prepared.model_catalog.is_some();
    crate::services::provider::codex_live::apply(
        &plan,
        prepared.model_catalog.as_ref(),
        db.map(|db| (db, None)),
    )
}

/// Extract a provider-scoped `experimental_bearer_token` from Codex `config.toml`.
///
/// Third-party providers may store the API key inside
/// `[model_providers.<id>].experimental_bearer_token` while keeping the
/// user's ChatGPT login cache intact in `auth.json`. Falls back to the
/// top-level `experimental_bearer_token` when no active model provider is set.
pub fn extract_codex_experimental_bearer_token(config_text: &str) -> Option<String> {
    if !config_text.contains("experimental_bearer_token") {
        return None;
    }
    let doc = config_text.parse::<DocumentMut>().ok()?;
    let provider_id = active_codex_model_provider_id(&doc);

    let top_level_token = || {
        doc.get("experimental_bearer_token")
            .and_then(|item| item.as_str())
    };
    let token = match provider_id.as_deref() {
        Some(id) if is_custom_codex_model_provider_id(id) => doc
            .get("model_providers")
            .and_then(|item| item.as_table())
            .and_then(|table| table.get(id))
            .and_then(|item| item.as_table())
            .and_then(|table| table.get("experimental_bearer_token"))
            .and_then(|item| item.as_str())
            .or_else(top_level_token),
        Some(_) => top_level_token(),
        None => top_level_token(),
    };

    token
        .map(str::trim)
        .filter(|token| !token.is_empty())
        .map(str::to_string)
}

fn set_codex_experimental_bearer_token(config_text: &str, token: &str) -> Result<String, AppError> {
    if config_text.trim().is_empty() {
        return Err(AppError::localized(
            "provider.codex.config.missing",
            "Codex 第三方供应商缺少 config.toml 配置，无法写入 bearer token",
            "Codex third-party provider is missing config.toml, cannot write bearer token",
        ));
    }

    let mut doc = config_text
        .parse::<DocumentMut>()
        .map_err(|e| AppError::Message(format!("Invalid Codex config.toml: {e}")))?;

    let Some(provider_id) = active_codex_model_provider_id(&doc) else {
        doc["experimental_bearer_token"] = toml_edit::value(token);
        return Ok(doc.to_string());
    };

    if !is_custom_codex_model_provider_id(&provider_id) {
        // Reserved Codex provider IDs are owned by the CLI. Keep third-party
        // bearer tokens at the top level so we do not shadow built-in tables.
        doc["experimental_bearer_token"] = toml_edit::value(token);
        return Ok(doc.to_string());
    }

    if let Some(model_providers) = doc
        .get_mut("model_providers")
        .and_then(|item| item.as_table_mut())
    {
        if let Some(provider_table) = model_providers
            .get_mut(provider_id.as_str())
            .and_then(|item| item.as_table_mut())
        {
            provider_table["experimental_bearer_token"] = toml_edit::value(token);
            return Ok(doc.to_string());
        }
    }

    doc["experimental_bearer_token"] = toml_edit::value(token);
    Ok(doc.to_string())
}

pub fn remove_codex_experimental_bearer_token_if(
    config_text: &str,
    predicate: impl Fn(&str) -> bool,
) -> Result<String, AppError> {
    if config_text.trim().is_empty() || !config_text.contains("experimental_bearer_token") {
        return Ok(config_text.to_string());
    }

    let mut doc = config_text
        .parse::<DocumentMut>()
        .map_err(|e| AppError::Message(format!("Invalid Codex config.toml: {e}")))?;

    if let Some(provider_id) = active_codex_model_provider_id(&doc) {
        if let Some(provider_table) = doc
            .get_mut("model_providers")
            .and_then(|item| item.as_table_mut())
            .and_then(|table| table.get_mut(provider_id.as_str()))
            .and_then(|item| item.as_table_mut())
        {
            let should_remove = provider_table
                .get("experimental_bearer_token")
                .and_then(|item| item.as_str())
                .map(str::trim)
                .is_some_and(&predicate);
            if should_remove {
                provider_table.remove("experimental_bearer_token");
            }
        }
    }

    let should_remove_top_level = doc
        .get("experimental_bearer_token")
        .and_then(|item| item.as_str())
        .map(str::trim)
        .is_some_and(&predicate);
    if should_remove_top_level {
        doc.as_table_mut().remove("experimental_bearer_token");
    }
    Ok(doc.to_string())
}

fn remove_codex_experimental_bearer_token(config_text: &str) -> Result<String, AppError> {
    remove_codex_experimental_bearer_token_if(config_text, |_| true)
}

/// Read the current Codex live settings as a `{ auth, config }` object.
///
/// Missing `auth.json` collapses to `{}` so a config-only third-party install
/// is still importable; both files empty is treated as "no live install".
pub fn read_codex_live_settings() -> Result<Value, AppError> {
    let auth_path = get_codex_auth_path();
    let auth_present = auth_path.exists();
    let auth: Value = if auth_present {
        read_json_file(&auth_path)?
    } else {
        json!({})
    };
    let cfg_text = read_and_validate_codex_config_text()?;
    if !auth_present && cfg_text.trim().is_empty() {
        return Err(AppError::localized(
            "codex.live.missing",
            "Codex 配置文件不存在",
            "Codex configuration is missing",
        ));
    }
    Ok(json!({ "auth": auth, "config": cfg_text }))
}

/// `[model_providers.custom]` entry that makes an official (ChatGPT OAuth)
/// provider behave like Codex's built-in `openai` entry while running under
/// the shared custom id.
fn codex_unified_official_provider_table() -> toml_edit::Table {
    let mut table = toml_edit::Table::new();
    table["name"] = toml_edit::value("OpenAI");
    table["requires_openai_auth"] = toml_edit::value(true);
    table["supports_websockets"] = toml_edit::value(true);
    table["wire_api"] = toml_edit::value("responses");
    table
}

fn table_matches_codex_unified_official_provider(table: &toml_edit::Table) -> bool {
    table.len() == 4
        && table.get("name").and_then(|item| item.as_str()) == Some("OpenAI")
        && table
            .get("requires_openai_auth")
            .and_then(|item| item.as_bool())
            == Some(true)
        && table
            .get("supports_websockets")
            .and_then(|item| item.as_bool())
            == Some(true)
        && table.get("wire_api").and_then(|item| item.as_str()) == Some("responses")
}

/// 统一 Codex 会话历史：把官方供应商的 live 配置改写为以共享的
/// `custom` model_provider 标识运行（认证仍走 `auth.json` 的 ChatGPT 登录）。
pub fn inject_codex_unified_session_bucket(config_text: &str) -> Result<String, AppError> {
    let mut doc = config_text
        .parse::<DocumentMut>()
        .map_err(|e| AppError::Message(format!("Invalid Codex config.toml: {e}")))?;

    if doc.get("model_provider").is_some() {
        return Ok(config_text.to_string());
    }

    let existing_custom_conflicts = doc
        .get("model_providers")
        .and_then(|item| item.as_table())
        .and_then(|providers| providers.get(CC_SWITCH_CODEX_MODEL_PROVIDER_ID))
        .and_then(|item| item.as_table())
        .is_some_and(|table| !table_matches_codex_unified_official_provider(table));
    if existing_custom_conflicts {
        log::warn!(
            "官方 Codex 配置已存在自定义 [model_providers.custom]，跳过统一会话路由注入以避免激活未知路由"
        );
        return Ok(config_text.to_string());
    }

    doc["model_provider"] = toml_edit::value(CC_SWITCH_CODEX_MODEL_PROVIDER_ID);

    if doc.get("model_providers").is_none() {
        let mut parent = toml_edit::Table::new();
        parent.set_implicit(true);
        doc["model_providers"] = toml_edit::Item::Table(parent);
    }
    if let Some(providers) = doc["model_providers"].as_table_mut() {
        if !providers.contains_key(CC_SWITCH_CODEX_MODEL_PROVIDER_ID) {
            providers.insert(
                CC_SWITCH_CODEX_MODEL_PROVIDER_ID,
                toml_edit::Item::Table(codex_unified_official_provider_table()),
            );
        }
    }

    Ok(doc.to_string())
}

/// `inject_codex_unified_session_bucket` 的反向操作：仅当形态与注入产物完全一致时剥离。
pub fn strip_codex_unified_session_bucket(config_text: &str) -> Result<String, AppError> {
    if !config_text.contains("model_provider") {
        return Ok(config_text.to_string());
    }

    let mut doc = config_text
        .parse::<DocumentMut>()
        .map_err(|e| AppError::Message(format!("Invalid Codex config.toml: {e}")))?;

    if doc.get("model_provider").and_then(|item| item.as_str())
        != Some(CC_SWITCH_CODEX_MODEL_PROVIDER_ID)
    {
        return Ok(config_text.to_string());
    }

    let matches_injected = doc
        .get("model_providers")
        .and_then(|item| item.as_table())
        .and_then(|providers| providers.get(CC_SWITCH_CODEX_MODEL_PROVIDER_ID))
        .and_then(|item| item.as_table())
        .is_some_and(table_matches_codex_unified_official_provider);
    if !matches_injected {
        return Ok(config_text.to_string());
    }

    doc.as_table_mut().remove("model_provider");
    let providers_empty = doc["model_providers"]
        .as_table_mut()
        .map(|providers| {
            providers.remove(CC_SWITCH_CODEX_MODEL_PROVIDER_ID);
            providers.is_empty()
        })
        .unwrap_or(false);
    if providers_empty {
        doc.as_table_mut().remove("model_providers");
    }

    Ok(doc.to_string())
}

/// 统一会话开关开启时，把官方供应商 `{ auth, config }` 设置对象中的
/// config 文本注入共享 custom 路由；开关关闭或非官方供应商时不做改动。
pub fn apply_codex_unified_session_bucket_to_settings(
    category: Option<&str>,
    settings: &mut Value,
) -> Result<(), AppError> {
    if category != Some("official") || !crate::settings::unify_codex_session_history() {
        return Ok(());
    }

    let config_text = settings
        .get("config")
        .and_then(|value| value.as_str())
        .unwrap_or("")
        .to_string();
    let injected = inject_codex_unified_session_bucket(&config_text)?;
    if injected != config_text {
        if let Some(obj) = settings.as_object_mut() {
            obj.insert("config".to_string(), Value::String(injected));
        }
    }
    Ok(())
}

/// Backfill helper: strip the unified-session injection from a live
/// `{ auth, config }` settings object before it is stored back to the DB.
pub fn strip_codex_unified_session_bucket_from_settings(
    settings: &mut Value,
) -> Result<(), AppError> {
    let Some(config_text) = settings
        .get("config")
        .and_then(|value| value.as_str())
        .map(str::to_string)
    else {
        return Ok(());
    };

    let stripped = strip_codex_unified_session_bucket(&config_text)?;
    if stripped != config_text {
        if let Some(obj) = settings.as_object_mut() {
            obj.insert("config".to_string(), Value::String(stripped));
        }
    }
    Ok(())
}

/// Backfill helper: strip `[mcp_servers]` from a live `{ auth, config }`
/// settings object before it is stored back to the DB.
pub fn strip_codex_mcp_servers_from_settings(settings: &mut Value) -> Result<(), AppError> {
    let Some(config_text) = settings
        .get("config")
        .and_then(|value| value.as_str())
        .map(str::to_string)
    else {
        return Ok(());
    };
    if !config_text.contains("mcp") {
        return Ok(());
    }
    let mut doc = config_text
        .parse::<DocumentMut>()
        .map_err(|e| AppError::Message(format!("Invalid Codex config.toml: {e}")))?;
    let mut changed = doc.as_table_mut().remove("mcp_servers").is_some();
    if let Some(mcp_tbl) = doc.get_mut("mcp").and_then(|item| item.as_table_like_mut()) {
        if mcp_tbl.remove("servers").is_some() {
            changed = true;
        }
        if mcp_tbl.is_empty() {
            doc.as_table_mut().remove("mcp");
        }
    }
    if changed {
        if let Some(obj) = settings.as_object_mut() {
            obj.insert("config".to_string(), Value::String(doc.to_string()));
        }
    }
    Ok(())
}

/// Route a Codex live write between full auth+config or config-only.
///
/// Official providers with usable login material own `auth.json`. Third-party
/// providers only touch `config.toml` when the compatibility setting is enabled
/// so the user's ChatGPT login cache survives provider switches.
pub fn write_codex_provider_live_config_only_with_catalog(
    settings: &Value,
    auth: &Value,
    config_text: Option<&str>,
    profile: CodexCatalogToolProfile,
) -> Result<(), AppError> {
    let prepared_config = config_text
        .map(|text| prepare_codex_config_text_with_model_catalog(settings, text, profile))
        .transpose()?;
    let live_config =
        prepare_codex_provider_live_config(auth, prepared_config.as_deref().unwrap_or(""))?;
    write_codex_live_config_atomic(Some(&live_config))
}

pub fn write_codex_live_for_provider(
    category: Option<&str>,
    auth: &Value,
    config_text: Option<&str>,
) -> Result<(), AppError> {
    let plan = crate::services::provider::codex_live::prepare(
        category == Some("official"),
        auth,
        config_text.unwrap_or_default(),
        &[],
        None,
        None,
    )?;
    crate::services::provider::codex_live::apply(&plan, None, None)
}

/// Build the live Codex config for provider switching.
///
/// The stored provider keeps its API key in `auth.OPENAI_API_KEY`. Live Codex
/// requests can use a provider-scoped `experimental_bearer_token`, so switching
/// providers only needs to update `config.toml`; `auth.json` stays as the user's
/// long-lived ChatGPT login cache.
pub fn prepare_codex_provider_live_config(
    auth: &Value,
    config_text: &str,
) -> Result<String, AppError> {
    let token = extract_codex_auth_api_key(auth)
        .or_else(|| extract_codex_experimental_bearer_token(config_text));

    Ok(match token {
        Some(token) => set_codex_experimental_bearer_token(config_text, &token)?,
        None => config_text.to_string(),
    })
}

/// During DB backfill, lift a live `experimental_bearer_token` back into
/// `auth.OPENAI_API_KEY` so the stored provider keeps its canonical shape
/// and generated live tokens don't leak into stored provider TOML.
///
/// Only intervenes when the live config actually carries a bearer token;
/// otherwise the function is a no-op so the caller's normal backfill path
/// remains authoritative.
pub fn restore_codex_provider_token_for_backfill(
    settings: &mut Value,
    template_settings: &Value,
) -> Result<(), AppError> {
    let Some(config_text) = settings
        .get("config")
        .and_then(|value| value.as_str())
        .map(str::to_string)
    else {
        return Ok(());
    };

    let Some(token) = extract_codex_experimental_bearer_token(&config_text) else {
        return Ok(());
    };

    let cleaned_config = remove_codex_experimental_bearer_token(&config_text)?;

    if let Some(obj) = settings.as_object_mut() {
        obj.insert("config".to_string(), Value::String(cleaned_config));

        let mut auth = template_settings
            .get("auth")
            .filter(|value| value.is_object())
            .cloned()
            .unwrap_or_else(|| Value::Object(serde_json::Map::new()));
        if let Some(auth_obj) = auth.as_object_mut() {
            auth_obj.insert("OPENAI_API_KEY".to_string(), Value::String(token));
        }
        obj.insert("auth".to_string(), auth);
    }

    Ok(())
}

pub fn restore_codex_settings_for_backfill(
    settings: &mut Value,
    template_settings: &Value,
    restore_provider_token: bool,
) -> Result<(), AppError> {
    if restore_provider_token {
        restore_codex_provider_token_for_backfill(settings, template_settings)?;
    }
    if let (Some(settings_obj), Some(model_catalog)) = (
        settings.as_object_mut(),
        template_settings.get("modelCatalog").cloned(),
    ) {
        settings_obj.insert("modelCatalog".to_string(), model_catalog);
    }
    Ok(())
}

/// Generate a clean TOML key from a raw string for use as `model_provider` and `[model_providers.<key>]`.
///
/// Lowercases ASCII alphanumerics, replaces everything else with `_`, trims leading/trailing `_`.
/// Falls back to `"custom"` if the result is empty.
pub fn clean_codex_provider_key(raw: &str) -> String {
    let mut key: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect();

    while key.starts_with('_') {
        key.remove(0);
    }
    while key.ends_with('_') {
        key.pop();
    }

    if key.is_empty() {
        "custom".to_string()
    } else {
        key
    }
}

/// Build a CC Switch-managed third-party Codex config.
///
/// Codex persists `model_provider` in session metadata and uses it again when
/// resuming a thread. All managed third-party providers therefore share the
/// stable `custom` routing key, while `provider_name` remains a display name.
pub fn build_codex_third_party_config_toml(
    provider_name: &str,
    base_url: &str,
    model: &str,
    wire_api: &str,
) -> String {
    let provider_name = non_empty(provider_name).unwrap_or(CC_SWITCH_CODEX_MODEL_PROVIDER_ID);
    let provider_name = toml_edit::Value::from(provider_name).to_string();
    let model = toml_edit::Value::from(model).to_string();
    let base_url = toml_edit::Value::from(base_url).to_string();
    let wire_api = toml_edit::Value::from(wire_api).to_string();

    [
        format!("model_provider = \"{}\"", CC_SWITCH_CODEX_MODEL_PROVIDER_ID),
        format!("model = {model}"),
        "model_reasoning_effort = \"high\"".to_string(),
        "disable_response_storage = true".to_string(),
        String::new(),
        format!("[model_providers.{}]", CC_SWITCH_CODEX_MODEL_PROVIDER_ID),
        format!("name = {provider_name}"),
        format!("base_url = {base_url}"),
        format!("wire_api = {wire_api}"),
        "requires_openai_auth = true".to_string(),
        String::new(),
    ]
    .join("\n")
}

pub fn update_codex_config_snippet(
    original: &str,
    base_url: &str,
    model: &str,
    wire_api: &str,
) -> String {
    let mut doc = match original.trim().parse::<toml_edit::DocumentMut>() {
        Ok(doc) => doc,
        Err(_) => return original.to_string(),
    };

    let provider_key = match doc.get("model_provider") {
        Some(value) => match value
            .as_str()
            .filter(|provider_id| !provider_id.trim().is_empty())
        {
            Some(value) => Some(value.to_string()),
            None => return original.to_string(),
        },
        None => None,
    };

    if let Some(model) = non_empty(model) {
        doc["model"] = toml_edit::value(model);
    } else {
        doc.remove("model");
    }

    if let Some(key) = provider_key {
        if doc.get("model_providers").is_none() {
            doc["model_providers"] = toml_edit::Item::Table(toml_edit::Table::new());
        }
        let Some(providers) = doc["model_providers"].as_table_like_mut() else {
            return original.to_string();
        };
        if providers.get(&key).is_none() {
            providers.insert(&key, toml_edit::Item::Table(toml_edit::Table::new()));
        }

        let Some(section) = providers
            .get_mut(&key)
            .and_then(|value| value.as_table_like_mut())
        else {
            return original.to_string();
        };

        if let Some(base_url) = non_empty(base_url) {
            section.insert("base_url", toml_edit::value(base_url));
        } else {
            section.remove("base_url");
        }

        section.insert("wire_api", toml_edit::value(wire_api));
    } else {
        if let Some(base_url) = non_empty(base_url) {
            doc["base_url"] = toml_edit::value(base_url);
        } else {
            doc.remove("base_url");
        }

        doc["wire_api"] = toml_edit::value(wire_api);
    }

    let result = doc.to_string();
    let trimmed = result.trim();
    if trimmed.is_empty() {
        String::new()
    } else {
        trimmed.to_string()
    }
}

/// Whether Codex "Goal mode" is enabled, i.e. `[features] goals = true`.
pub fn is_codex_goal_mode_enabled(config_text: &str) -> bool {
    config_text
        .parse::<toml_edit::DocumentMut>()
        .ok()
        .and_then(|doc| {
            doc.get("features")
                .and_then(|features| features.as_table_like())
                .and_then(|features| features.get("goals"))
                .and_then(|goals| goals.as_bool())
        })
        .unwrap_or(false)
}

/// Toggle Codex "Goal mode" (`[features] goals = true`) in a config.toml string.
/// Disabling removes the key, and the `[features]` table if it becomes empty.
pub fn set_codex_goal_mode(config_text: &str, enabled: bool) -> String {
    let mut doc = match config_text.parse::<toml_edit::DocumentMut>() {
        Ok(doc) => doc,
        Err(_) => return config_text.to_string(),
    };

    if enabled {
        if doc
            .get("features")
            .and_then(|item| item.as_table_like())
            .is_none()
        {
            doc["features"] = toml_edit::Item::Table(toml_edit::Table::new());
        }
        if let Some(features) = doc["features"].as_table_like_mut() {
            features.insert("goals", toml_edit::value(true));
        }
    } else if let Some(features) = doc
        .get_mut("features")
        .and_then(|item| item.as_table_like_mut())
    {
        features.remove("goals");
        if features.is_empty() {
            doc.as_table_mut().remove("features");
        }
    }

    finalize_codex_config_text(doc)
}

/// Whether Codex "remote compaction" is enabled: the active custom
/// `[model_providers.<id>]` entry has `name = "OpenAI"`.
pub fn is_codex_remote_compaction_enabled(config_text: &str) -> bool {
    let Ok(doc) = config_text.parse::<toml_edit::DocumentMut>() else {
        return false;
    };
    let Some(provider_id) = doc
        .get("model_provider")
        .and_then(|item| item.as_str())
        .map(str::trim)
    else {
        return false;
    };
    if provider_id.is_empty() || !is_custom_codex_model_provider_id(provider_id) {
        return false;
    }
    doc.get("model_providers")
        .and_then(|item| item.as_table_like())
        .and_then(|providers| providers.get(provider_id))
        .and_then(|section| section.as_table_like())
        .and_then(|section| section.get("name"))
        .and_then(|name| name.as_str())
        == Some("OpenAI")
}

/// Toggle Codex "remote compaction". Enabling sets the active custom provider
/// entry's `name` to "OpenAI"; disabling restores it to `fallback_name` (or the
/// provider id when the fallback is blank). No-op for official/reserved
/// providers or when the target section is missing.
pub fn set_codex_remote_compaction(
    config_text: &str,
    enabled: bool,
    fallback_name: &str,
) -> String {
    let mut doc = match config_text.parse::<toml_edit::DocumentMut>() {
        Ok(doc) => doc,
        Err(_) => return config_text.to_string(),
    };
    let Some(provider_id) = doc
        .get("model_provider")
        .and_then(|item| item.as_str())
        .map(|value| value.trim().to_string())
    else {
        return config_text.to_string();
    };
    if provider_id.is_empty() || !is_custom_codex_model_provider_id(&provider_id) {
        return config_text.to_string();
    }
    let Some(section) = doc
        .get_mut("model_providers")
        .and_then(|item| item.as_table_like_mut())
        .and_then(|providers| providers.get_mut(&provider_id))
        .and_then(|section| section.as_table_like_mut())
    else {
        return config_text.to_string();
    };
    let replacement = if enabled {
        "OpenAI".to_string()
    } else {
        let fallback = fallback_name.trim();
        if fallback.is_empty() {
            provider_id.clone()
        } else {
            fallback.to_string()
        }
    };
    section.insert("name", toml_edit::value(replacement));

    finalize_codex_config_text(doc)
}

fn finalize_codex_config_text(doc: toml_edit::DocumentMut) -> String {
    let result = doc.to_string();
    let trimmed = result.trim();
    if trimmed.is_empty() {
        String::new()
    } else {
        trimmed.to_string()
    }
}

/// Normalize persisted Codex provider config to upstream semantics.
///
/// Codex providers should keep `wire_api = "responses"` in the Codex config
/// TOML. Local Responses <-> Chat routing is controlled by provider
/// `meta.apiFormat`, not by persisting `wire_api = "chat"`.
pub fn normalize_codex_config_wire_api_to_responses(config_text: &str) -> String {
    let mut doc = match config_text.trim().parse::<toml_edit::DocumentMut>() {
        Ok(doc) => doc,
        Err(_) => return config_text.to_string(),
    };

    let mut updated = false;
    if let Some(provider_key) = active_codex_model_provider_id(&doc) {
        if let Some(section) = doc
            .get_mut("model_providers")
            .and_then(|providers| providers.as_table_like_mut())
            .and_then(|providers| providers.get_mut(&provider_key))
            .and_then(|provider| provider.as_table_like_mut())
        {
            section.insert("wire_api", toml_edit::value("responses"));
            updated = true;
        }
    }

    if doc.get("wire_api").is_some() {
        doc["wire_api"] = toml_edit::value("responses");
        updated = true;
    }

    if updated {
        doc.to_string().trim().to_string()
    } else {
        config_text.to_string()
    }
}

fn non_empty(value: &str) -> Option<&str> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    }
}

#[cfg(test)]
mod quick_config_toggle_tests {
    use super::*;

    fn base_config() -> String {
        build_codex_third_party_config_toml(
            "My Company",
            "https://api.example.com/v1",
            "gpt-x",
            "responses",
        )
    }

    #[test]
    fn third_party_config_uses_stable_custom_provider_bucket() {
        let cfg = build_codex_third_party_config_toml(
            "Vendor \"Alpha\"",
            "https://api.example.com/v1",
            "gpt-x",
            "responses",
        );
        let parsed: toml::Value = toml::from_str(&cfg).expect("parse generated config");

        assert_eq!(
            parsed.get("model_provider").and_then(toml::Value::as_str),
            Some("custom")
        );
        assert_eq!(
            parsed
                .get("model_providers")
                .and_then(|providers| providers.get("custom"))
                .and_then(|provider| provider.get("name"))
                .and_then(toml::Value::as_str),
            Some("Vendor \"Alpha\"")
        );
        assert!(parsed
            .get("model_providers")
            .and_then(|providers| providers.get("vendor_alpha"))
            .is_none());
    }

    #[test]
    fn goal_mode_round_trips() {
        let cfg = base_config();
        assert!(!is_codex_goal_mode_enabled(&cfg));

        let on = set_codex_goal_mode(&cfg, true);
        assert!(on.contains("[features]"));
        assert!(on.contains("goals = true"));
        assert!(is_codex_goal_mode_enabled(&on));

        let off = set_codex_goal_mode(&on, false);
        assert!(!off.contains("goals"));
        // Empty [features] table is removed on disable.
        assert!(!off.contains("[features]"));
        assert!(!is_codex_goal_mode_enabled(&off));
    }

    #[test]
    fn goal_mode_preserves_other_feature_keys() {
        let cfg = format!("{}\n\n[features]\nother = true\n", base_config());
        let off = set_codex_goal_mode(&set_codex_goal_mode(&cfg, true), false);
        // Disabling only removes `goals`, keeping the rest of [features].
        assert!(off.contains("[features]"));
        assert!(off.contains("other = true"));
        assert!(!is_codex_goal_mode_enabled(&off));
    }

    #[test]
    fn remote_compaction_sets_and_restores_name() {
        let cfg = base_config();
        assert!(cfg.contains("name = \"My Company\""));
        assert!(!is_codex_remote_compaction_enabled(&cfg));

        let on = set_codex_remote_compaction(&cfg, true, "My Company");
        assert!(on.contains("name = \"OpenAI\""));
        assert!(is_codex_remote_compaction_enabled(&on));

        let off = set_codex_remote_compaction(&on, false, "My Company");
        assert!(off.contains("name = \"My Company\""));
        assert!(!off.contains("name = \"OpenAI\""));
        assert!(!is_codex_remote_compaction_enabled(&off));
    }

    #[test]
    fn remote_compaction_empty_fallback_restores_active_provider_id() {
        // The active TOML provider id ("custom") is what disable should restore,
        // regardless of any external key the caller might have.
        let cfg = "model_provider = \"custom\"\nmodel = \"gpt-x\"\n\n[model_providers.custom]\nname = \"OpenAI\"\nbase_url = \"https://api.example.com/v1\"\nwire_api = \"responses\"\n";
        assert!(is_codex_remote_compaction_enabled(cfg));

        let off = set_codex_remote_compaction(cfg, false, "");
        assert!(off.contains("name = \"custom\""), "{off}");
        assert!(!is_codex_remote_compaction_enabled(&off));
    }

    #[test]
    fn remote_compaction_ignores_official_provider() {
        // No custom model_provider → the toggle is a no-op and reads false.
        let cfg = "model = \"gpt-x\"\n";
        assert!(!is_codex_remote_compaction_enabled(cfg));
        assert_eq!(set_codex_remote_compaction(cfg, true, ""), cfg);
    }

    #[test]
    fn invalid_toml_is_returned_unchanged() {
        let broken = "model_provider = \"myco\"\n[features"; // unterminated
        assert_eq!(set_codex_goal_mode(broken, true), broken);
        assert_eq!(set_codex_remote_compaction(broken, true, "myco"), broken);
        assert!(!is_codex_goal_mode_enabled(broken));
        assert!(!is_codex_remote_compaction_enabled(broken));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{lock_test_home_and_settings, set_test_home_override};
    use std::env;
    use std::ffi::OsString;
    use tempfile::TempDir;

    struct CodexHomeEnvGuard {
        original: Option<OsString>,
    }

    impl CodexHomeEnvGuard {
        fn new(value: Option<&str>) -> Self {
            let original = env::var_os("CODEX_HOME");
            match value {
                Some(value) => unsafe { env::set_var("CODEX_HOME", value) },
                None => unsafe { env::remove_var("CODEX_HOME") },
            }
            Self { original }
        }
    }

    impl Drop for CodexHomeEnvGuard {
        fn drop(&mut self) {
            match self.original.as_ref() {
                Some(value) => unsafe { env::set_var("CODEX_HOME", value) },
                None => unsafe { env::remove_var("CODEX_HOME") },
            }
        }
    }

    struct SettingsGuard {
        original: crate::settings::AppSettings,
    }

    impl SettingsGuard {
        fn with_codex_config_dir(dir: Option<&str>) -> Self {
            let original = crate::settings::get_settings();
            if let Some(home) = crate::config::home_dir() {
                fs::create_dir_all(home).unwrap();
            }
            let mut settings = original.clone();
            settings.codex_config_dir = dir.map(str::to_string);
            crate::settings::update_settings(settings).unwrap();
            Self { original }
        }
    }

    impl Drop for SettingsGuard {
        fn drop(&mut self) {
            let _ = crate::settings::update_settings(self.original.clone());
        }
    }

    #[test]
    fn catalog_tool_profile_from_api_format() {
        assert_eq!(
            CodexCatalogToolProfile::from_api_format(Some("anthropic")),
            CodexCatalogToolProfile::Anthropic
        );
        assert_eq!(
            CodexCatalogToolProfile::from_api_format(Some("openai_responses")),
            CodexCatalogToolProfile::NativeResponses
        );
        assert_eq!(
            CodexCatalogToolProfile::from_api_format(Some("openai_chat")),
            CodexCatalogToolProfile::ProxyChat
        );
        assert_eq!(
            CodexCatalogToolProfile::from_api_format(None),
            CodexCatalogToolProfile::ProxyChat
        );
    }

    #[test]
    fn anthropic_profile_disables_web_search_without_catalog() {
        let config = "model = \"claude-sonnet-4-6\"\n";
        let settings = json!({});

        let anthropic = prepare_codex_config_text_with_model_catalog_payload(
            &settings,
            config,
            CodexCatalogToolProfile::Anthropic,
        )
        .expect("prepare Anthropic config");
        let parsed: toml::Value =
            toml::from_str(&anthropic.config_text).expect("parse Anthropic config");
        assert_eq!(
            parsed.get("web_search").and_then(toml::Value::as_str),
            Some("disabled")
        );

        let proxy = prepare_codex_config_text_with_model_catalog_payload(
            &settings,
            config,
            CodexCatalogToolProfile::ProxyChat,
        )
        .expect("prepare proxy-chat config");
        let parsed: toml::Value =
            toml::from_str(&proxy.config_text).expect("parse proxy-chat config");
        assert!(parsed.get("web_search").is_none());
    }

    #[test]
    fn selected_native_presets_disable_web_search_only_for_reject_gateways() {
        let settings = json!({
            "modelCatalog": { "models": [{ "model": "test-model" }] }
        });
        for config in [
            r#"model_provider = "custom"
model = "test-model"
[model_providers.custom]
base_url = "https://api.minimaxi.com/v1"
"#,
            r#"model_provider = "custom"
model = "mimo-v2.5-pro"
[model_providers.custom]
base_url = "https://relay.example.com/v1"
"#,
            r#"model_provider = "custom"
model = "gemini-3.5-pro"
[model_providers.custom]
base_url = "https://relay.example.com/v1"
"#,
        ] {
            let prepared = prepare_codex_config_text_with_model_catalog_payload(
                &settings,
                config,
                CodexCatalogToolProfile::NativeResponses,
            )
            .expect("prepare reject-gateway config");
            let parsed: toml::Value = toml::from_str(&prepared.config_text).unwrap();
            assert_eq!(
                parsed.get("web_search").and_then(toml::Value::as_str),
                Some("disabled")
            );
        }

        let prepared = prepare_codex_config_text_with_model_catalog_payload(
            &settings,
            r#"model_provider = "custom"
model = "deepseek-v4-flash"
[model_providers.custom]
base_url = "https://api.deepseek.com"
"#,
            CodexCatalogToolProfile::NativeResponses,
        )
        .expect("prepare capable-gateway config");
        let parsed: toml::Value = toml::from_str(&prepared.config_text).unwrap();
        assert!(parsed.get("web_search").is_none());
    }

    #[test]
    fn extract_base_url_prefers_active_provider_and_ignores_comments() {
        let config = r#"model_provider = 'current'

# [model_providers.stale]
# base_url = "https://commented.example.com/v1"

[model_providers.inactive]
base_url = "https://inactive.example.com/v1"

[model_providers.current]
base_url = 'https://current.example.com/v1'
"#;

        assert_eq!(
            extract_codex_base_url(config).as_deref(),
            Some("https://current.example.com/v1")
        );
    }

    #[test]
    fn extract_base_url_supports_legacy_top_level_literal_string() {
        let config = r#"# base_url = "https://commented.example.com/v1"
base_url = 'https://legacy.example.com/v1'
"#;

        assert_eq!(
            extract_codex_base_url(config).as_deref(),
            Some("https://legacy.example.com/v1")
        );
    }

    #[test]
    fn extract_base_url_does_not_recover_inactive_or_invalid_toml() {
        let inactive_only = r#"[model_providers.inactive]
base_url = "https://inactive.example.com/v1"
"#;

        assert_eq!(extract_codex_base_url(inactive_only), None);
        assert_eq!(
            extract_codex_base_url(
                "model_provider = \"current\"\n# base_url = \"https://stale.example\"\n[broken"
            ),
            None
        );
    }

    #[test]
    fn extract_base_url_does_not_fall_back_when_active_provider_is_invalid() {
        for config in [
            r#"base_url = "https://stale.example.com/v1"
model_provider = "current"

[model_providers.current]
wire_api = "responses"
"#,
            r#"base_url = "https://stale.example.com/v1"
model_provider = 42
"#,
            r#"base_url = "https://stale.example.com/v1"
model_provider = "   "

[model_providers."   "]
base_url = "https://blank-id.example.com/v1"
"#,
        ] {
            assert_eq!(extract_codex_base_url(config), None);
        }
    }

    #[test]
    fn update_config_snippet_preserves_and_updates_legacy_flat_shape() {
        let updated = update_codex_config_snippet(
            r#"base_url = "https://old.example.com/v1"
model = "gpt-old"
wire_api = "chat"
requires_openai_auth = false
env_key = "OLD_API_KEY"
"#,
            "https://new.example.com/v1",
            "gpt-new",
            "responses",
        );
        let table = toml::from_str::<toml::Table>(&updated).expect("parse updated config");

        assert_eq!(
            table.get("base_url").and_then(|value| value.as_str()),
            Some("https://new.example.com/v1")
        );
        assert_eq!(
            table.get("model").and_then(|value| value.as_str()),
            Some("gpt-new")
        );
        assert_eq!(
            table.get("wire_api").and_then(|value| value.as_str()),
            Some("responses")
        );
        assert_eq!(
            table
                .get("requires_openai_auth")
                .and_then(|value| value.as_bool()),
            Some(false)
        );
        assert_eq!(table["env_key"].as_str(), Some("OLD_API_KEY"));
        assert!(table.get("model_provider").is_none());
        assert!(table.get("model_providers").is_none());
    }

    #[test]
    fn normalize_codex_config_wire_api_updates_active_provider_and_top_level() {
        let normalized = normalize_codex_config_wire_api_to_responses(
            r#"model_provider = "vendor"
wire_api = "chat"

[model_providers.vendor]
base_url = "https://vendor.example/v1"
wire_api = "chat"

[model_providers.other]
base_url = "https://other.example/v1"
wire_api = "chat"
"#,
        );

        let parsed = normalized
            .parse::<toml_edit::DocumentMut>()
            .expect("normalized config should stay valid TOML");
        assert_eq!(parsed["wire_api"].as_str(), Some("responses"));
        assert_eq!(
            parsed["model_providers"]["vendor"]["wire_api"].as_str(),
            Some("responses")
        );
        assert_eq!(
            parsed["model_providers"]["other"]["wire_api"].as_str(),
            Some("chat"),
            "inactive providers should be left alone"
        );
    }

    #[test]
    fn normalize_codex_config_wire_api_updates_top_level_only_config() {
        let normalized = normalize_codex_config_wire_api_to_responses(
            r#"wire_api = "chat"
model = "gpt-5.4"
"#,
        );

        let parsed = normalized
            .parse::<toml_edit::DocumentMut>()
            .expect("normalized config should stay valid TOML");
        assert_eq!(parsed["wire_api"].as_str(), Some("responses"));
        assert_eq!(parsed["model"].as_str(), Some("gpt-5.4"));
    }

    #[test]
    fn normalize_codex_config_wire_api_preserves_invalid_toml() {
        let config = "model_provider = ";

        assert_eq!(normalize_codex_config_wire_api_to_responses(config), config);
    }

    #[test]
    fn get_codex_config_dir_respects_codex_home_env_var_when_directory_exists() {
        let _guard = lock_test_home_and_settings();
        set_test_home_override(Some(Path::new("/tmp/codex-home-env-home")));
        let _settings = SettingsGuard::with_codex_config_dir(None);
        let codex_home =
            std::env::temp_dir().join(format!("cc-switch-codex-home-env-{}", std::process::id()));
        fs::create_dir_all(&codex_home).unwrap();
        let _env = CodexHomeEnvGuard::new(codex_home.to_str());

        assert_eq!(get_codex_config_dir(), codex_home);

        set_test_home_override(None);
    }

    #[test]
    fn get_codex_config_dir_falls_back_to_home_dot_codex_when_codex_home_unset() {
        let _guard = lock_test_home_and_settings();
        set_test_home_override(Some(Path::new("/tmp/codex-default-home")));
        let _settings = SettingsGuard::with_codex_config_dir(None);
        let _env = CodexHomeEnvGuard::new(None);

        assert_eq!(
            get_codex_config_dir(),
            PathBuf::from("/tmp/codex-default-home").join(".codex")
        );

        set_test_home_override(None);
    }

    #[test]
    fn get_codex_config_dir_blank_codex_home_uses_settings_override() {
        let _guard = lock_test_home_and_settings();
        set_test_home_override(Some(Path::new("/tmp/codex-blank-env-home")));
        let _settings = SettingsGuard::with_codex_config_dir(Some("/tmp/codex-settings-dir"));
        let _env = CodexHomeEnvGuard::new(Some("   "));

        assert_eq!(
            get_codex_config_dir(),
            PathBuf::from("/tmp/codex-settings-dir")
        );

        set_test_home_override(None);
    }

    #[test]
    fn get_codex_config_dir_nonexistent_codex_home_uses_settings_override() {
        let _guard = lock_test_home_and_settings();
        set_test_home_override(Some(Path::new("/tmp/codex-nonexistent-env-home")));
        let _settings = SettingsGuard::with_codex_config_dir(Some("/tmp/codex-settings-dir"));
        let missing = std::env::temp_dir().join(format!(
            "cc-switch-codex-missing-env-{}",
            std::process::id()
        ));
        let _env = CodexHomeEnvGuard::new(missing.to_str());

        assert_eq!(
            get_codex_config_dir(),
            PathBuf::from("/tmp/codex-settings-dir")
        );

        set_test_home_override(None);
    }

    #[test]
    fn get_codex_config_dir_file_codex_home_falls_back_to_home_dot_codex() {
        let _guard = lock_test_home_and_settings();
        set_test_home_override(Some(Path::new("/tmp/codex-file-env-home")));
        let _settings = SettingsGuard::with_codex_config_dir(None);
        let codex_home_file = std::env::temp_dir().join(format!(
            "cc-switch-codex-home-env-file-{}",
            std::process::id()
        ));
        fs::write(&codex_home_file, "not a directory").unwrap();
        let _env = CodexHomeEnvGuard::new(codex_home_file.to_str());

        assert_eq!(
            get_codex_config_dir(),
            PathBuf::from("/tmp/codex-file-env-home").join(".codex")
        );

        let _ = fs::remove_file(codex_home_file);
        set_test_home_override(None);
    }

    #[test]
    fn get_codex_config_dir_settings_override_takes_precedence_over_codex_home() {
        let _guard = lock_test_home_and_settings();
        set_test_home_override(Some(Path::new("/tmp/codex-precedence-home")));
        let _settings = SettingsGuard::with_codex_config_dir(Some("/tmp/codex-settings-dir"));
        let codex_home = std::env::temp_dir().join(format!(
            "cc-switch-codex-precedence-env-{}",
            std::process::id()
        ));
        fs::create_dir_all(&codex_home).unwrap();
        let _env = CodexHomeEnvGuard::new(codex_home.to_str());

        assert_eq!(
            get_codex_config_dir(),
            PathBuf::from("/tmp/codex-settings-dir")
        );

        let _ = fs::remove_dir_all(codex_home);
        set_test_home_override(None);
    }

    #[test]
    fn unified_session_bucket_injects_for_empty_official_config() {
        let injected = inject_codex_unified_session_bucket("").expect("inject");
        let doc: toml::Table = toml::from_str(&injected).expect("parse injected config");

        assert_eq!(
            doc.get("model_provider").and_then(|value| value.as_str()),
            Some(CC_SWITCH_CODEX_MODEL_PROVIDER_ID)
        );
        let custom = doc["model_providers"][CC_SWITCH_CODEX_MODEL_PROVIDER_ID]
            .as_table()
            .expect("custom provider table");
        assert_eq!(
            custom.get("name").and_then(|value| value.as_str()),
            Some("OpenAI")
        );
        assert_eq!(
            custom
                .get("requires_openai_auth")
                .and_then(|value| value.as_bool()),
            Some(true)
        );
        assert_eq!(
            custom
                .get("supports_websockets")
                .and_then(|value| value.as_bool()),
            Some(true)
        );
        assert_eq!(
            custom.get("wire_api").and_then(|value| value.as_str()),
            Some("responses")
        );
    }

    #[test]
    fn unified_session_bucket_preserves_other_keys_and_explicit_routing() {
        let with_catalog = "model_catalog_json = \"cc-switch-model-catalog.json\"\n";
        let injected = inject_codex_unified_session_bucket(with_catalog).expect("inject");
        assert!(injected.contains("model_catalog_json"));
        assert!(injected.contains("model_provider = \"custom\""));

        let explicit = "model_provider = \"openai_https\"\n";
        let unchanged = inject_codex_unified_session_bucket(explicit).expect("inject");
        assert_eq!(unchanged, explicit);
    }

    #[test]
    fn unified_session_bucket_skips_conflicting_custom_table() {
        let stale = r#"[model_providers.custom]
name = "Relay"
base_url = "https://relay.example/v1"
"#;
        let unchanged = inject_codex_unified_session_bucket(stale).expect("inject");
        assert_eq!(unchanged, stale);

        let injected_once = inject_codex_unified_session_bucket("").expect("inject");
        let reinjected = inject_codex_unified_session_bucket(&injected_once).expect("re-inject");
        assert_eq!(reinjected, injected_once);
    }

    #[test]
    fn unified_session_bucket_strip_round_trips_injection() {
        let injected = inject_codex_unified_session_bucket("").expect("inject");
        let stripped = strip_codex_unified_session_bucket(&injected).expect("strip");
        assert_eq!(stripped.trim(), "");

        let with_catalog = "model_catalog_json = \"cc-switch-model-catalog.json\"\n";
        let injected = inject_codex_unified_session_bucket(with_catalog).expect("inject");
        let stripped = strip_codex_unified_session_bucket(&injected).expect("strip");
        assert_eq!(stripped, with_catalog);
    }

    #[test]
    fn unified_session_bucket_strip_keeps_third_party_custom_entry() {
        let third_party = r#"model_provider = "custom"

[model_providers.custom]
name = "Relay"
base_url = "https://relay.example/v1"
wire_api = "responses"
requires_openai_auth = true
"#;
        let untouched = strip_codex_unified_session_bucket(third_party).expect("strip");
        assert_eq!(untouched, third_party);
    }

    #[test]
    fn unified_session_bucket_strip_from_settings_only_touches_config() {
        let injected = inject_codex_unified_session_bucket("").expect("inject");
        let mut settings = json!({
            "auth": { "tokens": { "access_token": "secret" } },
            "config": injected,
        });
        strip_codex_unified_session_bucket_from_settings(&mut settings).expect("strip settings");
        assert_eq!(
            settings
                .get("config")
                .and_then(|value| value.as_str())
                .map(str::trim),
            Some("")
        );
        assert!(settings.pointer("/auth/tokens/access_token").is_some());
    }

    #[test]
    fn prepare_provider_live_config_writes_provider_scoped_bearer_token() {
        let input = r#"model_provider = "vendor_alpha"
model = "gpt-5.4"

[model_providers.vendor_alpha]
name = "Vendor Alpha"
base_url = "https://alpha.example/v1"
wire_api = "responses"
"#;

        let result =
            prepare_codex_provider_live_config(&json!({"OPENAI_API_KEY": "sk-test"}), input)
                .expect("prepare live config");
        let parsed: toml::Value = toml::from_str(&result).expect("parse prepared config");

        assert_eq!(
            parsed
                .get("model_providers")
                .and_then(|v| v.get("vendor_alpha"))
                .and_then(|v| v.get("experimental_bearer_token"))
                .and_then(|v| v.as_str()),
            Some("sk-test")
        );
        assert_eq!(
            extract_codex_experimental_bearer_token(&result).as_deref(),
            Some("sk-test")
        );
    }

    #[test]
    fn remove_codex_experimental_bearer_token_if_only_removes_matching_values() {
        let input = r#"experimental_bearer_token = "sk-real"
model_provider = "vendor_alpha"
model = "gpt-5.4"

[model_providers.vendor_alpha]
name = "Vendor Alpha"
base_url = "https://alpha.example/v1"
wire_api = "responses"
experimental_bearer_token = "PROXY_MANAGED"
"#;

        let result =
            remove_codex_experimental_bearer_token_if(input, |token| token == "PROXY_MANAGED")
                .expect("remove matching proxy placeholder");
        let parsed: toml::Value = toml::from_str(&result).expect("parse cleaned config");

        assert_eq!(
            parsed
                .get("experimental_bearer_token")
                .and_then(|value| value.as_str()),
            Some("sk-real"),
            "real top-level token must not be removed by placeholder cleanup"
        );
        assert!(
            parsed
                .get("model_providers")
                .and_then(|value| value.get("vendor_alpha"))
                .and_then(|value| value.get("experimental_bearer_token"))
                .is_none(),
            "provider-scoped proxy placeholder should be removed"
        );
    }

    fn test_codex_model_template() -> Value {
        json!({
            "slug": "gpt-5.5",
            "display_name": "GPT-5.5",
            "description": "Frontier model",
            "base_instructions": "gpt-5.5 base instructions",
            "model_messages": {
                "instructions_template": "gpt-5.5 instructions template",
                "instructions_variables": {
                    "personality_default": "",
                    "personality_friendly": "",
                    "personality_pragmatic": ""
                }
            },
            "additional_speed_tiers": ["fast"],
            "service_tiers": [
                {
                    "id": "priority",
                    "name": "Fast",
                    "description": "1.5x speed, increased usage"
                }
            ],
            "availability_nux": {
                "message": "GPT-5.5 is now available."
            },
            "upgrade": {
                "target": "gpt-5.5"
            },
            "context_window": 272000,
            "max_context_window": 272000
        })
    }

    #[test]
    fn codex_model_catalog_uses_provider_models_and_context() {
        let template = test_codex_model_template();
        let settings = json!({
            "modelCatalog": {
                "models": [
                    {
                        "model": "deepseek-v4-flash",
                        "displayName": "DeepSeek V4 Flash",
                        "contextWindow": "64000"
                    },
                    {
                        "model": "kimi-k2",
                        "display_name": "Kimi K2"
                    }
                ]
            }
        });
        let specs = codex_catalog_model_specs(&settings, r#"model_context_window = 128000"#);
        let catalog =
            codex_model_catalog_from_specs(&specs, &template, CodexCatalogToolProfile::ProxyChat);
        let models = catalog
            .get("models")
            .and_then(Value::as_array)
            .expect("models should be an array");

        assert_eq!(models.len(), 2);
        assert_eq!(
            models[0].get("slug").and_then(Value::as_str),
            Some("deepseek-v4-flash")
        );
        assert_eq!(
            models[0].get("context_window").and_then(Value::as_u64),
            Some(64_000)
        );
        assert_eq!(
            models[1].get("context_window").and_then(Value::as_u64),
            Some(128_000)
        );
        assert!(
            models[0].get("model_messages").is_some(),
            "Codex requires model_messages in custom catalogs"
        );
        assert_eq!(
            models[0].get("base_instructions").and_then(Value::as_str),
            Some("gpt-5.5 base instructions")
        );
        assert_eq!(
            models[0].get("model_messages"),
            template.get("model_messages"),
            "custom catalog entries should keep the gpt-5.5 agent template"
        );

        let overridden_settings = json!({
            "modelCatalog": {
                "models": [{
                    "model": "kimi-k2",
                    "baseInstructions": "You are Kimi."
                }]
            }
        });
        let overridden_specs = codex_catalog_model_specs(&overridden_settings, "");
        let overridden_catalog = codex_model_catalog_from_specs(
            &overridden_specs,
            &template,
            CodexCatalogToolProfile::ProxyChat,
        );
        let overridden_entry = &overridden_catalog["models"][0];
        assert_eq!(overridden_entry["base_instructions"], "You are Kimi.");
        if let Some(msg) = overridden_entry.get("model_messages") {
            assert_eq!(msg["instructions_template"], "You are Kimi.");
        }
        assert_eq!(
            models[0].get("additional_speed_tiers"),
            Some(&json!([])),
            "generated third-party entries should not inherit OpenAI speed tiers"
        );
        assert!(
            models[0]
                .get("availability_nux")
                .is_some_and(Value::is_null),
            "generated third-party entries should not inherit GPT-5.5 launch messaging"
        );
    }

    #[test]
    fn model_catalog_projects_per_model_reasoning_levels_for_every_profile() {
        let settings = json!({
            "modelCatalog": {
                "models": [{
                    "model": "glm-5.2",
                    "reasoningLevels": ["none", "high"],
                    "defaultReasoningLevel": "none"
                }]
            }
        });
        let specs = codex_catalog_model_specs(&settings, "");
        let template = json!({
            "default_reasoning_level": "high",
            "supported_reasoning_levels": []
        });

        for profile in [
            CodexCatalogToolProfile::ProxyChat,
            CodexCatalogToolProfile::NativeResponses,
            CodexCatalogToolProfile::Anthropic,
        ] {
            let catalog = codex_model_catalog_from_specs(&specs, &template, profile);
            let entry = &catalog["models"][0];
            assert_eq!(
                entry["supported_reasoning_levels"],
                json!([
                    { "effort": "none", "description": "Disable Thinking" },
                    { "effort": "high", "description": "Greater reasoning depth for complex problems" }
                ])
            );
            assert_eq!(entry["default_reasoning_level"], json!("none"));
        }
    }

    #[test]
    fn native_responses_profile_suppresses_apply_patch_and_keeps_shell() {
        // Native (direct) /responses providers must NOT emit a freeform
        // apply_patch (type=="custom") tool — gateways like MiMo reject it.
        // The native profile uses the bundled clean template and relies on
        // shell_type="shell_command" for edits, plus per-row overrides.
        let settings = json!({
            "modelCatalog": {
                "models": [
                    {
                        "model": "MiniMax-M3",
                        "displayName": "MiniMax-M3",
                        "contextWindow": 1_000_000,
                        "supportsParallelToolCalls": true,
                        "inputModalities": ["text", "image"],
                        "baseInstructions": "You are Codex, a coding agent based on MiniMax-M3."
                    }
                ]
            }
        });

        let catalog = codex_model_catalog_from_settings(
            &settings,
            "",
            CodexCatalogToolProfile::NativeResponses,
        )
        .expect("native catalog generation should not error")
        .expect("non-empty modelCatalog must yield a catalog");

        let entry = &catalog["models"][0];
        assert_eq!(
            entry.get("slug").and_then(|v| v.as_str()),
            Some("MiniMax-M3")
        );
        assert_eq!(
            entry.get("shell_type").and_then(|v| v.as_str()),
            Some("shell_command"),
            "native entries edit via shell, not the custom apply_patch tool"
        );
        assert!(
            entry.get("apply_patch_tool_type").is_none(),
            "native entries must NOT declare a freeform apply_patch tool"
        );
        assert_eq!(
            entry.get("base_instructions").and_then(|v| v.as_str()),
            Some("You are Codex, a coding agent based on MiniMax-M3."),
            "per-row baseInstructions override must apply (and field must exist)"
        );
        assert!(
            entry.get("model_messages").is_none(),
            "native entries must not carry the gpt-5.5 model_messages persona text"
        );
        assert_eq!(
            entry.get("supports_parallel_tool_calls"),
            Some(&json!(true)),
            "per-row supportsParallelToolCalls override must apply"
        );
        assert_eq!(
            entry.get("input_modalities"),
            Some(&json!(["text", "image"])),
            "per-row inputModalities override must apply"
        );
        assert_eq!(
            entry.get("context_window").and_then(|v| v.as_u64()),
            Some(1_000_000)
        );
    }

    #[test]
    fn catalog_infers_image_input_independently_of_tool_profile() {
        let template = json!({
            "input_modalities": ["text"],
            "apply_patch_tool_type": "freeform"
        });
        let specs = vec![
            CodexCatalogModelSpec {
                model: "gpt-5.4".to_string(),
                display_name: "GPT 5.4".to_string(),
                context_window: 128_000,
                supports_parallel_tool_calls: None,
                input_modalities: None,
                base_instructions: None,
                reasoning_levels: None,
                default_reasoning_level: None,
            },
            CodexCatalogModelSpec {
                model: "deepseek/deepseek-v4-pro".to_string(),
                display_name: "DeepSeek V4 Pro".to_string(),
                context_window: 128_000,
                supports_parallel_tool_calls: None,
                input_modalities: None,
                base_instructions: None,
                reasoning_levels: None,
                default_reasoning_level: None,
            },
            CodexCatalogModelSpec {
                model: "glm-5.2v".to_string(),
                display_name: "GLM 5.2V".to_string(),
                context_window: 128_000,
                supports_parallel_tool_calls: None,
                input_modalities: None,
                base_instructions: None,
                reasoning_levels: None,
                default_reasoning_level: None,
            },
            CodexCatalogModelSpec {
                model: "deepseek-v4-flash".to_string(),
                display_name: "Explicit Visual Override".to_string(),
                context_window: 128_000,
                supports_parallel_tool_calls: None,
                input_modalities: Some(vec!["text".to_string(), "image".to_string()]),
                base_instructions: None,
                reasoning_levels: None,
                default_reasoning_level: None,
            },
            CodexCatalogModelSpec {
                model: "custom-text-alias".to_string(),
                display_name: "Explicit Text Override".to_string(),
                context_window: 128_000,
                supports_parallel_tool_calls: None,
                input_modalities: Some(vec!["text".to_string()]),
                base_instructions: None,
                reasoning_levels: None,
                default_reasoning_level: None,
            },
        ];

        for profile in [
            CodexCatalogToolProfile::ProxyChat,
            CodexCatalogToolProfile::NativeResponses,
            CodexCatalogToolProfile::Anthropic,
        ] {
            let catalog = codex_model_catalog_from_specs(&specs, &template, profile);
            let models = catalog["models"].as_array().expect("models array");
            let modalities = |slug: &str| {
                models
                    .iter()
                    .find(|entry| entry["slug"] == slug)
                    .and_then(|entry| entry.get("input_modalities"))
                    .cloned()
                    .unwrap_or(Value::Null)
            };

            assert_eq!(modalities("gpt-5.4"), json!(["text", "image"]));
            assert_eq!(modalities("deepseek/deepseek-v4-pro"), json!(["text"]));
            assert_eq!(modalities("glm-5.2v"), json!(["text", "image"]));
            assert_eq!(
                modalities("deepseek-v4-flash"),
                json!(["text", "image"]),
                "explicit provider metadata must override the text-only registry"
            );
            assert_eq!(modalities("custom-text-alias"), json!(["text"]));
        }
    }

    #[test]
    fn native_responses_catalog_always_carries_base_instructions() {
        // Regression guard for the "missing field `base_instructions`" parse
        // error: Codex refuses to load a model catalog whose entries lack
        // base_instructions. Synthesized presets carry no per-row override, so
        // the entry MUST inherit the template's neutral default.
        let settings = json!({
            "modelCatalog": { "models": [{ "model": "qwen3-coder-plus" }] }
        });

        let catalog = codex_model_catalog_from_settings(
            &settings,
            "",
            CodexCatalogToolProfile::NativeResponses,
        )
        .expect("native catalog generation should not error")
        .expect("non-empty modelCatalog must yield a catalog");

        let base = catalog["models"][0]
            .get("base_instructions")
            .and_then(|v| v.as_str());
        assert!(
            base.is_some_and(|s| !s.trim().is_empty()),
            "every native entry must carry a non-empty base_instructions (Codex requires it)"
        );
    }

    #[test]
    fn proxy_chat_profile_still_keeps_apply_patch() {
        // Regression guard for Mode A: the proxy-chat profile must keep the
        // freeform apply_patch tool (the proxy rewrites custom<->function).
        let template = load_codex_native_responses_template();
        let specs = vec![CodexCatalogModelSpec {
            model: "x".to_string(),
            display_name: "x".to_string(),
            context_window: 128_000,
            supports_parallel_tool_calls: None,
            input_modalities: None,
            base_instructions: None,
            reasoning_levels: None,
            default_reasoning_level: None,
        }];
        // The native template lacks apply_patch_tool_type, so synthesize one to
        // prove ProxyChat leaves it intact (no native stripping).
        let mut proxy_template = template.clone();
        proxy_template["apply_patch_tool_type"] = json!("freeform");
        let catalog = codex_model_catalog_from_specs(
            &specs,
            &proxy_template,
            CodexCatalogToolProfile::ProxyChat,
        );
        assert_eq!(
            catalog["models"][0]
                .get("apply_patch_tool_type")
                .and_then(|v| v.as_str()),
            Some("freeform"),
            "ProxyChat must preserve apply_patch_tool_type (no native stripping)"
        );
    }

    #[test]
    fn model_catalog_json_field_operates_on_top_level() {
        let input = r#"model_provider = "any"

[model_providers.any]
name = "any"
"#;
        let catalog_path = Path::new("/tmp/cc-switch-model-catalog.json");

        let result = set_codex_model_catalog_json_field(input, Some(catalog_path)).unwrap();
        let parsed: toml::Value = toml::from_str(&result).unwrap();
        assert_eq!(
            parsed
                .get("model_catalog_json")
                .and_then(toml::Value::as_str),
            Some("cc-switch-model-catalog.json")
        );
        assert!(
            parsed
                .get("model_providers")
                .and_then(|value| value.get("any"))
                .and_then(|value| value.get("model_catalog_json"))
                .is_none(),
            "model_catalog_json should stay top-level"
        );
    }

    #[test]
    fn set_catalog_json_some_preserves_user_owned_catalog() {
        // When cc-switch generates a catalog (Some arm), it must still respect a
        // user-managed external catalog file instead of clobbering it with the
        // cc-switch-owned filename. Only an absent or cc-switch-owned pointer is
        // claimed; this mirrors the None arm's ownership rule.
        let input = r#"model_provider = "custom"
model = "glm-5"
model_catalog_json = "/Users/me/.codex/my-custom-catalog.json"
"#;
        let catalog_path = Path::new("/tmp/cc-switch-model-catalog.json");
        let result = set_codex_model_catalog_json_field(input, Some(catalog_path)).unwrap();
        let parsed: toml::Value = toml::from_str(&result).unwrap();
        assert_eq!(
            parsed.get("model_catalog_json").and_then(|v| v.as_str()),
            Some("/Users/me/.codex/my-custom-catalog.json"),
            "Some arm should NOT clobber a user-owned catalog (full path)"
        );
    }

    #[test]
    fn set_catalog_json_some_preserves_user_owned_relative_filename() {
        // A bare custom filename (no directory component) is also user-owned
        // and must be preserved by the Some arm.
        let input = r#"model_provider = "custom"
model = "glm-5"
model_catalog_json = "my-custom-catalog.json"
"#;
        let catalog_path = Path::new("/tmp/cc-switch-model-catalog.json");
        let result = set_codex_model_catalog_json_field(input, Some(catalog_path)).unwrap();
        let parsed: toml::Value = toml::from_str(&result).unwrap();
        assert_eq!(
            parsed.get("model_catalog_json").and_then(|v| v.as_str()),
            Some("my-custom-catalog.json"),
            "Some arm should NOT clobber a relative user-owned catalog"
        );
    }

    #[test]
    fn resolve_catalog_path_returns_none_when_config_missing_field() {
        let generated = PathBuf::from("/tmp/.codex/cc-switch-model-catalog.json");
        assert!(resolve_cc_switch_catalog_path("", &generated).is_none());
        assert!(
            resolve_cc_switch_catalog_path("model = \"gpt-5\"", &generated).is_none(),
            "no model_catalog_json field should yield None"
        );
    }

    #[test]
    fn resolve_catalog_path_accepts_cc_switch_owned_file() {
        let generated = PathBuf::from("/tmp/.codex/cc-switch-model-catalog.json");
        let config = r#"model_catalog_json = "/tmp/.codex/cc-switch-model-catalog.json"
"#;
        let resolved = resolve_cc_switch_catalog_path(config, &generated).expect("path resolves");
        assert_eq!(resolved, generated);
    }

    #[test]
    fn resolve_catalog_path_rejects_user_owned_external_file() {
        let generated = PathBuf::from("/tmp/.codex/cc-switch-model-catalog.json");
        let config = r#"model_catalog_json = "/Users/me/.codex/my-handwritten-catalog.json"
"#;
        assert!(
            resolve_cc_switch_catalog_path(config, &generated).is_none(),
            "external catalog files should be left alone"
        );
    }

    #[test]
    fn build_simplified_catalog_round_trips_user_input() {
        let catalog = r#"{
            "models": [
                { "slug": "deepseek-v4-pro", "display_name": "deepseek-v4-pro", "context_window": 1000000 },
                { "slug": "deepseek-v4-flash", "display_name": "DeepSeek Flash", "context_window": 1000000 }
            ]
        }"#;
        let result = build_simplified_catalog_from_texts("", catalog).expect("entries found");
        let models = result
            .get("models")
            .and_then(Value::as_array)
            .expect("models array");
        assert_eq!(models.len(), 2);

        assert_eq!(
            models[0].get("model").and_then(Value::as_str),
            Some("deepseek-v4-pro")
        );
        assert!(models[0].get("displayName").is_none());
        assert_eq!(
            models[0].get("contextWindow").and_then(Value::as_u64),
            Some(1_000_000)
        );
        assert_eq!(
            models[1].get("displayName").and_then(Value::as_str),
            Some("DeepSeek Flash")
        );
    }

    #[test]
    fn build_simplified_catalog_squashes_default_context_window() {
        let catalog = r#"{
            "models": [{ "slug": "kimi", "display_name": "kimi", "context_window": 128000 }]
        }"#;
        let result = build_simplified_catalog_from_texts("", catalog).expect("entry");
        let entry = &result.get("models").unwrap().as_array().unwrap()[0];
        assert!(
            entry.get("contextWindow").is_none(),
            "default 128_000 should be squashed so the form shows blank"
        );
    }

    #[test]
    fn build_simplified_catalog_respects_explicit_model_context_window() {
        let config = r#"model_context_window = 200000
"#;
        let catalog = r#"{
            "models": [
                { "slug": "a", "display_name": "a", "context_window": 200000 },
                { "slug": "b", "display_name": "b", "context_window": 500000 }
            ]
        }"#;
        let result = build_simplified_catalog_from_texts(config, catalog).expect("entries");
        let models = result.get("models").unwrap().as_array().unwrap();
        assert!(models[0].get("contextWindow").is_none());
        assert_eq!(
            models[1].get("contextWindow").and_then(Value::as_u64),
            Some(500_000)
        );
    }

    #[test]
    fn build_simplified_catalog_squashes_inferred_modalities_and_keeps_overrides() {
        let catalog = r#"{
            "models": [
                { "slug": "gpt-5.4", "input_modalities": ["text", "image"] },
                { "slug": "deepseek-v4-pro", "input_modalities": ["text"] },
                { "slug": "gpt-text-override", "input_modalities": ["text"] },
                { "slug": "deepseek-v4-flash", "input_modalities": ["text", "image"] }
            ]
        }"#;

        let result = build_simplified_catalog_from_texts("", catalog).expect("entries");
        let models = result.get("models").unwrap().as_array().unwrap();

        assert!(
            models[0].get("inputModalities").is_none(),
            "GPT text+image is inferred and must not become a sticky hidden override"
        );
        assert!(
            models[1].get("inputModalities").is_none(),
            "confirmed text-only capability is inferred and must remain registry-driven"
        );
        assert_eq!(
            models[2].get("inputModalities"),
            Some(&json!(["text"])),
            "an unknown model explicitly forced to text-only must round-trip"
        );
        assert_eq!(
            models[3].get("inputModalities"),
            Some(&json!(["text", "image"])),
            "an explicit image override for a registered text-only model must round-trip"
        );
    }

    #[test]
    fn build_simplified_catalog_returns_none_when_unparseable() {
        assert!(build_simplified_catalog_from_texts("", "not json").is_none());
        assert!(build_simplified_catalog_from_texts("", "{}").is_none());
        assert!(
            build_simplified_catalog_from_texts("", r#"{"models": []}"#).is_none(),
            "empty models array should yield None so the field is not inserted at all"
        );
        assert!(
            build_simplified_catalog_from_texts(
                "",
                r#"{"models": [{"display_name": "no slug"}]}"#,
            )
            .is_none(),
            "entries lacking slug are skipped; a fully-skipped catalog yields None"
        );
    }

    #[test]
    fn provider_live_write_projects_model_catalog_to_codex_files() {
        assert_provider_live_write_projects_model_catalog_to_codex_files(true, "deepseek-v4-flash");
    }

    #[test]
    fn provider_live_write_uses_static_model_template_without_codex_cache() {
        assert_provider_live_write_projects_model_catalog_to_codex_files(false, "deepseek-v4-pro");
    }

    fn assert_provider_live_write_projects_model_catalog_to_codex_files(
        seed_model_cache: bool,
        model_id: &str,
    ) {
        let _guard = lock_test_home_and_settings();
        let temp_home = TempDir::new().expect("create temp home");
        let codex_dir = temp_home.path().join(".codex");
        fs::create_dir_all(&codex_dir).expect("create codex dir");
        set_test_home_override(Some(temp_home.path()));
        let _settings = SettingsGuard::with_codex_config_dir(Some(codex_dir.to_str().unwrap()));
        let _env = CodexHomeEnvGuard::new(None);

        if seed_model_cache {
            write_json_file(
                &codex_dir.join("models_cache.json"),
                &json!({ "models": [test_codex_model_template()] }),
            )
            .expect("seed model cache");
        }

        let settings = json!({
            "auth": { "OPENAI_API_KEY": "sk-test" },
            "config": r#"model_provider = "vendor"
model_context_window = 128000

[model_providers.vendor]
base_url = "https://vendor.example/v1"
wire_api = "responses"
"#,
            "modelCatalog": {
                "models": [
                    {
                        "model": model_id,
                        "displayName": "DeepSeek V4",
                        "contextWindow": "64000"
                    }
                ]
            }
        });
        let auth = settings.get("auth").expect("auth");
        let config_text = settings.get("config").and_then(Value::as_str);

        write_codex_provider_live_with_catalog(
            &settings,
            Some("custom"),
            auth,
            config_text,
            CodexCatalogToolProfile::ProxyChat,
        )
        .expect("write Codex live config with catalog");

        let live_config = fs::read_to_string(get_codex_config_path()).expect("read config.toml");
        let parsed: toml::Value = toml::from_str(&live_config).expect("parse config.toml");
        assert_eq!(
            parsed
                .get("model_catalog_json")
                .and_then(toml::Value::as_str),
            Some(CC_SWITCH_CODEX_MODEL_CATALOG_FILENAME)
        );
        let generated_catalog: Value = serde_json::from_str(
            &fs::read_to_string(get_codex_model_catalog_path()).expect("read catalog"),
        )
        .expect("parse generated catalog");
        let model = generated_catalog
            .get("models")
            .and_then(Value::as_array)
            .and_then(|models| models.first())
            .expect("generated model");
        assert_eq!(model.get("slug").and_then(Value::as_str), Some(model_id));
        assert_eq!(
            model.get("display_name").and_then(Value::as_str),
            Some("DeepSeek V4")
        );
        assert_eq!(
            model.get("context_window").and_then(Value::as_u64),
            Some(64_000)
        );

        let live_settings =
            read_codex_live_settings_with_model_catalog().expect("read live settings");
        assert_eq!(
            live_settings
                .pointer("/modelCatalog/models/0/model")
                .and_then(Value::as_str),
            Some(model_id)
        );

        set_test_home_override(None);
    }

    #[test]
    fn restore_backfill_moves_bearer_token_back_to_auth() {
        let mut live_settings = json!({
            "auth": {
                "auth_mode": "chatgpt",
                "tokens": {
                    "access_token": "oauth-access"
                }
            },
            "config": r#"model_provider = "vendor_alpha"
model = "gpt-5.4"

[model_providers.vendor_alpha]
name = "Vendor Alpha"
base_url = "https://alpha.example/v1"
wire_api = "responses"
experimental_bearer_token = "sk-live"
"#
        });
        let template_settings = json!({
            "auth": {
                "OPENAI_API_KEY": "sk-template"
            }
        });

        restore_codex_settings_for_backfill(&mut live_settings, &template_settings, true)
            .expect("restore settings");
        assert_eq!(
            live_settings
                .get("auth")
                .and_then(|auth| auth.get("OPENAI_API_KEY"))
                .and_then(Value::as_str),
            Some("sk-live")
        );
        let config_text = live_settings
            .get("config")
            .and_then(Value::as_str)
            .expect("config text");
        assert!(
            !config_text.contains("experimental_bearer_token"),
            "stored provider config should not keep live bearer tokens"
        );
    }

    #[test]
    fn restore_backfill_preserves_model_catalog_from_template() {
        let mut live_settings = json!({
            "auth": {
                "OPENAI_API_KEY": "sk-live"
            },
            "config": "model = \"gpt-5.4\"\n"
        });
        let template_settings = json!({
            "auth": {
                "OPENAI_API_KEY": "sk-template"
            },
            "modelCatalog": {
                "models": [
                    {
                        "model": "deepseek-v4-flash",
                        "displayName": "DeepSeek V4 Flash"
                    }
                ]
            }
        });

        restore_codex_settings_for_backfill(&mut live_settings, &template_settings, true)
            .expect("restore settings");
        assert_eq!(
            live_settings
                .pointer("/modelCatalog/models/0/model")
                .and_then(Value::as_str),
            Some("deepseek-v4-flash")
        );
    }

    #[test]
    fn should_not_restore_provider_token_for_oauth_only_template() {
        let oauth_template = json!({
            "auth": {
                "auth_mode": "chatgpt",
                "tokens": {
                    "access_token": "oauth-access"
                }
            }
        });
        let api_key_template = json!({
            "auth": {
                "OPENAI_API_KEY": "sk-test"
            }
        });

        assert!(
            !should_restore_codex_provider_token_for_backfill(Some("custom"), &oauth_template),
            "OAuth-only templates should not backfill bearer tokens into OPENAI_API_KEY"
        );
        assert!(
            should_restore_codex_provider_token_for_backfill(Some("custom"), &api_key_template),
            "custom API-key providers should still restore provider bearer tokens"
        );
        assert!(
            !should_restore_codex_provider_token_for_backfill(Some("official"), &api_key_template),
            "official providers should never restore third-party bearer tokens"
        );
    }
}

pub(crate) fn extract_codex_auth_user_identity(auth: &Value) -> Option<String> {
    let id_token = auth.pointer("/tokens/id_token")?.as_str()?;
    extract_codex_id_token_user_identity(id_token)
}

pub(crate) fn extract_codex_id_token_user_identity(id_token: &str) -> Option<String> {
    extract_codex_id_token_subject(id_token).map(|subject| format!("sub:{subject}"))
}

pub(crate) fn extract_codex_id_token_subject(id_token: &str) -> Option<String> {
    let mut segments = id_token.split('.');
    let header = segments.next()?;
    let payload = segments.next()?;
    segments.next()?;
    if segments.next().is_some() {
        return None;
    }

    let header: Value = URL_SAFE_NO_PAD
        .decode(header)
        .ok()
        .and_then(|decoded| serde_json::from_slice(&decoded).ok())?;
    header
        .get("alg")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())?;

    let claims: Value = URL_SAFE_NO_PAD
        .decode(payload)
        .ok()
        .and_then(|decoded| serde_json::from_slice(&decoded).ok())?;
    claims
        .get("sub")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

#[cfg(test)]
pub(crate) fn test_codex_id_token(subject: &str) -> String {
    let header = URL_SAFE_NO_PAD.encode(br#"{"alg":"none"}"#);
    let payload = URL_SAFE_NO_PAD.encode(json!({ "sub": subject }).to_string());
    format!("{header}.{payload}.")
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CodexResolvedAuthMode {
    ApiKey,
    Chatgpt,
    ChatgptAuthTokens,
    Headers,
    AgentIdentity,
    PersonalAccessToken,
    BedrockApiKey,
    BedrockAccessKeys,
    /// An `auth_mode` string Codex's serde rejects (`rename_all =
    /// "lowercase"` plus explicit camelCase renames, exact match): the whole
    /// file fails to load, which Codex reports as signed out.
    Unrecognized,
}

fn codex_auth_resolved_mode(auth: &serde_json::Map<String, Value>) -> CodexResolvedAuthMode {
    let present = |key: &str| auth.get(key).is_some_and(|value| !value.is_null());

    // `auth_mode: null` deserializes to `None` (serde default) and falls
    // through to the implicit precedence below.
    if let Some(mode) = auth.get("auth_mode").filter(|value| !value.is_null()) {
        return match mode.as_str() {
            Some("apikey") => CodexResolvedAuthMode::ApiKey,
            Some("chatgpt") => CodexResolvedAuthMode::Chatgpt,
            Some("chatgptAuthTokens") => CodexResolvedAuthMode::ChatgptAuthTokens,
            Some("headers") => CodexResolvedAuthMode::Headers,
            Some("agentIdentity") => CodexResolvedAuthMode::AgentIdentity,
            Some("personalAccessToken") => CodexResolvedAuthMode::PersonalAccessToken,
            Some("bedrockApiKey") => CodexResolvedAuthMode::BedrockApiKey,
            Some("bedrockAccessKeys") => CodexResolvedAuthMode::BedrockAccessKeys,
            _ => CodexResolvedAuthMode::Unrecognized,
        };
    }
    if present("personal_access_token") {
        return CodexResolvedAuthMode::PersonalAccessToken;
    }
    if present("bedrock_api_key") {
        return CodexResolvedAuthMode::BedrockApiKey;
    }
    if present("bedrock_access_keys") {
        return CodexResolvedAuthMode::BedrockAccessKeys;
    }
    if present("OPENAI_API_KEY") {
        return CodexResolvedAuthMode::ApiKey;
    }
    CodexResolvedAuthMode::Chatgpt
}

/// True when Codex would load `auth` as a signed-in OpenAI account for a
/// `requires_openai_auth` provider — the state its login screen and
/// `ConfiguredModelProvider::account_state` (0.149+) go by. The auth mode is
/// resolved exactly as Codex does (`codex_auth_resolved_mode`) and only then
/// is the matching credential checked, so a Bedrock credential outranks a
/// stale `OPENAI_API_KEY` sitting next to it just as it does in Codex, where
/// that probe returns `UnsupportedBedrockApiKeyAuth` and fails TUI startup.
/// Modes Codex cannot load from storage (`headers`, unrecognized) are signed
/// out. The credential must be non-blank (stricter than Codex's `is_some`,
/// erring toward "signed out"); metadata such as `last_refresh` never counts.
pub fn codex_auth_has_openai_account_material(auth: &Value) -> bool {
    let Some(obj) = auth.as_object() else {
        return false;
    };

    let value_present = |value: &Value| match value {
        Value::Null => false,
        Value::String(text) => !text.trim().is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(map) => !map.is_empty(),
        _ => true,
    };
    let has = |key: &str| obj.get(key).is_some_and(value_present);

    match codex_auth_resolved_mode(obj) {
        CodexResolvedAuthMode::ApiKey => extract_codex_auth_api_key(auth).is_some(),
        CodexResolvedAuthMode::PersonalAccessToken => has("personal_access_token"),
        CodexResolvedAuthMode::AgentIdentity => has("agent_identity"),
        CodexResolvedAuthMode::Chatgpt | CodexResolvedAuthMode::ChatgptAuthTokens => obj
            .get("tokens")
            .and_then(Value::as_object)
            .is_some_and(|tokens| {
                ["id_token", "access_token", "refresh_token"]
                    .iter()
                    .any(|key| tokens.get(*key).is_some_and(value_present))
            }),
        CodexResolvedAuthMode::Headers
        | CodexResolvedAuthMode::BedrockApiKey
        | CodexResolvedAuthMode::BedrockAccessKeys
        | CodexResolvedAuthMode::Unrecognized => false,
    }
}

/// Where Codex keeps CLI auth, per the top-level `cli_auth_credentials_store`
/// key (`codex-rs/config/src/types.rs`, serde lowercase; unset = `file`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CodexAuthStoreMode {
    /// `auth.json` is the only store — the file decides login state.
    File,
    /// Keyring only; `auth.json` is never read and is deleted after a save.
    Keyring,
    /// Keyring first, `auth.json` as fallback for both load and save.
    Auto,
    /// In-process only; nothing on disk is ever a login.
    Ephemeral,
    /// Unparsable config or a value Codex would reject.
    Unknown,
}

pub(crate) fn codex_config_auth_store_mode(config_text: &str) -> CodexAuthStoreMode {
    if !config_text.contains("cli_auth_credentials_store") {
        return CodexAuthStoreMode::File;
    }
    let Ok(doc) = config_text.parse::<DocumentMut>() else {
        return CodexAuthStoreMode::Unknown;
    };
    match doc
        .get("cli_auth_credentials_store")
        .and_then(|item| item.as_str())
    {
        None => CodexAuthStoreMode::File,
        Some("file") => CodexAuthStoreMode::File,
        Some("keyring") => CodexAuthStoreMode::Keyring,
        Some("auto") => CodexAuthStoreMode::Auto,
        Some("ephemeral") => CodexAuthStoreMode::Ephemeral,
        Some(_) => CodexAuthStoreMode::Unknown,
    }
}

/// True only when the auth carries material Codex itself authenticates with
/// ahead of the API-key fallback: OAuth tokens or another first-class login
/// carrier. Unlike `codex_auth_has_oauth_login_material`, pure metadata such
/// as `last_refresh` or `tokens.account_id` does NOT count — metadata must not
/// shield a stale third-party `OPENAI_API_KEY` from post-switch cleanup.
pub fn codex_auth_has_credential_login_material(auth: &Value) -> bool {
    let Some(obj) = auth.as_object() else {
        return false;
    };

    let value_present = |value: &Value| match value {
        Value::Null => false,
        Value::String(text) => !text.trim().is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(map) => !map.is_empty(),
        _ => true,
    };

    if ["personal_access_token", "agent_identity", "bedrock_api_key"]
        .iter()
        .any(|key| obj.get(*key).is_some_and(value_present))
    {
        return true;
    }

    obj.get("tokens")
        .and_then(Value::as_object)
        .is_some_and(|tokens| {
            ["id_token", "access_token", "refresh_token"]
                .iter()
                .any(|key| tokens.get(*key).is_some_and(value_present))
        })
}

/// True when live `auth.json` is the shape a preserve-off third-party switch
/// leaves behind: an `OPENAI_API_KEY` (possibly alongside metadata like
/// `auth_mode` / `last_refresh`) with no real login credential next to it.
pub fn codex_live_auth_is_stale_third_party_residue(live_auth: &Value) -> bool {
    if codex_auth_has_credential_login_material(live_auth) {
        return false;
    }
    live_auth
        .get("OPENAI_API_KEY")
        .and_then(Value::as_str)
        .map(str::trim)
        .is_some_and(|key| !key.is_empty())
}

#[cfg(test)]
mod upstream_login_tests {
    use super::*;
    #[test]
    fn openai_account_material_mirrors_codex_account_probe() {
        assert!(codex_auth_has_openai_account_material(&json!({
            "OPENAI_API_KEY": "sk-test"
        })));
        assert!(codex_auth_has_openai_account_material(&json!({
            "auth_mode": "chatgpt",
            "tokens": { "access_token": "acc" }
        })));
        assert!(codex_auth_has_openai_account_material(&json!({
            "personal_access_token": "pat"
        })));
        // Bedrock credentials make account_state() fail on a
        // requires_openai_auth provider, so they must not count as a login.
        assert!(!codex_auth_has_openai_account_material(&json!({
            "bedrock_api_key": "bedrock"
        })));
        assert!(!codex_auth_has_openai_account_material(&json!({
            "last_refresh": "2026-09-01T00:00:00Z",
            "tokens": { "account_id": "acct" }
        })));
        assert!(!codex_auth_has_openai_account_material(&json!({
            "OPENAI_API_KEY": "   "
        })));

        // Precedence mirrors AuthDotJson::resolved_mode: an implicit Bedrock
        // credential outranks a leftover OPENAI_API_KEY, so the pair is still
        // Bedrock and must not be promoted to an OpenAI login.
        assert!(!codex_auth_has_openai_account_material(&json!({
            "OPENAI_API_KEY": "sk-stale",
            "bedrock_api_key": "bedrock"
        })));
        assert!(!codex_auth_has_openai_account_material(&json!({
            "OPENAI_API_KEY": "sk-stale",
            "bedrock_access_keys": { "access_key_id": "a", "secret_access_key": "s" }
        })));
        // An explicit auth_mode wins outright, in both directions.
        assert!(!codex_auth_has_openai_account_material(&json!({
            "auth_mode": "bedrockApiKey",
            "OPENAI_API_KEY": "sk-stale",
            "bedrock_api_key": "bedrock"
        })));
        assert!(codex_auth_has_openai_account_material(&json!({
            "auth_mode": "apikey",
            "OPENAI_API_KEY": "sk-live",
            "bedrock_api_key": "bedrock"
        })));
        // personal_access_token outranks the API key even when blank: Codex
        // then attempts PAT auth with nothing and ends up signed out.
        assert!(!codex_auth_has_openai_account_material(&json!({
            "personal_access_token": "",
            "OPENAI_API_KEY": "sk-live"
        })));
        // agent_identity only counts under an explicit mode; implicitly the
        // payload resolves to ChatGPT, which has no tokens here.
        assert!(!codex_auth_has_openai_account_material(&json!({
            "agent_identity": "jwt"
        })));
        assert!(codex_auth_has_openai_account_material(&json!({
            "auth_mode": "agentIdentity",
            "agent_identity": "jwt"
        })));
        // `auth_mode: null` is absent to serde; a string it rejects fails the
        // whole load (exact-match, so casing matters); headers auth cannot be
        // loaded from storage at all.
        assert!(codex_auth_has_openai_account_material(&json!({
            "auth_mode": null,
            "OPENAI_API_KEY": "sk-live"
        })));
        assert!(!codex_auth_has_openai_account_material(&json!({
            "auth_mode": "ApiKey",
            "OPENAI_API_KEY": "sk-live"
        })));
        assert!(!codex_auth_has_openai_account_material(&json!({
            "auth_mode": "headers",
            "OPENAI_API_KEY": "sk-live"
        })));
    }
    #[test]
    fn auth_store_mode_reads_top_level_cli_auth_credentials_store() {
        assert_eq!(
            codex_config_auth_store_mode("model = \"gpt-5\"\n"),
            CodexAuthStoreMode::File
        );
        assert_eq!(
            codex_config_auth_store_mode("cli_auth_credentials_store = \"file\"\n"),
            CodexAuthStoreMode::File
        );
        assert_eq!(
            codex_config_auth_store_mode("cli_auth_credentials_store = \"keyring\"\n"),
            CodexAuthStoreMode::Keyring
        );
        assert_eq!(
            codex_config_auth_store_mode("cli_auth_credentials_store = \"auto\"\n"),
            CodexAuthStoreMode::Auto
        );
        assert_eq!(
            codex_config_auth_store_mode("cli_auth_credentials_store = \"ephemeral\"\n"),
            CodexAuthStoreMode::Ephemeral
        );
        // Codex's serde is lowercase-only; anything else fails its load.
        assert_eq!(
            codex_config_auth_store_mode("cli_auth_credentials_store = \"Keyring\"\n"),
            CodexAuthStoreMode::Unknown
        );
        // Only the top-level key counts.
        assert_eq!(
            codex_config_auth_store_mode(
                "[model_providers.x]\ncli_auth_credentials_store = \"keyring\"\n"
            ),
            CodexAuthStoreMode::File
        );
    }
    #[test]
    fn credential_login_material_only_counts_real_credentials() {
        assert!(codex_auth_has_credential_login_material(&json!({
            "tokens": { "access_token": "t" }
        })));
        assert!(codex_auth_has_credential_login_material(&json!({
            "tokens": { "refresh_token": "r" }
        })));
        assert!(codex_auth_has_credential_login_material(&json!({
            "personal_access_token": "pat"
        })));

        // API key and pure metadata are not credentials in this predicate's
        // sense — they must not shield a stale key from cleanup.
        assert!(!codex_auth_has_credential_login_material(&json!({
            "OPENAI_API_KEY": "sk-x"
        })));
        assert!(!codex_auth_has_credential_login_material(&json!({
            "OPENAI_API_KEY": "sk-x",
            "last_refresh": "2026-01-01T00:00:00Z",
            "tokens": { "account_id": "acct-meta-only" }
        })));
        assert!(!codex_auth_has_credential_login_material(&json!({})));
    }
    #[test]
    fn stale_third_party_residue_detection() {
        // Shapes a preserve-off third-party switch leaves behind: cleared.
        assert!(codex_live_auth_is_stale_third_party_residue(&json!({
            "OPENAI_API_KEY": "sk-third-party"
        })));
        assert!(codex_live_auth_is_stale_third_party_residue(&json!({
            "auth_mode": "apikey",
            "OPENAI_API_KEY": "sk-third-party"
        })));
        assert!(codex_live_auth_is_stale_third_party_residue(&json!({
            "OPENAI_API_KEY": "sk-third-party",
            "last_refresh": "2026-01-01T00:00:00Z",
            "tokens": { "account_id": "acct-meta-only" }
        })));

        // Anything carrying a real credential must survive untouched.
        assert!(!codex_live_auth_is_stale_third_party_residue(&json!({
            "OPENAI_API_KEY": "sk-x",
            "tokens": { "access_token": "t" }
        })));
        assert!(!codex_live_auth_is_stale_third_party_residue(&json!({
            "auth_mode": "chatgpt",
            "OPENAI_API_KEY": null,
            "tokens": { "access_token": "official-oauth-token" }
        })));

        // Nothing to clear.
        assert!(!codex_live_auth_is_stale_third_party_residue(&json!({})));
        assert!(!codex_live_auth_is_stale_third_party_residue(&json!({
            "OPENAI_API_KEY": ""
        })));
    }
}
