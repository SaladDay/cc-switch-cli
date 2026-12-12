//! Antigravity proxy adapter (`AppType::Agy`).
//!
//! Proxies Antigravity traffic without wire-protocol translation:
//! - `genai` (`/v1beta/...`): sends `Authorization: Bearer <key>` + `x-goog-api-key: <key>`,
//!   or `x-goog-api-key` alone when targeting Google's native Gemini API (`key_only_in_goog_header`).
//! - `openai` (`/v1/...`): sends `Authorization: Bearer <key>`.
//!
//! Only `<model>@effort-<level>` (or direct `@low`..`@max` suffixes understood by
//! `split_effort_marker`) rewrite the endpoint path / reasoning parameter; all other requests are
//! forwarded untouched. Session usage dedup IDs (`agy:<cascade_id>:<step>`) are read-only from
//! `body.labels`.

use reqwest::RequestBuilder;
use serde_json::{json, Value};

use super::{AuthInfo, AuthStrategy, ProviderAdapter};
use crate::live::project::agy::{
    gateway_url, key_only_in_goog_header, row_custom_headers, row_wire_protocol,
    split_effort_marker, GOOGLE_GEMINI_API_URL, GOOG_API_KEY_HEADER, WIRE_OPENAI,
};
use crate::provider::Provider;
use crate::proxy::error::ProxyError;
use crate::services::provider::agy::is_official_agy;

pub struct AgyAdapter;

impl AgyAdapter {
    pub fn new() -> Self {
        Self
    }
}

impl Default for AgyAdapter {
    fn default() -> Self {
        Self::new()
    }
}

fn env_text<'a>(provider: &'a Provider, key: &str) -> Option<&'a str> {
    provider
        .settings_config
        .get("env")?
        .get(key)?
        .as_str()
        .map(str::trim)
        .filter(|text| !text.is_empty())
}

/// Custom headers configured in `gateway.customHeaders` on the Antigravity provider.
pub fn upstream_headers(provider: &Provider) -> Vec<(String, String)> {
    row_custom_headers(&provider.settings_config)
}

/// Validates whether an Antigravity provider can be routed or taken over by the local proxy.
/// Official login accounts, keyless providers, and custom `caCertPath` rows are ineligible.
pub fn is_proxy_eligible(provider: &Provider) -> Result<(), String> {
    if is_official_agy(provider) {
        return Err(
            "Antigravity official login providers cannot use local proxy routing".to_string(),
        );
    }
    if env_text(provider, "GEMINI_API_KEY").is_none() {
        return Err(format!(
            "Antigravity provider '{}' is missing env.GEMINI_API_KEY",
            provider.name
        ));
    }
    if provider
        .settings_config
        .pointer("/gateway/caCertPath")
        .and_then(Value::as_str)
        .is_some_and(|cert| !cert.trim().is_empty())
    {
        return Err(format!(
            "Antigravity provider '{}' uses custom gateway.caCertPath, which cannot be proxied",
            provider.name
        ));
    }
    Ok(())
}

/// Rewrites `<model>@effort-<level>` (or `%40`-encoded `@`) into the upstream model and sets the
/// protocol-native reasoning parameter. Returns `(rewritten_path, level)` only when mutated.
pub fn rewrite_effort_variant(path: &str, body: &mut Value) -> Option<(String, &'static str)> {
    if let Some(rest) = path.strip_prefix("/v1beta/models/") {
        let (model, method) = match rest.split_once(':') {
            Some((model, method)) => (model, Some(method)),
            None => (rest, None),
        };
        let model = model.replace("%40", "@");
        let (base, level) = split_effort_marker(&model)?;
        let rewritten = match method {
            Some(method) => format!("/v1beta/models/{base}:{method}"),
            None => format!("/v1beta/models/{base}"),
        };
        if matches!(method, Some("generateContent" | "streamGenerateContent")) {
            set_thinking_level(body, level);
        }
        return Some((rewritten, level));
    }
    if path == "/v1/chat/completions" {
        let model = body.get("model")?.as_str()?;
        let (base, level) = split_effort_marker(model)?;
        let base = base.to_string();
        let object = body.as_object_mut()?;
        object.insert("model".into(), json!(base));
        object.insert("reasoning_effort".into(), json!(level));
        return Some((path.to_string(), level));
    }
    None
}

