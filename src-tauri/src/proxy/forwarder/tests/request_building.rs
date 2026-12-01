#![expect(
    clippy::await_holding_lock,
    reason = "tests serialize global auth/config state while exercising async request preparation"
)]

use std::sync::atomic::Ordering;
use std::time::Duration;

use axum::http::{HeaderMap, HeaderValue, StatusCode};
use serde_json::{json, Value};

use super::{
    bedrock_claude_provider, claude_provider, claude_request_body, spawn_scripted_upstream,
    test_router,
};
use crate::{
    app_config::AppType,
    provider::{
        AuthBinding, AuthBindingSource, LocalProxyRequestOverrides, Provider, ProviderMeta,
    },
    proxy::{
        forwarder::{ForwardOptions, RequestForwarder},
        providers::copilot_auth::CopilotModel,
        types::{CopilotOptimizerConfig, OptimizerConfig, RectifierConfig},
    },
    services::{copilot_auth::TestCopilotAuthManagerGuard, CodexOAuthService, CopilotAuthService},
    test_support::lock_test_home_and_settings,
};
#[tokio::test]
async fn bedrock_claude_prepare_request_injects_optimizer_and_cache_breakpoints() {
    let (base_url, hits, bodies, server) =
        spawn_scripted_upstream(vec![(StatusCode::OK, json!({"ok": true}))]).await;
    let provider = bedrock_claude_provider("p1", &base_url);
    let (_db, router) = test_router().await;
    let forwarder = RequestForwarder::new(router)
        .expect("create forwarder")
        .with_optimizer_config(OptimizerConfig {
            enabled: true,
            thinking_optimizer: true,
            cache_injection: true,
            cache_ttl: "5m".to_string(),
        });

    let body = json!({
        "model": "anthropic.claude-sonnet-4-5-20250514-v1:0",
        "max_tokens": 32,
        "tools": [{"name": "tool_a"}],
        "system": [{"type": "text", "text": "sys"}],
        "messages": [{
            "role": "assistant",
            "content": [{"type": "text", "text": "hello"}]
        }]
    });

    let response = forwarder
        .forward_buffered_response(
            &AppType::Claude,
            "/v1/messages",
            body,
            &HeaderMap::new(),
            vec![provider],
            ForwardOptions {
                max_retries: 0,
                request_timeout: Some(Duration::from_secs(2)),
                bypass_circuit_breaker: true,
            },
            RectifierConfig::default(),
        )
        .await
        .expect("bedrock claude request should succeed");

    assert_eq!(response.response.status, StatusCode::OK);
    assert_eq!(hits.count.load(Ordering::SeqCst), 1);

    let sent = bodies.lock().await;
    let sent = sent.first().expect("captured upstream request body");
    assert_eq!(sent["thinking"]["type"], "enabled");
    assert_eq!(sent["thinking"]["budget_tokens"], 31);
    assert!(sent["tools"][0].get("cache_control").is_some());
    assert!(sent["system"][0].get("cache_control").is_some());
    assert!(sent["messages"][0]["content"][0]
        .get("cache_control")
        .is_some());

    server.abort();
}

#[tokio::test]
async fn non_bedrock_claude_prepare_request_skips_optimizer_and_cache_injection() {
    let (base_url, hits, bodies, server) =
        spawn_scripted_upstream(vec![(StatusCode::OK, json!({"ok": true}))]).await;
    let provider = claude_provider("p1", &base_url, None);
    let (_db, router) = test_router().await;
    let forwarder = RequestForwarder::new(router)
        .expect("create forwarder")
        .with_optimizer_config(OptimizerConfig {
            enabled: true,
            thinking_optimizer: true,
            cache_injection: true,
            cache_ttl: "5m".to_string(),
        });

    let body = json!({
        "model": "anthropic.claude-sonnet-4-5-20250514-v1:0",
        "max_tokens": 32,
        "tools": [{"name": "tool_a"}],
        "system": [{"type": "text", "text": "sys"}],
        "messages": [{
            "role": "assistant",
            "content": [{"type": "text", "text": "hello"}]
        }]
    });

    let response = forwarder
        .forward_buffered_response(
            &AppType::Claude,
            "/v1/messages",
            body,
            &HeaderMap::new(),
            vec![provider],
            ForwardOptions {
                max_retries: 0,
                request_timeout: Some(Duration::from_secs(2)),
                bypass_circuit_breaker: true,
            },
            RectifierConfig::default(),
        )
        .await
        .expect("regular claude request should succeed");

    assert_eq!(response.response.status, StatusCode::OK);
    assert_eq!(hits.count.load(Ordering::SeqCst), 1);

    let sent = bodies.lock().await;
    let sent = sent.first().expect("captured upstream request body");
    assert!(sent.get("thinking").is_none());
    assert!(sent["tools"][0].get("cache_control").is_none());
    assert!(sent["system"][0].get("cache_control").is_none());
    assert!(sent["messages"][0]["content"][0]
        .get("cache_control")
        .is_none());

    server.abort();
}

#[tokio::test]
async fn non_copilot_claude_prepare_request_strips_one_m_suffix_after_mapping() {
    let mut provider = claude_provider("p1", "https://example.com", None);
    provider.settings_config["env"] = json!({
        "ANTHROPIC_DEFAULT_SONNET_MODEL": "deepseek-v4-pro [1M]"
    });
    let (_db, router) = test_router().await;
    let forwarder = RequestForwarder::new(router).expect("create forwarder");

    let request = forwarder
        .prepare_request(
            &AppType::Claude,
            &provider,
            "/v1/messages",
            &json!({
                "model": "claude-sonnet-4-6",
                "max_tokens": 32,
                "messages": [{
                    "role": "user",
                    "content": "hello"
                }]
            }),
            &HeaderMap::new(),
            ForwardOptions {
                max_retries: 0,
                request_timeout: Some(Duration::from_secs(2)),
                bypass_circuit_breaker: true,
            },
        )
        .await
        .expect("prepare regular Claude request")
        .build()
        .expect("build regular Claude request");

    let body = request_body_json(&request);
    assert_eq!(body["model"], "deepseek-v4-pro");
}

#[tokio::test]
async fn deepseek_native_claude_prepare_request_normalizes_tool_thinking_history_before_send() {
    let (base_url, hits, bodies, server) =
        spawn_scripted_upstream(vec![(StatusCode::OK, json!({"ok": true}))]).await;
    let provider = claude_provider("deepseek", &base_url, None);
    let (_db, router) = test_router().await;
    let forwarder = RequestForwarder::new(router).expect("create forwarder");

    let body = json!({
        "model": "deepseek-v4-pro",
        "max_tokens": 32,
        "messages": [{
            "role": "assistant",
            "content": [
                {"type": "tool_use", "id": "call_123", "name": "read_file", "input": {"path": "README.md"}}
            ]
        }]
    });

    let response = forwarder
        .forward_buffered_response(
            &AppType::Claude,
            "/v1/messages",
            body,
            &HeaderMap::new(),
            vec![provider],
            ForwardOptions {
                max_retries: 0,
                request_timeout: Some(Duration::from_secs(2)),
                bypass_circuit_breaker: true,
            },
            RectifierConfig::default(),
        )
        .await
        .expect("DeepSeek native Claude request should succeed");

    assert_eq!(response.response.status, StatusCode::OK);
    assert_eq!(hits.count.load(Ordering::SeqCst), 1);

    let sent = bodies.lock().await;
    let sent = sent.first().expect("captured upstream request body");
    let content = sent["messages"][0]["content"]
        .as_array()
        .expect("assistant content should be array");
    assert_eq!(content[0]["type"], "thinking");
    assert_eq!(content[0]["thinking"], "tool call");
    assert_eq!(content[1]["type"], "tool_use");

    server.abort();
}

#[tokio::test]
async fn claude_prepare_request_appends_claude_code_beta_to_existing_header() {
    let mut headers = HeaderMap::new();
    headers.insert("anthropic-beta", HeaderValue::from_static("existing-beta"));

    let request = build_request(
        &AppType::Claude,
        &claude_provider("p1", "https://example.com", None),
        headers,
    )
    .await;

    assert_eq!(
        request
            .headers()
            .get("anthropic-beta")
            .and_then(|value| value.to_str().ok()),
        Some("claude-code-20250219,existing-beta")
    );
}

