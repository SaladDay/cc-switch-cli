//! Display masking for secrets (API keys, tokens, passwords).
//!
//! These helpers only change what is *rendered* on screen or printed to
//! stdout. Stored values in SQLite, `settings.json`, live app configs and
//! backups are never touched.
//!
//! Issue #482 asked that an API key no longer be fully visible as soon as a
//! provider view is opened, so every display surface renders a configured
//! secret as `***` instead of its value. The one exception is active editing:
//! while the user is explicitly editing a secret field, the field shows the
//! value being typed, matching the existing TUI behaviour for text editing.

use serde_json::Value;

/// Display placeholder for a configured (non-empty) secret, as requested in
/// #482.
pub(crate) const MASKED_SECRET: &str = "***";

/// Mask a secret value for display: `***` when it is non-empty, otherwise an
/// empty string so callers can keep rendering their "not configured"
/// placeholder.
pub(crate) fn mask_secret(value: &str) -> &str {
    if value.trim().is_empty() {
        ""
    } else {
        MASKED_SECRET
    }
}

/// Whether a config/env/JSON key names a secret value (an API key, auth or
/// access token, password, or private key).
///
/// Matching is deliberately name-based and conservative: bare `key` or
/// `token` are not matched, so field selectors such as `api_key_field`
/// (whose value is an environment variable *name*, not the secret itself)
/// and `codex_env_key` are left alone, as are non-secret fields such as
/// `max_output_tokens`.
pub(crate) fn is_secret_key_name(key: &str) -> bool {
    let normalized: String = key
        .chars()
        .filter(|c| *c != '_' && *c != '-')
        .flat_map(|c| c.to_lowercase())
        .collect();
    // `api_key_field` selects which env var holds the key; its value is the
    // variable name, not the secret.
    if normalized.ends_with("apikeyfield") {
        return false;
    }
    [
        "apikey",
        "authtoken",
        "accesstoken",
        "apitoken",
        "refreshtoken",
        "idtoken",
        "secret",
        "password",
        "privatekey",
    ]
    .iter()
    .any(|needle| normalized.contains(needle))
}

/// Replace every secret string value in a JSON value with `***`, in place.
/// Object keys are matched with [`is_secret_key_name`]; nested objects and
/// arrays are walked recursively. Non-string values and empty strings are
/// left untouched, so "not configured" stays distinguishable from
/// "configured".
pub(crate) fn mask_secrets_in_json(value: &mut Value) {
    match value {
        Value::Object(map) => {
            for (key, child) in map.iter_mut() {
                if is_secret_key_name(key) {
                    if let Value::String(text) = child {
                        if !text.trim().is_empty() {
                            *text = MASKED_SECRET.to_string();
                        }
                    }
                }
                mask_secrets_in_json(child);
            }
        }
        Value::Array(items) => {
            for item in items {
                mask_secrets_in_json(item);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn mask_secret_masks_non_empty_and_keeps_empty_empty() {
        assert_eq!(mask_secret("sk-test"), "***");
        assert_eq!(mask_secret(""), "");
        assert_eq!(mask_secret("   "), "");
    }

    #[test]
    fn secret_key_names_cover_api_keys_and_tokens() {
        for key in [
            "ANTHROPIC_API_KEY",
            "GEMINI_API_KEY",
            "OPENAI_API_KEY",
            "GOOGLE_API_KEY",
            "apiKey",
            "api_key",
            "usage_api_key",
            "ANTHROPIC_AUTH_TOKEN",
            "access_token",
            "AccessToken",
            "AWS_SECRET_ACCESS_KEY",
            "password",
            "client_secret",
            "private_key",
        ] {
            assert!(is_secret_key_name(key), "{key} should be secret");
        }
    }

    #[test]
    fn secret_key_names_leave_selectors_and_plain_fields_alone() {
        for key in [
            "api_key_field",
            "claude_api_key_field",
            "codex_env_key",
            "base_url",
            "baseURL",
            "model",
            "max_output_tokens",
            "name",
            "endpoint",
        ] {
            assert!(!is_secret_key_name(key), "{key} should not be secret");
        }
    }

    #[test]
    fn mask_secrets_in_json_masks_nested_keys_and_keeps_the_rest() {
        let mut value = json!({
            "env": {
                "ANTHROPIC_API_KEY": "sk-secret",
                "ANTHROPIC_BASE_URL": "https://api.example.com",
                "ANTHROPIC_API_KEY_FIELD": "ANTHROPIC_API_KEY"
            },
            "options": { "apiKey": "sk-other", "baseURL": "https://x.example" },
            "auth": { "OPENAI_API_KEY": "sk-codex" },
            "models": [{ "api_key": "sk-nested", "name": "gpt" }],
            "empty": { "api_key": "" },
            "count": { "api_key": 3 }
        });
        // `ANTHROPIC_API_KEY_FIELD` normalizes to `anthropicapikeyfield`,
        // which ends with `apikeyfield` and must not be masked.
        mask_secrets_in_json(&mut value);
        assert_eq!(value["env"]["ANTHROPIC_API_KEY"], "***");
        assert_eq!(
            value["env"]["ANTHROPIC_BASE_URL"],
            "https://api.example.com"
        );
        assert_eq!(value["env"]["ANTHROPIC_API_KEY_FIELD"], "ANTHROPIC_API_KEY");
        assert_eq!(value["options"]["apiKey"], "***");
        assert_eq!(value["options"]["baseURL"], "https://x.example");
        assert_eq!(value["auth"]["OPENAI_API_KEY"], "***");
        assert_eq!(value["models"][0]["api_key"], "***");
        assert_eq!(value["models"][0]["name"], "gpt");
        assert_eq!(value["empty"]["api_key"], "");
        assert_eq!(value["count"]["api_key"], 3);
    }
}