/// Extracts the requested model id from `/v1beta/models/<id>[:<method>]` or `body.model`.
pub fn request_model_id(path: &str, body: &Value) -> Option<String> {
    if let Some(rest) = path.strip_prefix("/v1beta/models/") {
        let model = rest.split_once(':').map_or(rest, |(model, _)| model);
        return (!model.is_empty()).then(|| model.replace("%40", "@"));
    }
    if path == "/v1/chat/completions" {
        return body.get("model")?.as_str().map(str::to_string);
    }
    None
}

/// Builds the cross-source dedup id `agy:<cascade_id>:<step>` for GenAI generation calls.
pub fn session_usage_id(path: &str, body: &Value) -> Option<String> {
    let method = path.strip_prefix("/v1beta/models/")?.rsplit_once(':')?.1;
    if !matches!(method, "generateContent" | "streamGenerateContent") {
        return None;
    }
    let labels = body.get("labels")?;
    let session = labels
        .get("cascade_id")?
        .as_str()
        .map(str::trim)
        .filter(|id| !id.is_empty() && !id.contains(':'))?;
    let last = labels.get("last_step_index")?;
    let last = last
        .as_u64()
        .or_else(|| last.as_str().and_then(|text| text.trim().parse().ok()))?;
    Some(format!("agy:{session}:{}", last.checked_add(1)?))
}

fn set_thinking_level(body: &mut Value, level: &str) {
    let level = match level {
        "low" => "LOW",
        "medium" => "MEDIUM",
        "xhigh" => "XHIGH",
        _ => "HIGH",
    };
    let Some(object) = body.as_object_mut() else {
        return;
    };
    let config = object
        .entry("generationConfig")
        .or_insert_with(|| json!({}));
    if !config.is_object() {
        *config = json!({});
    }
    let thinking = config
        .as_object_mut()
        .expect("generationConfig is an object")
        .entry("thinkingConfig")
        .or_insert_with(|| json!({}));
    if !thinking.is_object() {
        *thinking = json!({});
    }
    let thinking = thinking
        .as_object_mut()
        .expect("thinkingConfig is an object");
    thinking.remove("thinkingBudget");
    thinking.insert("thinkingLevel".into(), json!(level));
}

