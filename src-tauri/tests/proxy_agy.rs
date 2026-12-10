#![allow(clippy::await_holding_lock)]

#[path = "support.rs"]
mod support;

use std::{
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};

use axum::{
    body::Body,
    extract::{Path, State},
    http::{HeaderMap, StatusCode, Uri},
    routing::{get, post},
    Json, Router,
};
use cc_switch_lib::{
    agy_config::gateway_config_path, get_app_config_dir, read_json_file, Database, Provider,
    ProxyService,
};
use serde_json::{json, Value};
use serial_test::serial;
use support::{ensure_test_home, lock_test_mutex, reset_test_fs};
use tokio::sync::Mutex;

async fn bind_test_listener() -> tokio::net::TcpListener {
    for _ in 0..20 {
        if let Ok(listener) = tokio::net::TcpListener::bind("127.0.0.1:0").await {
            return listener;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind test listener")
}

#[derive(Clone, Default)]
struct UpstreamCapture {
    hits: Arc<AtomicUsize>,
    path_and_query: Arc<Mutex<Option<String>>>,
    body: Arc<Mutex<Option<Value>>>,
    authorization: Arc<Mutex<Option<String>>>,
    goog_api_key: Arc<Mutex<Option<String>>>,
    team_header: Arc<Mutex<Option<String>>>,
}

async fn handle_genai_stream(
    State(capture): State<UpstreamCapture>,
    uri: Uri,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> ([(&'static str, &'static str); 1], Body) {
    capture.hits.fetch_add(1, Ordering::SeqCst);
    *capture.path_and_query.lock().await = uri.path_and_query().map(|pq| pq.as_str().to_string());
    *capture.body.lock().await = Some(body);
    *capture.authorization.lock().await = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    *capture.goog_api_key.lock().await = headers
        .get("x-goog-api-key")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    *capture.team_header.lock().await = headers
        .get("x-team")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);

    let chunk = concat!(
        "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"agy ok\"}]}}],",
        "\"usageMetadata\":{\"promptTokenCount\":12,\"candidatesTokenCount\":5,",
        "\"totalTokenCount\":17,\"cachedContentTokenCount\":2,\"thoughtsTokenCount\":1},",
        "\"modelVersion\":\"gemini-4-argon\"}\n\n"
    );
    let stream = async_stream::stream! {
        yield Ok::<_, std::io::Error>(bytes::Bytes::from_static(chunk.as_bytes()));
    };
    (
        [("content-type", "text/event-stream")],
        Body::from_stream(stream),
    )
}

async fn handle_genai_generate(
    State(capture): State<UpstreamCapture>,
    Path(_path): Path<String>,
    Json(body): Json<Value>,
) -> Json<Value> {
    capture.hits.fetch_add(1, Ordering::SeqCst);
    *capture.body.lock().await = Some(body);
    Json(json!({
        "candidates": [{"content": {"parts": [{"text": "failover ok"}]}}],
        "modelVersion": "gemini-4-argon"
    }))
}

async fn handle_genai_error(State(capture): State<UpstreamCapture>) -> (StatusCode, Json<Value>) {
    capture.hits.fetch_add(1, Ordering::SeqCst);
    (
        StatusCode::SERVICE_UNAVAILABLE,
        Json(json!({"error": {"code": 503, "message": "upstream busy"}})),
    )
}

async fn handle_openai_chat(
    State(capture): State<UpstreamCapture>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Json<Value> {
    capture.hits.fetch_add(1, Ordering::SeqCst);
    *capture.body.lock().await = Some(body);
    *capture.authorization.lock().await = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    *capture.goog_api_key.lock().await = headers
        .get("x-goog-api-key")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);

    Json(json!({
        "id": "chatcmpl-1",
        "object": "chat.completion",
        "model": "deepseek-v4",
        "choices": [{
            "index": 0,
            "message": {"role": "assistant", "content": "openai ok"},
            "finish_reason": "stop"
        }],
        "usage": {"prompt_tokens": 10, "completion_tokens": 4, "total_tokens": 14}
    }))
}

async fn handle_models_unexpected(
    State(capture): State<UpstreamCapture>,
) -> (StatusCode, Json<Value>) {
    capture.hits.fetch_add(1, Ordering::SeqCst);
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(json!({"error": "should not hit upstream"})),
    )
}

fn read_proxy_request_log_row(request_id: &str) -> Option<(String, String, String, String)> {
    let db_path = get_app_config_dir().join("cc-switch.db");
    let conn =
        rusqlite::Connection::open_with_flags(db_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .ok()?;
    conn.query_row(
        "SELECT provider_id, app_type, model, request_model
         FROM proxy_request_logs
         WHERE request_id = ?1",
        [request_id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
    )
    .ok()
}

fn count_proxy_logs_for_app(app_type: &str) -> i64 {
    let db_path = get_app_config_dir().join("cc-switch.db");
    let conn =
        rusqlite::Connection::open_with_flags(db_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .expect("open readonly db");
    conn.query_row(
        "SELECT COUNT(*) FROM proxy_request_logs WHERE app_type = ?1",
        [app_type],
        |row| row.get(0),
    )
    .expect("count proxy logs")
}

#[tokio::test]
#[serial]
async fn agy_genai_effort_rewrite_custom_headers_models_discovery_and_usage_dedup() {
    let _guard = lock_test_mutex();
    reset_test_fs();
    let _home = ensure_test_home();

    let capture = UpstreamCapture::default();
    let models_hits = capture.clone();
    let upstream_router = Router::new()
        .route("/v1beta/models", get(handle_models_unexpected))
        .route("/v1beta/models/*rest", post(handle_genai_stream))
        .with_state(capture.clone());

    let upstream_listener = bind_test_listener().await;
    let upstream_addr = upstream_listener.local_addr().expect("upstream addr");
    let upstream_handle = tokio::spawn(async move {
        let _ = axum::serve(upstream_listener, upstream_router).await;
    });

    let db = Arc::new(Database::init().expect("init database"));
    let provider = Provider::with_id(
        "agy-genai".to_string(),
        "Agy GenAI".to_string(),
        json!({
            "env": {
                "GEMINI_API_KEY": "sk-agy-primary",
                "GOOGLE_GEMINI_BASE_URL": format!("http://{upstream_addr}")
            },
            "gateway": {
                "wireProtocol": "genai",
                "models": ["gemini-4-argon"],
                "customHeaders": {
                    "X-Team": "alpha",
                    "x-goog-api-key": "override-key"
                }
            }
        }),
        Some("custom".to_string()),
    );
    db.save_provider("agy", &provider)
        .expect("save agy provider");
    db.set_current_provider("agy", &provider.id)
        .expect("set current agy provider");

    let mut agy_proxy = db
        .get_proxy_config_for_app("agy")
        .await
        .expect("get agy proxy config");
    agy_proxy.auto_failover_enabled = false;
    db.update_proxy_config_for_app(agy_proxy)
        .await
        .expect("update agy proxy config");

    let service = ProxyService::new(db);
    let mut runtime_config = service.get_config().await.expect("read proxy config");
    runtime_config.listen_port = 0;
    runtime_config.enable_logging = true;
    let proxy = service
        .start_with_runtime_config(runtime_config)
        .await
        .expect("start proxy service");

    let client = reqwest::Client::new();

    // 1. GET /agy/v1beta/models is served locally from gateway.models.
    let models_resp = client
        .get(format!(
            "http://{}:{}/agy/v1beta/models",
            proxy.address, proxy.port
        ))
        .send()
        .await
        .expect("send models discovery request");
    assert!(models_resp.status().is_success());
    let models_json: Value = models_resp.json().await.expect("parse models json");
    let model_names: Vec<&str> = models_json["models"]
        .as_array()
        .expect("models array")
        .iter()
        .filter_map(|item| item.get("name").and_then(Value::as_str))
        .collect();
    assert!(
        model_names.contains(&"models/gemini-4-argon"),
        "expected models/gemini-4-argon in {models_json}"
    );
    assert_eq!(models_hits.hits.load(Ordering::SeqCst), 0);

    // 2. POST with @effort-high rewrites path, thinkingLevel, strips thinkingBudget,
    // merges customHeaders, and records usage with dedup key agy:<cascade_id>:<step>.
    let post_resp = client
        .post(format!(
            "http://{}:{}/agy/v1beta/models/gemini-4-argon%40effort-high:streamGenerateContent?alt=sse",
            proxy.address, proxy.port
        ))
        .json(&json!({
            "contents": [{"role": "user", "parts": [{"text": "hello"}]}],
            "generationConfig": {
                "temperature": 1,
                "thinkingConfig": {"includeThoughts": true, "thinkingBudget": 4000}
            },
            "labels": {
                "cascade_id": "sess-1",
                "last_step_index": "3"
            }
        }))
        .send()
        .await
        .expect("send streamGenerateContent request");
    assert!(post_resp.status().is_success());
    let sse_text = post_resp.text().await.expect("read stream body");
    assert!(
        sse_text.contains("agy ok"),
        "unexpected SSE body: {sse_text}"
    );

    assert_eq!(
        capture.path_and_query.lock().await.as_deref(),
        Some("/v1beta/models/gemini-4-argon:streamGenerateContent?alt=sse")
    );
    let sent_body = capture.body.lock().await.clone().expect("captured body");
    assert_eq!(
        sent_body.pointer("/generationConfig/thinkingConfig"),
        Some(&json!({"includeThoughts": true, "thinkingLevel": "HIGH"}))
    );
    assert_eq!(
        capture.authorization.lock().await.as_deref(),
        Some("Bearer sk-agy-primary")
    );
    assert_eq!(
        capture.goog_api_key.lock().await.as_deref(),
        Some("override-key")
    );
    assert_eq!(capture.team_header.lock().await.as_deref(), Some("alpha"));

    let mut logged = None;
    for _ in 0..50 {
        logged = read_proxy_request_log_row("agy:sess-1:4");
        if logged.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(
        logged,
        Some((
            "agy-genai".to_string(),
            "agy".to_string(),
            "gemini-4-argon".to_string(),
            "gemini-4-argon@effort-high".to_string(),
        )),
        "genai proxy usage log should record stripped model and request_model under dedup request_id"
    );

    service.stop().await.expect("stop proxy service");
    upstream_handle.abort();
}

#[tokio::test]
#[serial]
async fn agy_openai_effort_rewrite_skips_success_usage_logging() {
    let _guard = lock_test_mutex();
    reset_test_fs();
    let _home = ensure_test_home();

    let capture = UpstreamCapture::default();
    let upstream_router = Router::new()
        .route("/v1/chat/completions", post(handle_openai_chat))
        .with_state(capture.clone());

    let upstream_listener = bind_test_listener().await;
    let upstream_addr = upstream_listener.local_addr().expect("upstream addr");
    let upstream_handle = tokio::spawn(async move {
        let _ = axum::serve(upstream_listener, upstream_router).await;
    });

    let db = Arc::new(Database::init().expect("init database"));
    let provider = Provider::with_id(
        "agy-openai".to_string(),
        "Agy OpenAI".to_string(),
        json!({
            "env": {
                "GEMINI_API_KEY": "sk-agy-openai",
                "GOOGLE_GEMINI_BASE_URL": format!("http://{upstream_addr}/v1")
            },
            "gateway": {
                "wireProtocol": "openai"
            }
        }),
        Some("custom".to_string()),
    );
    db.save_provider("agy", &provider)
        .expect("save agy openai provider");
    db.set_current_provider("agy", &provider.id)
        .expect("set current agy provider");

    let mut agy_proxy = db
        .get_proxy_config_for_app("agy")
        .await
        .expect("get agy proxy config");
    agy_proxy.auto_failover_enabled = false;
    db.update_proxy_config_for_app(agy_proxy)
        .await
        .expect("update agy proxy config");

    let service = ProxyService::new(db);
    let mut runtime_config = service.get_config().await.expect("read proxy config");
    runtime_config.listen_port = 0;
    runtime_config.enable_logging = true;
    let proxy = service
        .start_with_runtime_config(runtime_config)
        .await
        .expect("start proxy service");

    let client = reqwest::Client::new();
    let resp = client
        .post(format!(
            "http://{}:{}/agy/v1/chat/completions",
            proxy.address, proxy.port
        ))
        .json(&json!({
            "model": "deepseek-v4@effort-max",
            "messages": [{"role": "user", "content": "hi"}]
        }))
        .send()
        .await
        .expect("send openai request");
    assert!(resp.status().is_success());

    let sent_body = capture.body.lock().await.clone().expect("captured body");
    assert_eq!(sent_body["model"], "deepseek-v4");
    assert_eq!(sent_body["reasoning_effort"], "max");
    assert_eq!(
        capture.authorization.lock().await.as_deref(),
        Some("Bearer sk-agy-openai")
    );
    assert_eq!(capture.goog_api_key.lock().await.as_deref(), None);

    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        count_proxy_logs_for_app("agy"),
        0,
        "successful Agy OpenAI proxy calls must rely on session importer and skip proxy usage logging"
    );

    service.stop().await.expect("stop proxy service");
    upstream_handle.abort();
}

#[tokio::test]
#[serial]
async fn agy_failover_routes_only_within_matching_wire_protocol() {
    let _guard = lock_test_mutex();
    reset_test_fs();
    let _home = ensure_test_home();

    let fail_capture = UpstreamCapture::default();
    let openai_capture = UpstreamCapture::default();
    let ok_capture = UpstreamCapture::default();

    let fail_listener = bind_test_listener().await;
    let fail_addr = fail_listener.local_addr().expect("fail addr");
    let fail_handle = tokio::spawn({
        let state = fail_capture.clone();
        async move {
            let app = Router::new()
                .route("/v1beta/models/*rest", post(handle_genai_error))
                .with_state(state);
            let _ = axum::serve(fail_listener, app).await;
        }
    });

    let openai_listener = bind_test_listener().await;
    let openai_addr = openai_listener.local_addr().expect("openai addr");
    let openai_handle = tokio::spawn({
        let state = openai_capture.clone();
        async move {
            let app = Router::new()
                .route("/v1beta/models/*rest", post(handle_genai_error))
                .route("/v1/chat/completions", post(handle_openai_chat))
                .with_state(state);
            let _ = axum::serve(openai_listener, app).await;
        }
    });

    let ok_listener = bind_test_listener().await;
    let ok_addr = ok_listener.local_addr().expect("ok addr");
    let ok_handle = tokio::spawn({
        let state = ok_capture.clone();
        async move {
            let app = Router::new()
                .route("/v1beta/models/*rest", post(handle_genai_generate))
                .with_state(state);
            let _ = axum::serve(ok_listener, app).await;
        }
    });

    let db = Arc::new(Database::init().expect("init database"));
    for (id, idx, url, proto) in [
        (
            "agy-genai-fail",
            0usize,
            format!("http://{fail_addr}"),
            "genai",
        ),
        (
            "agy-openai-skip",
            1usize,
            format!("http://{openai_addr}/v1"),
            "openai",
        ),
        ("agy-genai-ok", 2usize, format!("http://{ok_addr}"), "genai"),
    ] {
        let mut provider = Provider::with_id(
            id.to_string(),
            id.to_string(),
            json!({
                "env": {
                    "GEMINI_API_KEY": format!("key-{id}"),
                    "GOOGLE_GEMINI_BASE_URL": url
                },
                "gateway": {"wireProtocol": proto}
            }),
            Some("custom".to_string()),
        );
        provider.sort_index = Some(idx);
        provider.in_failover_queue = true;
        db.save_provider("agy", &provider)
            .expect("save queued provider");
    }
    db.set_current_provider("agy", "agy-genai-fail")
        .expect("set current provider");

    let mut agy_proxy = db
        .get_proxy_config_for_app("agy")
        .await
        .expect("get agy proxy config");
    agy_proxy.enabled = true;
    agy_proxy.auto_failover_enabled = true;
    db.update_proxy_config_for_app(agy_proxy)
        .await
        .expect("enable agy auto failover");

    let service = ProxyService::new(db);
    let mut runtime_config = service.get_config().await.expect("read proxy config");
    runtime_config.listen_port = 0;
    let proxy = service
        .start_with_runtime_config(runtime_config)
        .await
        .expect("start proxy service");

    let resp = reqwest::Client::new()
        .post(format!(
            "http://{}:{}/agy/v1beta/models/gemini-4-argon:generateContent",
            proxy.address, proxy.port
        ))
        .json(&json!({"contents": [{"role": "user", "parts": [{"text": "ping"}]}]}))
        .send()
        .await
        .expect("send failover request");
    assert!(resp.status().is_success());

    assert_eq!(fail_capture.hits.load(Ordering::SeqCst), 1);
    assert_eq!(openai_capture.hits.load(Ordering::SeqCst), 0);
    assert_eq!(ok_capture.hits.load(Ordering::SeqCst), 1);

    service.stop().await.expect("stop proxy service");
    fail_handle.abort();
    openai_handle.abort();
    ok_handle.abort();
}

#[tokio::test]
#[serial]
async fn agy_takeover_validation_zero_write_hot_switch_and_restore() {
    let _guard = lock_test_mutex();
    reset_test_fs();
    let _home = ensure_test_home();

    let db = Arc::new(Database::init().expect("init database"));
    let official = Provider::with_id(
        "agy-official".to_string(),
        "Official".to_string(),
        json!({}),
        Some("official".to_string()),
    );
    let keyless = Provider::with_id(
        "agy-keyless".to_string(),
        "Keyless".to_string(),
        json!({"env": {}, "gateway": {"wireProtocol": "genai"}}),
        Some("custom".to_string()),
    );
    let with_ca = Provider::with_id(
        "agy-ca".to_string(),
        "Custom CA".to_string(),
        json!({
            "env": {"GEMINI_API_KEY": "k"},
            "gateway": {"wireProtocol": "genai", "caCertPath": "/tmp/ca.pem"}
        }),
        Some("custom".to_string()),
    );
    let genai_1 = Provider::with_id(
        "agy-genai-1".to_string(),
        "GenAI 1".to_string(),
        json!({
            "env": {"GEMINI_API_KEY": "k1", "GOOGLE_GEMINI_BASE_URL": "https://r1.test"},
            "gateway": {"wireProtocol": "genai", "models": ["gemini-4-argon"]}
        }),
        Some("custom".to_string()),
    );
    let genai_2 = Provider::with_id(
        "agy-genai-2".to_string(),
        "GenAI 2".to_string(),
        json!({
            "env": {"GEMINI_API_KEY": "k2", "GOOGLE_GEMINI_BASE_URL": "https://r2.test"},
            "gateway": {"wireProtocol": "genai", "models": ["gemini-4-neon"]}
        }),
        Some("custom".to_string()),
    );

    for provider in [&official, &keyless, &with_ca, &genai_1, &genai_2] {
        db.save_provider("agy", provider).expect("save provider");
    }

    let service = ProxyService::new(db.clone());
    db.set_app_proxy_preferred_port("agy", 15729)
        .expect("set agy port");

    for invalid_id in ["agy-official", "agy-keyless", "agy-ca"] {
        db.set_current_provider("agy", invalid_id)
            .expect("select invalid provider");
        assert!(
            service.set_takeover_for_app("agy", true).await.is_err(),
            "takeover must reject {invalid_id}"
        );
    }

    db.set_current_provider("agy", &genai_1.id)
        .expect("select genai_1");

    let config_path = gateway_config_path();
    let original_live = json!({
        "gateway": {
            "enabled": true,
            "url": "https://r1.test/v1beta",
            "apiKey": "k1",
            "wireProtocol": "genai"
        },
        "theme": "dracula"
    });
    if let Some(parent) = config_path.parent() {
        std::fs::create_dir_all(parent).expect("create agy config dir");
    }
    std::fs::write(
        &config_path,
        serde_json::to_string_pretty(&original_live).expect("serialize pre-takeover config"),
    )
    .expect("seed pre-takeover config.json");

    service
        .set_takeover_for_app("agy", true)
        .await
        .expect("enable agy takeover");

    let taken_over: Value = read_json_file(&config_path).expect("read taken-over config.json");
    assert_eq!(taken_over.pointer("/gateway/enabled"), Some(&json!(true)));
    assert_eq!(
        taken_over.pointer("/gateway/url"),
        Some(&json!("http://127.0.0.1:15729/agy"))
    );
    assert_eq!(
        taken_over.pointer("/gateway/apiKey"),
        Some(&json!("PROXY_MANAGED"))
    );
    assert_eq!(
        taken_over.pointer("/gateway/wireProtocol"),
        Some(&json!("genai"))
    );
    assert!(taken_over.get("models").is_none());
    assert!(taken_over.get("env").is_none());
    assert_eq!(taken_over.get("theme"), Some(&json!("dracula")));

    let before_hot_switch = std::fs::read(&config_path).expect("read config bytes before switch");
    service
        .hot_switch_provider("agy", &genai_2.id)
        .await
        .expect("hot-switch within same protocol");
    let after_hot_switch = std::fs::read(&config_path).expect("read config bytes after switch");
    assert_eq!(
        before_hot_switch, after_hot_switch,
        "same-protocol genai hot switch must keep config.json byte-identical"
    );

    service
        .set_takeover_for_app("agy", false)
        .await
        .expect("disable agy takeover");
    let restored: Value = read_json_file(&config_path).expect("read restored config.json");
    assert_eq!(restored.get("theme"), Some(&json!("dracula")));
    assert_eq!(
        restored.pointer("/gateway/url"),
        Some(&json!("https://r2.test"))
    );
    assert_eq!(restored.pointer("/gateway/apiKey"), Some(&json!("k2")));
    assert!(restored.get("env").is_none());

    // Direct enable -> disable without hot-switching restores original pre-takeover config verbatim.
    write_test_json(&config_path, &original_live);
    db.set_current_provider("agy", &genai_1.id)
        .expect("reselect genai_1");
    service
        .set_takeover_for_app("agy", true)
        .await
        .expect("re-enable agy takeover");
    service
        .set_takeover_for_app("agy", false)
        .await
        .expect("disable agy takeover");
    let verbatim: Value = read_json_file(&config_path).expect("read verbatim restored config");
    assert_eq!(verbatim, original_live);
}

fn write_test_json(path: &std::path::Path, value: &Value) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("create test json parent");
    }
    std::fs::write(
        path,
        serde_json::to_string_pretty(value).expect("serialize test json"),
    )
    .expect("write test json");
}