#[tokio::test]
async fn claude_prepare_request_sets_defaults_and_filters_blocked_caller_headers() {
    let mut headers = HeaderMap::new();
    headers.insert(
        "authorization",
        HeaderValue::from_static("Bearer caller-token"),
    );
    headers.insert("x-api-key", HeaderValue::from_static("caller-api-key"));
    headers.insert(
        "x-goog-api-key",
        HeaderValue::from_static("caller-goog-key"),
    );
    headers.insert("accept-encoding", HeaderValue::from_static("gzip"));
    headers.insert("x-forwarded-for", HeaderValue::from_static("203.0.113.10"));
    headers.insert("x-real-ip", HeaderValue::from_static("203.0.113.11"));
    headers.insert(
        "x-forwarded-host",
        HeaderValue::from_static("client.example"),
    );
    headers.insert("x-forwarded-port", HeaderValue::from_static("443"));
    headers.insert("x-forwarded-proto", HeaderValue::from_static("https"));
    headers.insert(
        "forwarded",
        HeaderValue::from_static("for=203.0.113.10;proto=https"),
    );
    headers.insert("cf-connecting-ip", HeaderValue::from_static("203.0.113.12"));
    headers.insert("cf-ipcountry", HeaderValue::from_static("US"));
    headers.insert("cf-ray", HeaderValue::from_static("ray-id"));
    headers.insert(
        "cf-visitor",
        HeaderValue::from_static("{\"scheme\":\"https\"}"),
    );
    headers.insert("true-client-ip", HeaderValue::from_static("203.0.113.13"));
    headers.insert("fastly-client-ip", HeaderValue::from_static("203.0.113.14"));
    headers.insert("x-azure-clientip", HeaderValue::from_static("203.0.113.15"));
    headers.insert("x-azure-fdid", HeaderValue::from_static("fdid"));
    headers.insert("x-azure-ref", HeaderValue::from_static("ref"));
    headers.insert("akamai-origin-hop", HeaderValue::from_static("1"));
    headers.insert(
        "x-akamai-config-log-detail",
        HeaderValue::from_static("detail"),
    );
    headers.insert("x-request-id", HeaderValue::from_static("request-id"));
    headers.insert(
        "x-correlation-id",
        HeaderValue::from_static("correlation-id"),
    );
    headers.insert("x-trace-id", HeaderValue::from_static("trace-id"));
    headers.insert("x-amzn-trace-id", HeaderValue::from_static("amzn-trace-id"));
    headers.insert("x-b3-traceid", HeaderValue::from_static("b3-trace"));
    headers.insert("x-b3-spanid", HeaderValue::from_static("b3-span"));
    headers.insert("x-b3-parentspanid", HeaderValue::from_static("b3-parent"));
    headers.insert("x-b3-sampled", HeaderValue::from_static("1"));
    headers.insert(
        "traceparent",
        HeaderValue::from_static("00-00000000000000000000000000000000-0000000000000000-01"),
    );
    headers.insert("tracestate", HeaderValue::from_static("vendor=value"));

    let request = build_request(
        &AppType::Claude,
        &claude_provider("p1", "https://example.com", None),
        headers,
    )
    .await;

    assert_eq!(
        header_value(&request, "anthropic-beta"),
        Some("claude-code-20250219")
    );
    assert_eq!(
        header_value(&request, "anthropic-version"),
        Some("2023-06-01")
    );
    assert_eq!(header_value(&request, "accept-encoding"), Some("gzip"));
    // A bare `apiKey` field carries no ANTHROPIC_* semantics, so the adapter
    // uses the Anthropic strategy: x-api-key only, no Authorization header.
    assert_eq!(header_value(&request, "authorization"), None);
    assert_eq!(header_value(&request, "x-api-key"), Some("key-p1"));
    assert_eq!(header_value(&request, "x-goog-api-key"), None);
    assert_eq!(
        header_value(&request, "x-forwarded-for"),
        Some("203.0.113.10")
    );
    assert_eq!(header_value(&request, "x-real-ip"), Some("203.0.113.11"));
    assert_eq!(header_value(&request, "x-forwarded-host"), None);
    assert_eq!(header_value(&request, "x-forwarded-port"), None);
    assert_eq!(header_value(&request, "x-forwarded-proto"), None);
    assert_eq!(header_value(&request, "forwarded"), None);
    assert_eq!(header_value(&request, "cf-connecting-ip"), None);
    assert_eq!(header_value(&request, "cf-ipcountry"), None);
    assert_eq!(header_value(&request, "cf-ray"), None);
    assert_eq!(header_value(&request, "cf-visitor"), None);
    assert_eq!(header_value(&request, "true-client-ip"), None);
    assert_eq!(header_value(&request, "fastly-client-ip"), None);
    assert_eq!(header_value(&request, "x-azure-clientip"), None);
    assert_eq!(header_value(&request, "x-azure-fdid"), None);
    assert_eq!(header_value(&request, "x-azure-ref"), None);
    assert_eq!(header_value(&request, "akamai-origin-hop"), None);
    assert_eq!(header_value(&request, "x-akamai-config-log-detail"), None);
    assert_eq!(header_value(&request, "x-request-id"), None);
    assert_eq!(header_value(&request, "x-correlation-id"), None);
    assert_eq!(header_value(&request, "x-trace-id"), None);
    assert_eq!(header_value(&request, "x-amzn-trace-id"), None);
    assert_eq!(header_value(&request, "x-b3-traceid"), None);
    assert_eq!(header_value(&request, "x-b3-spanid"), None);
    assert_eq!(header_value(&request, "x-b3-parentspanid"), None);
    assert_eq!(header_value(&request, "x-b3-sampled"), None);
    assert_eq!(header_value(&request, "traceparent"), None);
    assert_eq!(header_value(&request, "tracestate"), None);
}

#[tokio::test]
async fn custom_user_agent_replaces_the_caller_header() {
    let provider = provider_with_request_overrides(
        claude_provider("p1", "https://example.com", None),
        Some("  custom-agent/1.0  "),
        &[],
        None,
    );
    let mut headers = HeaderMap::new();
    headers.insert("user-agent", HeaderValue::from_static("caller-agent/1.0"));

    let request = build_request(&AppType::Claude, &provider, headers).await;

    assert_eq!(
        header_value(&request, "user-agent"),
        Some("custom-agent/1.0")
    );
    assert_eq!(request.headers().get_all("user-agent").iter().count(), 1);
}

#[tokio::test]
async fn custom_user_agent_is_added_when_the_caller_omits_it() {
    let provider = provider_with_request_overrides(
        claude_provider("p1", "https://example.com", None),
        Some("custom-agent/1.0"),
        &[],
        None,
    );

    let request = build_request(&AppType::Claude, &provider, HeaderMap::new()).await;

    assert_eq!(
        header_value(&request, "user-agent"),
        Some("custom-agent/1.0")
    );
}

#[tokio::test]
async fn blank_and_invalid_custom_user_agents_are_ignored() {
    for custom_user_agent in ["   ", "invalid\nuser-agent"] {
        let provider = provider_with_request_overrides(
            claude_provider("p1", "https://example.com", None),
            Some(custom_user_agent),
            &[],
            None,
        );
        let mut headers = HeaderMap::new();
        headers.insert("user-agent", HeaderValue::from_static("caller-agent/1.0"));

        let request = build_request(&AppType::Claude, &provider, headers).await;

        assert_eq!(
            header_value(&request, "user-agent"),
            Some("caller-agent/1.0"),
            "custom User-Agent {custom_user_agent:?} should be ignored"
        );
    }
}

#[tokio::test]
async fn local_header_overrides_replace_allowed_headers_but_not_protected_headers() {
    let provider = provider_with_request_overrides(
        claude_provider("p1", "https://example.com", None),
        None,
        &[
            (" X-Feature ", "override"),
            ("X-New-Header", "added"),
            ("Authorization", "Bearer override"),
            ("X-Api-Key", "override-key"),
            ("Content-Type", "text/plain"),
        ],
        None,
    );
    let mut headers = HeaderMap::new();
    headers.insert("x-feature", HeaderValue::from_static("caller"));

    let request = build_request(&AppType::Claude, &provider, headers).await;

    assert_eq!(header_value(&request, "x-feature"), Some("override"));
    assert_eq!(request.headers().get_all("x-feature").iter().count(), 1);
    assert_eq!(header_value(&request, "x-new-header"), Some("added"));
    assert_eq!(header_value(&request, "authorization"), None);
    assert_eq!(header_value(&request, "x-api-key"), Some("key-p1"));
    assert_eq!(
        header_value(&request, "content-type"),
        Some("application/json")
    );
}

#[tokio::test]
async fn local_user_agent_header_override_takes_precedence_over_custom_user_agent() {
    let provider = provider_with_request_overrides(
        claude_provider("p1", "https://example.com", None),
        Some("custom-agent/1.0"),
        &[("User-Agent", "header-override/2.0")],
        None,
    );

    let request = build_request(&AppType::Claude, &provider, HeaderMap::new()).await;

    assert_eq!(
        header_value(&request, "user-agent"),
        Some("header-override/2.0")
    );
    assert_eq!(request.headers().get_all("user-agent").iter().count(), 1);
}

#[tokio::test]
async fn local_body_overrides_deep_merge_and_refilter_the_final_body() {
    let provider = provider_with_request_overrides(
        claude_provider("p1", "https://example.com", None),
        None,
        &[],
        Some(json!({
            "stream": false,
            "config": {
                "nested": {
                    "added": 2,
                    "stream": false,
                    "_private_nested": "drop"
                },
                "array": ["replacement"],
                "scalar": 42
            },
            "metadata": {
                "source": "override",
                "_private_metadata": "drop"
            },
            "_private_top_level": "drop"
        })),
    );
    let (_db, router) = test_router().await;
    let forwarder = RequestForwarder::new(router).expect("create forwarder");

    let request = forwarder
        .prepare_request(
            &AppType::Claude,
            &provider,
            "/v1/messages",
            &json!({
                "model": "claude-3-7-sonnet-20250219",
                "max_tokens": 32,
                "stream": true,
                "messages": [{"role": "user", "content": "hello"}],
                "config": {
                    "keep": true,
                    "nested": {"original": 1, "stream": true},
                    "array": [1, 2],
                    "scalar": "original"
                }
            }),
            &HeaderMap::new(),
            ForwardOptions {
                max_retries: 0,
                request_timeout: Some(Duration::from_secs(2)),
                bypass_circuit_breaker: true,
            },
        )
        .await
        .expect("prepare locally overridden request")
        .build()
        .expect("build locally overridden request");

    let body = request_body_json(&request);
    assert_eq!(body["stream"], true);
    assert_eq!(body["config"]["keep"], true);
    assert_eq!(body["config"]["nested"]["original"], 1);
    assert_eq!(body["config"]["nested"]["added"], 2);
    assert_eq!(body["config"]["nested"]["stream"], false);
    assert_eq!(body["config"]["array"], json!(["replacement"]));
    assert_eq!(body["config"]["scalar"], 42);
    assert_eq!(body["metadata"]["source"], "override");
    assert!(body.get("_private_top_level").is_none());
    assert!(body["config"]["nested"].get("_private_nested").is_none());
    assert!(body["metadata"].get("_private_metadata").is_none());
}

