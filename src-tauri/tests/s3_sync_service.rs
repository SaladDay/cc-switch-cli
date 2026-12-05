//! S3 cloud-sync encryption behavior against an in-process, path-style
//! S3-compatible object store (custom endpoints use path-style addressing).

use std::{
    collections::HashMap,
    net::TcpListener,
    sync::{Arc, Mutex},
    thread,
};

use axum::{
    body::{to_bytes, Body},
    extract::State,
    http::{Request, StatusCode},
    response::{IntoResponse, Response},
    routing::any,
    Router,
};
use cc_switch_lib::{
    set_s3_sync_settings, AppState as CcAppState, Database, Provider, S3SyncService, S3SyncSettings,
};
use sha2::{Digest, Sha256};
use tokio::sync::oneshot;

#[path = "support.rs"]
mod support;
use support::{ensure_test_home, lock_test_mutex, reset_test_fs};

const BUCKET: &str = "sync-bucket";
const PREFIX: &str = "/sync-bucket/sync-root/v2/db-v6/default";
/// `"CCSWITCH ENC v2"(15) || salt(16) || nonce(12) || ... || tag(16)`
const ENCRYPTION_OVERHEAD: u64 = 59;

type Objects = Arc<Mutex<HashMap<String, Vec<u8>>>>;

struct TestS3Server {
    endpoint: String,
    objects: Objects,
    shutdown_tx: Option<oneshot::Sender<()>>,
    join_handle: Option<thread::JoinHandle<()>>,
}

impl TestS3Server {
    fn start() -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind test S3 listener");
        let port = listener.local_addr().expect("listener address").port();
        listener
            .set_nonblocking(true)
            .expect("set test S3 listener nonblocking");
        let objects: Objects = Arc::default();
        let state = Arc::clone(&objects);
        let (shutdown_tx, shutdown_rx) = oneshot::channel();
        let join_handle = thread::spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("build test S3 runtime")
                .block_on(async move {
                    let listener = tokio::net::TcpListener::from_std(listener)
                        .expect("convert test S3 listener");
                    let app = Router::new()
                        .route("/*path", any(handle_s3_request))
                        .with_state(state);
                    axum::serve(listener, app)
                        .with_graceful_shutdown(async move {
                            let _ = shutdown_rx.await;
                        })
                        .await
                        .expect("run test S3 server");
                });
        });
        Self {
            endpoint: format!("http://127.0.0.1:{port}"),
            objects,
            shutdown_tx: Some(shutdown_tx),
            join_handle: Some(join_handle),
        }
    }

    fn object(&self, name: &str) -> Option<Vec<u8>> {
        self.objects
            .lock()
            .expect("lock objects")
            .get(&format!("{PREFIX}/{name}"))
            .cloned()
    }

    fn object_count_writes(&self) -> usize {
        self.objects.lock().expect("lock objects").len()
    }
}

impl Drop for TestS3Server {
    fn drop(&mut self) {
        if let Some(shutdown_tx) = self.shutdown_tx.take() {
            let _ = shutdown_tx.send(());
        }
        if let Some(join_handle) = self.join_handle.take() {
            join_handle.join().expect("join test S3 server thread");
        }
    }
}

async fn handle_s3_request(State(objects): State<Objects>, request: Request<Body>) -> Response {
    let method = request.method().as_str().to_string();
    let path = request.uri().path().to_string();
    match method.as_str() {
        "PUT" => {
            let bytes = to_bytes(request.into_body(), usize::MAX)
                .await
                .expect("read PUT body")
                .to_vec();
            objects.lock().expect("lock PUT").insert(path, bytes);
            StatusCode::OK.into_response()
        }
        "GET" | "HEAD" => match objects.lock().expect("lock GET").get(&path).cloned() {
            Some(bytes) => {
                let etag = format!("\"{:x}\"", Sha256::digest(&bytes));
                let body = if method == "HEAD" { Vec::new() } else { bytes };
                (StatusCode::OK, [("etag", etag)], body).into_response()
            }
            None => StatusCode::NOT_FOUND.into_response(),
        },
        _ => StatusCode::METHOD_NOT_ALLOWED.into_response(),
    }
}

