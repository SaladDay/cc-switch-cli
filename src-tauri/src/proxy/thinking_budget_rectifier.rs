use serde_json::Value;

use super::types::RectifierConfig;

const MAX_THINKING_BUDGET: u64 = 32000;
const MAX_TOKENS_VALUE: u64 = 64000;
const MIN_MAX_TOKENS_FOR_BUDGET: u64 = MAX_THINKING_BUDGET + 1;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BudgetRectifySnapshot {
    pub max_tokens: Option<u64>,
    pub thinking_type: Option<String>,
    pub thinking_budget_tokens: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BudgetRectifyResult {
    pub applied: bool,
    pub before: BudgetRectifySnapshot,
    pub after: BudgetRectifySnapshot,
}

pub fn should_rectify_thinking_budget(
    error_message: Option<&str>,
    config: &RectifierConfig,
) -> bool {
    if !config.enabled || !config.request_thinking_budget {
        return false;
    }

    let Some(message) = error_message else {
        return false;
    };
    let lower = message.to_lowercase();

    let has_budget_reference = lower.contains("budget_tokens") || lower.contains("budget tokens");
    let has_thinking_reference = lower.contains("thinking");
    let has_1024_constraint = lower.contains("greater than or equal to 1024")
        || lower.contains(">= 1024")
        || (lower.contains("1024") && lower.contains("input should be"));

    has_budget_reference && has_thinking_reference && has_1024_constraint
}

pub fn rectify_thinking_budget(body: &mut Value) -> BudgetRectifyResult {
    let before = snapshot_budget(body);

    if before.thinking_type.as_deref() == Some("adaptive") {
        return BudgetRectifyResult {
            applied: false,
            before: before.clone(),
            after: before,
        };
    }

    if !body.get("thinking").is_some_and(Value::is_object) {
        body["thinking"] = Value::Object(serde_json::Map::new());
    }

    let Some(thinking) = body
        .get_mut("thinking")
        .and_then(|thinking| thinking.as_object_mut())
    else {
        return BudgetRectifyResult {
            applied: false,
            before: before.clone(),
            after: before,
        };
    };

    thinking.insert("type".to_string(), Value::String("enabled".to_string()));
    thinking.insert(
        "budget_tokens".to_string(),
        Value::Number(MAX_THINKING_BUDGET.into()),
    );

    if before.max_tokens.is_none() || before.max_tokens < Some(MIN_MAX_TOKENS_FOR_BUDGET) {
        body["max_tokens"] = Value::Number(MAX_TOKENS_VALUE.into());
    }

    let after = snapshot_budget(body);
    BudgetRectifyResult {
        applied: before != after,
        before,
        after,
    }
}

pub fn should_rectify_thinking_disabled(
    error_message: Option<&str>,
    config: &RectifierConfig,
) -> bool {
    if !config.enabled || !config.request_thinking_budget {
        return false;
    }
    let Some(msg) = error_message else {
        return false;
    };
    let lower = msg.to_lowercase();
    lower.contains("thinking")
        && lower.contains("disabled")
        && (lower.contains("not allowed") || lower.contains("requires adaptive thinking"))
}

pub fn rectify_thinking_disabled(body: &mut Value) -> BudgetRectifyResult {
    let before = snapshot_budget(body);
    if before.thinking_type.as_deref() == Some("disabled") {
        if let Some(obj) = body.as_object_mut() {
            obj.remove("thinking");
        }
    }
    let after = snapshot_budget(body);
    BudgetRectifyResult {
        applied: before != after,
        before,
        after,
    }
}

fn snapshot_budget(body: &Value) -> BudgetRectifySnapshot {
    let max_tokens = body.get("max_tokens").and_then(|value| value.as_u64());
    let thinking = body
        .get("thinking")
        .and_then(|thinking| thinking.as_object());
    let thinking_type = thinking
        .and_then(|thinking| thinking.get("type"))
        .and_then(|value| value.as_str())
        .map(ToString::to_string);
    let thinking_budget_tokens = thinking
        .and_then(|thinking| thinking.get("budget_tokens"))
        .and_then(|value| value.as_u64());

    BudgetRectifySnapshot {
        max_tokens,
        thinking_type,
        thinking_budget_tokens,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn enabled_config() -> RectifierConfig {
        RectifierConfig::default()
    }

    #[test]
    fn detects_budget_constraint_errors() {
        assert!(should_rectify_thinking_budget(
            Some("thinking.budget_tokens: Input should be greater than or equal to 1024"),
            &enabled_config(),
        ));
    }

    #[test]
    fn rectifies_budget_and_max_tokens() {
        let mut body = json!({
            "model": "claude-test",
            "thinking": { "type": "enabled", "budget_tokens": 512 },
            "max_tokens": 1024
        });

        let result = rectify_thinking_budget(&mut body);

        assert!(result.applied);
        assert_eq!(result.before.thinking_budget_tokens, Some(512));
        assert_eq!(
            result.after.thinking_budget_tokens,
            Some(MAX_THINKING_BUDGET)
        );
        assert_eq!(result.after.max_tokens, Some(MAX_TOKENS_VALUE));
        assert_eq!(body["thinking"]["type"], "enabled");
        assert_eq!(body["thinking"]["budget_tokens"], MAX_THINKING_BUDGET);
        assert_eq!(body["max_tokens"], MAX_TOKENS_VALUE);
    }

    #[test]
    fn adaptive_budget_requests_are_left_unchanged() {
        let mut body = json!({
            "model": "claude-test",
            "thinking": { "type": "adaptive", "budget_tokens": 512 },
            "max_tokens": 1024
        });

        let result = rectify_thinking_budget(&mut body);

        assert!(!result.applied);
        assert_eq!(result.before, result.after);
        assert_eq!(body["thinking"]["type"], "adaptive");
        assert_eq!(body["thinking"]["budget_tokens"], 512);
        assert_eq!(body["max_tokens"], 1024);
    }

    const MINIMAX_DISABLED_ERROR: &str = r#"{"type":"error","error":{"type":"invalid_request_error","message":"invalid params, model \"MiniMax-M3.1-Flash\" requires adaptive thinking; thinking.type=\"disabled\" (including reasoning.effort=none) is not allowed (2013)"},"request_id":"072e005c15d09825a8667dba1a975010"}"#;

    #[test]
    fn test_detect_thinking_disabled_not_allowed() {
        assert!(should_rectify_thinking_disabled(
            Some(MINIMAX_DISABLED_ERROR),
            &enabled_config()
        ));
        assert!(!should_rectify_thinking_budget(
            Some(MINIMAX_DISABLED_ERROR),
            &enabled_config()
        ));
    }

    #[test]
    fn test_detect_thinking_disabled_respects_switches() {
        let budget_disabled = RectifierConfig {
            request_thinking_budget: false,
            ..RectifierConfig::default()
        };
        let master_disabled = RectifierConfig {
            enabled: false,
            ..RectifierConfig::default()
        };
        assert!(!should_rectify_thinking_disabled(
            Some(MINIMAX_DISABLED_ERROR),
            &budget_disabled
        ));
        assert!(!should_rectify_thinking_disabled(
            Some(MINIMAX_DISABLED_ERROR),
            &master_disabled
        ));
    }

    #[test]
    fn test_no_detect_thinking_disabled_for_unrelated_error() {
        assert!(!should_rectify_thinking_disabled(
            Some("Invalid `signature` in `thinking` block"),
            &enabled_config()
        ));
        assert!(!should_rectify_thinking_disabled(
            Some("thinking is disabled for this account"),
            &enabled_config()
        ));
        assert!(!should_rectify_thinking_disabled(None, &enabled_config()));
    }

    #[test]
    fn test_rectify_thinking_disabled_removes_field() {
        let mut body = json!({
            "model": "MiniMax-M3.1-Flash",
            "max_tokens": 64,
            "thinking": { "type": "disabled" },
            "stop_sequences": ["</block>"]
        });

        let result = rectify_thinking_disabled(&mut body);

        assert!(result.applied);
        assert_eq!(result.before.thinking_type.as_deref(), Some("disabled"));
        assert_eq!(result.after.thinking_type, None);
        assert!(body.get("thinking").is_none());
        assert_eq!(body["max_tokens"], 64);
        assert_eq!(body["stop_sequences"], json!(["</block>"]));
    }

    #[test]
    fn test_rectify_thinking_disabled_leaves_other_types() {
        let mut body = json!({
            "model": "MiniMax-M3.1-Flash",
            "max_tokens": 64,
            "thinking": { "type": "adaptive" }
        });

        let result = rectify_thinking_disabled(&mut body);

        assert!(!result.applied);
        assert_eq!(body["thinking"]["type"], "adaptive");
    }
}
