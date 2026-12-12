use serde_json::{json, Map, Value};

use super::*;
use crate::live::project::agy::{direct_patch, AgyProjection, WIRE_GENAI, WIRE_OPENAI};

fn single_line_string(value: &Value, field: &str) -> Result<String, AppError> {
    let text = value.as_str().ok_or_else(|| {
        AppError::localized(
            "provider.agy.invalid_field_type",
            format!("Antigravity 字段 `{field}` 必须是字符串"),
            format!("Antigravity field `{field}` must be a string"),
        )
    })?;
    if text.contains('\n') || text.contains('\r') {
        return Err(AppError::localized(
            "provider.agy.multiline_field",
            format!("Antigravity 字段 `{field}` 不能包含换行符"),
            format!("Antigravity field `{field}` must not contain newlines"),
        ));
    }
    Ok(text.trim().to_string())
}

fn validate_gateway_url(raw: &str) -> Result<(), AppError> {
    let parsed = url::Url::parse(raw).map_err(|err| {
        AppError::localized(
            "provider.agy.invalid_base_url",
            format!("Antigravity Base URL 无效: {err}"),
            format!("Invalid Antigravity Base URL: {err}"),
        )
    })?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(AppError::localized(
            "provider.agy.invalid_base_url_scheme",
            "Antigravity Base URL 必须使用 http 或 https 协议",
            "Antigravity Base URL must use http or https",
        ));
    }
    Ok(())
}

pub(crate) fn is_official_agy(provider: &Provider) -> bool {
    if let Some(category) = provider
        .category
        .as_deref()
        .map(str::trim)
        .filter(|c| !c.is_empty())
    {
        return category == "official";
    }
    let obj = provider.settings_config.as_object();
    let has_api_key = obj
        .and_then(|o| o.get("env"))
        .and_then(|env| env.get("GEMINI_API_KEY"))
        .and_then(Value::as_str)
        .is_some_and(|key| !key.trim().is_empty());
    let has_base_url = obj
        .and_then(|o| o.get("env"))
        .and_then(|env| env.get("GOOGLE_GEMINI_BASE_URL"))
        .and_then(Value::as_str)
        .is_some_and(|url| !url.trim().is_empty());
    let has_gateway = obj
        .and_then(|o| o.get("gateway"))
        .and_then(Value::as_object)
        .is_some_and(|gw| !gw.is_empty());
    !has_api_key && !has_base_url && !has_gateway
}