#[tokio::test]
async fn local_body_overrides_apply_after_protocol_conversion() {
    let provider = provider_with_request_overrides(
        claude_provider("p1", "https://example.com", Some("openai_chat")),
        None,
        &[],
        Some(json!({
            "stream": false,
            "stream_options": {
                "include_usage": false,
                "vendor_extension": true
            }
        })),
    );
    let (_db, router) = test_router().await;
    let forwarder = RequestForwarder::new(router).expect("create forwarder");

    let request = forwarder
        .prepare_request(
            &AppType::Claude,
            &provider,
            "/v1/messages",
            &json!({
                "model": "gpt-4o",
                "max_tokens": 32,
                "stream": true,
                "messages": [{"role": "user", "content": "hello"}]
            }),
            &HeaderMap::new(),
            ForwardOptions {
                max_retries: 0,
                request_timeout: Some(Duration::from_secs(2)),
                bypass_circuit_breaker: true,
            },
        )
        .await
        .expect("prepare transformed request with local overrides")
        .build()
        .expect("build transformed request with local overrides");

    assert_eq!(request.url().path(), "/v1/chat/completions");
    let body = request_body_json(&request);
    assert_eq!(body["stream"], true);
    assert_eq!(body["stream_options"]["include_usage"], false);
    assert_eq!(body["stream_options"]["vendor_extension"], true);
}

#[tokio::test]
async fn claude_max_effort_follows_the_request_model_not_a_later_override() {
    let (_db, router) = test_router().await;
    let forwarder = RequestForwarder::new(router).expect("create forwarder");

    for (format, effort_path) in [
        ("openai_chat", "/reasoning_effort"),
        ("openai_responses", "/reasoning/effort"),
    ] {
        for (model, overridden_model, explicit_effort, expected) in [
            ("gpt-5.6-sol", "gpt-5.5", false, Some("max")),
            ("gpt-5.5", "gpt-5.6-sol", false, Some("xhigh")),
            ("claude-sonnet-4-6", "gpt-5.6-sol", false, None),
            ("gpt-5.6-sol", "gpt-5.5", true, Some("high")),
        ] {
            let mut overrides = json!({"model": overridden_model, "metadata": {"tag": "local"}});
            if format == "openai_responses" {
                overrides["reasoning"] = json!({"summary": "auto"});
            }
            if explicit_effort && format == "openai_chat" {
                overrides["reasoning_effort"] = json!("high");
            } else if explicit_effort {
                overrides["reasoning"]["effort"] = json!("high");
            }
            let provider = provider_with_request_overrides(
                claude_provider("p1", "https://example.com", Some(format)),
                None,
                &[],
                Some(overrides),
            );
            let body = json!({
                "model": model,
                "max_tokens": 32,
                "thinking": {"type": "adaptive"},
                "output_config": {"effort": "max"},
                "messages": [{"role": "user", "content": "hello"}]
            });
            let request = forwarder
                .prepare_request(
                    &AppType::Claude,
                    &provider,
                    "/v1/messages",
                    &body,
                    &HeaderMap::new(),
                    ForwardOptions {
                        max_retries: 0,
                        request_timeout: Some(Duration::from_secs(2)),
                        bypass_circuit_breaker: true,
                    },
                )
                .await
                .unwrap()
                .build()
                .unwrap();
            let body = request_body_json(&request);
            assert_eq!(body["model"], overridden_model);
            assert_eq!(body["metadata"]["tag"], "local");
            if format == "openai_responses" {
                assert_eq!(body["reasoning"]["summary"], "auto");
            }
            assert_eq!(
                body.pointer(effort_path).and_then(Value::as_str),
                expected,
                "{format}, {model} overridden by {overridden_model}"
            );
        }
    }
}

#[tokio::test]
async fn claude_opencode_go_openai_chat_sends_only_bearer_no_x_api_key() {
    // Issue #330: legacy/editor paths may retain ANTHROPIC_API_KEY, but the
    // OpenAI Chat endpoint still requires Authorization: Bearer.
    let mut provider = Provider::with_id(
        "opencode-go".to_string(),
        "OpenCode Go".to_string(),
        json!({
            "env": {
                "ANTHROPIC_BASE_URL": "https://opencode.ai/zen/go",
                "ANTHROPIC_API_KEY": "sk-oc-token"
            }
        }),
        None,
    );
    provider.meta = Some(ProviderMeta {
        api_format: Some("openai_chat".to_string()),
        ..Default::default()
    });

    let request = build_request(&AppType::Claude, &provider, HeaderMap::new()).await;

    // openai_chat transform rewrites /v1/messages -> /v1/chat/completions upstream.
    assert_eq!(
        request.url().as_str(),
        "https://opencode.ai/zen/go/v1/chat/completions"
    );
    assert_eq!(
        header_value(&request, "authorization"),
        Some("Bearer sk-oc-token")
    );
    assert_eq!(header_value(&request, "x-api-key"), None);
}

#[tokio::test]
async fn claude_gemini_native_prepare_request_rewrites_url_body_and_auth() {
    let mut provider = claude_provider(
        "gemini-native",
        "https://generativelanguage.googleapis.com",
        None,
    );
    provider.meta = Some(ProviderMeta {
        api_format: Some("gemini_native".to_string()),
        ..Default::default()
    });
    let (_db, router) = test_router().await;
    let forwarder = RequestForwarder::new(router).expect("create forwarder");

    let request = forwarder
        .prepare_request(
            &AppType::Claude,
            &provider,
            "/v1/messages",
            &claude_request_body(),
            &HeaderMap::new(),
            ForwardOptions {
                max_retries: 0,
                request_timeout: Some(Duration::from_secs(2)),
                bypass_circuit_breaker: true,
            },
        )
        .await
        .expect("prepare Gemini Native Claude request")
        .build()
        .expect("build Gemini Native Claude request");

    assert_eq!(
        request.url().as_str(),
        "https://generativelanguage.googleapis.com/v1beta/models/claude-3-7-sonnet-20250219:generateContent"
    );
    assert_eq!(
        header_value(&request, "x-goog-api-key"),
        Some("key-gemini-native")
    );
    assert_eq!(header_value(&request, "authorization"), None);
    assert_eq!(header_value(&request, "anthropic-beta"), None);
    assert_eq!(header_value(&request, "anthropic-version"), None);

    let body = request_body_json(&request);
    assert!(body.get("contents").is_some());
    assert!(body.get("messages").is_none());
    assert_eq!(body["generationConfig"]["maxOutputTokens"], 32);
}

#[tokio::test]
async fn claude_gemini_native_prepare_request_preserves_opaque_full_url() {
    let mut provider =
        claude_provider("gemini-full", "https://relay.example/custom/generate", None);
    provider.meta = Some(ProviderMeta {
        api_format: Some("gemini_native".to_string()),
        is_full_url: Some(true),
        ..Default::default()
    });
    let (_db, router) = test_router().await;
    let forwarder = RequestForwarder::new(router).expect("create forwarder");

    let request = forwarder
        .prepare_request(
            &AppType::Claude,
            &provider,
            "/v1/messages",
            &json!({
                "model": "models/gemini-2.5-flash",
                "max_tokens": 4,
                "stream": true,
                "messages": [{
                    "role": "user",
                    "content": "hello"
                }]
            }),
            &HeaderMap::new(),
            ForwardOptions {
                max_retries: 0,
                request_timeout: Some(Duration::from_secs(2)),
                bypass_circuit_breaker: true,
            },
        )
        .await
        .expect("prepare opaque full-url Gemini Native request")
        .build()
        .expect("build opaque full-url Gemini Native request");

    assert_eq!(
        request.url().as_str(),
        "https://relay.example/custom/generate?alt=sse"
    );
    assert_eq!(
        header_value(&request, "x-goog-api-key"),
        Some("key-gemini-full")
    );
}

#[tokio::test]
async fn non_claude_prepare_request_skips_claude_specific_headers() {
    let request = build_request(
        &AppType::Codex,
        &codex_provider("https://example.com"),
        HeaderMap::new(),
    )
    .await;

    assert_eq!(header_value(&request, "anthropic-beta"), None);
    assert_eq!(header_value(&request, "anthropic-version"), None);
    assert_eq!(
        header_value(&request, "authorization"),
        Some("Bearer codex-key")
    );
    assert_eq!(header_value(&request, "accept-encoding"), None);
}

#[tokio::test]
async fn streaming_passthrough_prepare_request_forces_identity_accept_encoding() {
    let mut headers = HeaderMap::new();
    headers.insert("accept-encoding", HeaderValue::from_static("gzip"));
    let (_db, router) = test_router().await;
    let forwarder = RequestForwarder::new(router).expect("create forwarder");
    let request_body = json!({
        "model": "gpt-5.4",
        "input": "hello",
        "stream": true
    });

    let request = forwarder
        .prepare_request(
            &AppType::Codex,
            &codex_provider("https://example.com"),
            "/v1/responses",
            &request_body,
            &headers,
            ForwardOptions {
                max_retries: 0,
                request_timeout: Some(Duration::from_secs(2)),
                bypass_circuit_breaker: true,
            },
        )
        .await
        .expect("prepare streaming passthrough request")
        .build()
        .expect("build streaming passthrough request");

    assert_eq!(header_value(&request, "accept-encoding"), Some("identity"));
}