impl ProviderAdapter for AgyAdapter {
    fn name(&self) -> &'static str {
        "Antigravity"
    }

    fn extract_base_url(&self, provider: &Provider) -> Result<String, ProxyError> {
        Ok(gateway_url(
            env_text(provider, "GOOGLE_GEMINI_BASE_URL").unwrap_or(GOOGLE_GEMINI_API_URL),
        ))
    }

    fn extract_auth(&self, provider: &Provider) -> Option<AuthInfo> {
        let key = env_text(provider, "GEMINI_API_KEY")?.to_string();
        let protocol = row_wire_protocol(&provider.settings_config);
        let strategy = if protocol == WIRE_OPENAI {
            AuthStrategy::Bearer
        } else if key_only_in_goog_header(protocol, &self.extract_base_url(provider).ok()?) {
            AuthStrategy::Google
        } else {
            AuthStrategy::GoogleWithBearer
        };
        Some(AuthInfo::new(key, strategy))
    }

    fn build_url(&self, base_url: &str, endpoint: &str) -> String {
        format!(
            "{}/{}",
            base_url.trim_end_matches('/'),
            endpoint.trim_start_matches('/')
        )
    }

    fn add_auth_headers(&self, mut request: RequestBuilder, auth: &AuthInfo) -> RequestBuilder {
        if auth.strategy != AuthStrategy::Google {
            request = request.header("Authorization", format!("Bearer {}", auth.api_key));
        }
        if matches!(
            auth.strategy,
            AuthStrategy::Google | AuthStrategy::GoogleWithBearer
        ) {
            request = request.header(GOOG_API_KEY_HEADER, &auth.api_key);
        }
        request
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proxy::http_client;
    use serde_json::json;

    fn row(settings: serde_json::Value) -> Provider {
        Provider::with_id("relay".into(), "Relay".into(), settings, None)
    }

    fn built_header_names(provider: &Provider) -> Vec<String> {
        let adapter = AgyAdapter::new();
        let auth = adapter.extract_auth(provider).expect("extract auth");
        let client = http_client::direct_client();
        let req = adapter
            .add_auth_headers(client.post("https://example.test/v1beta/models"), &auth)
            .build()
            .expect("build reqwest request");
        req.headers()
            .keys()
            .map(|name| name.as_str().to_string())
            .collect()
    }

    #[test]
    fn request_model_id_reads_genai_and_openai_paths() {
        let body = json!({"contents": []});
        let path = "/v1beta/models/gemini-3.5-flash%40high:streamGenerateContent";
        assert_eq!(
            request_model_id(path, &body).as_deref(),
            Some("gemini-3.5-flash@high")
        );
        assert_eq!(request_model_id("/v1beta/models", &body), None);

        let openai_body = json!({"model": "deepseek-v4@effort-max", "messages": []});
        assert_eq!(
            request_model_id("/v1/chat/completions", &openai_body).as_deref(),
            Some("deepseek-v4@effort-max")
        );
    }

    #[test]
    fn urls_follow_the_direct_gateway_rules() {
        let adapter = AgyAdapter::new();
        let relay = row(json!({"env": {"GEMINI_API_KEY": "k",
            "GOOGLE_GEMINI_BASE_URL": "https://relay.test/v1beta/"}}));
        let base = adapter.extract_base_url(&relay).unwrap();
        assert_eq!(
            adapter.build_url(&base, "/v1beta/models/m:streamGenerateContent?alt=sse"),
            "https://relay.test/v1beta/models/m:streamGenerateContent?alt=sse"
        );
        let deepseek = row(json!({"env": {"GEMINI_API_KEY": "k",
            "GOOGLE_GEMINI_BASE_URL": "https://api.deepseek.com/v1"},
            "gateway": {"wireProtocol": "openai"}}));
        let base = adapter.extract_base_url(&deepseek).unwrap();
        assert_eq!(
            adapter.build_url(&base, "/v1/chat/completions"),
            "https://api.deepseek.com/v1/chat/completions"
        );
        let google = row(json!({"env": {"GEMINI_API_KEY": "k"}}));
        assert_eq!(
            adapter.extract_base_url(&google).unwrap(),
            GOOGLE_GEMINI_API_URL
        );
    }

    #[test]
    fn key_headers_follow_the_protocol_and_the_upstream() {
        assert_eq!(
            built_header_names(&row(json!({
                "env": {"GEMINI_API_KEY": "k", "GOOGLE_GEMINI_BASE_URL": "https://relay.test"},
                "gateway": {"wireProtocol": "genai"},
            }))),
            vec!["authorization".to_string(), "x-goog-api-key".to_string()]
        );
        assert_eq!(
            built_header_names(&row(json!({
                "env": {"GEMINI_API_KEY": "k", "GOOGLE_GEMINI_BASE_URL": GOOGLE_GEMINI_API_URL},
                "gateway": {"wireProtocol": "genai"},
            }))),
            vec!["x-goog-api-key".to_string()]
        );
        assert_eq!(
            built_header_names(&row(json!({
                "env": {"GEMINI_API_KEY": "k", "GOOGLE_GEMINI_BASE_URL": "https://api.deepseek.com/v1"},
                "gateway": {"wireProtocol": "openai"},
            }))),
            vec!["authorization".to_string()]
        );
    }

    #[test]
    fn genai_variants_rewrite_path_and_thinking_level() {
        let original_contents = json!([{"role": "user", "parts": [{"text": "hi"}]}]);
        let mut body = json!({"contents": original_contents,
            "generationConfig": {"temperature": 1,
                "thinkingConfig": {"includeThoughts": true, "thinkingBudget": 4000}}});
        let (path, level) = rewrite_effort_variant(
            "/v1beta/models/gemini-4-argon%40effort-high:streamGenerateContent",
            &mut body,
        )
        .expect("variant should rewrite");
        assert_eq!(path, "/v1beta/models/gemini-4-argon:streamGenerateContent");
        assert_eq!(level, "high");
        assert_eq!(
            body["generationConfig"],
            json!({"temperature": 1,
                "thinkingConfig": {"includeThoughts": true, "thinkingLevel": "HIGH"}})
        );
        assert_eq!(body["contents"], original_contents);

        let mut bare = json!({});
        rewrite_effort_variant("/v1beta/models/m@low:generateContent", &mut bare).unwrap();
        assert_eq!(
            bare,
            json!({"generationConfig": {"thinkingConfig": {"thinkingLevel": "LOW"}}})
        );

        let mut xhigh = json!({});
        let (path, level) = rewrite_effort_variant(
            "/v1beta/models/gemini-4-neon@effort-xhigh:streamGenerateContent",
            &mut xhigh,
        )
        .unwrap();
        assert_eq!(path, "/v1beta/models/gemini-4-neon:streamGenerateContent");
        assert_eq!(level, "xhigh");
        assert_eq!(
            xhigh,
            json!({"generationConfig": {"thinkingConfig": {"thinkingLevel": "XHIGH"}}})
        );

        let mut max = json!({});
        rewrite_effort_variant("/v1beta/models/m@effort-max:generateContent", &mut max).unwrap();
        assert_eq!(
            max,
            json!({"generationConfig": {"thinkingConfig": {"thinkingLevel": "HIGH"}}})
        );

        let mut count = json!({"contents": []});
        let (path, _) =
            rewrite_effort_variant("/v1beta/models/m@low:countTokens", &mut count).unwrap();
        assert_eq!(path, "/v1beta/models/m:countTokens");
        assert_eq!(count, json!({"contents": []}));
    }

    #[test]
    fn openai_variants_set_reasoning_effort() {
        let mut body = json!({"model": "deepseek-v4@effort-max", "reasoning_effort": "low",
            "messages": [{"role": "user", "content": "hi"}]});
        let (path, level) = rewrite_effort_variant("/v1/chat/completions", &mut body).unwrap();
        assert_eq!((path.as_str(), level), ("/v1/chat/completions", "max"));
        assert_eq!(body["model"], "deepseek-v4");
        assert_eq!(body["reasoning_effort"], "max");
    }

    #[test]
    fn requests_without_a_variant_are_left_alone() {
        for (path, body) in [
            (
                "/v1beta/models/gemini-4-argon:streamGenerateContent",
                json!({"a": 1}),
            ),
            (
                "/v1beta/models/claude-sonnet-4@20250514:generateContent",
                json!({"a": 1}),
            ),
            ("/v1beta/models", Value::Null),
            (
                "/v1/chat/completions",
                json!({"model": "deepseek-v4", "reasoning_effort": "high"}),
            ),
            ("/v1/models", Value::Null),
        ] {
            let mut copy = body.clone();
            assert!(rewrite_effort_variant(path, &mut copy).is_none(), "{path}");
            assert_eq!(copy, body);
        }
    }

    #[test]
    fn genai_generations_carry_the_session_log_usage_id() {
        let body = json!({"contents": [], "labels": {
            "cascade_id": "5e302f18-142f-491b-9631-874f351b0405",
            "last_step_index": "3", "client": "antigravity-cli"}});
        let path = "/v1beta/models/gemini-3.5-flash:streamGenerateContent";
        assert_eq!(
            session_usage_id(path, &body).as_deref(),
            Some("agy:5e302f18-142f-491b-9631-874f351b0405:4")
        );
        assert_eq!(
            session_usage_id(
                "/v1beta/models/m:generateContent",
                &json!({"labels": {"cascade_id": "c", "last_step_index": 0}})
            )
            .as_deref(),
            Some("agy:c:1")
        );
        assert!(session_usage_id("/v1beta/models/m:countTokens", &body).is_none());
        for labels in [
            json!({"last_step_index": "3"}),
            json!({"cascade_id": " ", "last_step_index": "3"}),
            json!({"cascade_id": "c", "last_step_index": "x"}),
            json!({"cascade_id": "c"}),
        ] {
            assert!(session_usage_id(path, &json!({"labels": labels})).is_none());
        }
        assert!(session_usage_id(path, &json!({})).is_none());
        assert!(session_usage_id("/v1/chat/completions", &body).is_none());
    }

    #[test]
    fn user_headers_are_trimmed_and_blank_ones_dropped() {
        let relay = row(json!({"env": {"GEMINI_API_KEY": "k"},
            "gateway": {"customHeaders": {" X-Team ": " 1 ", "x-empty": " ", "": "v"}}}));
        assert_eq!(
            upstream_headers(&relay),
            [("X-Team".to_string(), "1".to_string())]
        );
    }

    #[test]
    fn proxy_eligibility_rejects_official_keyless_and_ca_cert() {
        let official = Provider::with_id("off".into(), "Official".into(), json!({}), None);
        assert!(is_proxy_eligible(&official).is_err());

        let keyless = row(json!({"env": {}, "gateway": {"wireProtocol": "genai"}}));
        assert!(is_proxy_eligible(&keyless).is_err());

        let with_ca = row(json!({
            "env": {"GEMINI_API_KEY": "k"},
            "gateway": {"wireProtocol": "genai", "caCertPath": "/tmp/ca.pem"}
        }));
        assert!(is_proxy_eligible(&with_ca).is_err());

        let valid = row(json!({
            "env": {"GEMINI_API_KEY": "k"},
            "gateway": {"wireProtocol": "genai"}
        }));
        assert!(is_proxy_eligible(&valid).is_ok());
    }
}