pub(crate) fn validate_agy_provider(provider: &Provider) -> Result<(), AppError> {
    let obj = provider.settings_config.as_object().ok_or_else(|| {
        AppError::localized(
            "provider.agy.settings_not_object",
            "Antigravity 配置必须是 JSON 对象",
            "Antigravity settings must be a JSON object",
        )
    })?;

    if let Some(env_val) = obj.get("env") {
        let env = env_val.as_object().ok_or_else(|| {
            AppError::localized(
                "provider.agy.env_not_object",
                "Antigravity `env` 字段必须是 JSON 对象",
                "Antigravity `env` field must be a JSON object",
            )
        })?;
        if let Some(key) = env.get("GEMINI_API_KEY") {
            let _ = single_line_string(key, "env.GEMINI_API_KEY")?;
        }
        if let Some(url) = env.get("GOOGLE_GEMINI_BASE_URL") {
            let trimmed = single_line_string(url, "env.GOOGLE_GEMINI_BASE_URL")?;
            if !trimmed.is_empty() {
                validate_gateway_url(&trimmed)?;
            }
        }
    }

    if let Some(gateway_val) = obj.get("gateway") {
        let gateway = gateway_val.as_object().ok_or_else(|| {
            AppError::localized(
                "provider.agy.gateway_not_object",
                "Antigravity `gateway` 字段必须是 JSON 对象",
                "Antigravity `gateway` field must be a JSON object",
            )
        })?;
        if let Some(protocol) = gateway.get("wireProtocol") {
            let p = single_line_string(protocol, "gateway.wireProtocol")?;
            if !p.is_empty() && p != WIRE_GENAI && p != WIRE_OPENAI {
                return Err(AppError::localized(
                    "provider.agy.invalid_wire_protocol",
                    format!("Antigravity 协议无效: {p}（仅支持 genai 或 openai）"),
                    format!("Invalid Antigravity wireProtocol: {p} (expected genai or openai)"),
                ));
            }
        }
        if let Some(cert) = gateway.get("caCertPath") {
            let _ = single_line_string(cert, "gateway.caCertPath")?;
        }
        if let Some(default_model) = gateway.get("defaultModel") {
            let _ = single_line_string(default_model, "gateway.defaultModel")?;
        }
        if let Some(models) = gateway.get("models") {
            let arr = models.as_array().ok_or_else(|| {
                AppError::localized(
                    "provider.agy.models_not_array",
                    "Antigravity `gateway.models` 必须是数组",
                    "Antigravity `gateway.models` must be an array",
                )
            })?;
            for (idx, item) in arr.iter().enumerate() {
                let _ = single_line_string(item, &format!("gateway.models[{idx}]"))?;
            }
        }
        if let Some(headers) = gateway.get("customHeaders") {
            let map = headers.as_object().ok_or_else(|| {
                AppError::localized(
                    "provider.agy.custom_headers_not_object",
                    "Antigravity `gateway.customHeaders` 必须是 JSON 对象",
                    "Antigravity `gateway.customHeaders` must be a JSON object",
                )
            })?;
            for (k, v) in map {
                let _ = single_line_string(v, &format!("gateway.customHeaders.{k}"))?;
            }
        }
    }

    if !is_official_agy(provider) {
        let key_ok = obj
            .get("env")
            .and_then(|v| v.get("GEMINI_API_KEY"))
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty());
        if !key_ok {
            return Err(AppError::localized(
                "provider.agy.missing_api_key",
                "第三方 Antigravity 供应商必须填写 GEMINI_API_KEY",
                "Third-party Antigravity provider requires GEMINI_API_KEY",
            ));
        }
    }

    Ok(())
}

pub(crate) fn provider_settings_from_live_gateway(live: &Value) -> Value {
    let Some(gw) = live.get("gateway").and_then(Value::as_object) else {
        return json!({});
    };
    if gw.get("enabled").and_then(Value::as_bool) != Some(true) {
        return json!({});
    }

    let mut env = Map::new();
    let api_key = gw
        .get("apiKey")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| {
            gw.get("customHeaders")
                .and_then(Value::as_object)
                .and_then(|headers| {
                    headers.iter().find_map(|(k, v)| {
                        k.eq_ignore_ascii_case(crate::live::project::agy::GOOG_API_KEY_HEADER)
                            .then(|| v.as_str().map(str::trim).filter(|s| !s.is_empty()))
                            .flatten()
                            .map(str::to_string)
                    })
                })
        });
    if let Some(key) = api_key {
        env.insert("GEMINI_API_KEY".into(), json!(key));
    }
    if let Some(url) = gw
        .get("url")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        env.insert("GOOGLE_GEMINI_BASE_URL".into(), json!(url));
    }

    let mut gateway = Map::new();
    if let Some(protocol) = gw.get("wireProtocol").and_then(Value::as_str) {
        gateway.insert("wireProtocol".into(), json!(protocol));
    }
    if let Some(headers) = gw.get("customHeaders").and_then(Value::as_object) {
        let mut preserved = Map::new();
        for (k, v) in headers {
            if !k.eq_ignore_ascii_case(crate::live::project::agy::GOOG_API_KEY_HEADER) {
                preserved.insert(k.clone(), v.clone());
            }
        }
        if !preserved.is_empty() {
            gateway.insert("customHeaders".into(), Value::Object(preserved));
        }
    }
    if let Some(ca_cert) = live
        .get("caCertPath")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        gateway.insert("caCertPath".into(), json!(ca_cert));
    }
    if let Some(models) = live.get("models").and_then(Value::as_object) {
        if let Some(default_id) = models.get("defaultModelId").and_then(Value::as_str) {
            gateway.insert("defaultModel".into(), json!(default_id));
        }
        if let Some(list) = models.get("list").and_then(Value::as_array) {
            let mut ids = Vec::new();
            let mut model_options = Map::new();
            for item in list {
                let Some(id) = item
                    .get("modelId")
                    .or_else(|| item.get("id"))
                    .and_then(Value::as_str)
                else {
                    continue;
                };
                ids.push(json!(id));
                if let Some(obj) = item.as_object() {
                    let mut opts = Map::new();
                    for key in [
                        "displayName",
                        "maxTokens",
                        "maxOutputTokens",
                        "supportsThinking",
                        "supportsImages",
                        "effortVariants",
                    ] {
                        if let Some(val) = obj.get(key) {
                            opts.insert(key.to_string(), val.clone());
                        }
                    }
                    if !opts.is_empty() {
                        model_options.insert(id.to_string(), Value::Object(opts));
                    }
                }
            }
            if !ids.is_empty() {
                gateway.insert("models".into(), Value::Array(ids));
            }
            if !model_options.is_empty() {
                gateway.insert("modelOptions".into(), Value::Object(model_options));
            }
        }
    }

    let mut root = Map::new();
    if !env.is_empty() {
        root.insert("env".into(), Value::Object(env));
    }
    if !gateway.is_empty() {
        root.insert("gateway".into(), Value::Object(gateway));
    }
    Value::Object(root)
}