#[tokio::test]
async fn codex_oauth_prepare_request_ignores_stale_full_url_and_injects_bound_account_headers() {
    let _lock = lock_test_home_and_settings();
    let _manager = CodexOAuthService::test_manager_with_account(
        "acc-bound",
        "rt-bound",
        Some("bound@example.com"),
        Some("at-bound"),
        None,
    )
    .await
    .expect("seed bound account");

    let mut provider = codex_oauth_provider(Some("acc-bound"));
    provider
        .meta
        .as_mut()
        .expect("Codex OAuth metadata")
        .is_full_url = Some(true);
    let request = build_request(&AppType::Claude, &provider, HeaderMap::new()).await;

    assert_eq!(
        request.url().as_str(),
        "https://chatgpt.com/backend-api/codex/responses"
    );
    assert_eq!(
        header_value(&request, "authorization"),
        Some("Bearer at-bound")
    );
    assert_eq!(
        header_value(&request, "chatgpt-account-id"),
        Some("acc-bound")
    );
    assert_eq!(header_value(&request, "originator"), Some("codex_cli_rs"));
    assert_eq!(header_value(&request, "version"), Some("0.169.0"));
    assert_eq!(header_value(&request, "anthropic-beta"), None);
    assert_eq!(header_value(&request, "anthropic-version"), None);
}

#[tokio::test]
async fn codex_oauth_prepare_request_injects_client_session_headers() {
    let _lock = lock_test_home_and_settings();
    let _manager = CodexOAuthService::test_manager_with_account(
        "acc-session",
        "rt-session",
        Some("session@example.com"),
        Some("at-session"),
        None,
    )
    .await
    .expect("seed session account");

    let (_db, router) = test_router().await;
    let forwarder = RequestForwarder::new(router)
        .expect("create forwarder")
        .with_session("codex_session-123".to_string(), true);
    let provider = codex_oauth_provider(Some("acc-session"));
    let request = forwarder
        .prepare_request(
            &AppType::Claude,
            &provider,
            "/v1/messages",
            &claude_request_body(),
            &HeaderMap::new(),
            ForwardOptions {
                max_retries: 0,
                request_timeout: Some(Duration::from_secs(2)),
                bypass_circuit_breaker: true,
            },
        )
        .await
        .expect("prepare request")
        .build()
        .expect("build request");

    assert_eq!(
        header_value(&request, "session_id"),
        Some("codex_session-123")
    );
    assert_eq!(
        header_value(&request, "x-client-request-id"),
        Some("codex_session-123")
    );
    assert_eq!(
        header_value(&request, "x-codex-window-id"),
        Some("codex_session-123:0")
    );
    assert_eq!(header_value(&request, "anthropic-beta"), None);
    assert_eq!(header_value(&request, "anthropic-version"), None);
}

#[tokio::test]
async fn codex_oauth_prepare_request_skips_generated_session_headers() {
    let _lock = lock_test_home_and_settings();
    let _manager = CodexOAuthService::test_manager_with_account(
        "acc-generated",
        "rt-generated",
        Some("generated@example.com"),
        Some("at-generated"),
        None,
    )
    .await
    .expect("seed generated account");

    let (_db, router) = test_router().await;
    let forwarder = RequestForwarder::new(router)
        .expect("create forwarder")
        .with_session("generated-session".to_string(), false);
    let provider = codex_oauth_provider(Some("acc-generated"));
    let request = forwarder
        .prepare_request(
            &AppType::Claude,
            &provider,
            "/v1/messages",
            &claude_request_body(),
            &HeaderMap::new(),
            ForwardOptions {
                max_retries: 0,
                request_timeout: Some(Duration::from_secs(2)),
                bypass_circuit_breaker: true,
            },
        )
        .await
        .expect("prepare request")
        .build()
        .expect("build request");

    assert_eq!(header_value(&request, "session_id"), None);
    assert_eq!(header_value(&request, "x-client-request-id"), None);
    assert_eq!(header_value(&request, "x-codex-window-id"), None);
}

#[tokio::test]
async fn codex_oauth_prepare_request_falls_back_to_default_account() {
    let _lock = lock_test_home_and_settings();
    let _manager = CodexOAuthService::test_manager_with_account(
        "acc-default",
        "rt-default",
        Some("default@example.com"),
        Some("at-default"),
        None,
    )
    .await
    .expect("seed default account");

    let provider = codex_oauth_provider(None);
    let request = build_request(&AppType::Claude, &provider, HeaderMap::new()).await;

    assert_eq!(
        header_value(&request, "authorization"),
        Some("Bearer at-default")
    );
    assert_eq!(
        header_value(&request, "chatgpt-account-id"),
        Some("acc-default")
    );
}

#[tokio::test]
async fn codex_oauth_prepare_request_errors_without_available_account() {
    let _lock = lock_test_home_and_settings();
    let _manager = CodexOAuthService::test_empty_manager()
        .await
        .expect("create empty oauth manager");

    let (_db, router) = test_router().await;
    let forwarder = RequestForwarder::new(router).expect("create forwarder");
    let provider = codex_oauth_provider(None);

    let error = forwarder
        .prepare_request(
            &AppType::Claude,
            &provider,
            "/v1/messages",
            &claude_request_body(),
            &HeaderMap::new(),
            ForwardOptions {
                max_retries: 0,
                request_timeout: Some(Duration::from_secs(2)),
                bypass_circuit_breaker: true,
            },
        )
        .await
        .expect_err("prepare request should fail without codex oauth account");

    assert!(
        error.to_string().contains("Codex OAuth 认证失败"),
        "unexpected error: {error}"
    );
}

#[tokio::test]
async fn github_copilot_prepare_request_uses_responses_for_openai_vendor_model() {
    let _lock = lock_test_home_and_settings();
    let _auth = seed_copilot_account(
        "12345",
        "copilot-openai-token",
        vec![copilot_model("gpt-5.4", "OpenAI")],
    )
    .await;

    let provider = github_copilot_provider(Some("12345"));
    let (_db, router) = test_router().await;
    let forwarder = RequestForwarder::new(router).expect("create forwarder");

    let request = forwarder
        .prepare_request(
            &AppType::Claude,
            &provider,
            "/v1/messages?beta=true&x-id=1",
            &json!({
                "model": "gpt-5.4",
                "max_tokens": 32,
                "messages": [{
                    "role": "user",
                    "content": "hello"
                }]
            }),
            &HeaderMap::new(),
            ForwardOptions {
                max_retries: 0,
                request_timeout: Some(Duration::from_secs(2)),
                bypass_circuit_breaker: true,
            },
        )
        .await
        .expect("prepare Copilot OpenAI vendor request")
        .build()
        .expect("build Copilot OpenAI vendor request");

    assert_eq!(
        request.url().as_str(),
        "https://api.githubcopilot.com/v1/responses?x-id=1"
    );
    assert_eq!(
        header_value(&request, "authorization"),
        Some("Bearer copilot-openai-token")
    );
    assert_eq!(
        header_value(&request, "editor-version"),
        Some("vscode/1.110.1")
    );
    assert_eq!(header_value(&request, "anthropic-beta"), None);
    assert_eq!(header_value(&request, "anthropic-version"), None);

    let body = request_body_json(&request);
    assert_eq!(body["model"], "gpt-5.4");
    assert!(body.get("input").is_some());
    assert!(body.get("messages").is_none());
}

#[tokio::test]
async fn github_copilot_prepare_request_uses_chat_for_anthropic_vendor_model() {
    let _lock = lock_test_home_and_settings();
    let _auth = seed_copilot_account(
        "67890",
        "copilot-anthropic-token",
        vec![copilot_model("claude-sonnet-4.6", "Anthropic")],
    )
    .await;

    let provider = github_copilot_provider(Some("67890"));
    let (_db, router) = test_router().await;
    let forwarder = RequestForwarder::new(router).expect("create forwarder");

    let request = forwarder
        .prepare_request(
            &AppType::Claude,
            &provider,
            "/v1/messages?beta=true&x-id=2",
            &json!({
                "model": "claude-sonnet-4-6",
                "max_tokens": 32,
                "messages": [{
                    "role": "user",
                    "content": [{
                        "type": "text",
                        "text": "hello"
                    }]
                }]
            }),
            &HeaderMap::new(),
            ForwardOptions {
                max_retries: 0,
                request_timeout: Some(Duration::from_secs(2)),
                bypass_circuit_breaker: true,
            },
        )
        .await
        .expect("prepare Copilot Anthropic vendor request")
        .build()
        .expect("build Copilot Anthropic vendor request");

    assert_eq!(
        request.url().as_str(),
        "https://api.githubcopilot.com/chat/completions?x-id=2"
    );
    assert_eq!(
        header_value(&request, "authorization"),
        Some("Bearer copilot-anthropic-token")
    );
    assert_eq!(header_value(&request, "anthropic-beta"), None);
    assert_eq!(header_value(&request, "anthropic-version"), None);

    let body = request_body_json(&request);
    assert_eq!(body["model"], "claude-sonnet-4.6");
    assert!(body["messages"].is_array());
    assert!(body.get("input").is_none());
}