fn save_settings(endpoint: &str, key: &str) {
    set_s3_sync_settings(Some(S3SyncSettings {
        enabled: true,
        region: "auto".to_string(),
        bucket: BUCKET.to_string(),
        access_key_id: "AKID".to_string(),
        secret_access_key: "SECRET".to_string(),
        endpoint: endpoint.to_string(),
        remote_root: "sync-root".to_string(),
        profile: "default".to_string(),
        encryption_key: key.to_string(),
        ..S3SyncSettings::default()
    }))
    .expect("save S3 settings");
}

fn seed_provider(state: &CcAppState) {
    let provider = Provider::with_id(
        "s3-provider".to_string(),
        "S3 Provider".to_string(),
        serde_json::json!({ "env": { "ANTHROPIC_API_KEY": "db-key" } }),
        Some("claude".to_string()),
    );
    state
        .db
        .save_provider("claude", &provider)
        .expect("save provider");
}

fn manifest(server: &TestS3Server) -> serde_json::Value {
    serde_json::from_slice(&server.object("manifest.json").expect("manifest uploaded"))
        .expect("parse manifest")
}

#[test]
fn s3_encrypted_round_trip_reports_status_and_guards_overwrites() {
    let _guard = lock_test_mutex();
    reset_test_fs();
    let _home = ensure_test_home();
    let server = TestS3Server::start();

    save_settings(&server.endpoint, "shared-key");
    let state = CcAppState::try_new().expect("create app state");
    seed_provider(&state);
    drop(state);
    S3SyncService::upload().expect("encrypted S3 upload");

    let remote = manifest(&server);
    assert_eq!(remote["encryption"]["version"], 2);
    for name in ["db.sql", "skills.zip"] {
        let stored = server.object(name).expect("artifact uploaded");
        assert!(
            stored.starts_with(b"CCSWITCH ENC v2"),
            "{name} is ciphertext"
        );
        assert_eq!(
            stored.len() as u64,
            remote["artifacts"][name]["size"].as_u64().unwrap() + ENCRYPTION_OVERHEAD,
            "{name}: manifest must record plaintext size like the desktop app"
        );
    }

    let info = S3SyncService::fetch_remote_info()
        .expect("remote info")
        .expect("remote exists");
    assert!(info.encrypted);
    assert_eq!(info.encryption_status, "matched");

    // Wrong key: never uploads, never downloads.
    save_settings(&server.endpoint, "wrong-key");
    let manifest_before = server.object("manifest.json");
    let objects_before = server.object_count_writes();
    assert_eq!(
        S3SyncService::fetch_remote_info()
            .unwrap()
            .unwrap()
            .encryption_status,
        "key_mismatch"
    );
    assert!(S3SyncService::upload_with_options(true).is_err());
    assert!(S3SyncService::download().is_err());

    // No key: download asks for the key; upload refuses plaintext unless confirmed.
    save_settings(&server.endpoint, "");
    assert_eq!(
        S3SyncService::fetch_remote_info()
            .unwrap()
            .unwrap()
            .encryption_status,
        "missing_key"
    );
    let err = S3SyncService::download().expect_err("download needs the key");
    assert!(
        err.to_string().contains("encryption key") || err.to_string().contains("加密密钥"),
        "unexpected error: {err}"
    );
    S3SyncService::upload().expect_err("plaintext overwrite needs confirmation");
    assert_eq!(server.object("manifest.json"), manifest_before);
    assert_eq!(server.object_count_writes(), objects_before);

    // Matching key restores the encrypted snapshot.
    save_settings(&server.endpoint, "shared-key");
    S3SyncService::download().expect("download with the shared key");
    assert!(Database::init()
        .expect("open restored db")
        .get_provider_by_id("s3-provider", "claude")
        .expect("query provider")
        .is_some());

    // Explicitly confirmed plaintext overwrite from a key-less device.
    save_settings(&server.endpoint, "");
    S3SyncService::upload_with_options(true).expect("confirmed plaintext overwrite");
    assert!(manifest(&server).get("encryption").is_none());
    assert!(!server
        .object("db.sql")
        .expect("db.sql")
        .starts_with(b"CCSWITCH ENC"));
    assert_eq!(
        S3SyncService::fetch_remote_info()
            .unwrap()
            .unwrap()
            .encryption_status,
        "none"
    );
}