impl ProviderService {
    pub(super) fn prepare_switch_agy(
        config: &mut MultiAppConfig,
        provider_id: &str,
        _effective_current_provider: Option<&str>,
    ) -> Result<Provider, AppError> {
        let provider = config
            .get_manager(&AppType::Agy)
            .ok_or_else(|| Self::app_not_found(&AppType::Agy))?
            .providers
            .get(provider_id)
            .cloned()
            .ok_or_else(|| {
                AppError::localized(
                    "provider.not_found",
                    format!("供应商不存在: {provider_id}"),
                    format!("Provider not found: {provider_id}"),
                )
            })?;

        if let Some(manager) = config.get_manager_mut(&AppType::Agy) {
            manager.current = provider_id.to_string();
        }

        Ok(provider)
    }

    pub(super) fn prepare_agy_live_write(
        provider: &Provider,
        previous_provider: Option<&Provider>,
        force_sync: bool,
    ) -> Result<PreparedLiveWrite, AppError> {
        if !force_sync && !crate::sync_policy::should_sync_live(&AppType::Agy) {
            return Ok(PreparedLiveWrite::Noop);
        }
        validate_agy_provider(provider)?;
        let official = is_official_agy(provider);
        let target = AgyProjection::of(&provider.settings_config, official);
        if target.is_login() && !crate::agy_config::gateway_config_path().exists() {
            return Ok(PreparedLiveWrite::Noop);
        }
        let prev =
            previous_provider.map(|p| AgyProjection::of(&p.settings_config, is_official_agy(p)));
        Ok(PreparedLiveWrite::Agy {
            patch: direct_patch(prev.as_ref(), &target),
        })
    }

    pub(crate) fn write_agy_live_force(provider: &Provider) -> Result<(), AppError> {
        let prepared = Self::prepare_agy_live_write(provider, None, true)?;
        Self::apply_agy_live_write(&prepared)
    }