#[tokio::test]
async fn github_copilot_prepare_request_detects_copilot_base_url_without_provider_type() {
    let _lock = lock_test_home_and_settings();
    let _auth = seed_copilot_account(
        "24680",
        "copilot-base-url-token",
        vec![copilot_model("gpt-5.4", "OpenAI")],
    )
    .await;

    let provider = provider_with_request_overrides(
        claude_provider("copilot-url", "https://api.githubcopilot.com", None),
        Some("custom-agent/1.0"),
        &[("x-local-override", "should-not-appear")],
        Some(json!({"copilot_override_marker": true})),
    );
    let (_db, router) = test_router().await;
    let forwarder = RequestForwarder::new(router).expect("create forwarder");

    let request = forwarder
        .prepare_request(
            &AppType::Claude,
            &provider,
            "/v1/messages",
            &json!({
                "model": "gpt-5.4",
                "max_tokens": 32,
                "messages": [{
                    "role": "user",
                    "content": "hello"
                }]
            }),
            &HeaderMap::new(),
            ForwardOptions {
                max_retries: 0,
                request_timeout: Some(Duration::from_secs(2)),
                bypass_circuit_breaker: true,
            },
        )
        .await
        .expect("prepare Copilot base-url request")
        .build()
        .expect("build Copilot base-url request");

    assert_eq!(
        request.url().as_str(),
        "https://api.githubcopilot.com/v1/responses"
    );
    assert_eq!(
        header_value(&request, "authorization"),
        Some("Bearer copilot-base-url-token")
    );
    assert_eq!(header_value(&request, "anthropic-beta"), None);
    assert_eq!(header_value(&request, "anthropic-version"), None);
    assert_ne!(
        header_value(&request, "user-agent"),
        Some("custom-agent/1.0")
    );
    assert_eq!(header_value(&request, "x-local-override"), None);
    assert!(request_body_json(&request)
        .get("copilot_override_marker")
        .is_none());
}

#[tokio::test]
async fn github_copilot_prepare_request_preserves_full_url_relay() {
    let _lock = lock_test_home_and_settings();
    let _auth = seed_copilot_account(
        "13579",
        "copilot-full-url-token",
        vec![copilot_model("gpt-5.4", "OpenAI")],
    )
    .await;

    let mut provider = github_copilot_provider(Some("13579"));
    provider.settings_config["base_url"] = json!("https://relay.example/copilot/fixed?existing=1");
    provider.meta.as_mut().expect("copilot meta").is_full_url = Some(true);

    let (_db, router) = test_router().await;
    let forwarder = RequestForwarder::new(router).expect("create forwarder");

    let request = forwarder
        .prepare_request(
            &AppType::Claude,
            &provider,
            "/v1/messages?beta=true&x-id=3",
            &json!({
                "model": "gpt-5.4",
                "max_tokens": 32,
                "messages": [{
                    "role": "user",
                    "content": "hello"
                }]
            }),
            &HeaderMap::new(),
            ForwardOptions {
                max_retries: 0,
                request_timeout: Some(Duration::from_secs(2)),
                bypass_circuit_breaker: true,
            },
        )
        .await
        .expect("prepare Copilot full-url request")
        .build()
        .expect("build Copilot full-url request");

    assert_eq!(
        request.url().as_str(),
        "https://relay.example/copilot/fixed?existing=1&x-id=3"
    );
    assert_eq!(
        header_value(&request, "authorization"),
        Some("Bearer copilot-full-url-token")
    );
    assert_eq!(header_value(&request, "anthropic-beta"), None);
    assert_eq!(header_value(&request, "anthropic-version"), None);

    let body = request_body_json(&request);
    assert!(body.get("input").is_some());
    assert!(body.get("messages").is_none());
}

#[tokio::test]
async fn github_copilot_prepare_request_sets_agent_initiator_for_tool_results() {
    let _lock = lock_test_home_and_settings();
    let _auth = seed_copilot_account(
        "tool-result",
        "copilot-tool-token",
        vec![copilot_model("claude-sonnet-4.6", "Anthropic")],
    )
    .await;

    let provider = github_copilot_provider(Some("tool-result"));
    let (_db, router) = test_router().await;
    let forwarder = RequestForwarder::new(router).expect("create forwarder");

    let request = forwarder
        .prepare_request(
            &AppType::Claude,
            &provider,
            "/v1/messages",
            &json!({
                "model": "claude-sonnet-4-6",
                "max_tokens": 32,
                "messages": [
                    {
                        "role": "assistant",
                        "content": [{
                            "type": "tool_use",
                            "id": "call_1",
                            "name": "read_file",
                            "input": {"path": "src/lib.rs"}
                        }]
                    },
                    {
                        "role": "user",
                        "content": [
                            {
                                "type": "tool_result",
                                "tool_use_id": "call_1",
                                "content": "file contents"
                            },
                            {
                                "type": "text",
                                "text": "continue"
                            }
                        ]
                    }
                ]
            }),
            &HeaderMap::new(),
            ForwardOptions {
                max_retries: 0,
                request_timeout: Some(Duration::from_secs(2)),
                bypass_circuit_breaker: true,
            },
        )
        .await
        .expect("prepare Copilot tool result request")
        .build()
        .expect("build Copilot tool result request");

    assert_eq!(header_value(&request, "x-initiator"), Some("agent"));
    assert_eq!(
        header_value(&request, "x-interaction-type"),
        Some("conversation-agent")
    );
    assert_eq!(header_value(&request, "x-interaction-id"), None);
}

#[tokio::test]
async fn github_copilot_prepare_request_sets_subagent_headers_and_interaction_id() {
    let _lock = lock_test_home_and_settings();
    let _auth = seed_copilot_account(
        "subagent",
        "copilot-subagent-token",
        vec![copilot_model("claude-sonnet-4.6", "Anthropic")],
    )
    .await;

    let provider = github_copilot_provider(Some("subagent"));
    let (_db, router) = test_router().await;
    let forwarder = RequestForwarder::new(router).expect("create forwarder");

    let request = forwarder
        .prepare_request(
            &AppType::Claude,
            &provider,
            "/v1/messages",
            &json!({
                "model": "claude-sonnet-4-6",
                "max_tokens": 32,
                "metadata": {
                    "session_id": "claude-session-abc"
                },
                "messages": [{
                    "role": "user",
                    "content": [{
                        "type": "text",
                        "text": "<system-reminder>\n{\"__SUBAGENT_MARKER__\":{\"session_id\":\"abc\",\"agent_id\":\"explore-1\",\"agent_type\":\"Explore\"}}\n</system-reminder>\nSearch the repo"
                    }]
                }]
            }),
            &HeaderMap::new(),
            ForwardOptions {
                max_retries: 0,
                request_timeout: Some(Duration::from_secs(2)),
                bypass_circuit_breaker: true,
            },
        )
        .await
        .expect("prepare Copilot subagent request")
        .build()
        .expect("build Copilot subagent request");

    assert_eq!(header_value(&request, "x-initiator"), Some("agent"));
    assert_eq!(
        header_value(&request, "x-interaction-type"),
        Some("conversation-subagent")
    );
    assert!(header_value(&request, "x-interaction-id").is_some());
    assert_eq!(
        header_value(&request, "x-request-id"),
        header_value(&request, "x-agent-task-id")
    );
}

#[tokio::test]
async fn github_copilot_prepare_request_uses_x_session_id_for_interaction_id_fallback() {
    let _lock = lock_test_home_and_settings();
    let _auth = seed_copilot_account(
        "session-header",
        "copilot-session-header-token",
        vec![copilot_model("claude-sonnet-4.6", "Anthropic")],
    )
    .await;

    let provider = github_copilot_provider(Some("session-header"));
    let (_db, router) = test_router().await;
    let forwarder = RequestForwarder::new(router).expect("create forwarder");
    let mut headers = HeaderMap::new();
    headers.insert("x-session-id", HeaderValue::from_static("short-session"));

    let request = forwarder
        .prepare_request(
            &AppType::Claude,
            &provider,
            "/v1/messages",
            &json!({
                "model": "claude-sonnet-4-6",
                "max_tokens": 32,
                "messages": [{
                    "role": "user",
                    "content": "hello"
                }]
            }),
            &headers,
            ForwardOptions {
                max_retries: 0,
                request_timeout: Some(Duration::from_secs(2)),
                bypass_circuit_breaker: true,
            },
        )
        .await
        .expect("prepare Copilot session fallback request")
        .build()
        .expect("build Copilot session fallback request");

    assert!(header_value(&request, "x-interaction-id").is_some());
}

#[tokio::test]
async fn github_copilot_prepare_request_downgrades_warmup_model() {
    let _lock = lock_test_home_and_settings();
    let _auth = seed_copilot_account(
        "warmup",
        "copilot-warmup-token",
        vec![
            copilot_model("gpt-5.4", "OpenAI"),
            copilot_model("gpt-5-mini", "OpenAI"),
        ],
    )
    .await;

    let provider = github_copilot_provider(Some("warmup"));
    let (_db, router) = test_router().await;
    let forwarder = RequestForwarder::new(router).expect("create forwarder");
    let mut headers = HeaderMap::new();
    headers.insert("anthropic-beta", HeaderValue::from_static("beta-signal"));

    let request = forwarder
        .prepare_request(
            &AppType::Claude,
            &provider,
            "/v1/messages?beta=true",
            &json!({
                "model": "gpt-5.4",
                "max_tokens": 32,
                "messages": [{
                    "role": "user",
                    "content": "hello"
                }]
            }),
            &headers,
            ForwardOptions {
                max_retries: 0,
                request_timeout: Some(Duration::from_secs(2)),
                bypass_circuit_breaker: true,
            },
        )
        .await
        .expect("prepare Copilot warmup request")
        .build()
        .expect("build Copilot warmup request");

    assert_eq!(
        request.url().as_str(),
        "https://api.githubcopilot.com/v1/responses"
    );
    assert_eq!(request_body_json(&request)["model"], "gpt-5-mini");
}

