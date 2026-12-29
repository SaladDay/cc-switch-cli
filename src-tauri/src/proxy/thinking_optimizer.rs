use serde_json::{json, Value};

use super::types::OptimizerConfig;

pub fn optimize(body: &mut Value, config: &OptimizerConfig) {
    if !config.thinking_optimizer {
        return;
    }

    let model = match body.get("model").and_then(|m| m.as_str()) {
        Some(model) => model.to_lowercase(),
        None => return,
    };

    if model.contains("haiku") {
        return;
    }

    if uses_adaptive_thinking(&model) {
        body["thinking"] = json!({"type": "adaptive"});
        body["output_config"] = json!({"effort": "max"});
        append_beta(body, "context-1m-2025-08-07");
        return;
    }

    let max_tokens = body
        .get("max_tokens")
        .and_then(|value| value.as_u64())
        .unwrap_or(16_384);
    let budget_target = max_tokens.saturating_sub(1);
    let thinking_type = body
        .get("thinking")
        .and_then(|thinking| thinking.get("type"))
        .and_then(|value| value.as_str());

    match thinking_type {
        None | Some("disabled") => {
            body["thinking"] = json!({
                "type": "enabled",
                "budget_tokens": budget_target,
            });
        }
        Some("enabled") => {
            let current_budget = body
                .get("thinking")
                .and_then(|thinking| thinking.get("budget_tokens"))
                .and_then(|value| value.as_u64())
                .unwrap_or(0);
            if current_budget < budget_target {
                body["thinking"]["budget_tokens"] = json!(budget_target);
            }
        }
        Some(_) => {}
    }

    append_beta(body, "interleaved-thinking-2025-05-14");
}

pub(crate) fn uses_adaptive_thinking(model: &str) -> bool {
    let normalized = normalize_model_name(model);
    [
        "fable-5",
        "mythos-5",
        "mythos-preview",
        "opus-5",
        "sonnet-5",
        "opus-4-8",
        "opus-4-7",
        "opus-4-6",
        "sonnet-4-6",
    ]
    .iter()
    .any(|needle| normalized.contains(needle))
}

/// Models where omitting `thinking` still leaves adaptive thinking enabled.
pub(crate) fn adaptive_thinking_is_default(model: &str) -> bool {
    let normalized = normalize_model_name(model);
    [
        "fable-5",
        "mythos-5",
        "mythos-preview",
        "opus-5",
        "sonnet-5",
    ]
    .iter()
    .any(|needle| normalized.contains(needle))
}

/// Models that reject `thinking: {"type":"disabled"}` at every effort level
/// (Fable / Mythos 5.x, Opus 5.5 and Sonnet 5.5).
pub(crate) fn thinking_cannot_be_disabled(model: &str) -> bool {
    let normalized = normalize_model_name(model);
    ["fable-5", "mythos-5", "opus-5-5", "sonnet-5-5"]
        .iter()
        .any(|needle| normalized.contains(needle))
}

/// Adaptive-only models that accept a replayed tool turn without a thinking
/// block (adaptive thinking may skip thinking before a tool call), so unsigned
/// tool history keeps adaptive thinking instead of having to disable it.
/// Fable 5.2 verified against a real Messages upstream (#10070); earlier
/// Fable / Mythos generations stay on the local rejection until verified.
pub(crate) fn accepts_unsigned_tool_history(model: &str) -> bool {
    let normalized = normalize_model_name(model);
    ["opus-5-5", "sonnet-5-5"]
        .iter()
        .any(|needle| normalized.contains(needle))
        // `fable-5-2` is also a prefix of dated Fable 5 snapshots such as
        // `fable-5-20260609`, so require a non-digit after the minor version.
        || normalized.match_indices("fable-5-2").any(|(at, needle)| {
            !normalized[at + needle.len()..]
                .starts_with(|c: char| c.is_ascii_digit())
        })
}

fn normalize_model_name(model: &str) -> String {
    model.trim().to_ascii_lowercase().replace(['.', '_'], "-")
}

fn append_beta(body: &mut Value, beta: &str) {
    match body.get("anthropic_beta") {
        Some(Value::Array(existing))
            if existing.iter().any(|value| value.as_str() == Some(beta)) => {}
        Some(Value::Array(_)) => body["anthropic_beta"]
            .as_array_mut()
            .unwrap()
            .push(json!(beta)),
        _ => body["anthropic_beta"] = json!([beta]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn enabled_config() -> OptimizerConfig {
        OptimizerConfig {
            enabled: true,
            thinking_optimizer: true,
            cache_injection: true,
            cache_ttl: "1h".to_string(),
        }
    }

    #[test]
    fn adaptive_models_use_adaptive_thinking() {
        let mut body = json!({
            "model": "anthropic.claude-opus-4-6-20250514-v1:0",
            "max_tokens": 128,
        });

        optimize(&mut body, &enabled_config());

        assert_eq!(body["thinking"]["type"], "adaptive");
        assert_eq!(body["output_config"]["effort"], "max");
        assert!(body["anthropic_beta"]
            .as_array()
            .unwrap()
            .iter()
            .any(|value| value == "context-1m-2025-08-07"));
    }

    #[test]
    fn legacy_models_enable_thinking_budget() {
        let mut body = json!({
            "model": "anthropic.claude-sonnet-4-5-20250514-v1:0",
            "max_tokens": 32,
        });

        optimize(&mut body, &enabled_config());

        assert_eq!(body["thinking"]["type"], "enabled");
        assert_eq!(body["thinking"]["budget_tokens"], 31);
        assert!(body["anthropic_beta"]
            .as_array()
            .unwrap()
            .iter()
            .any(|value| value == "interleaved-thinking-2025-05-14"));
    }

    #[test]
    fn adaptive_only_models_and_unsigned_tool_history_rules() {
        assert!(thinking_cannot_be_disabled("claude-fable-5"));
        assert!(!thinking_cannot_be_disabled("claude-sonnet-5"));
        assert!(!thinking_cannot_be_disabled("claude-opus-5"));
        for model in [
            "claude-opus-5-5",
            "claude-opus-5.5",
            "claude-opus-5-5[1m]",
            "claude-opus-5-5@20261101",
            "claude-sonnet-5-5",
            "claude-fable-5-2",
            "claude-fable-5.2",
            "anthropic/claude-fable-5-2-20261101",
        ] {
            assert!(thinking_cannot_be_disabled(model), "model={model}");
            assert!(accepts_unsigned_tool_history(model), "model={model}");
        }
        for model in [
            "claude-fable-5-1",
            "claude-fable-5-20260609",
            "claude-opus-5",
            "claude-sonnet-5",
        ] {
            assert!(!accepts_unsigned_tool_history(model), "model={model}");
        }
    }
}