    pub(super) fn apply_agy_live_write(prepared: &PreparedLiveWrite) -> Result<(), AppError> {
        key_field_live::apply(prepared, None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TestEnvGuard;
    use serial_test::serial;
    use tempfile::TempDir;

    #[test]
    fn is_official_agy_and_validation_rules() {
        let mut official_tagged = Provider::with_id(
            "official".into(),
            "Antigravity Official".into(),
            json!({}),
            None,
        );
        official_tagged.category = Some("official".into());
        assert!(is_official_agy(&official_tagged));
        validate_agy_provider(&official_tagged).expect("official tagged row validates");

        let untagged_empty = Provider::with_id("empty".into(), "Empty".into(), json!({}), None);
        assert!(is_official_agy(&untagged_empty));
        validate_agy_provider(&untagged_empty).expect("untagged empty row validates");

        let mut custom_missing_key =
            Provider::with_id("custom".into(), "Custom".into(), json!({}), None);
        custom_missing_key.category = Some("custom".into());
        assert!(!is_official_agy(&custom_missing_key));
        assert!(validate_agy_provider(&custom_missing_key).is_err());

        let url_without_key = Provider::with_id(
            "url-only".into(),
            "URL Only".into(),
            json!({ "env": { "GOOGLE_GEMINI_BASE_URL": "https://relay.example" } }),
            None,
        );
        assert!(!is_official_agy(&url_without_key));
        assert!(validate_agy_provider(&url_without_key).is_err());

        let gateway_without_key = Provider::with_id(
            "gw-only".into(),
            "GW Only".into(),
            json!({ "gateway": { "wireProtocol": "openai" } }),
            None,
        );
        assert!(!is_official_agy(&gateway_without_key));
        assert!(validate_agy_provider(&gateway_without_key).is_err());

        let mut valid_gateway = Provider::with_id(
            "gw".into(),
            "GW".into(),
            json!({
                "env": {
                    "GEMINI_API_KEY": "sk-agy",
                    "GOOGLE_GEMINI_BASE_URL": "https://relay.example"
                },
                "gateway": {
                    "wireProtocol": "openai",
                    "models": ["claude-opus-4-6"],
                    "defaultModel": "claude-opus-4-6"
                }
            }),
            None,
        );
        valid_gateway.category = Some("custom".into());
        assert!(!is_official_agy(&valid_gateway));
        validate_agy_provider(&valid_gateway).expect("gateway provider validates");
    }

    #[test]
    fn provider_settings_from_live_gateway_extracts_active_gateway_and_header_key() {
        let extracted = provider_settings_from_live_gateway(&json!({
            "gateway": {
                "enabled": true,
                "url": "https://generativelanguage.googleapis.com",
                "apiKey": "",
                "wireProtocol": "genai",
                "customHeaders": {
                    "x-goog-api-key": "AIza-header-key"
                }
            },
            "models": {
                "defaultModelId": "gemini-3.8-flash",
                "list": [{ "id": "gemini-3.8-flash" }]
            },
            "caCertPath": "/tmp/custom-ca.pem"
        }));
        assert_eq!(extracted["env"]["GEMINI_API_KEY"], "AIza-header-key");
        assert_eq!(
            extracted["env"]["GOOGLE_GEMINI_BASE_URL"],
            "https://generativelanguage.googleapis.com"
        );
        assert_eq!(extracted["gateway"]["wireProtocol"], "genai");
        assert_eq!(extracted["gateway"]["defaultModel"], "gemini-3.8-flash");
        assert_eq!(extracted["gateway"]["models"], json!(["gemini-3.8-flash"]));
        assert_eq!(extracted["gateway"]["caCertPath"], "/tmp/custom-ca.pem");
    }

    #[test]
    #[serial]
    fn official_switch_without_live_config_returns_noop() {
        let temp_home = TempDir::new().expect("create temp home");
        let _env = TestEnvGuard::isolated(temp_home.path());
        std::fs::create_dir_all(crate::agy_config::agy_dir()).expect("create agy dir");
        let mut official = Provider::with_id("official".into(), "Official".into(), json!({}), None);
        official.category = Some("official".into());
        let prepared =
            ProviderService::prepare_agy_live_write(&official, None, true).expect("prepare");
        assert!(matches!(prepared, PreparedLiveWrite::Noop));
        assert!(!crate::agy_config::gateway_config_path().exists());
    }
}