#[tokio::test]
async fn github_copilot_prepare_request_strips_thinking_before_transform() {
    let _lock = lock_test_home_and_settings();
    let _auth = seed_copilot_account(
        "thinking",
        "copilot-thinking-token",
        vec![copilot_model("deepseek-reasoner", "Anthropic")],
    )
    .await;

    let provider = github_copilot_provider(Some("thinking"));
    let (_db, router) = test_router().await;
    let forwarder = RequestForwarder::new(router).expect("create forwarder");

    let request = forwarder
        .prepare_request(
            &AppType::Claude,
            &provider,
            "/v1/messages",
            &json!({
                "model": "deepseek-reasoner",
                "max_tokens": 32,
                "messages": [
                    {
                        "role": "assistant",
                        "content": [
                            {"type": "thinking", "thinking": "secret-thought"},
                            {"type": "tool_use", "id": "call_1", "name": "lookup", "input": {}}
                        ]
                    },
                    {
                        "role": "user",
                        "content": [{
                            "type": "tool_result",
                            "tool_use_id": "call_1",
                            "content": "result"
                        }]
                    }
                ]
            }),
            &HeaderMap::new(),
            ForwardOptions {
                max_retries: 0,
                request_timeout: Some(Duration::from_secs(2)),
                bypass_circuit_breaker: true,
            },
        )
        .await
        .expect("prepare Copilot thinking request")
        .build()
        .expect("build Copilot thinking request");

    let body_text = serde_json::to_string(&request_body_json(&request)).expect("serialize body");
    assert!(!body_text.contains("secret-thought"));
}

#[tokio::test]
async fn github_copilot_prepare_request_overrides_client_fingerprint_headers() {
    let _lock = lock_test_home_and_settings();
    let _auth = seed_copilot_account(
        "fingerprint",
        "copilot-fingerprint-token",
        vec![copilot_model("claude-sonnet-4.6", "Anthropic")],
    )
    .await;

    let provider = provider_with_request_overrides(
        github_copilot_provider(Some("fingerprint")),
        Some("custom-agent/1.0"),
        &[
            ("user-agent", "header-override/2.0"),
            ("x-local-override", "should-not-appear"),
        ],
        Some(json!({"copilot_override_marker": true})),
    );
    let (_db, router) = test_router().await;
    let forwarder = RequestForwarder::new(router).expect("create forwarder");
    let mut headers = HeaderMap::new();
    headers.insert("user-agent", HeaderValue::from_static("client-agent"));
    headers.insert("editor-version", HeaderValue::from_static("client-editor"));
    headers.insert("x-initiator", HeaderValue::from_static("user"));
    headers.insert("x-request-id", HeaderValue::from_static("client-request"));
    headers.insert("x-agent-task-id", HeaderValue::from_static("client-task"));

    let request = forwarder
        .prepare_request(
            &AppType::Claude,
            &provider,
            "/v1/messages",
            &json!({
                "model": "claude-sonnet-4-6",
                "max_tokens": 32,
                "messages": [
                    {
                        "role": "assistant",
                        "content": [{
                            "type": "tool_use",
                            "id": "call_1",
                            "name": "read_file",
                            "input": {}
                        }]
                    },
                    {
                        "role": "user",
                        "content": [{
                            "type": "tool_result",
                            "tool_use_id": "call_1",
                            "content": "ok"
                        }]
                    }
                ]
            }),
            &headers,
            ForwardOptions {
                max_retries: 0,
                request_timeout: Some(Duration::from_secs(2)),
                bypass_circuit_breaker: true,
            },
        )
        .await
        .expect("prepare Copilot fingerprint request")
        .build()
        .expect("build Copilot fingerprint request");

    assert_eq!(
        header_value(&request, "user-agent"),
        Some("GitHubCopilotChat/0.38.2")
    );
    assert_eq!(
        header_value(&request, "editor-version"),
        Some("vscode/1.110.1")
    );
    assert_eq!(header_value(&request, "x-initiator"), Some("agent"));
    assert_ne!(
        header_value(&request, "x-request-id"),
        Some("client-request")
    );
    assert_eq!(
        header_value(&request, "x-request-id"),
        header_value(&request, "x-agent-task-id")
    );
    assert_eq!(header_value(&request, "x-local-override"), None);
    assert!(request_body_json(&request)
        .get("copilot_override_marker")
        .is_none());
}

#[tokio::test]
async fn github_copilot_prepare_request_disabled_optimizer_keeps_default_headers_and_model() {
    let _lock = lock_test_home_and_settings();
    let _auth = seed_copilot_account(
        "disabled",
        "copilot-disabled-token",
        vec![
            copilot_model("gpt-5.4", "OpenAI"),
            copilot_model("gpt-5-mini", "OpenAI"),
        ],
    )
    .await;

    let provider = github_copilot_provider(Some("disabled"));
    let (_db, router) = test_router().await;
    let forwarder = RequestForwarder::new(router)
        .expect("create forwarder")
        .with_copilot_optimizer_config(CopilotOptimizerConfig {
            enabled: false,
            ..Default::default()
        })
        .with_session("claude-session-disabled".to_string(), true);
    let mut headers = HeaderMap::new();
    headers.insert("anthropic-beta", HeaderValue::from_static("beta-signal"));

    let request = forwarder
        .prepare_request(
            &AppType::Claude,
            &provider,
            "/v1/messages?beta=true",
            &json!({
                "model": "gpt-5.4",
                "max_tokens": 32,
                "messages": [{
                    "role": "user",
                    "content": "hello"
                }]
            }),
            &headers,
            ForwardOptions {
                max_retries: 0,
                request_timeout: Some(Duration::from_secs(2)),
                bypass_circuit_breaker: true,
            },
        )
        .await
        .expect("prepare Copilot disabled optimizer request")
        .build()
        .expect("build Copilot disabled optimizer request");

    assert_eq!(header_value(&request, "x-initiator"), Some("user"));
    assert_eq!(
        header_value(&request, "x-interaction-type"),
        Some("conversation-agent")
    );
    assert_eq!(header_value(&request, "x-interaction-id"), None);
    assert_eq!(request_body_json(&request)["model"], "gpt-5.4");
}

#[tokio::test]
async fn codex_oauth_prepare_request_rejects_proxy_managed_placeholder_header() {
    let _lock = lock_test_home_and_settings();
    let _manager = CodexOAuthService::test_manager_with_account(
        "acc-placeholder",
        "rt-placeholder",
        Some("placeholder@example.com"),
        Some("at-placeholder"),
        None,
    )
    .await
    .expect("seed placeholder account");

    let (_db, router) = test_router().await;
    let forwarder = RequestForwarder::new(router).expect("create forwarder");
    let provider = codex_oauth_provider(Some("acc-placeholder"));
    let mut headers = HeaderMap::new();
    headers.insert(
        "x-extra-auth",
        HeaderValue::from_static("Bearer PROXY_MANAGED"),
    );

    let error = forwarder
        .prepare_request(
            &AppType::Claude,
            &provider,
            "/v1/messages",
            &claude_request_body(),
            &headers,
            ForwardOptions {
                max_retries: 0,
                request_timeout: Some(Duration::from_secs(2)),
                bypass_circuit_breaker: true,
            },
        )
        .await
        .expect_err("managed upstream placeholder should be rejected before send");

    assert!(
        error.to_string().contains("PROXY_MANAGED"),
        "unexpected error: {error}"
    );
}

#[tokio::test]
async fn non_managed_upstream_allows_proxy_managed_placeholder_guard() {
    let (_db, router) = test_router().await;
    let forwarder = RequestForwarder::new(router).expect("create forwarder");
    let provider = codex_provider("https://example.com");
    let mut headers = HeaderMap::new();
    headers.insert(
        "x-extra-auth",
        HeaderValue::from_static("Bearer PROXY_MANAGED"),
    );

    let request = forwarder
        .prepare_request(
            &AppType::Codex,
            &provider,
            "/v1/responses",
            &json!({"model": "gpt-5.4", "input": "hello"}),
            &headers,
            ForwardOptions {
                max_retries: 0,
                request_timeout: Some(Duration::from_secs(2)),
                bypass_circuit_breaker: true,
            },
        )
        .await
        .expect("non-managed upstream should not reject placeholder-like caller header")
        .build()
        .expect("build request");

    assert_eq!(
        header_value(&request, "x-extra-auth"),
        Some("Bearer PROXY_MANAGED")
    );
}

#[tokio::test]
async fn codex_chat_prepare_request_rewrites_responses_to_chat_completions() {
    let mut provider = codex_chat_provider("https://example.com/v1", "deepseek-chat");
    provider
        .meta
        .as_mut()
        .expect("Codex Chat provider should have metadata")
        .prompt_cache_routing = Some("enabled".to_string());
    let (_db, router) = test_router().await;
    let forwarder = RequestForwarder::new(router)
        .expect("create forwarder")
        .with_session("session-key".to_string(), true);
    let mut headers = HeaderMap::new();
    headers.insert("accept-encoding", HeaderValue::from_static("gzip"));
    let request_body = json!({
        "model": "gpt-5.4",
        "input": "hello",
        "stream": true,
        "prompt_cache_key": "request-key"
    });

    let request = forwarder
        .prepare_request(
            &AppType::Codex,
            &provider,
            "/v1/responses",
            &request_body,
            &headers,
            ForwardOptions {
                max_retries: 0,
                request_timeout: Some(Duration::from_secs(2)),
                bypass_circuit_breaker: true,
            },
        )
        .await
        .expect("prepare Codex Chat bridge request")
        .build()
        .expect("build Codex Chat bridge request");

    assert_eq!(
        request.url().as_str(),
        "https://example.com/v1/chat/completions"
    );
    assert_eq!(
        header_value(&request, "authorization"),
        Some("Bearer codex-key")
    );
    assert_eq!(header_value(&request, "accept-encoding"), Some("identity"));

    let body = request_body_json(&request);
    assert_eq!(body["model"], "deepseek-chat");
    assert!(body.get("input").is_none());
    assert!(body["messages"].is_array());
    assert_eq!(body["messages"][0]["role"], "user");
    assert_eq!(body["messages"][0]["content"], "hello");
    assert_eq!(body["stream"], true);
    assert_eq!(body["stream_options"]["include_usage"], true);
    assert_eq!(body["prompt_cache_key"], "request-key");
}

#[tokio::test]
async fn codex_chat_prepare_request_uses_only_client_provided_session_for_prompt_cache() {
    let mut provider = codex_chat_provider("https://example.com/v1", "deepseek-chat");
    provider
        .meta
        .as_mut()
        .expect("Codex Chat provider should have metadata")
        .prompt_cache_routing = Some("enabled".to_string());
    let body = json!({
        "model": "gpt-5.4",
        "input": "hello"
    });

    let (_db, router) = test_router().await;
    let request = RequestForwarder::new(router)
        .expect("create forwarder")
        .with_session("client-session".to_string(), true)
        .prepare_request(
            &AppType::Codex,
            &provider,
            "/v1/responses",
            &body,
            &HeaderMap::new(),
            ForwardOptions {
                max_retries: 0,
                request_timeout: Some(Duration::from_secs(2)),
                bypass_circuit_breaker: true,
            },
        )
        .await
        .expect("prepare request with client session")
        .build()
        .expect("build request with client session");
    assert_eq!(
        request_body_json(&request)["prompt_cache_key"],
        "client-session"
    );

    let (_db, router) = test_router().await;
    let request = RequestForwarder::new(router)
        .expect("create forwarder")
        .with_session("generated-session".to_string(), false)
        .prepare_request(
            &AppType::Codex,
            &provider,
            "/v1/responses",
            &body,
            &HeaderMap::new(),
            ForwardOptions {
                max_retries: 0,
                request_timeout: Some(Duration::from_secs(2)),
                bypass_circuit_breaker: true,
            },
        )
        .await
        .expect("prepare request with generated session")
        .build()
        .expect("build request with generated session");
    assert!(request_body_json(&request)
        .get("prompt_cache_key")
        .is_none());
}

#[tokio::test]
async fn codex_chat_prepare_request_preserves_responses_query() {
    let provider = codex_chat_provider("https://example.com/v1", "deepseek-chat");
    let (_db, router) = test_router().await;
    let forwarder = RequestForwarder::new(router).expect("create forwarder");
    let request_body = json!({
        "model": "gpt-5.4",
        "input": "hello"
    });

    let request = forwarder
        .prepare_request(
            &AppType::Codex,
            &provider,
            "/v1/responses?foo=bar&api-version=2025-01-01",
            &request_body,
            &HeaderMap::new(),
            ForwardOptions {
                max_retries: 0,
                request_timeout: Some(Duration::from_secs(2)),
                bypass_circuit_breaker: true,
            },
        )
        .await
        .expect("prepare Codex Chat bridge request")
        .build()
        .expect("build Codex Chat bridge request");

    assert_eq!(
        request.url().as_str(),
        "https://example.com/v1/chat/completions?foo=bar&api-version=2025-01-01"
    );
}

#[tokio::test]
async fn codex_chat_prepare_request_preserves_responses_compact_query() {
    let provider = codex_chat_provider("https://example.com/v1", "deepseek-chat");
    let (_db, router) = test_router().await;
    let forwarder = RequestForwarder::new(router).expect("create forwarder");
    let request_body = json!({
        "model": "gpt-5.4",
        "input": "hello"
    });

    let request = forwarder
        .prepare_request(
            &AppType::Codex,
            &provider,
            "/v1/responses/compact?foo=bar",
            &request_body,
            &HeaderMap::new(),
            ForwardOptions {
                max_retries: 0,
                request_timeout: Some(Duration::from_secs(2)),
                bypass_circuit_breaker: true,
            },
        )
        .await
        .expect("prepare Codex Chat compact bridge request")
        .build()
        .expect("build Codex Chat compact bridge request");

    assert_eq!(
        request.url().as_str(),
        "https://example.com/v1/chat/completions?foo=bar"
    );
}

#[tokio::test]
async fn codex_chat_prepare_request_uses_provider_chat_base_without_forcing_v1() {
    let provider = codex_chat_provider("https://api.deepseek.com", "deepseek-v4-pro");
    let (_db, router) = test_router().await;
    let forwarder = RequestForwarder::new(router).expect("create forwarder");
    let request_body = json!({
        "model": "gpt-5.4",
        "input": "hello"
    });

    let request = forwarder
        .prepare_request(
            &AppType::Codex,
            &provider,
            "/v1/responses?foo=bar",
            &request_body,
            &HeaderMap::new(),
            ForwardOptions {
                max_retries: 0,
                request_timeout: Some(Duration::from_secs(2)),
                bypass_circuit_breaker: true,
            },
        )
        .await
        .expect("prepare Codex Chat bridge request")
        .build()
        .expect("build Codex Chat bridge request");

    assert_eq!(
        request.url().as_str(),
        "https://api.deepseek.com/chat/completions?foo=bar"
    );
}

#[tokio::test]
async fn codex_chat_prepare_request_preserves_full_chat_endpoint_base_url() {
    let provider = codex_chat_provider(
        "https://example.com/openai/v1/chat/completions",
        "deepseek-chat",
    );
    let (_db, router) = test_router().await;
    let forwarder = RequestForwarder::new(router).expect("create forwarder");
    let request_body = json!({
        "model": "gpt-5.4",
        "input": "hello"
    });

    let request = forwarder
        .prepare_request(
            &AppType::Codex,
            &provider,
            "/responses",
            &request_body,
            &HeaderMap::new(),
            ForwardOptions {
                max_retries: 0,
                request_timeout: Some(Duration::from_secs(2)),
                bypass_circuit_breaker: true,
            },
        )
        .await
        .expect("prepare Codex Chat bridge request")
        .build()
        .expect("build Codex Chat bridge request");

    assert_eq!(
        request.url().as_str(),
        "https://example.com/openai/v1/chat/completions"
    );
}

#[tokio::test]
async fn codex_chat_prepare_request_preserves_query_with_full_chat_endpoint_base_url() {
    let provider = codex_chat_provider(
        "https://example.com/openai/v1/chat/completions",
        "deepseek-chat",
    );
    let (_db, router) = test_router().await;
    let forwarder = RequestForwarder::new(router).expect("create forwarder");
    let request_body = json!({
        "model": "gpt-5.4",
        "input": "hello"
    });

    let request = forwarder
        .prepare_request(
            &AppType::Codex,
            &provider,
            "/responses?foo=bar",
            &request_body,
            &HeaderMap::new(),
            ForwardOptions {
                max_retries: 0,
                request_timeout: Some(Duration::from_secs(2)),
                bypass_circuit_breaker: true,
            },
        )
        .await
        .expect("prepare Codex Chat bridge request")
        .build()
        .expect("build Codex Chat bridge request");

    assert_eq!(
        request.url().as_str(),
        "https://example.com/openai/v1/chat/completions?foo=bar"
    );
}

#[tokio::test]
async fn codex_anthropic_prepare_request_rewrites_body_url_and_headers() {
    let provider = codex_anthropic_provider("https://gateway.example/api", "claude-sonnet-4-6");
    let (_db, router) = test_router().await;
    let forwarder = RequestForwarder::new(router).expect("create forwarder");
    let mut headers = HeaderMap::new();
    headers.insert("accept", HeaderValue::from_static("text/event-stream"));
    headers.insert("accept-encoding", HeaderValue::from_static("gzip"));
    headers.insert("originator", HeaderValue::from_static("codex_cli_rs"));
    headers.insert("x-stainless-lang", HeaderValue::from_static("rust"));
    headers.insert("x-codex-turn-id", HeaderValue::from_static("turn-1"));
    headers.insert(
        "anthropic-beta",
        HeaderValue::from_static("caller-provided-beta"),
    );

    let request = forwarder
        .prepare_request(
            &AppType::Codex,
            &provider,
            "/v1/responses?foo=bar",
            &json!({
                "model": "gpt-5.4",
                "instructions": "Be useful.",
                "input": "hello",
                "stream": true
            }),
            &headers,
            ForwardOptions {
                max_retries: 0,
                request_timeout: Some(Duration::from_secs(2)),
                bypass_circuit_breaker: true,
            },
        )
        .await
        .expect("prepare Codex Anthropic bridge request")
        .build()
        .expect("build Codex Anthropic bridge request");

    assert_eq!(
        request.url().as_str(),
        "https://gateway.example/api/v1/messages?foo=bar"
    );
    assert_eq!(
        header_value(&request, "authorization"),
        Some("Bearer codex-key")
    );
    assert_eq!(header_value(&request, "x-api-key"), None);
    assert_eq!(header_value(&request, "accept"), Some("application/json"));
    assert_eq!(header_value(&request, "accept-encoding"), Some("identity"));
    assert_eq!(
        header_value(&request, "anthropic-version"),
        Some("2023-06-01")
    );
    assert_eq!(header_value(&request, "anthropic-beta"), None);
    assert_eq!(header_value(&request, "originator"), None);
    assert_eq!(header_value(&request, "x-stainless-lang"), None);
    assert_eq!(header_value(&request, "x-codex-turn-id"), None);

    let body = request_body_json(&request);
    assert_eq!(body["model"], "claude-sonnet-4-6");
    assert_eq!(body["max_tokens"], 8192);
    assert_eq!(body["stream"], true);
    assert!(body["messages"].is_array());
    assert!(body.get("input").is_none());
    assert!(body.get("max_output_tokens").is_none());
}

#[tokio::test]
async fn codex_anthropic_prepare_request_supports_x_api_key_impersonation_and_one_m() {
    let mut provider =
        codex_anthropic_provider("https://gateway.example/v1", "claude-sonnet-4-6[1m]");
    provider.settings_config["modelCatalog"] = json!({
        "models": [{"model": "claude-sonnet-4-6[1m]"}]
    });
    let meta = provider.meta.as_mut().expect("Anthropic metadata");
    meta.api_key_field = Some("ANTHROPIC_API_KEY".to_string());
    meta.impersonate_claude_code = Some(true);
    meta.max_output_tokens = Some(16_384);

    let (_db, router) = test_router().await;
    let forwarder = RequestForwarder::new(router).expect("create forwarder");
    let mut headers = HeaderMap::new();
    headers.insert("user-agent", HeaderValue::from_static("codex-cli/0.1"));
    headers.insert("x-app", HeaderValue::from_static("caller"));

    let request = forwarder
        .prepare_request(
            &AppType::Codex,
            &provider,
            "/responses",
            &json!({
                "model": "claude-sonnet-4-6[1m]",
                "instructions": "Original instructions.",
                "input": "hello"
            }),
            &headers,
            ForwardOptions {
                max_retries: 0,
                request_timeout: Some(Duration::from_secs(2)),
                bypass_circuit_breaker: true,
            },
        )
        .await
        .expect("prepare impersonated Anthropic request")
        .build()
        .expect("build impersonated Anthropic request");

    assert_eq!(
        request.url().as_str(),
        "https://gateway.example/v1/messages"
    );
    assert_eq!(header_value(&request, "x-api-key"), Some("codex-key"));
    assert_eq!(header_value(&request, "authorization"), None);
    assert_eq!(header_value(&request, "x-app"), Some("cli"));
    assert_eq!(
        header_value(&request, "user-agent"),
        Some("claude-cli/1.0.119 (external, cli)")
    );
    assert_eq!(
        header_value(&request, "anthropic-beta"),
        Some("claude-code-20250219,context-1m-2025-08-07")
    );

    let body = request_body_json(&request);
    assert_eq!(body["model"], "claude-sonnet-4-6");
    assert_eq!(body["max_tokens"], 16_384);
    assert_eq!(
        body["system"][0]["text"],
        "You are Claude Code, Anthropic's official CLI for Claude."
    );
    assert!(body["system"][1]["cache_control"].get("ttl").is_none());
    assert!(body["messages"][0]["content"][0]["cache_control"]
        .get("ttl")
        .is_none());
}

#[tokio::test]
async fn codex_anthropic_prepare_request_preserves_full_messages_endpoint() {
    let provider = codex_anthropic_provider(
        "https://gateway.example/custom/v1/messages?existing=1",
        "claude-sonnet-4-6",
    );
    let (_db, router) = test_router().await;
    let forwarder = RequestForwarder::new(router).expect("create forwarder");

    let request = forwarder
        .prepare_request(
            &AppType::Codex,
            &provider,
            "/responses?foo=bar",
            &json!({"model": "gpt-5.4", "input": "hello"}),
            &HeaderMap::new(),
            ForwardOptions {
                max_retries: 0,
                request_timeout: Some(Duration::from_secs(2)),
                bypass_circuit_breaker: true,
            },
        )
        .await
        .expect("prepare full-endpoint Anthropic request")
        .build()
        .expect("build full-endpoint Anthropic request");

    assert_eq!(
        request.url().as_str(),
        "https://gateway.example/custom/v1/messages?existing=1&foo=bar"
    );
}

async fn build_request(
    app_type: &AppType,
    provider: &Provider,
    headers: HeaderMap,
) -> reqwest::Request {
    let (_db, router) = test_router().await;
    let forwarder = RequestForwarder::new(router).expect("create forwarder");

    forwarder
        .prepare_request(
            app_type,
            provider,
            "/v1/messages",
            &claude_request_body(),
            &headers,
            ForwardOptions {
                max_retries: 0,
                request_timeout: Some(Duration::from_secs(2)),
                bypass_circuit_breaker: true,
            },
        )
        .await
        .expect("prepare request")
        .build()
        .expect("build request")
}

fn provider_with_request_overrides(
    mut provider: Provider,
    custom_user_agent: Option<&str>,
    headers: &[(&str, &str)],
    body: Option<Value>,
) -> Provider {
    let meta = provider.meta.get_or_insert_with(ProviderMeta::default);
    meta.custom_user_agent = custom_user_agent.map(str::to_string);
    meta.local_proxy_request_overrides = Some(LocalProxyRequestOverrides {
        headers: headers
            .iter()
            .map(|(name, value)| ((*name).to_string(), (*value).to_string()))
            .collect(),
        body,
    });
    provider
}

fn codex_provider(base_url: &str) -> Provider {
    Provider::with_id(
        "codex".to_string(),
        "Codex Provider".to_string(),
        json!({
            "base_url": base_url,
            "apiKey": "codex-key",
        }),
        None,
    )
}

fn codex_chat_provider(base_url: &str, model: &str) -> Provider {
    let mut provider = Provider::with_id(
        "codex-chat".to_string(),
        "Codex Chat Provider".to_string(),
        json!({
            "base_url": base_url,
            "apiKey": "codex-key",
            "model": model,
        }),
        None,
    );
    provider.meta = Some(ProviderMeta {
        api_format: Some("openai_chat".to_string()),
        ..Default::default()
    });
    provider
}

fn codex_anthropic_provider(base_url: &str, model: &str) -> Provider {
    let mut provider = Provider::with_id(
        "codex-anthropic".to_string(),
        "Codex Anthropic Provider".to_string(),
        json!({
            "base_url": base_url,
            "apiKey": "codex-key",
            "model": model,
        }),
        None,
    );
    provider.meta = Some(ProviderMeta {
        api_format: Some("anthropic".to_string()),
        ..Default::default()
    });
    provider
}

fn codex_oauth_provider(account_id: Option<&str>) -> Provider {
    Provider {
        id: "codex-oauth".to_string(),
        name: "Codex OAuth".to_string(),
        settings_config: json!({
            "base_url": "https://ignored.example.com",
            "apiKey": "ignored-placeholder"
        }),
        website_url: None,
        category: None,
        created_at: None,
        sort_index: None,
        notes: None,
        meta: Some(ProviderMeta {
            provider_type: Some("codex_oauth".to_string()),
            auth_binding: Some(AuthBinding {
                source: AuthBindingSource::ManagedAccount,
                auth_provider: Some("codex_oauth".to_string()),
                account_id: account_id.map(str::to_string),
            }),
            ..Default::default()
        }),
        icon: None,
        icon_color: None,
        in_failover_queue: false,
    }
}

fn github_copilot_provider(account_id: Option<&str>) -> Provider {
    Provider {
        id: "github-copilot".to_string(),
        name: "GitHub Copilot".to_string(),
        settings_config: json!({
            "base_url": "https://ignored.example.com",
            "apiKey": "ignored-placeholder"
        }),
        website_url: None,
        category: None,
        created_at: None,
        sort_index: None,
        notes: None,
        meta: Some(ProviderMeta {
            provider_type: Some("github_copilot".to_string()),
            auth_binding: Some(AuthBinding {
                source: AuthBindingSource::ManagedAccount,
                auth_provider: Some("github_copilot".to_string()),
                account_id: account_id.map(str::to_string),
            }),
            ..Default::default()
        }),
        icon: None,
        icon_color: None,
        in_failover_queue: false,
    }
}

async fn seed_copilot_account(
    account_id: &str,
    copilot_token: &str,
    models: Vec<CopilotModel>,
) -> TestCopilotAuthManagerGuard {
    CopilotAuthService::test_manager_with_account(
        account_id,
        &format!("gho-{account_id}"),
        Some(copilot_token),
        Some("https://api.githubcopilot.com"),
        models,
    )
    .await
    .expect("seed copilot account")
}

fn copilot_model(id: &str, vendor: &str) -> CopilotModel {
    CopilotModel {
        id: id.to_string(),
        name: id.to_string(),
        vendor: vendor.to_string(),
        model_picker_enabled: true,
    }
}

fn header_value<'a>(request: &'a reqwest::Request, name: &str) -> Option<&'a str> {
    request
        .headers()
        .get(name)
        .and_then(|value| value.to_str().ok())
}

fn request_body_json(request: &reqwest::Request) -> Value {
    let bytes = request
        .body()
        .and_then(|body| body.as_bytes())
        .expect("request should have JSON body bytes");
    serde_json::from_slice(bytes).expect("parse request JSON body")
}

#[tokio::test]
async fn codex_oauth_shared_workspace_uses_bound_members_token_and_workspace_header() {
    let _lock = lock_test_home_and_settings();
    let _guard = CodexOAuthService::test_empty_manager().await.unwrap();
    let manager = CodexOAuthService::manager();
    for (id, token) in [("local-a", "token-a"), ("local-b", "token-b")] {
        let id_token = crate::codex_config::test_codex_id_token(id);
        manager
            .add_test_account_with_workspace_and_access_token(
                id,
                "shared-workspace",
                token,
                Some(&id_token),
            )
            .await
            .unwrap();
    }
    manager.set_default_account("local-b").await.unwrap();
    for (id, token) in [("local-a", "Bearer token-a"), ("local-b", "Bearer token-b")] {
        let mut headers = HeaderMap::new();
        headers.insert(
            "authorization",
            HeaderValue::from_static("Bearer other-member"),
        );
        headers.insert(
            "chatgpt-account-id",
            HeaderValue::from_static("wrong-workspace"),
        );
        let request =
            build_request(&AppType::Claude, &codex_oauth_provider(Some(id)), headers).await;
        assert_eq!(header_value(&request, "authorization"), Some(token));
        assert_eq!(
            header_value(&request, "chatgpt-account-id"),
            Some("shared-workspace")
        );
    }
}
