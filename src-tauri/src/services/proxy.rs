mod codex_toml;

use std::{
    collections::HashMap,
    future::Future,
    sync::{Arc, Mutex as StdMutex, OnceLock, Weak},
    time::Duration,
};

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use tokio::sync::RwLock;

use crate::{
    app_config::AppType,
    codex_config::{get_codex_auth_path, get_codex_config_path},
    config::{get_claude_settings_path, read_json_file, write_json_file, write_text_file},
    database::Database,
    gemini_config::{env_to_json, get_gemini_env_path, read_gemini_env},
    provider::Provider,
    proxy::{
        switch_lock::SwitchLockManager,
        types::{ActiveTarget, GlobalProxyConfig, ProxyTakeoverStatus},
        ProxyConfig, ProxyServer, ProxyServerInfo, ProxyStatus,
    },
    services::provider::live_merge,
    AppError,
};

#[cfg(test)]
use crate::claude_model_config::CLAUDE_CONTEXT_WINDOW_ENV_KEYS;

const PROXY_TOKEN_PLACEHOLDER: &str = "PROXY_MANAGED";
const PROXY_RUNTIME_SESSION_KEY: &str = "proxy_runtime_session";
const PROXY_RUNTIME_KIND_ENV_KEY: &str = "CC_SWITCH_PROXY_RUNTIME_KIND";
const PROXY_RUNTIME_SESSION_TOKEN_ENV_KEY: &str = "CC_SWITCH_PROXY_SESSION_TOKEN";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClaudeTakeoverAuthPolicy {
    AuthToken,
}

#[derive(Debug, Clone, Copy, Default)]
struct EnableTakeoverOptions {
    runtime_already_known: bool,
    restore_existing_backup_before_takeover: bool,
}

#[derive(Clone)]
pub struct ProxyService {
    db: Arc<Database>,
    runtime: Arc<ProxyRuntimeState>,
    switch_locks: SwitchLockManager,
}

struct ProxyRuntimeState {
    server: RwLock<Option<ProxyServer>>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct HotSwitchOutcome {
    pub logical_target_changed: bool,
}

#[derive(Debug, Clone)]
pub struct GlobalProxySwitchUpdate {
    pub config: GlobalProxyConfig,
    pub cleared_auto_failover: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[derive(Default)]
enum PersistedProxyRuntimeSessionKind {
    #[serde(alias = "foreground")]
    #[default]
    Foreground,
    ManagedExternal,
}

impl PersistedProxyRuntimeSessionKind {
    fn from_env() -> Self {
        match std::env::var(PROXY_RUNTIME_KIND_ENV_KEY).ok().as_deref() {
            Some("managed_external") => Self::ManagedExternal,
            _ => Self::Foreground,
        }
    }

    #[cfg(test)]
    fn as_env_value(&self) -> &'static str {
        match self {
            Self::Foreground => "foreground",
            Self::ManagedExternal => "managed_external",
        }
    }

    fn is_managed_external(&self) -> bool {
        matches!(self, Self::ManagedExternal)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PersistedProxyRuntimeSession {
    pid: u32,
    address: String,
    port: u16,
    started_at: String,
    #[serde(default)]
    kind: PersistedProxyRuntimeSessionKind,
    #[serde(default)]
    session_token: Option<String>,
    #[serde(default)]
    app_type: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PersistedProxyRuntimeSessions {
    workers: HashMap<String, PersistedProxyRuntimeSession>,
}

#[derive(Debug, Clone)]
pub(crate) struct LiveManagedRuntimeSession {
    pub app_type: AppType,
    pub pid: u32,
    pub address: String,
    pub port: u16,
    pub started_at: String,
    pub session_token: String,
}

enum ExternalProxyStatusProbe {
    Matched(Box<ProxyStatus>),
    Mismatched,
    Unreachable,
}

struct AutoFailoverActivation {
    app_type: AppType,
    previous_db_current_provider: Option<String>,
    previous_local_current_provider: Option<String>,
    previous_live_backup: Option<String>,
    rollback_live_backup: String,
}

fn proxy_runtime_registry() -> &'static StdMutex<HashMap<String, Weak<ProxyRuntimeState>>> {
    static REGISTRY: OnceLock<StdMutex<HashMap<String, Weak<ProxyRuntimeState>>>> = OnceLock::new();
    REGISTRY.get_or_init(|| StdMutex::new(HashMap::new()))
}

impl ProxyService {
    pub(crate) async fn lock_switch_for_app(
        &self,
        app_type: &str,
    ) -> tokio::sync::OwnedMutexGuard<()> {
        self.switch_locks.lock_for_app(app_type).await
    }

    fn run_in_blocking_runtime<T, F, Fut>(&self, task: F) -> Result<T, String>
    where
        T: Send + 'static,
        F: FnOnce(ProxyService) -> Fut + Send + 'static,
        Fut: Future<Output = Result<T, String>> + Send + 'static,
    {
        let service = self.clone();
        let handle = std::thread::Builder::new()
            .name("cc-switch-proxy-blocking".to_string())
            .spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|e| format!("failed to create async runtime: {e}"))?;
                runtime.block_on(task(service))
            })
            .map_err(|e| format!("spawn proxy runtime helper failed: {e}"))?;

        handle
            .join()
            .map_err(|_| "proxy runtime helper panicked".to_string())?
    }

    pub fn is_running_blocking(&self) -> Result<bool, String> {
        self.run_in_blocking_runtime(|service| async move { Ok(service.is_running().await) })
    }

    pub fn is_app_takeover_active_sync(&self, app_type: &AppType) -> Result<bool, String> {
        let app_key = app_type.as_str();
        let app_proxy = self
            .db
            .get_proxy_config_for_app_or_default_sync(app_key)
            .map_err(|error| format!("load proxy config for {app_key} failed: {error}"))?;
        if app_proxy.enabled {
            return Ok(true);
        }

        if self
            .db
            .get_live_backup_sync(app_key)
            .map_err(|error| format!("load live backup for {app_key} failed: {error}"))?
            .is_some()
        {
            return Ok(true);
        }

        Ok(self.detect_takeover_in_live_config_for_app(app_type))
    }

    pub fn is_app_takeover_active_blocking(&self, app_type: &AppType) -> Result<bool, String> {
        self.is_app_takeover_active_sync(app_type)
    }

    pub fn should_skip_startup_recovery_for_active_managed_session_blocking(
        &self,
    ) -> Result<bool, String> {
        Ok(self.should_skip_startup_recovery_for_active_managed_session())
    }

    fn should_skip_startup_recovery_for_active_managed_session(&self) -> bool {
        self.load_persisted_runtime_sessions()
            .into_iter()
            .any(|session| self.should_preserve_takeover_for_active_managed_session(&session))
    }

    pub fn recover_takeovers_on_startup_blocking(&self) -> Result<(), String> {
        self.run_in_blocking_runtime(|service| async move {
            service.recover_takeovers_on_startup().await
        })
    }

    pub(crate) fn recover_takeovers_on_startup_if_not_running_blocking(
        &self,
    ) -> Result<bool, String> {
        let has_in_memory_server = self
            .runtime
            .server
            .try_read()
            .is_ok_and(|server| server.is_some());
        if !has_in_memory_server
            && self.load_persisted_runtime_sessions().is_empty()
            && !self
                .db
                .has_any_proxy_takeover_or_failover_state_sync()
                .unwrap_or(true)
            && ![
                AppType::Claude,
                AppType::Codex,
                AppType::Gemini,
                AppType::Agy,
            ]
            .iter()
            .any(|app| self.detect_takeover_in_live_config_for_app(app))
        {
            return Ok(true);
        }

        self.run_in_blocking_runtime(|service| async move {
            if service.is_running().await {
                Ok(false)
            } else {
                service.recover_takeovers_on_startup().await?;
                Ok(true)
            }
        })
    }

    pub fn new(db: Arc<Database>) -> Self {
        let runtime = Self::shared_runtime_state(db.runtime_key());
        Self {
            db,
            runtime,
            switch_locks: SwitchLockManager::new(),
        }
    }

    fn shared_runtime_state(runtime_key: &str) -> Arc<ProxyRuntimeState> {
        let mut registry = proxy_runtime_registry()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());

        if let Some(existing) = registry.get(runtime_key).and_then(Weak::upgrade) {
            return existing;
        }

        let runtime = Arc::new(ProxyRuntimeState {
            server: RwLock::new(None),
        });
        registry.insert(runtime_key.to_string(), Arc::downgrade(&runtime));
        runtime
    }

    #[cfg(test)]
    fn apply_claude_takeover_fields(config: &mut Value, proxy_url: &str) {
        Self::apply_claude_takeover_fields_with_policy(
            config,
            proxy_url,
            ClaudeTakeoverAuthPolicy::AuthToken,
        );
    }

    fn apply_claude_takeover_fields_for_provider(
        config: &mut Value,
        proxy_url: &str,
        provider: &Provider,
    ) {
        use crate::live::project::claude::{
            proxy_projection, store_into_row, ClaudeProjection, ProxyAuth,
        };
        let auth = if provider.uses_managed_account_auth() {
            ProxyAuth::Managed {
                auth_token: !provider.is_github_copilot() || !provider.claude_uses_api_key_field(),
            }
        } else {
            ProxyAuth::AuthToken
        };
        let target = proxy_projection(
            &ClaudeProjection::of(&provider.settings_config),
            proxy_url,
            auth,
            None,
        );
        *config = store_into_row(config, &target);
    }

    fn apply_claude_takeover_fields_with_policy(
        config: &mut Value,
        proxy_url: &str,
        auth_policy: ClaudeTakeoverAuthPolicy,
    ) {
        use crate::live::project::claude::{
            proxy_projection, store_into_row, ClaudeProjection, ProxyAuth,
        };
        let auth = match auth_policy {
            ClaudeTakeoverAuthPolicy::AuthToken => ProxyAuth::AuthToken,
        };
        let target = proxy_projection(&ClaudeProjection::of(config), proxy_url, auth, None);
        *config = store_into_row(config, &target);
    }

    pub async fn start(&self) -> Result<ProxyServerInfo, String> {
        let _guard = crate::services::state_coordination::acquire_restore_mutation_guard().await?;
        let config = self.get_config().await.map_err(|e| e.to_string())?;
        self.start_with_resolved_config_unlocked(config).await
    }

    pub async fn start_with_runtime_config(
        &self,
        config: ProxyConfig,
    ) -> Result<ProxyServerInfo, String> {
        let _guard = crate::services::state_coordination::acquire_restore_mutation_guard().await?;
        self.start_with_resolved_config_unlocked(config).await
    }

    pub async fn start_managed_session(&self, app_type: &str) -> Result<ProxyServerInfo, String> {
        // This delegates to the daemon, whose IPC handler owns the state
        // mutation guard while it rewrites live config. Holding the guard in
        // the caller while waiting for the daemon can deadlock the handshake.
        self.start_managed_session_unlocked(app_type).await
    }

    async fn start_managed_session_unlocked(
        &self,
        app_type: &str,
    ) -> Result<ProxyServerInfo, String> {
        Self::ensure_managed_sessions_supported()?;

        let app_type = Self::takeover_app_from_str(app_type)?;
        if self.has_running_foreground_runtime().await {
            return Err(
                "proxy is already running in foreground mode; stop the current runtime before attaching another app to a managed session"
                    .to_string(),
            );
        }

        let current_status = self.get_status().await;
        let persisted_sessions = self.load_persisted_runtime_sessions();
        if current_status.running
            && current_status.active_workers.is_empty()
            && persisted_sessions.is_empty()
        {
            return Err(
                "proxy is already running in foreground mode; stop the current runtime before attaching another app to a managed session"
                    .to_string(),
            );
        }
        if current_status.running {
            // Daemon is already running this worker. Just attach the app.
            let fallback_provider_id = self.current_provider_fallback_for_app(&app_type)?;
            self.daemon_ensure_worker(app_type.as_str(), fallback_provider_id.as_deref())
                .await
        } else {
            let fallback_provider_id = self.current_provider_fallback_for_app(&app_type)?;
            self.validate_app_proxy_activation(&app_type, fallback_provider_id.as_deref())
                .await?;
            self.daemon_ensure_worker(app_type.as_str(), fallback_provider_id.as_deref())
                .await
        }
    }

    fn current_provider_fallback_for_app(
        &self,
        app_type: &AppType,
    ) -> Result<Option<String>, String> {
        let provider_id =
            crate::settings::get_effective_current_provider(self.db.as_ref(), app_type).map_err(
                |error| {
                    format!(
                        "load effective current provider for {} failed: {error}",
                        app_type.as_str()
                    )
                },
            )?;
        if let Some(provider_id) = provider_id.as_deref() {
            self.db
                .set_current_provider(app_type.as_str(), provider_id)
                .map_err(|error| {
                    format!(
                        "persist current provider {provider_id} for {} failed: {error}",
                        app_type.as_str()
                    )
                })?;
        }
        Ok(provider_id)
    }

    async fn daemon_ensure_worker(
        &self,
        app_type: &str,
        fallback_provider_id: Option<&str>,
    ) -> Result<ProxyServerInfo, String> {
        #[cfg(unix)]
        {
            use crate::daemon::ipc::client;
            use crate::daemon::ipc::protocol::{Request, Response};
            let socket_path = crate::daemon::paths::socket_path();
            let app_type = app_type.to_string();
            let fallback_provider_id = fallback_provider_id.map(str::to_string);
            let response = tokio::task::spawn_blocking(move || {
                let mut stream = client::connect_or_spawn(&socket_path, || {
                    let bin = Self::resolve_managed_proxy_executable()
                        .map_err(client::ClientError::NoDaemon)?;
                    Ok(bin)
                })?;
                client::exchange(
                    &mut stream,
                    &Request::EnsureWorker {
                        app_type,
                        fallback_provider_id,
                    },
                )
            })
            .await
            .map_err(|err| format!("daemon ensure worker task panicked: {err}"))?
            .map_err(|err| format!("daemon ensure worker failed: {err}"))?;

            match response {
                Response::Worker {
                    address,
                    port,
                    started_at,
                    ..
                } => Ok(ProxyServerInfo {
                    address,
                    port,
                    started_at: started_at.unwrap_or_else(|| chrono::Utc::now().to_rfc3339()),
                }),
                Response::Error { message } => Err(message),
                other => Err(format!(
                    "daemon ensure worker returned unexpected response: {other:?}"
                )),
            }
        }

        #[cfg(not(unix))]
        {
            let _ = app_type;
            Err("managed sessions are only supported on unix".to_string())
        }
    }

    async fn daemon_drop_takeover(&self, app_type: &str) -> Result<(), String> {
        #[cfg(unix)]
        {
            use crate::daemon::ipc::client;
            use crate::daemon::ipc::protocol::{Request, Response};
            use std::io::ErrorKind;
            let socket_path = crate::daemon::paths::socket_path();
            // No socket at all → daemon isn't running. Do the cleanup the
            // daemon would have done so the DB and live config stay aligned
            // with "this app is no longer being proxied".
            if !socket_path.exists() {
                return self.local_disable_takeover(app_type).await;
            }
            let app_type_owned = app_type.to_string();
            let socket_for_task = socket_path.clone();
            let outcome = tokio::task::spawn_blocking(
                move || -> Result<Option<Response>, client::ClientError> {
                    let mut stream = match client::connect(&socket_for_task) {
                        Ok(s) => s,
                        // ECONNREFUSED / ENOENT here means the socket inode is
                        // a leftover from a daemon that died ungracefully —
                        // nobody is listening. Treat as "no daemon" and let
                        // the caller fall back to local cleanup.
                        Err(client::ClientError::Io(e))
                            if matches!(
                                e.kind(),
                                ErrorKind::ConnectionRefused | ErrorKind::NotFound
                            ) =>
                        {
                            return Ok(None);
                        }
                        Err(e) => return Err(e),
                    };
                    client::exchange(
                        &mut stream,
                        &Request::DropTakeover {
                            app_type: app_type_owned,
                        },
                    )
                    .map(Some)
                },
            )
            .await
            .map_err(|err| format!("daemon drop takeover task panicked: {err}"))?
            .map_err(|err| format!("daemon drop takeover failed: {err}"))?;

            match outcome {
                Some(Response::Ok) => Ok(()),
                Some(Response::Error { message }) => Err(message),
                Some(other) => Err(format!(
                    "daemon drop takeover returned unexpected response: {other:?}"
                )),
                None => {
                    // Stale socket inode — best-effort remove so the next call
                    // takes the !socket_path.exists() short-circuit instead of
                    // tripping over the same ECONNREFUSED again.
                    let _ = std::fs::remove_file(&socket_path);
                    self.local_disable_takeover(app_type).await
                }
            }
        }

        #[cfg(not(unix))]
        {
            let _ = app_type;
            Err("managed sessions are only supported on unix".to_string())
        }
    }

    async fn should_drop_takeover_via_daemon(&self, app_type: &AppType) -> Result<bool, String> {
        // The daemon owns its workers even when the persisted runtime marker
        // is missing or stale. Let DropTakeover resolve authoritative state;
        // its transport handling falls back locally only for an absent daemon
        // and propagates other errors instead of reporting a false success.
        #[cfg(unix)]
        if crate::daemon::paths::socket_path().exists() {
            return Ok(true);
        }

        let Some(session) = self.load_persisted_runtime_session_for_app(app_type) else {
            self.remove_stale_daemon_socket_if_unreachable();
            return Ok(false);
        };

        if !session.kind.is_managed_external() {
            if let Some(status) = Self::daemon_status_snapshot().await {
                return Ok(Self::status_has_worker_for_app(&status, app_type));
            }
            return Ok(true);
        }

        if !Self::is_process_alive(session.pid) {
            self.clear_persisted_runtime_session_for_app(app_type)?;
            return Ok(false);
        }

        match Self::probe_external_proxy_status(&session).await {
            ExternalProxyStatusProbe::Matched(_) => Ok(true),
            ExternalProxyStatusProbe::Mismatched | ExternalProxyStatusProbe::Unreachable => {
                self.clear_persisted_runtime_session_for_app(app_type)?;
                Ok(false)
            }
        }
    }

    #[cfg(unix)]
    fn remove_stale_daemon_socket_if_unreachable(&self) {
        use std::io::ErrorKind;

        let socket_path = crate::daemon::paths::socket_path();
        if !socket_path.exists() {
            return;
        }

        match std::os::unix::net::UnixStream::connect(&socket_path) {
            Ok(_) => {}
            Err(error)
                if matches!(
                    error.kind(),
                    ErrorKind::ConnectionRefused | ErrorKind::NotFound
                ) =>
            {
                let _ = std::fs::remove_file(socket_path);
            }
            Err(_) => {}
        }
    }

    #[cfg(not(unix))]
    fn remove_stale_daemon_socket_if_unreachable(&self) {}

    /// Foreground-only fallback for when no daemon is reachable. Drops the
    /// per-app takeover via the same code path the supervisor uses, takes the
    /// cross-process state-mutation guard around it (so a concurrent CLI
    /// invocation can't race the live-config restore), and clears the matching
    /// daemon-managed runtime marker.
    async fn local_disable_takeover(&self, app_type: &str) -> Result<(), String> {
        let app = Self::takeover_app_from_str(app_type)?;
        let _guard = crate::services::state_coordination::acquire_restore_mutation_guard().await?;
        self.disable_takeover_for_app_unlocked(&app, false).await?;
        if !self
            .db
            .is_live_takeover_active()
            .await
            .map_err(|error| format!("check active takeovers failed: {error}"))?
        {
            self.sync_persisted_global_proxy_enabled(false).await?;
        }
        if let Some(session) = self.load_persisted_runtime_session_for_app(&app) {
            if session.kind.is_managed_external()
                && matches!(
                    Self::probe_external_proxy_status(&session).await,
                    ExternalProxyStatusProbe::Matched(_)
                )
                && Self::is_process_alive(session.pid)
            {
                Self::terminate_external_process(session.pid).await?;
            }
        }
        let _ = self.clear_persisted_runtime_session_for_app(&app);
        Ok(())
    }

    pub async fn set_managed_session_for_app(
        &self,
        app_type: &str,
        enabled: bool,
    ) -> Result<(), String> {
        // Intentionally NO state-mutation guard here. This function purely
        // delegates to the daemon (`daemon_ensure_worker` / `daemon_drop_takeover`)
        // which acquires its own cross-process guard inside its IPC handler.
        // Holding the guard on the foreground side and then making a synchronous
        // IPC call deadlocks against the daemon's handler — observed as
        // "Resource temporarily unavailable (os error 35)" once the IPC read
        // times out.
        self.set_managed_session_for_app_unlocked(app_type, enabled)
            .await
    }

    async fn set_managed_session_for_app_unlocked(
        &self,
        app_type: &str,
        enabled: bool,
    ) -> Result<(), String> {
        let app_type_enum = Self::takeover_app_from_str(app_type)?;

        if enabled {
            if self.has_running_foreground_runtime().await {
                return Err(
                    "proxy is already running in foreground mode; stop the current runtime before attaching another app to a managed session"
                        .to_string(),
                );
            }

            self.cleanup_legacy_managed_runtime_session_before_daemon_start()
                .await?;

            let status = self.get_status().await;
            if status.running
                && status.active_workers.is_empty()
                && self.load_persisted_runtime_sessions().is_empty()
            {
                return Err(
                    "proxy is already running in foreground mode; stop the current runtime before attaching another app to a managed session"
                        .to_string(),
                );
            }

            // Daemon-driven path: ensure worker is up + takeover is on for this app.
            let fallback_provider_id = self.current_provider_fallback_for_app(&app_type_enum)?;
            self.daemon_ensure_worker(app_type_enum.as_str(), fallback_provider_id.as_deref())
                .await?;
            return Ok(());
        }

        // Disable: route through the daemon when one is running so it stays
        // the sole writer of `proxy_runtime_session`.
        if self.should_drop_takeover_via_daemon(&app_type_enum).await? {
            self.daemon_drop_takeover(app_type_enum.as_str()).await
        } else {
            self.local_disable_takeover(app_type_enum.as_str()).await
        }
    }

    async fn cleanup_legacy_managed_runtime_session_before_daemon_start(
        &self,
    ) -> Result<(), String> {
        let Some(session) = self.load_legacy_persisted_runtime_session() else {
            return Ok(());
        };
        if !session.kind.is_managed_external() {
            return Ok(());
        }

        // v5.6.1 compatibility shim for users upgrading from the pre-daemon
        // managed proxy. Remove after several releases once old single-session
        // runtime markers are no longer expected in the wild.
        if Self::is_process_alive(session.pid) {
            match Self::probe_external_proxy_status(&session).await {
                ExternalProxyStatusProbe::Matched(_) => {
                    Self::terminate_external_process(session.pid).await?;
                }
                ExternalProxyStatusProbe::Unreachable
                    if Self::has_managed_external_ownership_signal(&session) =>
                {
                    Self::terminate_external_process(session.pid).await?;
                }
                ExternalProxyStatusProbe::Mismatched | ExternalProxyStatusProbe::Unreachable => {}
            }
        }
        let _ = self.clear_persisted_runtime_session();
        Ok(())
    }

    async fn start_with_resolved_config_unlocked(
        &self,
        config: ProxyConfig,
    ) -> Result<ProxyServerInfo, String> {
        self.sync_persisted_global_proxy_enabled(true).await?;

        if let Some(server) = self.runtime.server.read().await.as_ref() {
            let status = server.get_status().await;
            if status.running {
                return Ok(ProxyServerInfo {
                    address: status.address,
                    port: status.port,
                    started_at: chrono::Utc::now().to_rfc3339(),
                });
            }
        }

        let server = ProxyServer::new(config, self.db.clone());
        let info = server.start().await?;
        if !Self::defer_runtime_session_publish() {
            if let Err(error) = self.persist_runtime_session(&info) {
                let _ = server.stop().await;
                return Err(error);
            }
        }
        *self.runtime.server.write().await = Some(server);
        Ok(info)
    }

    async fn runtime_config_for_app(&self, app_type: &AppType) -> Result<ProxyConfig, String> {
        let mut config = self.get_config().await.map_err(|e| e.to_string())?;
        config.listen_port = self
            .db
            .get_app_proxy_preferred_port(app_type.as_str())
            .map_err(|error| {
                format!(
                    "load proxy preference for {} failed: {error}",
                    app_type.as_str()
                )
            })?;
        Ok(config)
    }

    pub(crate) fn publish_runtime_session_if_needed(
        &self,
        info: &ProxyServerInfo,
    ) -> Result<(), String> {
        if Self::defer_runtime_session_publish() && self.load_persisted_runtime_session().is_none()
        {
            self.persist_runtime_session(info)?;
        }
        Ok(())
    }

    pub async fn recover_takeovers_on_startup(&self) -> Result<(), String> {
        let _guard = crate::services::state_coordination::acquire_restore_mutation_guard().await?;
        for app_type in [
            AppType::Claude,
            AppType::Codex,
            AppType::Gemini,
            AppType::Agy,
        ] {
            if self.has_managed_worker_for_app(&app_type).await {
                self.reconcile_takeover_for_live_managed_worker(&app_type)
                    .await?;
                continue;
            }

            let app_key = app_type.as_str();
            let app_proxy = self
                .db
                .get_proxy_config_for_app(app_key)
                .await
                .map_err(|error| format!("load proxy config for {app_key} failed: {error}"))?;
            let has_backup = self
                .db
                .get_live_backup(app_key)
                .await
                .map_err(|error| format!("load live backup for {app_key} failed: {error}"))?
                .is_some();
            let live_taken_over = self.detect_takeover_in_live_config_for_app(&app_type);

            if !app_proxy.enabled && !has_backup && !live_taken_over {
                self.clear_app_proxy_routing_flags(app_proxy).await?;
                self.delete_failover_live_snapshots_for_app(&app_type)
                    .await?;
                continue;
            }

            if self
                .load_persisted_runtime_session_for_app(&app_type)
                .is_some_and(|session| {
                    self.should_preserve_takeover_for_active_managed_session(&session)
                })
            {
                continue;
            }

            let restored_from_backup = if has_backup {
                let restored = self.restore_live_config_for_app(&app_type).await?;
                self.db
                    .delete_live_backup(app_key)
                    .await
                    .map_err(|error| format!("delete live backup for {app_key} failed: {error}"))?;
                restored
            } else {
                false
            };
            if !restored_from_backup && live_taken_over {
                self.restore_live_from_current_provider(&app_type).await?;
            }

            self.clear_app_proxy_routing_flags(app_proxy).await?;
            self.delete_failover_live_snapshots_for_app(&app_type)
                .await?;
        }

        Ok(())
    }

    async fn reconcile_takeover_for_live_managed_worker(
        &self,
        app_type: &AppType,
    ) -> Result<(), String> {
        let app_key = app_type.as_str();
        let app_proxy = self
            .db
            .get_proxy_config_for_app(app_key)
            .await
            .map_err(|error| format!("load proxy config for {app_key} failed: {error}"))?;
        let backup = self
            .db
            .get_live_backup(app_key)
            .await
            .map_err(|error| format!("load live backup for {app_key} failed: {error}"))?;
        let has_backup = backup.is_some();
        let live_taken_over = self.detect_takeover_in_live_config_for_app(app_type);

        if matches!(app_type, AppType::Codex) && live_taken_over {
            if let Some(backup) = backup.as_ref() {
                self.rebuild_codex_takeover_from_backup_if_needed(&backup.original_config)
                    .await?;
            }
        }

        if !app_proxy.enabled && (has_backup || live_taken_over) {
            let mut updated = app_proxy;
            updated.enabled = true;
            self.db
                .update_proxy_config_for_app(updated)
                .await
                .map_err(|error| format!("set takeover flag for {app_key} failed: {error}"))?;
        }

        self.sync_persisted_global_proxy_enabled(true).await
    }

    async fn rebuild_codex_takeover_from_backup_if_needed(
        &self,
        backup_json: &str,
    ) -> Result<(), String> {
        let live = self.read_codex_live()?;
        let legacy_auth_placeholder = live
            .get("auth")
            .is_some_and(Self::codex_auth_has_proxy_placeholder);
        if !legacy_auth_placeholder
            && self
                .codex_live_takeover_matches_current_proxy(&live)
                .await?
        {
            return Ok(());
        }

        let backup: Value = serde_json::from_str(backup_json)
            .map_err(|error| format!("parse codex live backup failed: {error}"))?;
        if Self::live_has_proxy_placeholder_for_app(&AppType::Codex, &backup)
            || (legacy_auth_placeholder && !Self::codex_backup_has_restorable_login(&backup))
        {
            return Ok(());
        }

        // Upstream startup recovery restores the clean backup before enabling
        // takeover again and deliberately skips syncing that restored official
        // credential into the selected third-party provider.
        self.enable_takeover_for_app_unlocked_with_options(
            &AppType::Codex,
            None,
            EnableTakeoverOptions {
                runtime_already_known: true,
                restore_existing_backup_before_takeover: true,
            },
        )
        .await?;
        log::info!("rebuilt active Codex takeover with the backed-up official login preserved");
        Ok(())
    }

    fn codex_backup_has_restorable_login(backup: &Value) -> bool {
        !Self::live_has_proxy_placeholder_for_app(&AppType::Codex, backup)
            && backup
                .get("auth")
                .is_some_and(crate::codex_config::codex_auth_has_login_material)
    }

    pub async fn stop(&self) -> Result<(), String> {
        let _guard = crate::services::state_coordination::acquire_restore_mutation_guard().await?;
        self.stop_server_unlocked().await
    }

    pub async fn stop_with_restore(&self) -> Result<(), String> {
        let _guard = crate::services::state_coordination::acquire_restore_mutation_guard().await?;

        if let Err(error) = self.stop_server_unlocked().await {
            log::warn!("stop proxy runtime before restore failed: {error}");
        }

        self.restore_active_takeovers_on_shutdown_unlocked().await
    }

    async fn stop_server_unlocked(&self) -> Result<(), String> {
        let mut stopped_runtime = false;

        if let Some(server) = self.runtime.server.write().await.take() {
            server.stop().await?;
            self.clear_persisted_runtime_session()?;
            self.sync_persisted_global_proxy_enabled(false).await?;
            return Ok(());
        }

        if let Some(session) = self.load_persisted_runtime_session() {
            if session.kind.is_managed_external()
                && matches!(
                    Self::probe_external_proxy_status(&session).await,
                    ExternalProxyStatusProbe::Matched(_)
                )
                && Self::is_process_alive(session.pid)
            {
                Self::terminate_external_process(session.pid).await?;
                stopped_runtime = true;
            }
        }

        self.clear_persisted_runtime_session()?;
        self.sync_persisted_global_proxy_enabled(false).await?;
        if stopped_runtime {
            Ok(())
        } else {
            Err("proxy server is not running".to_string())
        }
    }

    pub async fn is_running(&self) -> bool {
        self.get_status().await.running
    }

    pub async fn get_status(&self) -> ProxyStatus {
        self.get_status_with_cleanup(true).await
    }

    pub async fn get_status_snapshot(&self) -> ProxyStatus {
        self.get_status_with_cleanup(false).await
    }

    pub async fn get_status_snapshot_for_app(&self, app_type: &AppType) -> ProxyStatus {
        self.get_status_with_cleanup_for_app(false, Some(app_type))
            .await
    }

    async fn get_status_with_cleanup(&self, cleanup_stale_sessions: bool) -> ProxyStatus {
        self.get_status_with_cleanup_for_app(cleanup_stale_sessions, None)
            .await
    }

    async fn get_status_with_cleanup_for_app(
        &self,
        cleanup_stale_sessions: bool,
        app_type: Option<&AppType>,
    ) -> ProxyStatus {
        if let Some(server) = self.runtime.server.read().await.as_ref() {
            return server.get_status().await;
        }

        let sessions = self.load_persisted_runtime_sessions_with_cleanup(cleanup_stale_sessions);
        if !sessions.is_empty()
            && sessions
                .iter()
                .all(|session| session.kind.is_managed_external())
        {
            let mut workers = Vec::new();
            let mut matched_statuses = Vec::new();
            let mut stale_app_keys = Vec::new();

            for session in sessions {
                if !Self::is_process_alive(session.pid) {
                    stale_app_keys.push(session.app_type.clone());
                    continue;
                }

                match Self::probe_external_proxy_status(&session).await {
                    ExternalProxyStatusProbe::Matched(status) => {
                        let mut status = *status;
                        workers.push(crate::proxy::types::ActiveWorker {
                            app_type: session
                                .app_type
                                .clone()
                                .unwrap_or_else(|| "proxy".to_string()),
                            address: status.address.clone(),
                            port: status.port,
                            pid: Some(session.pid),
                            started_at: Some(session.started_at.clone()),
                        });
                        if status.uptime_seconds == 0 {
                            status.uptime_seconds = Self::uptime_seconds_since(&session.started_at);
                        }
                        matched_statuses.push((session.app_type.clone(), status));
                    }
                    ExternalProxyStatusProbe::Mismatched => {
                        stale_app_keys.push(session.app_type.clone());
                    }
                    ExternalProxyStatusProbe::Unreachable => {
                        stale_app_keys.push(session.app_type.clone());
                    }
                }
            }

            if cleanup_stale_sessions && !stale_app_keys.is_empty() {
                let _ = self.clear_persisted_runtime_sessions_for_app_keys(&stale_app_keys);
            }

            let selected_status = if let Some(app_type) = app_type {
                matched_statuses
                    .into_iter()
                    .find(|(session_app, _)| {
                        session_app
                            .as_deref()
                            .is_none_or(|value| value.eq_ignore_ascii_case(app_type.as_str()))
                    })
                    .map(|(_, status)| status)
            } else {
                matched_statuses
                    .into_iter()
                    .next()
                    .map(|(_, status)| status)
            };

            if let Some(mut status) = selected_status {
                status.running = !workers.is_empty();
                if status.uptime_seconds == 0 {
                    let scoped_workers = Self::workers_for_status_scope(&workers, app_type);
                    status.uptime_seconds =
                        Self::uptime_seconds_from_active_workers(&scoped_workers);
                }
                status.active_workers = workers;
                return status;
            }

            let scoped_workers = Self::workers_for_status_scope(&workers, app_type);
            let primary = scoped_workers.first();
            return ProxyStatus {
                running: !workers.is_empty(),
                address: primary
                    .map(|worker| worker.address.clone())
                    .unwrap_or_default(),
                port: primary.map(|worker| worker.port).unwrap_or_default(),
                uptime_seconds: Self::uptime_seconds_from_active_workers(&scoped_workers),
                active_workers: workers,
                ..ProxyStatus::default()
            };
        }

        if let Some(session) = sessions.into_iter().next() {
            if Self::is_process_alive(session.pid) {
                return ProxyStatus {
                    running: true,
                    address: session.address,
                    port: session.port,
                    uptime_seconds: Self::uptime_seconds_since(&session.started_at),
                    ..ProxyStatus::default()
                };
            }

            if cleanup_stale_sessions {
                let _ = self.clear_persisted_runtime_session();
            }
        }

        if let Some(status) =
            Self::daemon_status_snapshot_with_cleanup_for_app(cleanup_stale_sessions, app_type)
                .await
        {
            return status;
        }

        ProxyStatus::default()
    }

    #[cfg(unix)]
    async fn daemon_status_snapshot() -> Option<ProxyStatus> {
        Self::daemon_status_snapshot_with_cleanup(true).await
    }

    #[cfg(unix)]
    async fn daemon_status_snapshot_with_cleanup(
        cleanup_stale_socket: bool,
    ) -> Option<ProxyStatus> {
        Self::daemon_status_snapshot_with_cleanup_for_app(cleanup_stale_socket, None).await
    }

    #[cfg(unix)]
    async fn daemon_status_snapshot_with_cleanup_for_app(
        cleanup_stale_socket: bool,
        app_type: Option<&AppType>,
    ) -> Option<ProxyStatus> {
        use crate::daemon::ipc::{
            client,
            protocol::{Request, Response},
        };
        use std::io::ErrorKind;

        let socket_path = crate::daemon::paths::socket_path();
        if !socket_path.exists() {
            return None;
        }
        let socket_for_task = socket_path.clone();
        let response = tokio::task::spawn_blocking(move || {
            client::round_trip(&socket_for_task, &Request::Status)
        })
        .await
        .ok()?;

        match response {
            Ok(response @ Response::Status { .. }) => {
                Self::proxy_status_from_daemon_response_for_app(response, app_type)
            }
            Ok(Response::Error { message }) => {
                log::debug!("daemon status returned error: {message}");
                None
            }
            Ok(other) => {
                log::debug!("daemon status returned unexpected response: {other:?}");
                None
            }
            Err(client::ClientError::Io(error))
                if matches!(
                    error.kind(),
                    ErrorKind::ConnectionRefused | ErrorKind::NotFound
                ) =>
            {
                if cleanup_stale_socket {
                    let _ = std::fs::remove_file(socket_path);
                }
                None
            }
            Err(error) => {
                log::debug!("daemon status probe failed: {error}");
                None
            }
        }
    }

    #[cfg(not(unix))]
    async fn daemon_status_snapshot() -> Option<ProxyStatus> {
        Self::daemon_status_snapshot_with_cleanup(true).await
    }

    #[cfg(not(unix))]
    async fn daemon_status_snapshot_with_cleanup(
        _cleanup_stale_socket: bool,
    ) -> Option<ProxyStatus> {
        None
    }

    #[cfg(not(unix))]
    async fn daemon_status_snapshot_with_cleanup_for_app(
        _cleanup_stale_socket: bool,
        _app_type: Option<&AppType>,
    ) -> Option<ProxyStatus> {
        None
    }

    #[cfg(unix)]
    fn proxy_status_from_daemon_response_for_app(
        response: crate::daemon::ipc::protocol::Response,
        app_type: Option<&AppType>,
    ) -> Option<ProxyStatus> {
        let crate::daemon::ipc::protocol::Response::Status {
            running,
            address,
            port,
            workers,
            ..
        } = response
        else {
            return None;
        };

        let mut active_workers = Vec::new();
        let mut active_connections = 0usize;
        let mut total_requests = 0u64;
        let mut estimated_input_tokens_total = 0u64;
        let mut estimated_output_tokens_total = 0u64;
        let mut success_requests = 0u64;
        let mut failed_requests = 0u64;
        let mut runtime_uptime_seconds = 0u64;
        let mut current_provider = None;
        let mut current_provider_id = None;
        let mut last_request_at = None::<String>;
        let mut last_error = None;
        let mut failover_count = 0u64;
        let mut active_targets = Vec::new();
        let mut scoped_workers = Vec::new();

        for worker in workers.into_iter().filter(|worker| worker.running) {
            let runtime_status = worker.runtime_status;
            let matches_scope = app_type
                .is_none_or(|app_type| worker.app_type.eq_ignore_ascii_case(app_type.as_str()));
            let active_worker = crate::proxy::types::ActiveWorker {
                app_type: worker.app_type,
                address: worker.address,
                port: worker.port,
                pid: worker.pid,
                started_at: worker.started_at,
            };
            if matches_scope {
                scoped_workers.push(active_worker.clone());
            }
            active_workers.push(active_worker);

            let Some(runtime_status) = runtime_status else {
                continue;
            };
            if !matches_scope {
                continue;
            }

            active_connections =
                active_connections.saturating_add(runtime_status.active_connections);
            total_requests = total_requests.saturating_add(runtime_status.total_requests);
            estimated_input_tokens_total = estimated_input_tokens_total
                .saturating_add(runtime_status.estimated_input_tokens_total);
            estimated_output_tokens_total = estimated_output_tokens_total
                .saturating_add(runtime_status.estimated_output_tokens_total);
            success_requests = success_requests.saturating_add(runtime_status.success_requests);
            failed_requests = failed_requests.saturating_add(runtime_status.failed_requests);
            runtime_uptime_seconds = runtime_uptime_seconds.max(runtime_status.uptime_seconds);
            failover_count = failover_count.saturating_add(runtime_status.failover_count);
            if current_provider.is_none() {
                current_provider = runtime_status.current_provider.clone();
            }
            if current_provider_id.is_none() {
                current_provider_id = runtime_status.current_provider_id.clone();
            }
            if let Some(value) = runtime_status.last_request_at {
                if last_request_at
                    .as_ref()
                    .is_none_or(|current| value > *current)
                {
                    last_request_at = Some(value);
                }
            }
            if last_error.is_none() {
                last_error = runtime_status.last_error;
            }
            active_targets.extend(
                runtime_status
                    .active_targets
                    .into_iter()
                    .filter(|target| {
                        app_type.is_none_or(|app_type| {
                            target.app_type.eq_ignore_ascii_case(app_type.as_str())
                        })
                    })
                    .map(|target| ActiveTarget {
                        app_type: target.app_type,
                        provider_name: target.provider_name,
                        provider_id: target.provider_id,
                    }),
            );
        }
        let primary = if app_type.is_some() {
            scoped_workers.first()
        } else {
            active_workers.first()
        };
        let address = if app_type.is_some() {
            primary
                .map(|worker| worker.address.clone())
                .unwrap_or_default()
        } else if address.trim().is_empty() {
            primary
                .map(|worker| worker.address.clone())
                .unwrap_or_default()
        } else {
            address
        };
        let port = if app_type.is_some() {
            primary.map(|worker| worker.port).unwrap_or_default()
        } else if port == 0 {
            primary.map(|worker| worker.port).unwrap_or_default()
        } else {
            port
        };
        let started_at_workers = if app_type.is_some() {
            scoped_workers.as_slice()
        } else {
            active_workers.as_slice()
        };
        let started_at_uptime = Self::uptime_seconds_from_active_workers(started_at_workers);
        let uptime_seconds = if runtime_uptime_seconds > 0 {
            runtime_uptime_seconds
        } else {
            started_at_uptime
        };
        let success_rate = if total_requests > 0 {
            (success_requests as f32 / total_requests as f32) * 100.0
        } else {
            0.0
        };

        Some(ProxyStatus {
            running: running || !active_workers.is_empty(),
            address,
            port,
            active_connections,
            total_requests,
            estimated_input_tokens_total,
            estimated_output_tokens_total,
            success_requests,
            failed_requests,
            success_rate,
            uptime_seconds,
            current_provider,
            current_provider_id,
            last_request_at,
            last_error,
            failover_count,
            active_targets,
            active_workers,
            ..ProxyStatus::default()
        })
    }

    fn status_has_worker_for_app(status: &ProxyStatus, app_type: &AppType) -> bool {
        status
            .active_workers
            .iter()
            .any(|worker| worker.app_type.eq_ignore_ascii_case(app_type.as_str()))
    }

    fn uptime_seconds_from_active_workers(workers: &[crate::proxy::types::ActiveWorker]) -> u64 {
        workers
            .iter()
            .filter_map(|worker| worker.started_at.as_deref())
            .map(Self::uptime_seconds_since)
            .max()
            .unwrap_or(0)
    }

    fn workers_for_status_scope(
        workers: &[crate::proxy::types::ActiveWorker],
        app_type: Option<&AppType>,
    ) -> Vec<crate::proxy::types::ActiveWorker> {
        match app_type {
            Some(app_type) => workers
                .iter()
                .filter(|worker| worker.app_type.eq_ignore_ascii_case(app_type.as_str()))
                .cloned()
                .collect(),
            None => workers.to_vec(),
        }
    }

    fn uptime_seconds_since(started_at: &str) -> u64 {
        chrono::DateTime::parse_from_rfc3339(started_at)
            .ok()
            .map(|started_at| {
                let started_at = started_at.with_timezone(&chrono::Utc);
                (chrono::Utc::now() - started_at).num_seconds().max(0) as u64
            })
            .unwrap_or(0)
    }

    async fn has_running_foreground_runtime(&self) -> bool {
        if let Some(server) = self.runtime.server.read().await.as_ref() {
            return server.get_status().await.running;
        }
        false
    }

    pub async fn get_config(&self) -> Result<ProxyConfig, AppError> {
        self.db.get_proxy_config().await
    }

    pub async fn update_config(&self, config: &ProxyConfig) -> Result<(), AppError> {
        let _guard = crate::services::state_coordination::acquire_restore_mutation_guard()
            .await
            .map_err(AppError::Message)?;
        self.db.update_proxy_config(config.clone()).await
    }

    pub async fn update_circuit_breaker_configs(
        &self,
        config: crate::proxy::circuit_breaker::CircuitBreakerConfig,
    ) -> Result<(), String> {
        if let Some(server) = self.runtime.server.read().await.as_ref() {
            server.update_circuit_breaker_configs(config).await;
        }

        Ok(())
    }

    pub async fn reset_provider_circuit_breaker(
        &self,
        provider_id: &str,
        app_type: &str,
    ) -> Result<(), String> {
        if let Some(server) = self.runtime.server.read().await.as_ref() {
            server
                .reset_provider_circuit_breaker(provider_id, app_type)
                .await;
        }

        Ok(())
    }

    pub async fn remove_from_failover_queue(
        &self,
        app_type: &str,
        provider_id: &str,
    ) -> Result<(), crate::error::AppError> {
        self.db.remove_from_failover_queue(app_type, provider_id)?;
        self.forget_circuit_breakers(app_type, Some(provider_id))
            .await;
        Ok(())
    }

    pub async fn clear_provider_health_for_app(
        &self,
        app_type: &str,
    ) -> Result<(), crate::error::AppError> {
        self.db.clear_provider_health_for_app(app_type).await?;
        self.forget_circuit_breakers(app_type, None).await;
        Ok(())
    }

    async fn forget_circuit_breakers(&self, app_type: &str, provider_id: Option<&str>) {
        if let Some(server) = self.runtime.server.read().await.as_ref() {
            server.forget_circuit_breakers(app_type, provider_id).await;
        }
    }

    pub async fn get_global_config(&self) -> Result<GlobalProxyConfig, AppError> {
        self.db.get_global_proxy_config().await
    }

    pub async fn set_global_enabled(
        &self,
        enabled: bool,
    ) -> Result<GlobalProxySwitchUpdate, AppError> {
        let _guard = crate::services::state_coordination::acquire_restore_mutation_guard()
            .await
            .map_err(AppError::Message)?;
        let mut config = self.get_global_config().await?;
        config.proxy_enabled = enabled;
        let cleared_auto_failover = if enabled {
            0
        } else {
            self.db.clear_auto_failover_for_supported_apps().await?
        };
        self.db.update_global_proxy_config(config.clone()).await?;
        if !enabled {
            self.db.delete_all_failover_live_snapshots().await?;
        }

        Ok(GlobalProxySwitchUpdate {
            config,
            cleared_auto_failover,
        })
    }

    fn first_failover_provider_id(&self, app_type: &str) -> Result<String, String> {
        self.db
            .get_failover_queue(app_type)
            .map_err(|error| format!("load failover queue for {app_type} failed: {error}"))?
            .first()
            .map(|item| item.provider_id.clone())
            .ok_or_else(|| "failover queue is empty".to_string())
    }

    fn failover_queue_providers(&self, app_type: &AppType) -> Result<Vec<Provider>, String> {
        let app_key = app_type.as_str();
        self.db
            .get_failover_queue(app_key)
            .map_err(|error| format!("load failover queue for {app_key} failed: {error}"))?
            .into_iter()
            .map(|item| {
                self.db
                    .get_provider_by_id(&item.provider_id, app_key)
                    .map_err(|error| {
                        format!(
                            "load failover provider {} for {app_key} failed: {error}",
                            item.provider_id
                        )
                    })?
                    .ok_or_else(|| {
                        format!("failover provider does not exist: {}", item.provider_id)
                    })
            })
            .collect()
    }

    async fn original_failover_live_base(
        &self,
        app_type: &AppType,
        fallback_provider_id: Option<&str>,
    ) -> Result<Value, String> {
        let app_key = app_type.as_str();
        if let Some(existing) = self.load_live_backup_value(app_type).await? {
            return Ok(existing);
        }

        // 自动故障转移的 live 配置没有可靠的供应商归属，凭证只能来自 provider 配置。
        let (live, _, _) = self
            .read_takeover_source_live(app_type, fallback_provider_id)
            .await?;
        let backup = serde_json::to_string(&live)
            .map_err(|error| format!("serialize {app_key} live backup failed: {error}"))?;
        self.db
            .save_live_backup(app_key, &backup)
            .await
            .map_err(|error| format!("save {app_key} live backup failed: {error}"))?;

        Ok(live)
    }

    /// 使用目标 provider 的凭证构建故障转移快照，并仅继承 live 中的非凭证配置。
    fn build_failover_live_snapshot(
        &self,
        app_type: &AppType,
        original_live: &Value,
        provider: &Provider,
    ) -> Result<Value, String> {
        let provider_snapshot = self.build_live_snapshot_from_provider(app_type, provider)?;
        if matches!(app_type, AppType::Codex) {
            let provider_api_key = provider_snapshot
                .pointer("/auth/OPENAI_API_KEY")
                .and_then(Value::as_str)
                .map(str::to_string);
            let mut snapshot = Self::prepare_codex_backup_from_existing(
                provider,
                provider_snapshot,
                Some(original_live),
            )?;
            Self::apply_codex_provider_api_key_to_failover_snapshot(
                &mut snapshot,
                provider_api_key,
            );
            return Ok(snapshot);
        }
        Self::merge_live_backup_snapshot(app_type, Some(original_live), None, provider_snapshot)
    }

    /// 保留 Codex OAuth 登录材料，同时确保 API key 只来自目标 provider。
    fn apply_codex_provider_api_key_to_failover_snapshot(
        snapshot: &mut Value,
        provider_api_key: Option<String>,
    ) {
        if let Some(provider_api_key) = provider_api_key {
            let Some(snapshot_obj) = snapshot.as_object_mut() else {
                return;
            };
            let auth = snapshot_obj
                .entry("auth".to_string())
                .or_insert_with(|| json!({}));
            if !auth.is_object() {
                *auth = json!({});
            }
            if let Some(auth_obj) = auth.as_object_mut() {
                auth_obj.insert("OPENAI_API_KEY".to_string(), json!(provider_api_key));
            }
            return;
        }

        if let Some(auth_obj) = snapshot.get_mut("auth").and_then(Value::as_object_mut) {
            auth_obj.remove("OPENAI_API_KEY");
        }
    }

    async fn save_failover_live_snapshot(
        &self,
        app_type: &AppType,
        provider_id: &str,
        snapshot: &Value,
    ) -> Result<(), String> {
        let app_key = app_type.as_str();
        let serialized = serde_json::to_string(snapshot).map_err(|error| {
            format!("serialize {app_key} failover live snapshot for {provider_id} failed: {error}")
        })?;
        self.db
            .save_failover_live_snapshot(app_key, provider_id, &serialized)
            .await
            .map_err(|error| {
                format!("save {app_key} failover live snapshot for {provider_id} failed: {error}")
            })
    }

    async fn regenerate_failover_live_snapshots_for_app(
        &self,
        app_type: &AppType,
        fallback_provider_id: Option<&str>,
    ) -> Result<(), String> {
        let app_key = app_type.as_str();
        let providers = self.failover_queue_providers(app_type)?;
        let original_live = self
            .original_failover_live_base(app_type, fallback_provider_id)
            .await?;
        self.db
            .delete_failover_live_snapshots_for_app(app_key)
            .await
            .map_err(|error| format!("clear {app_key} failover live snapshots failed: {error}"))?;

        for provider in providers {
            let snapshot =
                self.build_failover_live_snapshot(app_type, &original_live, &provider)?;
            self.save_failover_live_snapshot(app_type, &provider.id, &snapshot)
                .await?;
        }

        Ok(())
    }

    async fn failover_live_snapshot_for_provider(
        &self,
        app_type: &AppType,
        provider: &Provider,
    ) -> Result<Value, String> {
        let app_key = app_type.as_str();
        if let Some(snapshot) = self
            .db
            .get_failover_live_snapshot(app_key, &provider.id)
            .await
            .map_err(|error| {
                format!(
                    "load {app_key} failover live snapshot for {} failed: {error}",
                    provider.id
                )
            })?
        {
            let mut cached: Value =
                serde_json::from_str(&snapshot.config_json).map_err(|error| {
                    format!(
                        "parse {app_key} failover live snapshot for {} failed: {error}",
                        provider.id
                    )
                })?;
            let original = cached.clone();
            match app_type {
                AppType::Claude => {
                    let provider_snapshot =
                        self.build_live_snapshot_from_provider(app_type, provider)?;
                    Self::reconcile_claude_provider_owned_env(&mut cached, &provider_snapshot);
                }
                AppType::Codex => {
                    let provider_snapshot =
                        self.build_live_snapshot_from_provider(app_type, provider)?;
                    let provider_api_key = provider_snapshot
                        .pointer("/auth/OPENAI_API_KEY")
                        .and_then(Value::as_str)
                        .map(str::to_string);
                    cached = Self::prepare_codex_backup_from_existing(
                        provider,
                        provider_snapshot,
                        Some(&cached),
                    )?;
                    Self::apply_codex_provider_api_key_to_failover_snapshot(
                        &mut cached,
                        provider_api_key,
                    );
                }
                AppType::Gemini => {
                    let provider_snapshot =
                        self.build_live_snapshot_from_provider(app_type, provider)?;
                    cached = Self::merge_live_backup_snapshot(
                        app_type,
                        Some(&cached),
                        None,
                        provider_snapshot,
                    )?;
                }
                AppType::OpenCode
                | AppType::Hermes
                | AppType::OpenClaw
                | AppType::Pi
                | AppType::Agy => {}
            }
            if cached != original {
                self.save_failover_live_snapshot(app_type, &provider.id, &cached)
                    .await?;
            }
            return Ok(cached);
        }

        let original_live = self
            .original_failover_live_base(app_type, Some(&provider.id))
            .await?;
        let snapshot = self.build_failover_live_snapshot(app_type, &original_live, provider)?;
        self.save_failover_live_snapshot(app_type, &provider.id, &snapshot)
            .await?;
        Ok(snapshot)
    }

    async fn write_failover_live_snapshot_for_provider(
        &self,
        app_type: &AppType,
        provider: &Provider,
        previous: Option<&Provider>,
    ) -> Result<(), String> {
        if matches!(app_type, AppType::Agy) {
            return self
                .sync_agy_live_from_provider_while_proxy_active(provider)
                .await;
        }
        let mut live = self
            .failover_live_snapshot_for_provider(app_type, provider)
            .await?;
        let (proxy_url, proxy_codex_base_url) = self.build_proxy_urls_for_app(app_type).await?;
        self.rewrite_live_for_proxy(
            app_type,
            &mut live,
            &proxy_url,
            &proxy_codex_base_url,
            Some(provider),
        )?;
        if matches!(app_type, AppType::Codex) {
            self.write_codex_takeover_live_for_provider(&live, Some(provider))
        } else if matches!(app_type, AppType::Claude) {
            self.write_claude_live_with_previous(&live, previous)
        } else {
            self.write_live_config_for_app(app_type, &live)
        }
    }

    pub async fn refresh_failover_live_snapshot_for_provider(
        &self,
        app_type: &str,
        provider: &Provider,
    ) -> Result<(), String> {
        let app_type = Self::takeover_app_from_str(app_type)?;
        let original_live = self
            .original_failover_live_base(&app_type, Some(&provider.id))
            .await?;
        let snapshot = self.build_failover_live_snapshot(&app_type, &original_live, provider)?;
        self.save_failover_live_snapshot(&app_type, &provider.id, &snapshot)
            .await?;

        if self.detect_takeover_in_live_config_for_app(&app_type) {
            self.write_failover_live_snapshot_for_provider(&app_type, provider, Some(provider))
                .await?;
        }

        Ok(())
    }

    async fn delete_failover_live_snapshots_for_app(
        &self,
        app_type: &AppType,
    ) -> Result<(), String> {
        let app_key = app_type.as_str();
        self.db
            .delete_failover_live_snapshots_for_app(app_key)
            .await
            .map_err(|error| {
                format!("delete failover live snapshots for {app_key} failed: {error}")
            })
    }

    async fn persist_auto_failover_for_app(
        &self,
        app_type: &str,
        enabled: bool,
    ) -> Result<(), String> {
        let mut config = self
            .db
            .get_proxy_config_for_app(app_type)
            .await
            .map_err(|error| format!("load proxy config for {app_type} failed: {error}"))?;
        config.auto_failover_enabled = enabled;
        self.db
            .update_proxy_config_for_app(config)
            .await
            .map_err(|error| format!("update proxy config for {app_type} failed: {error}"))
    }

    pub async fn set_auto_failover_for_app(
        &self,
        app_type: &str,
        enabled: bool,
    ) -> Result<(), String> {
        if enabled {
            return self.enable_auto_failover_for_app(app_type).await;
        }

        let app_type = Self::takeover_app_from_str(app_type)?;
        self.persist_auto_failover_for_app(app_type.as_str(), false)
            .await
    }

    async fn ensure_proxy_routing_active_for_app(&self, app_type: &str) -> Result<(), String> {
        let app_type = Self::takeover_app_from_str(app_type)?;
        let has_managed_worker = self.has_managed_worker_for_app(&app_type).await;
        if !has_managed_worker {
            return Err(
                "automatic failover requires daemon-managed proxy routing for this app".to_string(),
            );
        }

        let app_key = app_type.as_str();
        let config = self
            .db
            .get_proxy_config_for_app(app_key)
            .await
            .map_err(|error| format!("load proxy config for {app_key} failed: {error}"))?;
        if !config.enabled {
            return Err(
                "automatic failover requires proxy takeover for this app to be enabled".to_string(),
            );
        }

        Ok(())
    }

    async fn has_managed_worker_for_app(&self, app_type: &AppType) -> bool {
        if let Some(session) = self.load_persisted_runtime_session_for_app(app_type) {
            if session.kind.is_managed_external()
                && Self::is_process_alive(session.pid)
                && matches!(
                    Self::probe_external_proxy_status(&session).await,
                    ExternalProxyStatusProbe::Matched(_)
                )
            {
                return true;
            }
        }

        Self::daemon_status_snapshot()
            .await
            .is_some_and(|status| Self::status_has_worker_for_app(&status, app_type))
    }

    pub async fn enable_auto_failover_for_app(&self, app_type: &str) -> Result<(), String> {
        let first_provider_id = self.first_failover_provider_id(app_type)?;
        let app_type = Self::takeover_app_from_str(app_type)?;
        let app_key = app_type.as_str();
        self.ensure_proxy_routing_active_for_app(app_key).await?;
        self.regenerate_failover_live_snapshots_for_app(&app_type, Some(&first_provider_id))
            .await?;
        self.switch_proxy_target(app_key, &first_provider_id)
            .await?;
        self.persist_auto_failover_for_app(app_key, true).await
    }

    async fn prepare_proxy_and_auto_failover_activation(
        &self,
        app_type: &str,
    ) -> Result<AutoFailoverActivation, String> {
        let first_provider_id = self.first_failover_provider_id(app_type)?;
        let app_type = Self::takeover_app_from_str(app_type)?;
        let app_key = app_type.as_str();
        let previous_db_current_provider = self
            .db
            .get_current_provider(app_key)
            .map_err(|error| format!("load current provider for {app_key} failed: {error}"))?;
        let previous_local_current_provider = crate::settings::get_current_provider(&app_type);
        let previous_live_backup = self
            .db
            .get_live_backup(app_key)
            .await
            .map_err(|error| format!("load live backup for {app_key} failed: {error}"))?
            .map(|backup| backup.original_config);
        self.regenerate_failover_live_snapshots_for_app(&app_type, Some(&first_provider_id))
            .await?;
        let rollback_live_backup = self
            .db
            .get_live_backup(app_key)
            .await
            .map_err(|error| format!("load rollback backup for {app_key} failed: {error}"))?
            .map(|backup| backup.original_config)
            .ok_or_else(|| format!("missing rollback backup for {app_key}"))?;
        self.switch_proxy_target(app_key, &first_provider_id)
            .await?;
        Ok(AutoFailoverActivation {
            app_type,
            previous_db_current_provider,
            previous_local_current_provider,
            previous_live_backup,
            rollback_live_backup,
        })
    }

    fn restore_current_provider_after_activation_failure(
        &self,
        activation: &AutoFailoverActivation,
    ) -> Result<(), String> {
        let app_key = activation.app_type.as_str();
        match activation.previous_db_current_provider.as_deref() {
            Some(provider_id) => {
                self.db
                    .set_current_provider(app_key, provider_id)
                    .map_err(|error| {
                        format!("restore current provider for {app_key} failed: {error}")
                    })?
            }
            None => self.clear_database_current_provider_for_app(app_key)?,
        }
        crate::settings::set_current_provider(
            &activation.app_type,
            activation.previous_local_current_provider.as_deref(),
        )
        .map_err(|error| format!("restore local current provider for {app_key} failed: {error}"))
    }

    fn clear_database_current_provider_for_app(&self, app_type: &str) -> Result<(), String> {
        let conn = self.db.conn.lock().map_err(|error| {
            format!("lock database to clear current provider for {app_type} failed: {error}")
        })?;
        conn.execute(
            "UPDATE providers SET is_current = 0 WHERE app_type = ?1",
            rusqlite::params![app_type],
        )
        .map_err(|error| format!("clear current provider for {app_type} failed: {error}"))?;
        Ok(())
    }

    pub async fn enable_proxy_and_auto_failover_for_app(
        &self,
        app_type: &str,
    ) -> Result<(), String> {
        let activation = {
            let _guard =
                crate::services::state_coordination::acquire_restore_mutation_guard().await?;
            self.prepare_proxy_and_auto_failover_activation(app_type)
                .await?
        };
        let app_key = activation.app_type.as_str();
        if let Err(start_error) = self.set_managed_session_for_app(app_key, true).await {
            {
                let _guard =
                    crate::services::state_coordination::acquire_restore_mutation_guard().await?;
                self.db
                    .save_live_backup(app_key, &activation.rollback_live_backup)
                    .await
                    .map_err(|rollback_error| {
                        format!(
                            "enable proxy and auto failover failed: {start_error}; rollback failed: restore live backup for {app_key} failed: {rollback_error}"
                        )
                    })?;
                if let Err(rollback_error) = self
                    .disable_takeover_for_app_unlocked(&activation.app_type, false)
                    .await
                {
                    return Err(format!(
                        "enable proxy and auto failover failed: {start_error}; rollback failed: {rollback_error}"
                    ));
                }
                let restore_backup_result = match activation.previous_live_backup.as_deref() {
                    Some(previous_live_backup) => {
                        self.db
                            .save_live_backup(app_key, previous_live_backup)
                            .await
                    }
                    None => self.db.delete_live_backup(app_key).await,
                };
                if let Err(rollback_error) = restore_backup_result {
                    return Err(format!(
                        "enable proxy and auto failover failed: {start_error}; rollback failed: restore prior live backup for {app_key} failed: {rollback_error}"
                    ));
                }
                if let Err(rollback_error) =
                    self.restore_current_provider_after_activation_failure(&activation)
                {
                    return Err(format!(
                        "enable proxy and auto failover failed: {start_error}; rollback failed: {rollback_error}"
                    ));
                }
            }
            return Err(start_error);
        }
        self.persist_auto_failover_for_app(app_key, true).await?;

        Ok(())
    }

    pub async fn get_takeover_status(&self) -> Result<ProxyTakeoverStatus, String> {
        Ok(ProxyTakeoverStatus {
            claude: self
                .db
                .get_proxy_config_for_app("claude")
                .await
                .map_err(|error| format!("load claude proxy config failed: {error}"))?
                .enabled,
            codex: self
                .db
                .get_proxy_config_for_app("codex")
                .await
                .map_err(|error| format!("load codex proxy config failed: {error}"))?
                .enabled,
            gemini: self
                .db
                .get_proxy_config_for_app("gemini")
                .await
                .map_err(|error| format!("load gemini proxy config failed: {error}"))?
                .enabled,
            agy: self
                .db
                .get_proxy_config_for_app("agy")
                .await
                .map_err(|error| format!("load agy proxy config failed: {error}"))?
                .enabled,
        })
    }

    pub async fn set_takeover_for_app(&self, app_type: &str, enabled: bool) -> Result<(), String> {
        let app_type = Self::takeover_app_from_str(app_type)?;
        let _guard = crate::services::state_coordination::acquire_restore_mutation_guard().await?;

        if enabled {
            self.enable_takeover_for_app_unlocked(&app_type).await
        } else {
            self.disable_takeover_for_app_unlocked(&app_type, true)
                .await
        }
    }

    pub(crate) async fn clear_daemon_takeover_for_app(&self, app_type: &str) -> Result<(), String> {
        let app_type = Self::takeover_app_from_str(app_type)?;
        let _guard = crate::services::state_coordination::acquire_restore_mutation_guard().await?;
        self.disable_takeover_for_app_unlocked(&app_type, false)
            .await
    }

    pub async fn is_app_takeover_active(&self, app_type: &AppType) -> Result<bool, String> {
        let app_key = app_type.as_str();
        let app_proxy = self
            .db
            .get_proxy_config_for_app(app_key)
            .await
            .map_err(|error| format!("load proxy config for {app_key} failed: {error}"))?;
        if app_proxy.enabled {
            return Ok(true);
        }

        if self
            .db
            .get_live_backup(app_key)
            .await
            .map_err(|error| format!("load live backup for {app_key} failed: {error}"))?
            .is_some()
        {
            return Ok(true);
        }

        Ok(self.detect_takeover_in_live_config_for_app(app_type))
    }

    pub fn detect_takeover_in_live_config_for_app(&self, app_type: &AppType) -> bool {
        match app_type {
            AppType::Claude => self
                .read_claude_live()
                .ok()
                .is_some_and(|live| Self::is_claude_live_taken_over(&live)),
            AppType::Codex => self
                .read_codex_live()
                .ok()
                .is_some_and(|live| Self::is_codex_live_taken_over(&live)),
            AppType::Gemini => self
                .read_gemini_live()
                .ok()
                .is_some_and(|live| Self::is_gemini_live_taken_over(&live)),
            AppType::Agy => self
                .read_agy_live()
                .ok()
                .is_some_and(|live| Self::is_agy_live_taken_over(&live)),
            _ => false,
        }
    }

    fn is_claude_live_taken_over(config: &Value) -> bool {
        let Some(env) = config.get("env").and_then(Value::as_object) else {
            return false;
        };

        [
            "ANTHROPIC_AUTH_TOKEN",
            "ANTHROPIC_API_KEY",
            "OPENROUTER_API_KEY",
            "OPENAI_API_KEY",
        ]
        .iter()
        .any(|key| {
            env.get(*key)
                .and_then(Value::as_str)
                .is_some_and(|value| value == PROXY_TOKEN_PLACEHOLDER)
        })
    }

    fn is_codex_live_taken_over(config: &Value) -> bool {
        if config
            .get("auth")
            .and_then(|auth| auth.get("OPENAI_API_KEY"))
            .and_then(Value::as_str)
            .is_some_and(|value| value == PROXY_TOKEN_PLACEHOLDER)
        {
            return true;
        }

        config
            .get("config")
            .and_then(Value::as_str)
            .and_then(crate::codex_config::extract_codex_experimental_bearer_token)
            .as_deref()
            == Some(PROXY_TOKEN_PLACEHOLDER)
    }

    fn codex_live_base_url(config: &Value) -> Option<String> {
        let config_text = config.get("config").and_then(Value::as_str)?;
        let document = toml::from_str::<toml::Value>(config_text).ok()?;
        let active_provider = document
            .get("model_provider")
            .and_then(toml::Value::as_str)
            .map(str::trim)
            .filter(|provider| !provider.is_empty());

        active_provider
            .and_then(|provider| {
                document
                    .get("model_providers")
                    .and_then(|providers| providers.get(provider))
                    .and_then(|provider| provider.get("base_url"))
                    .and_then(toml::Value::as_str)
            })
            .or_else(|| document.get("base_url").and_then(toml::Value::as_str))
            .map(str::trim)
            .filter(|url| !url.is_empty())
            .map(str::to_string)
    }

    async fn codex_live_takeover_matches_current_proxy(
        &self,
        live: &Value,
    ) -> Result<bool, String> {
        if !Self::is_codex_live_taken_over(live) {
            return Ok(false);
        }

        let (_, expected_base_url) = self.build_proxy_urls_for_app(&AppType::Codex).await?;
        Ok(
            Self::codex_live_base_url(live).is_some_and(|actual_base_url| {
                actual_base_url.trim_end_matches('/') == expected_base_url.trim_end_matches('/')
            }),
        )
    }

    fn codex_auth_has_proxy_placeholder(auth: &Value) -> bool {
        auth.get("OPENAI_API_KEY").and_then(Value::as_str) == Some(PROXY_TOKEN_PLACEHOLDER)
    }

    fn is_gemini_live_taken_over(config: &Value) -> bool {
        config
            .get("env")
            .and_then(|env| env.get("GEMINI_API_KEY"))
            .and_then(Value::as_str)
            .is_some_and(|value| value == PROXY_TOKEN_PLACEHOLDER)
    }

    fn is_agy_live_taken_over(config: &Value) -> bool {
        config
            .pointer("/gateway/apiKey")
            .and_then(Value::as_str)
            .is_some_and(|value| value == PROXY_TOKEN_PLACEHOLDER)
            || config
                .pointer("/env/GEMINI_API_KEY")
                .and_then(Value::as_str)
                .is_some_and(|value| value == PROXY_TOKEN_PLACEHOLDER)
    }

    fn live_has_proxy_placeholder_for_app(app_type: &AppType, config: &Value) -> bool {
        match app_type {
            AppType::Claude => Self::is_claude_live_taken_over(config),
            AppType::Codex => Self::is_codex_live_taken_over(config),
            AppType::Gemini => Self::is_gemini_live_taken_over(config),
            AppType::Agy => Self::is_agy_live_taken_over(config),
            _ => false,
        }
    }

    pub async fn update_live_backup_from_provider(
        &self,
        app_type: &str,
        provider: &Provider,
    ) -> Result<(), String> {
        let app_type_enum = Self::takeover_app_from_str(app_type)?;
        let backup_snapshot = self.build_live_snapshot_from_provider(&app_type_enum, provider)?;
        let backup_snapshot = if matches!(app_type_enum, AppType::Codex) {
            self.prepare_codex_live_backup_replacement(provider, backup_snapshot)
                .await?
        } else {
            let existing_backup_value = self.load_live_backup_value(&app_type_enum).await?;
            Self::merge_live_backup_snapshot(
                &app_type_enum,
                existing_backup_value.as_ref(),
                None,
                backup_snapshot,
            )?
        };
        self.save_live_backup_snapshot(app_type, &backup_snapshot)
            .await
    }

    pub(crate) async fn prepare_live_backup_from_provider(
        &self,
        app_type: &str,
        provider: &Provider,
        previous_provider: Option<&Provider>,
    ) -> Result<Value, String> {
        let app_type = Self::takeover_app_from_str(app_type)?;
        let backup_snapshot = self.build_live_snapshot_from_provider(&app_type, provider)?;
        if matches!(app_type, AppType::Codex) {
            return self
                .prepare_codex_live_backup_replacement(provider, backup_snapshot)
                .await;
        }
        let previous_backup_snapshot = previous_provider
            .map(|provider| self.build_live_snapshot_from_provider(&app_type, provider))
            .transpose()?;
        self.prepare_live_backup_from_snapshots(
            &app_type,
            provider,
            previous_backup_snapshot.as_ref(),
            backup_snapshot,
        )
        .await
    }

    pub(crate) async fn prepare_live_backup_from_snapshots(
        &self,
        app_type: &AppType,
        provider: &Provider,
        previous_backup_snapshot: Option<&Value>,
        backup_snapshot: Value,
    ) -> Result<Value, String> {
        if matches!(app_type, AppType::Codex) {
            return self
                .prepare_codex_live_backup_replacement(provider, backup_snapshot)
                .await;
        }
        let existing_backup_value = self.load_live_backup_value(app_type).await?;
        Self::merge_live_backup_snapshot(
            app_type,
            existing_backup_value.as_ref(),
            previous_backup_snapshot,
            backup_snapshot,
        )
    }

    async fn prepare_codex_live_backup_replacement(
        &self,
        provider: &Provider,
        effective_settings: Value,
    ) -> Result<Value, String> {
        let existing_backup_value = self
            .load_live_backup_value(&AppType::Codex)
            .await?
            .or_else(|| self.read_codex_live().ok());
        Self::prepare_codex_backup_from_existing(
            provider,
            effective_settings,
            existing_backup_value.as_ref(),
        )
    }

    fn prepare_codex_backup_from_existing(
        provider: &Provider,
        mut effective_settings: Value,
        existing_backup: Option<&Value>,
    ) -> Result<Value, String> {
        let is_official =
            crate::services::provider::ProviderService::codex_live_write_category(provider)
                == Some("official");
        if let Some(existing_value) = existing_backup {
            Self::preserve_toml_mcp_servers_from_existing_config(
                &mut effective_settings,
                existing_value,
            )?;
            Self::preserve_codex_auth_in_backup(
                &mut effective_settings,
                existing_value,
                is_official,
            )?;
        }

        Self::apply_codex_unified_session_bucket_to_backup(
            &AppType::Codex,
            provider,
            &mut effective_settings,
        )?;
        Ok(effective_settings)
    }

    async fn load_live_backup_value(&self, app_type: &AppType) -> Result<Option<Value>, String> {
        self.db
            .get_live_backup(app_type.as_str())
            .await
            .map_err(|error| {
                format!(
                    "load {} existing live backup failed: {error}",
                    app_type.as_str()
                )
            })?
            .map(|backup| {
                serde_json::from_str::<Value>(&backup.original_config).map_err(|error| {
                    format!(
                        "parse {} existing live backup failed: {error}",
                        app_type.as_str()
                    )
                })
            })
            .transpose()
    }

    fn apply_codex_unified_session_bucket_to_backup(
        app_type: &AppType,
        provider: &Provider,
        backup_snapshot: &mut Value,
    ) -> Result<(), String> {
        if !matches!(app_type, AppType::Codex) {
            return Ok(());
        }

        if crate::services::provider::ProviderService::codex_live_write_category(provider)
            == Some("official")
        {
            crate::codex_config::strip_codex_unified_session_bucket_from_settings(backup_snapshot)
                .map_err(|error| {
                    format!(
                        "strip stale Codex unified session bucket from live backup failed: {error}"
                    )
                })?;
        }

        crate::codex_config::apply_codex_unified_session_bucket_to_settings(
            crate::services::provider::ProviderService::codex_live_write_category(provider),
            backup_snapshot,
        )
        .map_err(|error| {
            format!("apply Codex unified session bucket to live backup failed: {error}")
        })
    }

    fn preserve_toml_mcp_servers_from_existing_config(
        target_settings: &mut Value,
        existing_config: &Value,
    ) -> Result<(), String> {
        let target_obj = target_settings
            .as_object_mut()
            .ok_or_else(|| "TOML 应用备份必须是 JSON 对象".to_string())?;

        let target_config = target_obj
            .get("config")
            .and_then(Value::as_str)
            .unwrap_or("");
        let mut target_doc = if target_config.trim().is_empty() {
            toml_edit::DocumentMut::new()
        } else {
            target_config
                .parse::<toml_edit::DocumentMut>()
                .map_err(|e| format!("解析新的 config.toml 失败: {e}"))?
        };

        let existing_config = existing_config
            .get("config")
            .and_then(Value::as_str)
            .unwrap_or("");
        if existing_config.trim().is_empty() {
            target_obj.insert("config".to_string(), json!(target_doc.to_string()));
            return Ok(());
        }

        let existing_doc = existing_config
            .parse::<toml_edit::DocumentMut>()
            .map_err(|e| format!("解析现有 config.toml 备份失败: {e}"))?;

        if let Some(existing_mcp_servers) = existing_doc.get("mcp_servers") {
            match target_doc.get_mut("mcp_servers") {
                Some(target_mcp_servers) => {
                    if let (Some(target_table), Some(existing_table)) = (
                        target_mcp_servers.as_table_like_mut(),
                        existing_mcp_servers.as_table_like(),
                    ) {
                        for (server_id, server_item) in existing_table.iter() {
                            if target_table.get(server_id).is_none() {
                                target_table.insert(server_id, server_item.clone());
                            }
                        }
                    } else {
                        log::warn!(
                            "config.toml contains a non-table mcp_servers section; skipping MCP merge"
                        );
                    }
                }
                None => {
                    target_doc["mcp_servers"] = existing_mcp_servers.clone();
                }
            }
        }

        target_obj.insert("config".to_string(), json!(target_doc.to_string()));
        Ok(())
    }

    fn preserve_codex_auth_in_backup(
        target_settings: &mut Value,
        existing_backup: &Value,
        preserve_api_key: bool,
    ) -> Result<(), String> {
        let Some(existing_auth) = existing_backup
            .get("auth")
            .filter(|auth| {
                !Self::codex_auth_has_proxy_placeholder(auth)
                    && (crate::codex_config::codex_auth_has_oauth_login_material(auth)
                        || (preserve_api_key
                            && crate::codex_config::codex_auth_has_login_material(auth)))
            })
            .cloned()
        else {
            return Ok(());
        };

        let Some(target_obj) = target_settings.as_object_mut() else {
            return Ok(());
        };

        let provider_auth = target_obj.get("auth").cloned().unwrap_or_else(|| json!({}));
        if let Some(config_text) = target_obj.get("config").and_then(Value::as_str) {
            let live_config = crate::codex_config::prepare_codex_provider_live_config(
                &provider_auth,
                config_text,
            )
            .map_err(|e| format!("更新 Codex 备份配置失败: {e}"))?;
            target_obj.insert("config".to_string(), json!(live_config));
        }
        target_obj.insert("auth".to_string(), existing_auth);

        Ok(())
    }

    fn reconcile_claude_provider_owned_env(merged: &mut Value, provider_snapshot: &Value) {
        use crate::live::project::claude::{store_into_row, ClaudeProjection};
        *merged = store_into_row(merged, &ClaudeProjection::of(provider_snapshot));
    }

    fn merge_live_backup_snapshot(
        app_type: &AppType,
        existing_backup: Option<&Value>,
        previous_backup_snapshot: Option<&Value>,
        backup_snapshot: Value,
    ) -> Result<Value, String> {
        match app_type {
            AppType::Claude => {
                let Some(existing) = existing_backup else {
                    return Ok(backup_snapshot);
                };
                let mut merged = match previous_backup_snapshot {
                    Some(base) => live_merge::merge_json_with_base_live(
                        app_type,
                        "proxy live backup",
                        existing.clone(),
                        base,
                        &backup_snapshot,
                    )
                    .map_err(|error| error.to_string())?,
                    None => live_merge::merge_json_live(
                        app_type,
                        "proxy live backup",
                        existing.clone(),
                        &backup_snapshot,
                    )
                    .map_err(|error| error.to_string())?,
                };
                Self::reconcile_claude_provider_owned_env(&mut merged, &backup_snapshot);
                Ok(merged)
            }
            AppType::Codex => Ok(backup_snapshot),
            AppType::Gemini => {
                let incoming_env = backup_snapshot
                    .get("env")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                let incoming_snapshot = json!({ "env": incoming_env });
                let base_snapshot = previous_backup_snapshot.map(|base| {
                    let base_env = base.get("env").cloned().unwrap_or_else(|| json!({}));
                    json!({ "env": base_env })
                });
                let mut merged = match (existing_backup, base_snapshot.as_ref()) {
                    (Some(existing), Some(base)) => live_merge::merge_json_with_base_live(
                        app_type,
                        "proxy live backup",
                        existing.clone(),
                        base,
                        &incoming_snapshot,
                    )
                    .map_err(|error| error.to_string()),
                    (Some(existing), None) => live_merge::merge_json_live(
                        app_type,
                        "proxy live backup",
                        existing.clone(),
                        &incoming_snapshot,
                    )
                    .map_err(|error| error.to_string()),
                    (None, _) => Ok(incoming_snapshot),
                }?;
                // Backup data is later projected into live files. Clear old
                // provider fields with the same upstream ownership rules first.
                let projection =
                    crate::live::project::gemini::GeminiProjection::of(&backup_snapshot, false);
                let patch = crate::live::patch::json::JsonPatch {
                    clear: vec![crate::live::patch::json::ClearScope {
                        parent: crate::live::patch::KeyPath::new(&["env"]),
                        is_floor: crate::live::floor::gemini_floor_env,
                    }],
                    set: projection
                        .env
                        .into_iter()
                        .map(|(key, value)| {
                            (
                                crate::live::patch::KeyPath::new(&["env", &key]),
                                json!(value),
                            )
                        })
                        .collect(),
                    ..Default::default()
                };
                patch
                    .apply_to(std::path::Path::new("proxy live backup"), &mut merged)
                    .map_err(|error| error.to_string())?;
                merged["config"] = backup_snapshot
                    .get("config")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                Ok(merged)
            }
            AppType::OpenCode
            | AppType::Hermes
            | AppType::OpenClaw
            | AppType::Pi
            | AppType::Agy => Ok(backup_snapshot),
        }
    }

    pub async fn hot_switch_provider(
        &self,
        app_type: &str,
        provider_id: &str,
    ) -> Result<HotSwitchOutcome, String> {
        let _guard = self.switch_locks.lock_for_app(app_type).await;

        let app_type_enum = Self::takeover_app_from_str(app_type)?;
        let provider = self
            .db
            .get_provider_by_id(provider_id, app_type)
            .map_err(|e| format!("读取供应商失败: {e}"))?
            .ok_or_else(|| format!("供应商不存在: {provider_id}"))?;

        let current_provider_id =
            crate::settings::get_effective_current_provider(&self.db, &app_type_enum)
                .map_err(|e| format!("读取当前供应商失败: {e}"))?;
        let logical_target_changed = current_provider_id.as_deref() != Some(provider_id);
        let previous_provider = current_provider_id
            .as_deref()
            .filter(|current_id| *current_id != provider_id)
            .and_then(|current_id| {
                self.db
                    .get_provider_by_id(current_id, app_type)
                    .map_err(|error| {
                        log::warn!(
                            "load previous provider {current_id} for {app_type} failed while hot-switching: {error}"
                        );
                        error
                    })
                    .ok()
                    .flatten()
            });

        let has_backup = self
            .db
            .get_live_backup(app_type_enum.as_str())
            .await
            .map_err(|e| format!("读取 {app_type} 备份失败: {e}"))?
            .is_some();
        let live_taken_over = self.detect_takeover_in_live_config_for_app(&app_type_enum);
        let should_sync_live = has_backup || live_taken_over;

        if matches!(app_type_enum, AppType::Agy) && should_sync_live {
            crate::proxy::providers::agy::is_proxy_eligible(&provider)?;
        }

        self.db
            .set_current_provider(app_type_enum.as_str(), provider_id)
            .map_err(|e| format!("更新当前供应商失败: {e}"))?;
        crate::settings::set_current_provider(&app_type_enum, Some(provider_id))
            .map_err(|e| format!("更新本地当前供应商失败: {e}"))?;

        if should_sync_live {
            let backup_snapshot = self
                .prepare_live_backup_from_provider(
                    app_type_enum.as_str(),
                    &provider,
                    previous_provider.as_ref(),
                )
                .await?;
            self.save_live_backup_snapshot(app_type_enum.as_str(), &backup_snapshot)
                .await?;
            self.write_failover_live_snapshot_for_provider(
                &app_type_enum,
                &provider,
                previous_provider.as_ref(),
            )
            .await?;
        }

        if let Some(server) = self.runtime.server.read().await.as_ref() {
            server
                .set_active_target(app_type_enum.as_str(), &provider.id, &provider.name)
                .await;
        }

        Ok(HotSwitchOutcome {
            logical_target_changed,
        })
    }

    pub async fn sync_claude_live_from_provider_while_proxy_active(
        &self,
        provider: &Provider,
        previous: Option<&Provider>,
    ) -> Result<(), String> {
        let mut effective_provider = provider.clone();
        effective_provider.settings_config =
            self.build_live_snapshot_from_provider(&AppType::Claude, provider)?;
        let mut effective_settings = effective_provider.settings_config.clone();
        let (proxy_url, _) = self.build_proxy_urls_for_app(&AppType::Claude).await?;

        Self::apply_claude_takeover_fields_for_provider(
            &mut effective_settings,
            &proxy_url,
            &effective_provider,
        );
        self.write_claude_live_with_previous(&effective_settings, previous)
    }

    pub async fn sync_gemini_live_from_provider_while_proxy_active(
        &self,
        provider: &Provider,
    ) -> Result<(), String> {
        let mut live = self.build_live_snapshot_from_provider(&AppType::Gemini, provider)?;
        let (proxy_url, proxy_codex_base_url) =
            self.build_proxy_urls_for_app(&AppType::Gemini).await?;
        self.rewrite_live_for_proxy(
            &AppType::Gemini,
            &mut live,
            &proxy_url,
            &proxy_codex_base_url,
            Some(provider),
        )?;
        self.write_gemini_live(&live)
    }

    pub async fn sync_agy_live_from_provider_while_proxy_active(
        &self,
        provider: &Provider,
    ) -> Result<(), String> {
        crate::proxy::providers::agy::is_proxy_eligible(provider)?;
        let existing = self.read_agy_live().unwrap_or_else(|_| json!({}));
        let mut live = existing.clone();
        let (proxy_url, proxy_codex_base_url) =
            self.build_proxy_urls_for_app(&AppType::Agy).await?;
        self.rewrite_live_for_proxy(
            &AppType::Agy,
            &mut live,
            &proxy_url,
            &proxy_codex_base_url,
            Some(provider),
        )?;
        if live == existing {
            return Ok(());
        }
        self.write_agy_live(&live)
    }

    pub async fn sync_codex_live_from_provider_while_proxy_active(
        &self,
        provider: &Provider,
    ) -> Result<(), String> {
        let existing_live = self.read_codex_live().ok();
        let mut effective_settings =
            self.build_live_snapshot_from_provider(&AppType::Codex, provider)?;
        if let Some(existing_live) = existing_live.as_ref() {
            Self::preserve_toml_mcp_servers_from_existing_config(
                &mut effective_settings,
                existing_live,
            )?;
        }
        let (proxy_url, proxy_codex_base_url) =
            self.build_proxy_urls_for_app(&AppType::Codex).await?;
        self.rewrite_live_for_proxy(
            &AppType::Codex,
            &mut effective_settings,
            &proxy_url,
            &proxy_codex_base_url,
            Some(provider),
        )?;
        self.write_codex_takeover_live_for_provider(&effective_settings, Some(provider))
    }

    pub async fn switch_proxy_target(
        &self,
        app_type: &str,
        provider_id: &str,
    ) -> Result<(), String> {
        let outcome = self.hot_switch_provider(app_type, provider_id).await?;

        if outcome.logical_target_changed {
            log::info!("代理模式：已切换 {app_type} 的目标供应商为 {provider_id}");
        } else {
            log::debug!("代理模式：{app_type} 已对齐到目标供应商 {provider_id}");
        }

        Ok(())
    }

    pub(crate) async fn validate_app_proxy_activation(
        &self,
        app_type: &AppType,
        fallback_provider_id: Option<&str>,
    ) -> Result<(), String> {
        let app_key = app_type.as_str();
        let app_proxy = self
            .db
            .get_proxy_config_for_app(app_key)
            .await
            .map_err(|error| format!("load proxy config for {app_key} failed: {error}"))?;

        if app_proxy.auto_failover_enabled
            && self
                .db
                .get_failover_queue(app_key)
                .map_err(|error| format!("load failover queue for {app_key} failed: {error}"))?
                .is_empty()
        {
            return Err(
                "cannot enable proxy because automatic failover is enabled and the failover queue is empty"
                    .to_string(),
            );
        }

        if let Some(provider_id) = fallback_provider_id {
            let Some(provider) =
                self.db
                    .get_provider_by_id(provider_id, app_key)
                    .map_err(|error| {
                        format!("load provider {provider_id} for {app_key} failed: {error}")
                    })?
            else {
                return Err(
                    "cannot enable proxy because no active provider is selected".to_string()
                );
            };
            if matches!(app_type, AppType::Agy) {
                crate::proxy::providers::agy::is_proxy_eligible(&provider)?;
            }
            return Ok(());
        }

        if matches!(app_type, AppType::Agy) {
            if app_proxy.auto_failover_enabled {
                let queue = self.db.get_failover_providers(app_key).map_err(|error| {
                    format!("load failover providers for {app_key} failed: {error}")
                })?;
                if !queue
                    .iter()
                    .any(|p| crate::proxy::providers::agy::is_proxy_eligible(p).is_ok())
                {
                    return Err(
                        "cannot enable Antigravity proxy: no eligible non-official provider in failover queue"
                            .to_string(),
                    );
                }
                return Ok(());
            }
            if let Some(provider) = self.current_provider_for_app(app_type)? {
                crate::proxy::providers::agy::is_proxy_eligible(&provider)?;
                return Ok(());
            }
            let live = self.read_agy_live().map_err(|_| {
                "cannot enable proxy because no active provider is selected".to_string()
            })?;
            if !Self::agy_live_has_gateway_auth(&live) {
                return Err("Antigravity official login cannot use local proxy routing".to_string());
            }
            if live
                .get("caCertPath")
                .and_then(Value::as_str)
                .is_some_and(|cert| !cert.trim().is_empty())
            {
                return Err(
                    "Antigravity live config uses custom caCertPath, which cannot be proxied"
                        .to_string(),
                );
            }
            return Ok(());
        }

        if self.read_live_config_for_app(app_type).is_ok() {
            return Ok(());
        }

        let Some(provider_id) =
            crate::settings::get_effective_current_provider(self.db.as_ref(), app_type).map_err(
                |error| {
                    format!(
                        "load effective current provider for {} failed: {error}",
                        app_type.as_str()
                    )
                },
            )?
        else {
            return Err("cannot enable proxy because no active provider is selected".to_string());
        };

        if self
            .db
            .get_provider_by_id(&provider_id, app_key)
            .map_err(|error| format!("load provider {provider_id} for {app_key} failed: {error}"))?
            .is_none()
        {
            return Err("cannot enable proxy because no active provider is selected".to_string());
        }

        Ok(())
    }

    pub async fn save_live_backup_snapshot(
        &self,
        app_type: &str,
        snapshot: &Value,
    ) -> Result<(), String> {
        let app_type = Self::takeover_app_from_str(app_type)?;
        let backup = serde_json::to_string(snapshot).map_err(|error| {
            format!(
                "serialize {} live backup failed: {error}",
                app_type.as_str()
            )
        })?;
        self.db
            .save_live_backup(app_type.as_str(), &backup)
            .await
            .map_err(|error| format!("save {} live backup failed: {error}", app_type.as_str()))
    }

    async fn restore_active_takeovers_on_shutdown_unlocked(&self) -> Result<(), String> {
        for app_type in [
            AppType::Claude,
            AppType::Codex,
            AppType::Gemini,
            AppType::Agy,
        ] {
            self.disable_takeover_for_app_unlocked(&app_type, false)
                .await?;
        }

        Ok(())
    }

    async fn enable_takeover_for_app_unlocked(&self, app_type: &AppType) -> Result<(), String> {
        self.enable_takeover_for_app_unlocked_with_provider(app_type, None)
            .await
    }

    pub(crate) async fn enable_takeover_for_daemon_worker(
        &self,
        app_type: &str,
        fallback_provider_id: Option<&str>,
    ) -> Result<(), String> {
        let app_type = Self::takeover_app_from_str(app_type)?;
        let _guard = crate::services::state_coordination::acquire_restore_mutation_guard().await?;
        self.enable_takeover_for_app_unlocked_with_options(
            &app_type,
            fallback_provider_id,
            EnableTakeoverOptions {
                runtime_already_known: true,
                ..Default::default()
            },
        )
        .await
    }

    async fn enable_takeover_for_app_unlocked_with_provider(
        &self,
        app_type: &AppType,
        fallback_provider_id: Option<&str>,
    ) -> Result<(), String> {
        self.enable_takeover_for_app_unlocked_with_options(
            app_type,
            fallback_provider_id,
            EnableTakeoverOptions::default(),
        )
        .await
    }

    async fn enable_takeover_for_app_unlocked_with_options(
        &self,
        app_type: &AppType,
        fallback_provider_id: Option<&str>,
        options: EnableTakeoverOptions,
    ) -> Result<(), String> {
        let _switch_guard = self.switch_locks.lock_for_app(app_type.as_str()).await;
        self.validate_app_proxy_activation(app_type, fallback_provider_id)
            .await?;

        if !options.runtime_already_known
            && !self.has_running_foreground_runtime().await
            && !self.has_managed_worker_for_app(app_type).await
        {
            let config = self.runtime_config_for_app(app_type).await?;
            self.start_with_resolved_config_unlocked(config).await?;
        }

        let app_key = app_type.as_str();
        let app_proxy = self
            .db
            .get_proxy_config_for_app(app_key)
            .await
            .map_err(|error| format!("load proxy config for {app_key} failed: {error}"))?;
        let mut has_backup = self
            .db
            .get_live_backup(app_key)
            .await
            .map_err(|error| format!("load live backup for {app_key} failed: {error}"))?
            .is_some();
        let live_taken_over = self.detect_takeover_in_live_config_for_app(app_type);
        let live_matches_current_proxy = if matches!(app_type, AppType::Codex) && live_taken_over {
            let live = self.read_codex_live()?;
            self.codex_live_takeover_matches_current_proxy(&live)
                .await?
        } else {
            live_taken_over
        };
        let restore_existing_backup_before_takeover = options
            .restore_existing_backup_before_takeover
            || (app_proxy.enabled && has_backup && live_taken_over && !live_matches_current_proxy);

        if !restore_existing_backup_before_takeover
            && app_proxy.enabled
            && has_backup
            && live_taken_over
        {
            return Ok(());
        }

        if restore_existing_backup_before_takeover
            && !self.restore_live_config_for_app(app_type).await?
        {
            self.db.delete_live_backup(app_key).await.map_err(|error| {
                format!("delete untrusted live backup for {app_key} failed: {error}")
            })?;
            has_backup = false;
            self.restore_live_from_current_provider(app_type).await?;
        }

        let (live, sync_live_token_to_current, provider_for_write) = self
            .read_takeover_source_live(app_type, fallback_provider_id)
            .await?;
        if !has_backup {
            let backup = serde_json::to_string(&live)
                .map_err(|error| format!("serialize {app_key} live backup failed: {error}"))?;
            self.db
                .save_live_backup(app_key, &backup)
                .await
                .map_err(|error| format!("save {app_key} live backup failed: {error}"))?;
        }
        if sync_live_token_to_current && !restore_existing_backup_before_takeover {
            self.sync_live_config_to_current_provider(app_type, &live)
                .await?;
        }

        let (proxy_url, proxy_codex_base_url) = self.build_proxy_urls_for_app(app_type).await?;
        let mut taken_over = live;
        self.rewrite_live_for_proxy(
            app_type,
            &mut taken_over,
            &proxy_url,
            &proxy_codex_base_url,
            provider_for_write.as_ref(),
        )?;
        if matches!(app_type, AppType::Codex) {
            self.write_codex_takeover_live_for_provider(&taken_over, provider_for_write.as_ref())?;
        } else {
            self.write_live_config_for_app(app_type, &taken_over)?;
        }

        if !app_proxy.enabled {
            let mut updated = app_proxy;
            updated.enabled = true;
            self.db
                .update_proxy_config_for_app(updated)
                .await
                .map_err(|error| format!("set takeover flag for {app_key} failed: {error}"))?;
        }

        Ok(())
    }

    async fn disable_takeover_for_app_unlocked(
        &self,
        app_type: &AppType,
        stop_server_when_last: bool,
    ) -> Result<(), String> {
        let _switch_guard = self.switch_locks.lock_for_app(app_type.as_str()).await;
        let app_key = app_type.as_str();
        let app_proxy = self
            .db
            .get_proxy_config_for_app(app_key)
            .await
            .map_err(|error| format!("load proxy config for {app_key} failed: {error}"))?;
        let has_backup = self
            .db
            .get_live_backup(app_key)
            .await
            .map_err(|error| format!("load live backup for {app_key} failed: {error}"))?
            .is_some();
        let live_taken_over = self.detect_takeover_in_live_config_for_app(app_type);

        if !app_proxy.enabled && !has_backup && !live_taken_over {
            self.clear_app_proxy_routing_flags(app_proxy).await?;
            self.delete_failover_live_snapshots_for_app(app_type)
                .await?;
            return Ok(());
        }

        let restored_from_backup = if has_backup {
            let restored = self.restore_live_config_for_app(app_type).await?;
            self.db
                .delete_live_backup(app_key)
                .await
                .map_err(|error| format!("delete live backup for {app_key} failed: {error}"))?;
            restored
        } else {
            false
        };
        if !restored_from_backup && live_taken_over {
            self.restore_live_from_current_provider(app_type).await?;
        }

        self.clear_app_proxy_routing_flags(app_proxy).await?;
        self.delete_failover_live_snapshots_for_app(app_type)
            .await?;

        self.db
            .clear_provider_health_for_app(app_key)
            .await
            .map_err(|error| format!("clear provider health for {app_key} failed: {error}"))?;
        self.forget_circuit_breakers(app_key, None).await;

        if stop_server_when_last
            && !self
                .db
                .is_live_takeover_active()
                .await
                .map_err(|error| format!("check active takeovers failed: {error}"))?
        {
            if let Err(error) = self.stop_server_unlocked().await {
                if error != "proxy server is not running" {
                    return Err(error);
                }
            }
        }

        Ok(())
    }

    async fn clear_app_proxy_routing_flags(
        &self,
        mut app_proxy: crate::proxy::types::AppProxyConfig,
    ) -> Result<(), String> {
        if !app_proxy.enabled && !app_proxy.auto_failover_enabled {
            return Ok(());
        }

        let app_key = app_proxy.app_type.clone();
        app_proxy.enabled = false;
        app_proxy.auto_failover_enabled = false;
        self.db
            .update_proxy_config_for_app(app_proxy)
            .await
            .map_err(|error| format!("clear proxy routing flags for {app_key} failed: {error}"))
    }

    async fn restore_live_config_for_app(&self, app_type: &AppType) -> Result<bool, String> {
        let app_key = app_type.as_str();
        let Some(backup) = self
            .db
            .get_live_backup(app_key)
            .await
            .map_err(|error| format!("load live backup for {app_key} failed: {error}"))?
        else {
            return Ok(false);
        };

        let mut restored: Value = serde_json::from_str(&backup.original_config)
            .map_err(|error| format!("parse {app_key} live backup failed: {error}"))?;
        if Self::live_has_proxy_placeholder_for_app(app_type, &restored) {
            log::warn!(
                "skip untrusted {app_key} live backup because it still contains proxy takeover state"
            );
            return Ok(false);
        }
        if matches!(app_type, AppType::Codex) {
            if let Some(provider) = self.current_provider_for_app(app_type)? {
                Self::apply_codex_unified_session_bucket_to_backup(
                    app_type,
                    &provider,
                    &mut restored,
                )?;
            }
        }
        self.write_live_config_for_app(app_type, &restored)?;
        Ok(true)
    }

    async fn restore_live_from_current_provider(&self, app_type: &AppType) -> Result<(), String> {
        let Some((settings, provider)) = self.current_provider_settings(app_type).await? else {
            return self.clear_stale_takeover_from_live_config(app_type);
        };
        // Upstream usable_direct rejects rows imported while proxy placeholders
        // were live; replaying one would point the client at a stopped proxy.
        if Self::live_has_proxy_placeholder_for_app(app_type, &settings) {
            return self.clear_stale_takeover_from_live_config(app_type);
        }
        if matches!(app_type, AppType::Codex) {
            if let Some(provider) = provider.as_ref() {
                let category =
                    crate::services::provider::ProviderService::codex_live_write_category(provider);
                if category != Some("official") {
                    let live_auth_has_proxy_placeholder =
                        self.read_codex_live().ok().is_some_and(|live| {
                            live.get("auth")
                                .is_some_and(Self::codex_auth_has_proxy_placeholder)
                        });
                    if live_auth_has_proxy_placeholder
                        && !crate::settings::preserve_codex_official_auth_on_switch()
                    {
                        // Match upstream's direct-write fallback when preservation
                        // is disabled, but only replace auth.json when the legacy
                        // proxy placeholder is what remains. Any real native login
                        // must survive takeover recovery.
                        return self.write_codex_live_for_provider(&settings, Some(provider));
                    }
                    return self.write_codex_provider_live_config_only(&settings, provider);
                }
            }
            self.write_codex_live_for_provider(&settings, provider.as_ref())
        } else {
            self.write_live_config_for_app(app_type, &settings)
        }
    }

    fn current_provider_for_app(&self, app_type: &AppType) -> Result<Option<Provider>, String> {
        let Some(current_provider) =
            crate::settings::get_effective_current_provider(self.db.as_ref(), app_type).map_err(
                |error| {
                    format!(
                        "load effective current provider for {} failed: {error}",
                        app_type.as_str()
                    )
                },
            )?
        else {
            return Ok(None);
        };

        self.db
            .get_provider_by_id(&current_provider, app_type.as_str())
            .map_err(|error| {
                format!(
                    "load provider {} for {} failed: {error}",
                    current_provider,
                    app_type.as_str()
                )
            })
    }

    async fn current_provider_settings(
        &self,
        app_type: &AppType,
    ) -> Result<Option<(Value, Option<Provider>)>, String> {
        self.current_provider_for_app(app_type)
            .and_then(|provider| {
                provider
                    .map(|provider| {
                        self.build_current_provider_restore_snapshot(app_type, &provider)
                            .map(|settings| (settings, Some(provider)))
                    })
                    .transpose()
            })
    }

    fn build_current_provider_restore_snapshot(
        &self,
        app_type: &AppType,
        provider: &Provider,
    ) -> Result<Value, String> {
        if matches!(app_type, AppType::Claude | AppType::Gemini | AppType::Agy) {
            return Ok(provider.settings_config.clone());
        }
        let common_config_snippet =
            self.db
                .get_config_snippet(app_type.as_str())
                .map_err(|error| {
                    format!(
                        "load common config snippet for {} failed: {error}",
                        app_type.as_str()
                    )
                })?;
        let apply_common_config =
            crate::services::provider::ProviderService::provider_uses_common_config_for_app(
                app_type,
                provider,
                common_config_snippet.as_deref(),
            );

        crate::services::provider::ProviderService::build_live_backup_snapshot(
            app_type,
            provider,
            common_config_snippet.as_deref(),
            apply_common_config,
        )
        .map_err(|error| {
            format!(
                "build {} current-provider restore snapshot failed: {error}",
                app_type.as_str()
            )
        })
    }

    async fn sync_live_config_to_current_provider(
        &self,
        app_type: &AppType,
        live_config: &Value,
    ) -> Result<(), String> {
        let app_key = app_type.as_str();
        let app_proxy = self
            .db
            .get_proxy_config_for_app(app_key)
            .await
            .map_err(|error| format!("load proxy config for {app_key} failed: {error}"))?;
        // 自动故障转移场景下 live 配置不具备可靠的供应商归属，禁止用它反向覆盖凭证。
        if app_proxy.auto_failover_enabled {
            log::info!(
                "skip syncing {app_key} live token because automatic failover credentials are provider-scoped"
            );
            return Ok(());
        }

        enum LiveTokenSync {
            Claude(&'static str, String),
            Codex(String),
            Gemini(String),
        }

        let Some(token_sync) = (match app_type {
            AppType::Claude => live_config
                .get("env")
                .and_then(Value::as_object)
                .and_then(|env| {
                    [
                        "ANTHROPIC_AUTH_TOKEN",
                        "ANTHROPIC_API_KEY",
                        "OPENROUTER_API_KEY",
                        "OPENAI_API_KEY",
                    ]
                    .into_iter()
                    .find_map(|key| {
                        env.get(key)
                            .and_then(Value::as_str)
                            .map(|value| (key, value.trim().to_string()))
                    })
                })
                .filter(|(_, token)| !token.is_empty() && token != PROXY_TOKEN_PLACEHOLDER)
                .map(|(key, token)| LiveTokenSync::Claude(key, token)),
            AppType::Codex => live_config
                .get("auth")
                .and_then(|auth| auth.get("OPENAI_API_KEY"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|token| !token.is_empty() && *token != PROXY_TOKEN_PLACEHOLDER)
                .map(|token| LiveTokenSync::Codex(token.to_string())),
            AppType::Gemini => live_config
                .get("env")
                .and_then(|env| env.get("GEMINI_API_KEY"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|token| !token.is_empty() && *token != PROXY_TOKEN_PLACEHOLDER)
                .map(|token| LiveTokenSync::Gemini(token.to_string())),
            AppType::Agy => Self::agy_live_token(live_config).map(LiveTokenSync::Gemini),
            _ => None,
        }) else {
            return Ok(());
        };

        let Some(provider_id) =
            crate::settings::get_effective_current_provider(self.db.as_ref(), app_type).map_err(
                |error| {
                    format!(
                        "load effective current provider for {} failed: {error}",
                        app_type.as_str()
                    )
                },
            )?
        else {
            return Ok(());
        };

        let Some(mut provider) = self
            .db
            .get_provider_by_id(&provider_id, app_type.as_str())
            .map_err(|error| {
                format!(
                    "load provider {} for {} failed: {error}",
                    provider_id,
                    app_type.as_str()
                )
            })?
        else {
            return Ok(());
        };

        if matches!(app_type, AppType::Claude) && provider.uses_managed_account_auth() {
            return Ok(());
        }

        let Some(root) = (match &mut provider.settings_config {
            Value::Object(root) => Some(root),
            Value::Null => {
                provider.settings_config = json!({});
                provider.settings_config.as_object_mut()
            }
            _ => None,
        }) else {
            log::warn!(
                "skip syncing {} live token because provider {} settings root is not an object",
                app_type.as_str(),
                provider_id
            );
            return Ok(());
        };

        match token_sync {
            LiveTokenSync::Claude(token_key, token) => {
                let env_value = root.entry("env".to_string()).or_insert_with(|| json!({}));
                if !env_value.is_object() {
                    *env_value = json!({});
                }

                let Some(env) = env_value.as_object_mut() else {
                    log::warn!(
                        "skip syncing {} live token because provider {} env is not an object",
                        app_type.as_str(),
                        provider_id
                    );
                    return Ok(());
                };

                if matches!(token_key, "ANTHROPIC_AUTH_TOKEN" | "ANTHROPIC_API_KEY") {
                    let mut updated = false;
                    if env.contains_key("ANTHROPIC_AUTH_TOKEN") {
                        env.insert("ANTHROPIC_AUTH_TOKEN".to_string(), json!(token));
                        updated = true;
                    }
                    if env.contains_key("ANTHROPIC_API_KEY") {
                        env.insert("ANTHROPIC_API_KEY".to_string(), json!(token));
                        updated = true;
                    }
                    if !updated {
                        env.insert(token_key.to_string(), json!(token));
                    }
                } else {
                    env.insert(token_key.to_string(), json!(token));
                }
            }
            LiveTokenSync::Codex(token) => {
                let auth_value = root.entry("auth".to_string()).or_insert_with(|| json!({}));
                if !auth_value.is_object() {
                    *auth_value = json!({});
                }

                let Some(auth) = auth_value.as_object_mut() else {
                    log::warn!(
                        "skip syncing {} live token because provider {} auth is not an object",
                        app_type.as_str(),
                        provider_id
                    );
                    return Ok(());
                };

                auth.insert("OPENAI_API_KEY".to_string(), json!(token));
            }
            LiveTokenSync::Gemini(token) => {
                let env_value = root.entry("env".to_string()).or_insert_with(|| json!({}));
                if !env_value.is_object() {
                    *env_value = json!({});
                }

                let Some(env) = env_value.as_object_mut() else {
                    log::warn!(
                        "skip syncing {} live token because provider {} env is not an object",
                        app_type.as_str(),
                        provider_id
                    );
                    return Ok(());
                };

                env.insert("GEMINI_API_KEY".to_string(), json!(token));
            }
        }

        if let Err(error) = self.db.update_provider_settings_config(
            app_type.as_str(),
            &provider_id,
            &provider.settings_config,
        ) {
            log::warn!(
                "sync {} live token to provider {} failed: {error}",
                app_type.as_str(),
                provider_id
            );
        }

        Ok(())
    }

    async fn read_takeover_source_live(
        &self,
        app_type: &AppType,
        fallback_provider_id: Option<&str>,
    ) -> Result<(Value, bool, Option<Provider>), String> {
        if let Ok(live) = self.read_live_config_for_app(app_type) {
            let mut provider =
                if matches!(app_type, AppType::Claude | AppType::Codex | AppType::Agy) {
                    self.current_provider_for_app(app_type).ok().flatten()
                } else {
                    None
                };
            if matches!(app_type, AppType::Agy)
                && provider
                    .as_ref()
                    .is_some_and(crate::services::provider::agy::is_official_agy)
            {
                let auto_failover_enabled = self
                    .db
                    .get_proxy_config_for_app(app_type.as_str())
                    .await
                    .map(|cfg| cfg.auto_failover_enabled)
                    .unwrap_or(false);
                if auto_failover_enabled {
                    if let Ok(queue) = self.failover_queue_providers(app_type) {
                        if let Some(eligible) = queue
                            .into_iter()
                            .find(|p| crate::proxy::providers::agy::is_proxy_eligible(p).is_ok())
                        {
                            provider = Some(eligible);
                        }
                    }
                }
            }
            return Ok((live, true, provider));
        }

        if let Some(provider_id) = fallback_provider_id {
            let provider = self
                .db
                .get_provider_by_id(provider_id, app_type.as_str())
                .map_err(|error| {
                    format!(
                        "load provider {} for {} failed: {error}",
                        provider_id,
                        app_type.as_str()
                    )
                })?
                .ok_or_else(|| format!("provider does not exist: {provider_id}"))?;
            return self
                .build_current_provider_restore_snapshot(app_type, &provider)
                .map(|snapshot| (snapshot, false, Some(provider)));
        }

        self.current_provider_settings(app_type)
            .await?
            .ok_or_else(|| {
                format!(
                    "missing live config and current provider for {}",
                    app_type.as_str()
                )
            })
            .map(|(live, provider)| (live, false, provider))
    }

    pub(crate) async fn build_proxy_urls_for_app(
        &self,
        app_type: &AppType,
    ) -> Result<(String, String), String> {
        let persisted = self.get_config().await.map_err(|e| e.to_string())?;
        let preferred_port = self
            .db
            .get_app_proxy_preferred_port(app_type.as_str())
            .map_err(|error| {
                format!(
                    "load proxy preference for {} failed: {error}",
                    app_type.as_str()
                )
            })?;
        let session = self.load_persisted_runtime_session_for_app(app_type);
        let listen_address = session
            .as_ref()
            .map(|session| session.address.clone())
            .filter(|address| !address.trim().is_empty())
            .unwrap_or_else(|| persisted.listen_address.clone());
        let listen_port = session
            .as_ref()
            .map(|session| session.port)
            .filter(|port| *port != 0)
            .unwrap_or(preferred_port);

        let connect_host = match listen_address.as_str() {
            "0.0.0.0" => "127.0.0.1".to_string(),
            "::" => "::1".to_string(),
            _ => listen_address,
        };
        let connect_host_for_url = if connect_host.contains(':') && !connect_host.starts_with('[') {
            format!("[{connect_host}]")
        } else {
            connect_host
        };

        let proxy_origin = format!("http://{}:{}", connect_host_for_url, listen_port);
        let proxy_codex_base_url = format!("{}/v1", proxy_origin.trim_end_matches('/'));
        Ok((proxy_origin, proxy_codex_base_url))
    }

    fn rewrite_live_for_proxy(
        &self,
        app_type: &AppType,
        live: &mut Value,
        proxy_url: &str,
        proxy_codex_base_url: &str,
        provider_for_write: Option<&Provider>,
    ) -> Result<(), String> {
        match app_type {
            AppType::Claude => {
                if let Some(provider) = provider_for_write {
                    let mut effective_provider = provider.clone();
                    effective_provider.settings_config =
                        self.build_live_snapshot_from_provider(app_type, provider)?;
                    Self::reconcile_claude_provider_owned_env(
                        live,
                        &effective_provider.settings_config,
                    );
                    Self::apply_claude_takeover_fields_for_provider(
                        live,
                        proxy_url,
                        &effective_provider,
                    );
                } else {
                    Self::apply_claude_takeover_fields_with_policy(
                        live,
                        proxy_url,
                        ClaudeTakeoverAuthPolicy::AuthToken,
                    );
                }
            }
            AppType::Codex => {
                if !live.is_object() {
                    *live = json!({});
                }

                let root = live
                    .as_object_mut()
                    .ok_or_else(|| "codex live config root must be an object".to_string())?;
                if !root.get("auth").is_some_and(Value::is_object) {
                    root.insert("auth".to_string(), json!({}));
                }

                let auth = root
                    .get_mut("auth")
                    .and_then(Value::as_object_mut)
                    .ok_or_else(|| "codex auth must be an object".to_string())?;
                auth.insert("OPENAI_API_KEY".to_string(), json!(PROXY_TOKEN_PLACEHOLDER));

                let config_text = root
                    .get("config")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                root.insert(
                    "config".to_string(),
                    json!(codex_toml::update_toml_base_url(
                        &config_text,
                        proxy_codex_base_url
                    )),
                );
            }
            AppType::Gemini => {
                use crate::live::project::gemini::GeminiProjection;
                let route = GeminiProjection::of(
                    provider_for_write
                        .map(|p| &p.settings_config)
                        .unwrap_or(live),
                    false,
                );
                let target =
                    GeminiProjection::proxy_contract(&route, proxy_url, PROXY_TOKEN_PLACEHOLDER);
                let env: Map<String, Value> = target
                    .env
                    .iter()
                    .map(|(key, value)| (key.clone(), json!(value)))
                    .collect();
                let mut config = live
                    .get("config")
                    .filter(|value| !value.is_null())
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                target
                    .settings_patch()
                    .apply_to(
                        &crate::gemini_config::get_gemini_settings_path(),
                        &mut config,
                    )
                    .map_err(|err| err.to_string())?;
                *live = json!({"env": env, "config": config});
            }
            AppType::Agy => {
                use crate::live::project::agy::{direct_patch, AgyProjection};
                if let Some(obj) = live.as_object_mut() {
                    obj.remove("env");
                }
                let converted_from_live;
                let source = match provider_for_write {
                    Some(provider)
                        if !crate::services::provider::agy::is_official_agy(provider) =>
                    {
                        &provider.settings_config
                    }
                    _ => {
                        converted_from_live =
                            crate::services::provider::agy::provider_settings_from_live_gateway(
                                live,
                            );
                        &converted_from_live
                    }
                };
                let route = AgyProjection::of(source, false);
                let target =
                    AgyProjection::proxy_contract(&route, proxy_url, PROXY_TOKEN_PLACEHOLDER);
                direct_patch(None, &target)
                    .apply_to(&crate::agy_config::gateway_config_path(), live)
                    .map_err(|err| err.to_string())?;
            }
            _ => {
                return Err(format!(
                    "proxy takeover not supported for {}",
                    app_type.as_str()
                ));
            }
        }

        Ok(())
    }

    fn read_live_config_for_app(&self, app_type: &AppType) -> Result<Value, String> {
        match app_type {
            AppType::Claude => self.read_claude_live(),
            AppType::Codex => self.read_codex_live(),
            AppType::Gemini => self.read_gemini_live(),
            AppType::Agy => self.read_agy_live(),
            _ => Err(format!(
                "proxy takeover not supported for {}",
                app_type.as_str()
            )),
        }
    }

    fn write_live_config_for_app(&self, app_type: &AppType, config: &Value) -> Result<(), String> {
        match app_type {
            AppType::Claude => self.write_claude_live(config),
            AppType::Codex => self.write_codex_live(config),
            AppType::Gemini => self.write_gemini_live(config),
            AppType::Agy => self.write_agy_live(config),
            _ => Err(format!(
                "proxy takeover not supported for {}",
                app_type.as_str()
            )),
        }
    }

    fn clear_stale_takeover_from_live_config(&self, app_type: &AppType) -> Result<(), String> {
        if matches!(app_type, AppType::Claude | AppType::Gemini | AppType::Agy) {
            return crate::services::provider::ProviderService::clear_key_fields(
                &self.db, app_type,
            )
            .map_err(|error| error.to_string());
        }
        let mut live = match self.read_live_config_for_app(app_type) {
            Ok(live) => live,
            Err(_) => return Ok(()),
        };

        match app_type {
            AppType::Codex => {
                if let Some(auth) = live.get_mut("auth").and_then(Value::as_object_mut) {
                    if auth
                        .get("OPENAI_API_KEY")
                        .and_then(Value::as_str)
                        .is_some_and(|value| value == PROXY_TOKEN_PLACEHOLDER)
                    {
                        auth.remove("OPENAI_API_KEY");
                    }
                }

                if let Some(config_text) = live.get("config").and_then(Value::as_str) {
                    let config_text = codex_toml::remove_loopback_base_url_from_toml(config_text);
                    let config_text =
                        crate::codex_config::remove_codex_experimental_bearer_token_if(
                            &config_text,
                            |token| token == PROXY_TOKEN_PLACEHOLDER,
                        )
                        .map_err(|error| {
                            format!("clear Codex takeover placeholder failed: {error}")
                        })?;
                    live["config"] = json!(config_text);
                }
            }
            _ => {
                return Err(format!(
                    "proxy takeover not supported for {}",
                    app_type.as_str()
                ));
            }
        }

        self.write_live_config_for_app(app_type, &live)
    }

    fn read_claude_live(&self) -> Result<Value, String> {
        let path = get_claude_settings_path();
        if !path.exists() {
            return Err("Claude settings.json does not exist".to_string());
        }

        let value: Value = read_json_file(&path)
            .map_err(|error| format!("read Claude settings.json failed: {error}"))?;
        if value.is_object() {
            Ok(value)
        } else {
            Err("Claude settings.json root must be an object".to_string())
        }
    }

    fn write_claude_live(&self, config: &Value) -> Result<(), String> {
        let previous = self.current_provider_for_app(&AppType::Claude)?;
        self.write_claude_live_with_previous(config, previous.as_ref())
    }

    fn write_claude_live_with_previous(
        &self,
        config: &Value,
        previous: Option<&Provider>,
    ) -> Result<(), String> {
        crate::services::provider::ProviderService::write_key_fields(
            &self.db,
            &AppType::Claude,
            config,
            previous,
            false,
        )
        .map_err(|error| format!("write Claude settings.json failed: {error}"))
    }

    fn read_codex_live(&self) -> Result<Value, String> {
        crate::codex_config::read_codex_live_settings_with_model_catalog()
            .map_err(|error| format!("read Codex live config failed: {error}"))
    }

    fn write_codex_live(&self, config: &Value) -> Result<(), String> {
        self.write_codex_live_verbatim(config)
    }

    fn write_codex_live_for_provider(
        &self,
        config: &Value,
        provider: Option<&Provider>,
    ) -> Result<(), String> {
        let Some(provider) = provider else {
            if crate::settings::preserve_codex_official_auth_on_switch() {
                if let (Some(auth), Some(config_text)) = (
                    config.get("auth"),
                    config.get("config").and_then(Value::as_str),
                ) {
                    if auth
                        .get("OPENAI_API_KEY")
                        .and_then(Value::as_str)
                        .is_some_and(|value| value == PROXY_TOKEN_PLACEHOLDER)
                    {
                        let live_config = crate::codex_config::prepare_codex_provider_live_config(
                            auth,
                            config_text,
                        )
                        .map_err(|error| format!("write Codex live config failed: {error}"))?;
                        crate::codex_config::write_codex_live_config_atomic(Some(&live_config))
                            .map_err(|error| format!("write Codex live config failed: {error}"))?;
                        return Ok(());
                    }
                }
            }

            return self.write_codex_live_verbatim(config);
        };

        let auth = config
            .get("auth")
            .ok_or_else(|| "Codex config missing auth field".to_string())?;
        let config_text = config.get("config").and_then(Value::as_str);
        let mut settings = config.clone();
        if settings
            .get("modelCatalog")
            .and_then(|catalog| catalog.get("models"))
            .is_none()
        {
            if let Some(root) = settings.as_object_mut() {
                root.insert(
                    "modelCatalog".to_string(),
                    provider
                        .settings_config
                        .get("modelCatalog")
                        .cloned()
                        .unwrap_or_else(|| json!({ "models": [] })),
                );
            }
        }

        let profile = crate::proxy::providers::codex_provider_catalog_tool_profile(provider);
        crate::codex_config::write_codex_provider_live_with_catalog_and_db(
            &settings,
            crate::services::provider::ProviderService::codex_live_write_category(provider),
            auth,
            config_text,
            profile,
            Some(&self.db),
        )
        .map_err(|error| format!("write Codex live config failed: {error}"))
    }

    fn write_codex_takeover_live_for_provider(
        &self,
        config: &Value,
        provider: Option<&Provider>,
    ) -> Result<(), String> {
        // Takeover must never overwrite Codex's long-lived native login. Move
        // the proxy placeholder into config.toml regardless of the setting
        // that controls direct third-party provider switches.
        if let Some(auth) = config
            .get("auth")
            .filter(|auth| Self::codex_auth_has_proxy_placeholder(auth))
        {
            let mut settings = config.clone();
            if settings
                .get("modelCatalog")
                .and_then(|catalog| catalog.get("models"))
                .is_none()
            {
                if let (Some(root), Some(provider)) = (settings.as_object_mut(), provider) {
                    root.insert(
                        "modelCatalog".to_string(),
                        provider
                            .settings_config
                            .get("modelCatalog")
                            .cloned()
                            .unwrap_or_else(|| json!({ "models": [] })),
                    );
                }
            }

            let config_text = config
                .get("config")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let profile = provider
                .map(crate::proxy::providers::codex_provider_catalog_tool_profile)
                .unwrap_or(crate::codex_config::CodexCatalogToolProfile::ProxyChat);
            let prepared_config =
                crate::codex_config::prepare_codex_live_config_text_with_optional_catalog(
                    &settings,
                    config_text,
                    profile,
                )
                .map_err(|error| format!("write Codex live config failed: {error}"))?;
            let live_config =
                crate::codex_config::prepare_codex_provider_live_config(auth, &prepared_config)
                    .map_err(|error| format!("write Codex live config failed: {error}"))?;
            crate::codex_config::write_codex_live_config_atomic(Some(&live_config))
                .map_err(|error| format!("write Codex live config failed: {error}"))?;
            return Ok(());
        }

        self.write_codex_live_for_provider(config, provider)
    }

    fn write_codex_provider_live_config_only(
        &self,
        config: &Value,
        provider: &Provider,
    ) -> Result<(), String> {
        let auth = config
            .get("auth")
            .ok_or_else(|| "Codex config missing auth field".to_string())?;
        let config_text = config.get("config").and_then(Value::as_str);
        let mut settings = config.clone();
        if settings
            .get("modelCatalog")
            .and_then(|catalog| catalog.get("models"))
            .is_none()
        {
            if let Some(root) = settings.as_object_mut() {
                root.insert(
                    "modelCatalog".to_string(),
                    provider
                        .settings_config
                        .get("modelCatalog")
                        .cloned()
                        .unwrap_or_else(|| json!({ "models": [] })),
                );
            }
        }

        let profile = crate::proxy::providers::codex_provider_catalog_tool_profile(provider);
        crate::codex_config::write_codex_provider_live_config_only_with_catalog(
            &settings,
            auth,
            config_text,
            profile,
        )
        .map_err(|error| format!("write Codex live config failed: {error}"))
    }

    fn write_codex_live_verbatim(&self, config: &Value) -> Result<(), String> {
        let auth = config.get("auth");
        let config_text = config.get("config").and_then(Value::as_str);

        // A saved live snapshot may carry an inline model catalog, so prepare
        // the config once for every restore branch before deciding whether
        // auth.json also needs to be written.
        let prepared_config = config_text
            .map(|config_text| {
                crate::codex_config::prepare_codex_live_config_text_with_optional_catalog(
                    config,
                    config_text,
                    crate::codex_config::CodexCatalogToolProfile::ProxyChat,
                )
            })
            .transpose()
            .map_err(|error| format!("write Codex live config failed: {error}"))?;

        match (auth, prepared_config.as_deref()) {
            (Some(auth), Some(config_text)) => {
                if auth.as_object().is_some_and(|object| object.is_empty()) {
                    // An empty provider snapshot is not a request to sign out:
                    // preserve any native login created while takeover was
                    // active and restore only config.toml.
                    write_text_file(&get_codex_config_path(), config_text)
                        .map_err(|error| format!("write Codex config.toml failed: {error}"))
                } else {
                    crate::codex_config::write_codex_live_atomic(auth, Some(config_text))
                        .map_err(|error| format!("write Codex live config failed: {error}"))
                }
            }
            (Some(auth), None) => write_json_file(&get_codex_auth_path(), auth)
                .map_err(|error| format!("write Codex auth.json failed: {error}")),
            (None, Some(config_text)) => write_text_file(&get_codex_config_path(), config_text)
                .map_err(|error| format!("write Codex config.toml failed: {error}")),
            (None, None) => Ok(()),
        }
    }

    fn build_live_snapshot_from_provider(
        &self,
        app_type: &AppType,
        provider: &Provider,
    ) -> Result<Value, String> {
        if matches!(app_type, AppType::Claude | AppType::Gemini | AppType::Agy) {
            return Ok(provider.settings_config.clone());
        }
        let common_config_snippet =
            self.db
                .get_config_snippet(app_type.as_str())
                .map_err(|error| {
                    format!(
                        "load common config snippet for {} failed: {error}",
                        app_type.as_str()
                    )
                })?;
        let apply_common_config =
            crate::services::provider::ProviderService::provider_uses_common_config_for_app(
                app_type,
                provider,
                common_config_snippet.as_deref(),
            );

        crate::services::provider::ProviderService::build_live_backup_snapshot(
            app_type,
            provider,
            common_config_snippet.as_deref(),
            apply_common_config,
        )
        .map_err(|error| {
            format!(
                "build {} live snapshot from provider failed: {error}",
                app_type.as_str()
            )
        })
    }

    fn persist_runtime_session(&self, info: &ProxyServerInfo) -> Result<(), String> {
        let session = PersistedProxyRuntimeSession {
            pid: std::process::id(),
            address: info.address.clone(),
            port: info.port,
            started_at: info.started_at.clone(),
            kind: PersistedProxyRuntimeSessionKind::from_env(),
            session_token: std::env::var(PROXY_RUNTIME_SESSION_TOKEN_ENV_KEY)
                .ok()
                .filter(|value| !value.trim().is_empty()),
            app_type: None,
        };
        let serialized = serde_json::to_string(&session)
            .map_err(|error| format!("serialize proxy runtime session failed: {error}"))?;
        self.db
            .set_setting(PROXY_RUNTIME_SESSION_KEY, &serialized)
            .map_err(|error| format!("persist proxy runtime session failed: {error}"))
    }

    fn defer_runtime_session_publish() -> bool {
        PersistedProxyRuntimeSessionKind::from_env().is_managed_external()
    }

    fn clear_persisted_runtime_session(&self) -> Result<(), String> {
        self.db
            .delete_setting(PROXY_RUNTIME_SESSION_KEY)
            .map_err(|error| format!("clear proxy runtime session failed: {error}"))
    }

    fn load_raw_persisted_runtime_session(&self) -> Option<String> {
        let raw = self
            .db
            .get_setting(PROXY_RUNTIME_SESSION_KEY)
            .ok()
            .flatten()?;
        let raw = raw.trim();
        if raw.is_empty() {
            None
        } else {
            Some(raw.to_string())
        }
    }

    fn load_persisted_runtime_sessions_map(
        &self,
    ) -> Option<HashMap<String, PersistedProxyRuntimeSession>> {
        let raw = self.load_raw_persisted_runtime_session()?;
        if let Ok(sessions) = serde_json::from_str::<PersistedProxyRuntimeSessions>(&raw) {
            return Some(sessions.workers);
        }
        None
    }

    fn load_legacy_persisted_runtime_session(&self) -> Option<PersistedProxyRuntimeSession> {
        let raw = self.load_raw_persisted_runtime_session()?;
        if serde_json::from_str::<PersistedProxyRuntimeSessions>(&raw).is_ok() {
            return None;
        }
        serde_json::from_str::<PersistedProxyRuntimeSession>(&raw).ok()
    }

    fn persist_persisted_runtime_sessions_map(
        &self,
        sessions: HashMap<String, PersistedProxyRuntimeSession>,
    ) -> Result<(), String> {
        if sessions.is_empty() {
            return self.clear_persisted_runtime_session();
        }

        let serialized =
            serde_json::to_string(&PersistedProxyRuntimeSessions { workers: sessions })
                .map_err(|error| format!("serialize proxy runtime sessions failed: {error}"))?;
        self.db
            .set_setting(PROXY_RUNTIME_SESSION_KEY, &serialized)
            .map_err(|error| format!("persist proxy runtime sessions failed: {error}"))
    }

    fn clear_persisted_runtime_session_for_app(&self, app_type: &AppType) -> Result<(), String> {
        let Some(mut sessions) = self.load_persisted_runtime_sessions_map() else {
            return self.clear_persisted_runtime_session();
        };
        sessions.remove(app_type.as_str());
        self.persist_persisted_runtime_sessions_map(sessions)
    }

    fn clear_persisted_runtime_sessions_for_app_keys(
        &self,
        app_keys: &[Option<String>],
    ) -> Result<(), String> {
        if app_keys.iter().any(Option::is_none) {
            return self.clear_persisted_runtime_session();
        }
        let Some(mut sessions) = self.load_persisted_runtime_sessions_map() else {
            return self.clear_persisted_runtime_session();
        };
        for app_key in app_keys.iter().filter_map(Option::as_deref) {
            sessions.remove(app_key);
        }
        self.persist_persisted_runtime_sessions_map(sessions)
    }

    fn load_persisted_runtime_sessions(&self) -> Vec<PersistedProxyRuntimeSession> {
        self.load_persisted_runtime_sessions_with_cleanup(true)
    }

    fn load_persisted_runtime_sessions_with_cleanup(
        &self,
        cleanup_invalid_session: bool,
    ) -> Vec<PersistedProxyRuntimeSession> {
        let Some(raw) = self.load_raw_persisted_runtime_session() else {
            return Vec::new();
        };

        if let Ok(sessions) = serde_json::from_str::<PersistedProxyRuntimeSessions>(&raw) {
            return sessions
                .workers
                .into_iter()
                .map(|(app_type, mut session)| {
                    if session.app_type.is_none() {
                        session.app_type = Some(app_type);
                    }
                    session
                })
                .collect();
        }

        match serde_json::from_str::<PersistedProxyRuntimeSession>(&raw) {
            Ok(session) => vec![session],
            Err(_) => {
                if cleanup_invalid_session {
                    let _ = self.clear_persisted_runtime_session();
                }
                Vec::new()
            }
        }
    }

    fn load_persisted_runtime_session(&self) -> Option<PersistedProxyRuntimeSession> {
        self.load_persisted_runtime_sessions().into_iter().next()
    }

    fn load_persisted_runtime_session_for_app(
        &self,
        app_type: &AppType,
    ) -> Option<PersistedProxyRuntimeSession> {
        let app_key = app_type.as_str();
        if let Some(mut sessions) = self.load_persisted_runtime_sessions_map() {
            return sessions.remove(app_key).map(|mut session| {
                if session.app_type.is_none() {
                    session.app_type = Some(app_key.to_string());
                }
                session
            });
        }

        self.load_persisted_runtime_session()
    }

    #[cfg(unix)]
    pub(crate) fn notify_foreground_outbound_proxy_reload(&self) -> Result<(), String> {
        let mut failed_pids = Vec::new();
        for session in self.load_persisted_runtime_sessions_with_cleanup(false) {
            if session.kind.is_managed_external()
                || session.pid == std::process::id()
                || !Self::is_process_alive(session.pid)
            {
                continue;
            }
            if crate::daemon::supervisor::send_sigwinch(Some(session.pid)).is_err() {
                failed_pids.push(session.pid);
            }
        }
        if failed_pids.is_empty() {
            Ok(())
        } else {
            Err(format!(
                "foreground proxy reload failed for pid(s): {}",
                failed_pids
                    .into_iter()
                    .map(|pid| pid.to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            ))
        }
    }

    pub(crate) async fn load_live_managed_runtime_sessions_for_recovery(
        &self,
    ) -> Vec<LiveManagedRuntimeSession> {
        let mut live_sessions = Vec::new();
        for session in self.load_persisted_runtime_sessions() {
            if !session.kind.is_managed_external() || !Self::is_process_alive(session.pid) {
                continue;
            }
            let app_type = session
                .app_type
                .as_deref()
                .and_then(|app| Self::takeover_app_from_str(app).ok());
            let Some(app_type) = app_type else {
                continue;
            };
            let session_token = session
                .session_token
                .clone()
                .filter(|token| !token.trim().is_empty());
            let Some(session_token) = session_token else {
                continue;
            };
            if !matches!(
                Self::probe_external_proxy_status(&session).await,
                ExternalProxyStatusProbe::Matched(_)
            ) {
                continue;
            }
            live_sessions.push(LiveManagedRuntimeSession {
                app_type,
                pid: session.pid,
                address: session.address,
                port: session.port,
                started_at: session.started_at,
                session_token,
            });
        }
        live_sessions
    }

    fn is_process_alive(pid: u32) -> bool {
        if pid == 0 {
            return false;
        }

        #[cfg(unix)]
        {
            let rc = unsafe { libc::kill(pid as i32, 0) };
            rc == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
        }

        #[cfg(not(unix))]
        {
            pid == std::process::id()
        }
    }

    fn should_preserve_takeover_for_active_managed_session(
        &self,
        session: &PersistedProxyRuntimeSession,
    ) -> bool {
        session.kind.is_managed_external()
            && Self::is_process_alive(session.pid)
            && Self::has_managed_external_ownership_signal(session)
    }

    fn has_managed_external_ownership_signal(session: &PersistedProxyRuntimeSession) -> bool {
        session.session_token.is_some() && Self::is_detached_session_leader(session.pid)
    }

    #[cfg(unix)]
    fn is_detached_session_leader(pid: u32) -> bool {
        if pid == 0 {
            return false;
        }

        let sid = unsafe { libc::getsid(pid as i32) };
        let pgid = unsafe { libc::getpgid(pid as i32) };
        sid == pid as i32 && pgid == pid as i32
    }

    #[cfg(not(unix))]
    fn is_detached_session_leader(_pid: u32) -> bool {
        false
    }

    #[cfg(test)]
    async fn managed_session_ready_info(
        &self,
        child_pid: u32,
        session_token: &str,
    ) -> Option<ProxyServerInfo> {
        let session = self
            .load_persisted_runtime_session()
            .filter(|session| session.pid == child_pid)
            .filter(|session| session.kind.is_managed_external())
            .filter(|session| session.session_token.as_deref() == Some(session_token))?;

        match Self::probe_external_proxy_status(&session).await {
            ExternalProxyStatusProbe::Matched(status) => Some(ProxyServerInfo {
                address: status.address,
                port: status.port,
                started_at: session.started_at,
            }),
            ExternalProxyStatusProbe::Unreachable => Some(ProxyServerInfo {
                address: session.address,
                port: session.port,
                started_at: session.started_at,
            }),
            ExternalProxyStatusProbe::Mismatched => None,
        }
    }

    async fn probe_external_proxy_status(
        session: &PersistedProxyRuntimeSession,
    ) -> ExternalProxyStatusProbe {
        let Some(expected_session_token) = session.session_token.as_deref() else {
            return ExternalProxyStatusProbe::Unreachable;
        };
        let client = reqwest::Client::builder()
            .timeout(Duration::from_millis(500))
            .build();
        let Ok(client) = client else {
            return ExternalProxyStatusProbe::Unreachable;
        };

        let response = client
            .get(Self::build_session_status_url(session))
            .send()
            .await;
        let Ok(response) = response else {
            return ExternalProxyStatusProbe::Unreachable;
        };
        if !response.status().is_success() {
            return ExternalProxyStatusProbe::Unreachable;
        }

        let mut status = match response.json::<ProxyStatus>().await {
            Ok(status) => status,
            Err(_) => return ExternalProxyStatusProbe::Unreachable,
        };
        if status.managed_session_token.as_deref() != Some(expected_session_token) {
            return ExternalProxyStatusProbe::Mismatched;
        }
        status.running = true;
        if status.address.trim().is_empty() {
            status.address = session.address.clone();
        }
        if status.port == 0 {
            status.port = session.port;
        }
        ExternalProxyStatusProbe::Matched(Box::new(status))
    }

    fn build_session_status_url(session: &PersistedProxyRuntimeSession) -> String {
        let connect_host = match session.address.as_str() {
            "0.0.0.0" => "127.0.0.1".to_string(),
            "::" => "::1".to_string(),
            value => value.to_string(),
        };
        let connect_host = if connect_host.contains(':') && !connect_host.starts_with('[') {
            format!("[{connect_host}]")
        } else {
            connect_host
        };

        format!("http://{}:{}/status", connect_host, session.port)
    }

    async fn terminate_external_process(pid: u32) -> Result<(), String> {
        if pid == 0 || pid == std::process::id() || !Self::is_process_alive(pid) {
            return Ok(());
        }

        #[cfg(unix)]
        {
            let rc = unsafe { libc::kill(pid as i32, libc::SIGTERM) };
            if rc != 0 {
                let error = std::io::Error::last_os_error();
                if error.raw_os_error() != Some(libc::ESRCH) {
                    return Err(format!("stop managed proxy session failed: {error}"));
                }
            }

            let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
            while tokio::time::Instant::now() < deadline {
                if !Self::is_process_alive(pid) {
                    return Ok(());
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }

            let rc = unsafe { libc::kill(pid as i32, libc::SIGKILL) };
            if rc != 0 {
                let error = std::io::Error::last_os_error();
                if error.raw_os_error() != Some(libc::ESRCH) {
                    return Err(format!("force stop managed proxy session failed: {error}"));
                }
            }

            let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
            while tokio::time::Instant::now() < deadline {
                if !Self::is_process_alive(pid) {
                    return Ok(());
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }

            Err(format!(
                "managed proxy session did not exit after termination signal: pid {}",
                pid
            ))
        }

        #[cfg(not(unix))]
        {
            let _ = pid;
            Err("managed proxy session stop is only supported on unix in this build".to_string())
        }
    }

    #[allow(dead_code)]
    fn spawn_managed_child_reaper(mut child: std::process::Child) {
        tokio::task::spawn_blocking(move || {
            let _ = child.wait();
        });
    }

    fn ensure_managed_sessions_supported() -> Result<(), String> {
        #[cfg(unix)]
        {
            Ok(())
        }

        #[cfg(not(unix))]
        {
            Err("managed proxy sessions are unsupported on non-unix platforms".to_string())
        }
    }

    fn resolve_managed_proxy_executable() -> Result<std::path::PathBuf, String> {
        if let Some(path) = std::env::var_os("CARGO_BIN_EXE_cc-switch") {
            return Ok(path.into());
        }

        let current_exe = std::env::current_exe()
            .map_err(|error| format!("resolve managed proxy executable failed: {error}"))?;

        if current_exe
            .file_stem()
            .and_then(|value| value.to_str())
            .is_some_and(|value| value.starts_with("cc-switch"))
        {
            return Ok(current_exe);
        }

        if let Some(debug_dir) = current_exe.parent().and_then(|parent| parent.parent()) {
            let candidate = debug_dir.join(format!("cc-switch{}", std::env::consts::EXE_SUFFIX));
            if candidate.exists() {
                return Ok(candidate);
            }
        }

        Ok(current_exe)
    }

    async fn sync_persisted_global_proxy_enabled(&self, enabled: bool) -> Result<(), String> {
        let mut config = self
            .db
            .get_global_proxy_config()
            .await
            .map_err(|error| format!("load global proxy config failed: {error}"))?;
        if config.proxy_enabled == enabled {
            if !enabled {
                self.db
                    .clear_auto_failover_for_supported_apps()
                    .await
                    .map_err(|error| {
                        format!("clear auto failover after proxy stop failed: {error}")
                    })?;
            }
            return Ok(());
        }

        if !enabled {
            self.db
                .clear_auto_failover_for_supported_apps()
                .await
                .map_err(|error| format!("clear auto failover after proxy stop failed: {error}"))?;
        }

        config.proxy_enabled = enabled;
        self.db
            .update_global_proxy_config(config)
            .await
            .map_err(|error| format!("update global proxy switch failed: {error}"))?;

        Ok(())
    }

    fn read_gemini_live(&self) -> Result<Value, String> {
        let env_path = get_gemini_env_path();
        if !env_path.exists() {
            return Err("Gemini .env does not exist".to_string());
        }

        let env = read_gemini_env().map_err(|error| format!("read Gemini .env failed: {error}"))?;
        let mut live = env_to_json(&env);
        let path = crate::gemini_config::get_gemini_settings_path();
        if path.exists() {
            live["config"] = read_json_file::<Value>(&path).map_err(|err| err.to_string())?;
        }
        Ok(live)
    }

    fn write_gemini_live(&self, config: &Value) -> Result<(), String> {
        let is_proxy = config
            .pointer("/env/GEMINI_API_KEY")
            .and_then(Value::as_str)
            == Some(PROXY_TOKEN_PLACEHOLDER);
        let current = self.current_provider_for_app(&AppType::Gemini)?;
        if !is_proxy && current.is_none() {
            return crate::services::provider::ProviderService::clear_key_fields(
                &self.db,
                &AppType::Gemini,
            )
            .map_err(|error| format!("clear Gemini config failed: {error}"));
        }
        let official = !is_proxy
            && current
                .as_ref()
                .is_some_and(crate::services::provider::ProviderService::is_official_gemini);
        crate::services::provider::ProviderService::write_key_fields(
            &self.db,
            &AppType::Gemini,
            config,
            None,
            official,
        )
        .map_err(|error| format!("write Gemini config failed: {error}"))
    }

    fn read_agy_live(&self) -> Result<Value, String> {
        let path = crate::agy_config::gateway_config_path();
        if !path.exists() {
            return Err("Antigravity config.json does not exist".to_string());
        }
        read_json_file(&path).map_err(|err| format!("read Antigravity config.json failed: {err}"))
    }

    fn agy_live_token(live: &Value) -> Option<String> {
        let gw = live.get("gateway")?.as_object()?;
        gw.get("apiKey")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|token| !token.is_empty() && *token != PROXY_TOKEN_PLACEHOLDER)
            .map(str::to_string)
            .or_else(|| {
                gw.get("customHeaders")
                    .and_then(Value::as_object)
                    .and_then(|headers| {
                        headers.iter().find_map(|(k, v)| {
                            k.eq_ignore_ascii_case(crate::live::project::agy::GOOG_API_KEY_HEADER)
                                .then(|| {
                                    v.as_str()
                                        .map(str::trim)
                                        .filter(|t| !t.is_empty() && *t != PROXY_TOKEN_PLACEHOLDER)
                                })
                                .flatten()
                                .map(str::to_string)
                        })
                    })
            })
    }

    fn agy_live_has_gateway_auth(live: &Value) -> bool {
        live.pointer("/gateway/enabled").and_then(Value::as_bool) == Some(true)
            && Self::agy_live_token(live).is_some()
    }

    fn write_agy_live(&self, config: &Value) -> Result<(), String> {
        let path = crate::agy_config::gateway_config_path();
        if Self::is_agy_live_taken_over(config) {
            return write_json_file(&path, config)
                .map_err(|error| format!("write Antigravity config.json failed: {error}"));
        }
        let looks_like_provider_settings = config.get("env").is_some()
            || (config.pointer("/gateway/wireProtocol").is_some()
                && config.pointer("/gateway/enabled").is_none());
        if looks_like_provider_settings {
            let current = self.current_provider_for_app(&AppType::Agy)?;
            if current.is_none() {
                return crate::services::provider::ProviderService::clear_key_fields(
                    &self.db,
                    &AppType::Agy,
                )
                .map_err(|error| format!("clear Antigravity config failed: {error}"));
            }
            let official = current
                .as_ref()
                .is_some_and(crate::services::provider::agy::is_official_agy);
            return crate::services::provider::ProviderService::write_key_fields(
                &self.db,
                &AppType::Agy,
                config,
                None,
                official,
            )
            .map_err(|error| format!("write Antigravity config failed: {error}"));
        }
        if config.as_object().is_some_and(|map| map.is_empty()) {
            return crate::services::provider::ProviderService::clear_key_fields(
                &self.db,
                &AppType::Agy,
            )
            .map_err(|error| format!("clear Antigravity config failed: {error}"));
        }
        write_json_file(&path, config)
            .map_err(|error| format!("write Antigravity config.json failed: {error}"))
    }

    fn takeover_app_from_str(app_type: &str) -> Result<AppType, String> {
        match app_type {
            "claude" => Ok(AppType::Claude),
            "codex" => Ok(AppType::Codex),
            "gemini" => Ok(AppType::Gemini),
            "agy" => Ok(AppType::Agy),
            _ => Err(format!("proxy takeover not supported for app: {app_type}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::ProviderMeta;
    use crate::proxy::circuit_breaker::CircuitBreakerConfig;
    use crate::test_support::{
        cleanup_test_processes_under, lock_test_home_and_settings, restore_env,
        set_test_home_override,
    };
    use serial_test::serial;
    use std::ffi::OsString;
    #[cfg(unix)]
    use std::os::unix::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, Ordering};
    use tempfile::TempDir;

    fn seed_proxy_flags_raw(
        db: &Database,
        app_type: &str,
        enabled: bool,
        auto_failover_enabled: bool,
    ) {
        let conn = db.conn.lock().expect("lock db");
        conn.execute(
            "UPDATE proxy_config
             SET enabled = ?2, auto_failover_enabled = ?3
             WHERE app_type = ?1",
            rusqlite::params![
                app_type,
                if enabled { 1 } else { 0 },
                if auto_failover_enabled { 1 } else { 0 },
            ],
        )
        .expect("seed raw proxy flags");
    }

    fn save_queue_provider(db: &Database, app_type: &str, id: &str) {
        let provider = Provider::with_id(
            id.to_string(),
            id.to_string(),
            json!({"env": {"BASE_URL": "https://example.com"}}),
            None,
        );
        db.save_provider(app_type, &provider)
            .expect("save failover provider");
        db.add_to_failover_queue(app_type, &provider.id)
            .expect("queue failover provider");
    }

    fn env_object(config: &Value) -> &Map<String, Value> {
        config
            .get("env")
            .and_then(Value::as_object)
            .expect("env should exist")
    }

    fn assert_env_str(env: &Map<String, Value>, key: &str, expected: Option<&str>) {
        assert_eq!(env.get(key).and_then(Value::as_str), expected, "{key}");
    }

    #[test]
    fn copilot_claude_takeover_defaults_to_auth_token_and_honors_explicit_api_key() {
        let mut provider = Provider::with_id(
            "copilot".to_string(),
            "GitHub Copilot".to_string(),
            json!({
                "env": {
                    "ANTHROPIC_BASE_URL": "https://api.githubcopilot.com",
                    "ANTHROPIC_MODEL": "claude-haiku-4.5"
                }
            }),
            None,
        );
        provider.meta = Some(ProviderMeta {
            provider_type: Some("github_copilot".to_string()),
            ..Default::default()
        });

        let mut live_config = json!({
            "env": {
                "ANTHROPIC_BASE_URL": "https://stale.example.com",
                "ANTHROPIC_AUTH_TOKEN": "stale-token",
                "OPENROUTER_API_KEY": "stale-openrouter-key",
                "OPENAI_API_KEY": "stale-openai-key"
            }
        });
        ProxyService::apply_claude_takeover_fields_for_provider(
            &mut live_config,
            "http://127.0.0.1:15721",
            &provider,
        );

        let env = env_object(&live_config);
        assert_env_str(env, "ANTHROPIC_API_KEY", None);
        assert_env_str(env, "ANTHROPIC_AUTH_TOKEN", Some(PROXY_TOKEN_PLACEHOLDER));
        assert_env_str(env, "OPENROUTER_API_KEY", Some("stale-openrouter-key"));
        assert_env_str(env, "OPENAI_API_KEY", Some("stale-openai-key"));

        provider.meta.as_mut().unwrap().api_key_field = Some("ANTHROPIC_API_KEY".into());
        ProxyService::apply_claude_takeover_fields_for_provider(
            &mut live_config,
            "http://127.0.0.1:15721",
            &provider,
        );
        let env = env_object(&live_config);
        assert_env_str(env, "ANTHROPIC_API_KEY", Some(PROXY_TOKEN_PLACEHOLDER));
        assert_env_str(env, "ANTHROPIC_AUTH_TOKEN", None);
    }

    #[test]
    fn codex_endpoint_claude_takeover_uses_only_auth_token_placeholder() {
        let provider = Provider::with_id(
            "codex-endpoint".to_string(),
            "Codex".to_string(),
            json!({
                "env": {
                    "ANTHROPIC_BASE_URL": "https://chatgpt.com/backend-api/codex"
                }
            }),
            None,
        );
        let mut live_config = json!({
            "env": {
                "ANTHROPIC_AUTH_TOKEN": "stale-token",
                "ANTHROPIC_API_KEY": "stale-key"
            }
        });

        ProxyService::apply_claude_takeover_fields_for_provider(
            &mut live_config,
            "http://127.0.0.1:15721",
            &provider,
        );

        let env = env_object(&live_config);
        assert_env_str(env, "ANTHROPIC_AUTH_TOKEN", Some(PROXY_TOKEN_PLACEHOLDER));
        assert_env_str(env, "ANTHROPIC_API_KEY", None);
    }

    #[test]
    fn codex_oauth_claude_takeover_sources_models_and_uses_auth_token() {
        let mut provider = Provider::with_id(
            "codex".to_string(),
            "Codex OAuth".to_string(),
            json!({
                "env": {
                    "ANTHROPIC_BASE_URL": "https://chatgpt.com/backend-api/codex",
                    "ANTHROPIC_MODEL": "gpt-5.4",
                    "ANTHROPIC_DEFAULT_HAIKU_MODEL": "gpt-5.4-mini",
                    "ANTHROPIC_DEFAULT_SONNET_MODEL": "gpt-5.4-pro[1M]",
                    "ANTHROPIC_DEFAULT_OPUS_MODEL": "gpt-5.4-ultra [1m]",
                    "ANTHROPIC_DEFAULT_OPUS_MODEL_NAME": "GPT 5.4 Ultra",
                    "ANTHROPIC_DEFAULT_FABLE_MODEL": "gpt-5.4-fable[1M]",
                    "ANTHROPIC_DEFAULT_FABLE_MODEL_NAME": "GPT 5.4 Fable",
                    "CLAUDE_CODE_SUBAGENT_MODEL": "gpt-5.4-mini[1M]"
                }
            }),
            None,
        );
        provider.meta = Some(ProviderMeta {
            provider_type: Some("codex_oauth".to_string()),
            ..Default::default()
        });

        let mut live_config = json!({
            "env": {
                "ANTHROPIC_BASE_URL": "https://stale.example.com",
                "ANTHROPIC_AUTH_TOKEN": "stale-token",
                "ANTHROPIC_MODEL": "stale-model",
                "ANTHROPIC_DEFAULT_HAIKU_MODEL": "stale-haiku",
                "ANTHROPIC_DEFAULT_HAIKU_MODEL_NAME": "Stale Haiku",
                "ANTHROPIC_DEFAULT_SONNET_MODEL": "stale-sonnet",
                "ANTHROPIC_DEFAULT_SONNET_MODEL_NAME": "Stale Sonnet",
                "ANTHROPIC_DEFAULT_OPUS_MODEL": "stale-opus",
                "ANTHROPIC_DEFAULT_OPUS_MODEL_NAME": "Stale Opus",
                "ANTHROPIC_DEFAULT_FABLE_MODEL": "stale-fable",
                "ANTHROPIC_DEFAULT_FABLE_MODEL_NAME": "Stale Fable",
                "CLAUDE_CODE_SUBAGENT_MODEL": "stale-subagent"
            }
        });
        ProxyService::apply_claude_takeover_fields_for_provider(
            &mut live_config,
            "http://127.0.0.1:15721",
            &provider,
        );

        let env = env_object(&live_config);
        assert_env_str(env, "ANTHROPIC_MODEL", None);
        assert_env_str(
            env,
            "ANTHROPIC_DEFAULT_HAIKU_MODEL",
            Some("claude-haiku-4-5"),
        );
        assert_env_str(
            env,
            "ANTHROPIC_DEFAULT_HAIKU_MODEL_NAME",
            Some("gpt-5.4-mini"),
        );
        assert_env_str(
            env,
            "ANTHROPIC_DEFAULT_SONNET_MODEL",
            Some("claude-sonnet-5[1M]"),
        );
        assert_env_str(
            env,
            "ANTHROPIC_DEFAULT_SONNET_MODEL_NAME",
            Some("gpt-5.4-pro"),
        );
        assert_env_str(
            env,
            "ANTHROPIC_DEFAULT_OPUS_MODEL",
            Some("claude-opus-5[1M]"),
        );
        assert_env_str(
            env,
            "ANTHROPIC_DEFAULT_OPUS_MODEL_NAME",
            Some("GPT 5.4 Ultra"),
        );
        assert_env_str(
            env,
            "ANTHROPIC_DEFAULT_FABLE_MODEL",
            Some("claude-fable-5[1M]"),
        );
        assert_env_str(
            env,
            "ANTHROPIC_DEFAULT_FABLE_MODEL_NAME",
            Some("GPT 5.4 Fable"),
        );
        assert_env_str(env, "CLAUDE_CODE_SUBAGENT_MODEL", Some("gpt-5.4-mini[1M]"));
        assert_env_str(env, "ANTHROPIC_API_KEY", None);
        assert_env_str(env, "ANTHROPIC_AUTH_TOKEN", Some(PROXY_TOKEN_PLACEHOLDER));
    }

    #[test]
    fn managed_account_claude_takeover_removes_stale_fable_and_subagent_models() {
        let mut provider = Provider::with_id(
            "codex".to_string(),
            "Codex OAuth".to_string(),
            json!({
                "env": {
                    "ANTHROPIC_BASE_URL": "https://chatgpt.com/backend-api/codex",
                    "ANTHROPIC_DEFAULT_SONNET_MODEL": "gpt-5.4"
                }
            }),
            None,
        );
        provider.meta = Some(ProviderMeta {
            provider_type: Some("codex_oauth".to_string()),
            ..Default::default()
        });
        let mut live_config = json!({
            "env": {
                "ANTHROPIC_DEFAULT_FABLE_MODEL": "stale-fable",
                "ANTHROPIC_DEFAULT_FABLE_MODEL_NAME": "Stale Fable",
                "CLAUDE_CODE_SUBAGENT_MODEL": "stale-subagent"
            }
        });

        ProxyService::apply_claude_takeover_fields_for_provider(
            &mut live_config,
            "http://127.0.0.1:15721",
            &provider,
        );

        let env = env_object(&live_config);
        assert_env_str(env, "ANTHROPIC_DEFAULT_FABLE_MODEL", None);
        assert_env_str(env, "ANTHROPIC_DEFAULT_FABLE_MODEL_NAME", None);
        assert_env_str(env, "CLAUDE_CODE_SUBAGENT_MODEL", None);
    }

    #[test]
    fn normal_claude_takeover_sources_models_from_effective_provider() {
        let provider = Provider::with_id(
            "regular".to_string(),
            "Regular".to_string(),
            json!({
                "env": {
                    "ANTHROPIC_BASE_URL": "https://api.example.com",
                    "ANTHROPIC_DEFAULT_SONNET_MODEL": "provider-sonnet[1M]",
                    "ANTHROPIC_DEFAULT_FABLE_MODEL": "provider-fable",
                    "CLAUDE_CODE_SUBAGENT_MODEL": "provider-subagent"
                }
            }),
            None,
        );
        let mut live_config = json!({
            "env": {
                "ANTHROPIC_AUTH_TOKEN": "token",
                "ANTHROPIC_DEFAULT_SONNET_MODEL": "stale-sonnet",
                "ANTHROPIC_DEFAULT_FABLE_MODEL": "stale-fable",
                "CLAUDE_CODE_SUBAGENT_MODEL": "stale-subagent"
            }
        });

        ProxyService::apply_claude_takeover_fields_for_provider(
            &mut live_config,
            "http://127.0.0.1:15721",
            &provider,
        );

        let env = env_object(&live_config);
        assert_env_str(
            env,
            "ANTHROPIC_DEFAULT_SONNET_MODEL",
            Some("claude-sonnet-5[1M]"),
        );
        assert_env_str(
            env,
            "ANTHROPIC_DEFAULT_SONNET_MODEL_NAME",
            Some("provider-sonnet"),
        );
        assert_env_str(env, "ANTHROPIC_DEFAULT_FABLE_MODEL", Some("claude-fable-5"));
        assert_env_str(
            env,
            "ANTHROPIC_DEFAULT_FABLE_MODEL_NAME",
            Some("provider-fable"),
        );
        assert_env_str(env, "CLAUDE_CODE_SUBAGENT_MODEL", Some("provider-subagent"));
    }

    #[test]
    fn normal_claude_takeover_keeps_api_key_rows_off_the_local_hop() {
        // #8104：OpenCode Go 这类预设把凭据存在 `ANTHROPIC_API_KEY`（上游跳要
        // x-api-key），路由模式的本地占位符只能写 `ANTHROPIC_AUTH_TOKEN`；
        // 残留的 `ANTHROPIC_API_KEY` 一并清掉，否则 Claude Code 弹自定义 key
        // 确认框，默认拒绝后就是未登录会话。
        let provider = Provider::with_id(
            "opencode-go".to_string(),
            "OpenCode Go".to_string(),
            json!({
                "env": {
                    "ANTHROPIC_BASE_URL": "https://opencode.ai/zen/go",
                    "ANTHROPIC_API_KEY": "sk-go"
                }
            }),
            None,
        );
        let mut live_config = json!({
            "env": {
                "ANTHROPIC_BASE_URL": "https://stale.example.com",
                "ANTHROPIC_API_KEY": "stale-key"
            }
        });
        ProxyService::apply_claude_takeover_fields_for_provider(
            &mut live_config,
            "http://127.0.0.1:15721",
            &provider,
        );

        let env = live_config
            .get("env")
            .and_then(|value| value.as_object())
            .expect("env should exist");
        assert_env_str(env, "ANTHROPIC_AUTH_TOKEN", Some(PROXY_TOKEN_PLACEHOLDER));
        assert_env_str(env, "ANTHROPIC_API_KEY", None);
    }

    #[test]
    fn normal_claude_takeover_without_token_keeps_auth_token_fallback() {
        let mut live_config = json!({
            "env": {
                "ANTHROPIC_BASE_URL": "https://api.example.com",
                "ANTHROPIC_MODEL": "claude-haiku-4.5"
            }
        });

        ProxyService::apply_claude_takeover_fields(&mut live_config, "http://127.0.0.1:15721");

        let env = env_object(&live_config);
        assert_env_str(env, "ANTHROPIC_AUTH_TOKEN", Some(PROXY_TOKEN_PLACEHOLDER));
        assert_env_str(env, "ANTHROPIC_API_KEY", None);
    }

    #[test]
    fn codex_takeover_legacy_rebuild_accepts_real_login_backups_only() {
        assert!(ProxyService::codex_backup_has_restorable_login(&json!({
            "auth": {
                "auth_mode": "chatgpt",
                "tokens": { "access_token": "oauth-access" }
            }
        })));
        assert!(ProxyService::codex_backup_has_restorable_login(&json!({
            "auth": {
                "OPENAI_API_KEY": "sk-official"
            }
        })));
        assert!(!ProxyService::codex_backup_has_restorable_login(&json!({
            "auth": {
                "OPENAI_API_KEY": PROXY_TOKEN_PLACEHOLDER
            }
        })));
        assert!(!ProxyService::codex_backup_has_restorable_login(&json!({
            "auth": {
                "auth_mode": "chatgpt"
            }
        })));
        assert!(!ProxyService::codex_backup_has_restorable_login(&json!({
            "auth": {
                "auth_mode": "chatgpt",
                "tokens": { "access_token": "oauth-access" }
            },
            "config": r#"model_provider = "custom"

[model_providers.custom]
base_url = "http://127.0.0.1:15721/v1"
experimental_bearer_token = "PROXY_MANAGED"
"#
        })));
    }

    #[cfg(unix)]
    #[test]
    fn daemon_status_snapshot_maps_workers_to_proxy_status() {
        let status = ProxyService::proxy_status_from_daemon_response_for_app(
            crate::daemon::ipc::protocol::Response::Status {
                running: false,
                address: String::new(),
                port: 0,
                worker_pid: None,
                takeovers: crate::daemon::ipc::protocol::TakeoverFlags::default(),
                restart_count: 0,
                last_restart_at: None,
                workers: vec![
                    crate::daemon::ipc::protocol::WorkerState {
                        app_type: "claude".to_string(),
                        running: true,
                        address: "127.0.0.1".to_string(),
                        port: 15722,
                        pid: Some(4242),
                        started_at: Some("2026-03-10T00:00:00Z".to_string()),
                        runtime_status: None,
                    },
                    crate::daemon::ipc::protocol::WorkerState {
                        app_type: "codex".to_string(),
                        running: false,
                        address: "127.0.0.1".to_string(),
                        port: 15723,
                        pid: Some(4343),
                        started_at: Some("2026-03-10T00:00:00Z".to_string()),
                        runtime_status: None,
                    },
                ],
            },
            None,
        )
        .expect("status response should map");

        assert!(status.running);
        assert_eq!(status.address, "127.0.0.1");
        assert_eq!(status.port, 15722);
        assert_eq!(status.active_workers.len(), 1);
        assert_eq!(status.active_workers[0].app_type, "claude");
        assert_eq!(status.active_workers[0].pid, Some(4242));
        assert_eq!(
            status.active_workers[0].started_at.as_deref(),
            Some("2026-03-10T00:00:00Z")
        );
        assert!(
            status.uptime_seconds > 0,
            "daemon worker started_at should drive uptime"
        );
    }

    #[cfg(unix)]
    #[test]
    fn daemon_status_snapshot_maps_worker_runtime_totals_to_proxy_status() {
        use crate::daemon::ipc::protocol::{
            Response, TakeoverFlags, WorkerRuntimeStatus, WorkerState, WorkerTargetState,
        };

        let status = ProxyService::proxy_status_from_daemon_response_for_app(
            Response::Status {
                running: true,
                address: String::new(),
                port: 0,
                worker_pid: None,
                takeovers: TakeoverFlags::default(),
                restart_count: 0,
                last_restart_at: None,
                workers: vec![WorkerState {
                    app_type: "claude".to_string(),
                    running: true,
                    address: "127.0.0.1".to_string(),
                    port: 15721,
                    pid: Some(4242),
                    started_at: Some("2026-03-10T00:00:00Z".to_string()),
                    runtime_status: Some(WorkerRuntimeStatus {
                        active_connections: 1,
                        total_requests: 7,
                        estimated_input_tokens_total: 52_726_211,
                        estimated_output_tokens_total: 454_466,
                        success_requests: 6,
                        failed_requests: 1,
                        uptime_seconds: 91_381,
                        current_provider: Some("MiniMax My".to_string()),
                        current_provider_id: Some("minimax-my".to_string()),
                        last_request_at: Some("2026-06-01T02:58:44.732068565+00:00".to_string()),
                        last_error: None,
                        failover_count: 2,
                        active_targets: vec![WorkerTargetState {
                            app_type: "claude".to_string(),
                            provider_name: "MiniMax My".to_string(),
                            provider_id: "minimax-my".to_string(),
                        }],
                    }),
                }],
            },
            None,
        )
        .expect("status response should map");

        assert_eq!(status.total_requests, 7);
        assert_eq!(status.estimated_input_tokens_total, 52_726_211);
        assert_eq!(status.estimated_output_tokens_total, 454_466);
        assert_eq!(status.success_requests, 6);
        assert_eq!(status.failed_requests, 1);
        assert_eq!(status.uptime_seconds, 91_381);
        assert_eq!(status.current_provider.as_deref(), Some("MiniMax My"));
        assert_eq!(status.current_provider_id.as_deref(), Some("minimax-my"));
        assert_eq!(status.failover_count, 2);
        assert_eq!(status.active_targets.len(), 1);
        assert_eq!(status.active_targets[0].provider_id, "minimax-my");
        assert!((status.success_rate - 85.71429).abs() < 0.001);
    }

    #[cfg(unix)]
    #[test]
    fn daemon_status_snapshot_selects_worker_runtime_for_requested_app() {
        use crate::daemon::ipc::protocol::{
            Response, TakeoverFlags, WorkerRuntimeStatus, WorkerState, WorkerTargetState,
        };

        #[expect(
            clippy::too_many_arguments,
            reason = "test fixture builder mirrors worker status fields"
        )]
        fn worker(
            app_type: &str,
            port: u16,
            provider_name: &str,
            provider_id: &str,
            total_requests: u64,
            input_tokens: u64,
            output_tokens: u64,
            uptime_seconds: u64,
        ) -> WorkerState {
            WorkerState {
                app_type: app_type.to_string(),
                running: true,
                address: "127.0.0.1".to_string(),
                port,
                pid: Some(u32::from(port)),
                started_at: Some("2026-03-10T00:00:00Z".to_string()),
                runtime_status: Some(WorkerRuntimeStatus {
                    active_connections: 0,
                    total_requests,
                    estimated_input_tokens_total: input_tokens,
                    estimated_output_tokens_total: output_tokens,
                    success_requests: total_requests.saturating_sub(1),
                    failed_requests: 1,
                    uptime_seconds,
                    current_provider: Some(provider_name.to_string()),
                    current_provider_id: Some(provider_id.to_string()),
                    last_request_at: Some(format!("2026-06-01T00:00:{:02}Z", port % 60)),
                    last_error: Some(format!("{app_type} last error")),
                    failover_count: 1,
                    active_targets: vec![WorkerTargetState {
                        app_type: app_type.to_string(),
                        provider_name: provider_name.to_string(),
                        provider_id: provider_id.to_string(),
                    }],
                }),
            }
        }

        fn status_response() -> Response {
            Response::Status {
                running: true,
                address: String::new(),
                port: 0,
                worker_pid: None,
                takeovers: TakeoverFlags::default(),
                restart_count: 0,
                last_restart_at: None,
                workers: vec![
                    worker(
                        "claude",
                        15721,
                        "Claude Provider",
                        "claude-provider",
                        2,
                        100,
                        20,
                        12,
                    ),
                    worker(
                        "codex",
                        15722,
                        "Codex Provider",
                        "codex-provider",
                        9,
                        900,
                        300,
                        34,
                    ),
                ],
            }
        }

        let claude_status = ProxyService::proxy_status_from_daemon_response_for_app(
            status_response(),
            Some(&AppType::Claude),
        )
        .expect("claude app status should map");

        assert!(claude_status.running);
        assert_eq!(claude_status.address, "127.0.0.1");
        assert_eq!(claude_status.port, 15721);
        assert_eq!(claude_status.total_requests, 2);
        assert_eq!(claude_status.estimated_input_tokens_total, 100);
        assert_eq!(claude_status.estimated_output_tokens_total, 20);
        assert_eq!(claude_status.success_requests, 1);
        assert_eq!(claude_status.failed_requests, 1);
        assert_eq!(claude_status.uptime_seconds, 12);
        assert_eq!(
            claude_status.current_provider.as_deref(),
            Some("Claude Provider")
        );
        assert_eq!(
            claude_status.current_provider_id.as_deref(),
            Some("claude-provider")
        );
        assert_eq!(claude_status.active_workers.len(), 2);
        assert_eq!(claude_status.active_targets.len(), 1);
        assert_eq!(claude_status.active_targets[0].app_type, "claude");
        assert_eq!(
            claude_status.active_targets[0].provider_id,
            "claude-provider"
        );
        assert!((claude_status.success_rate - 50.0).abs() < 0.001);

        let gemini_status = ProxyService::proxy_status_from_daemon_response_for_app(
            status_response(),
            Some(&AppType::Gemini),
        )
        .expect("gemini app status should map");

        assert!(gemini_status.running);
        assert_eq!(gemini_status.address, "");
        assert_eq!(gemini_status.port, 0);
        assert_eq!(gemini_status.total_requests, 0);
        assert_eq!(gemini_status.estimated_input_tokens_total, 0);
        assert_eq!(gemini_status.estimated_output_tokens_total, 0);
        assert_eq!(gemini_status.uptime_seconds, 0);
        assert!(gemini_status.current_provider.is_none());
        assert!(gemini_status.current_provider_id.is_none());
        assert!(gemini_status.active_targets.is_empty());
        assert_eq!(gemini_status.active_workers.len(), 2);
    }

    #[test]
    fn daemon_status_worker_presence_matches_app_case_insensitively() {
        let status = ProxyStatus {
            active_workers: vec![crate::proxy::types::ActiveWorker {
                app_type: "Claude".to_string(),
                address: "127.0.0.1".to_string(),
                port: 15721,
                pid: Some(4242),
                started_at: None,
            }],
            ..ProxyStatus::default()
        };

        assert!(ProxyService::status_has_worker_for_app(
            &status,
            &AppType::Claude
        ));
        assert!(!ProxyService::status_has_worker_for_app(
            &status,
            &AppType::Codex
        ));
    }

    async fn spawn_status_server_for_test(
        token: &'static str,
    ) -> (tokio::task::JoinHandle<()>, u16) {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("bind fake proxy status listener");
        let port = listener
            .local_addr()
            .expect("read fake proxy listener addr")
            .port();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.expect("accept status request");
            let status = json!({
                "running": true,
                "address": "127.0.0.1",
                "port": port,
                "active_connections": 0,
                "total_requests": 0,
                "success_requests": 0,
                "failed_requests": 0,
                "success_rate": 0.0,
                "uptime_seconds": 12,
                "current_provider": null,
                "current_provider_id": null,
                "last_request_at": null,
                "last_error": null,
                "failover_count": 0,
                "managed_session_token": token
            });
            let body = status.to_string();
            let response = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            use tokio::io::AsyncWriteExt;
            socket
                .write_all(response.as_bytes())
                .await
                .expect("write fake status response");
        });
        (server, port)
    }

    fn use_ephemeral_app_proxy_port(db: &Database, app_type: &str) {
        db.set_app_proxy_preferred_port(app_type, 0)
            .unwrap_or_else(|_| panic!("set {app_type} app proxy port"));
    }

    fn seed_managed_worker_for_app(db: &Database, app_type: &str, port: u16) {
        let session = PersistedProxyRuntimeSession {
            pid: std::process::id(),
            address: "127.0.0.1".to_string(),
            port,
            started_at: chrono::Utc::now().to_rfc3339(),
            kind: PersistedProxyRuntimeSessionKind::ManagedExternal,
            session_token: Some(format!("{app_type}-test-token")),
            app_type: Some(app_type.to_string()),
        };
        let serialized = serde_json::to_string(&PersistedProxyRuntimeSessions {
            workers: HashMap::from([(app_type.to_string(), session)]),
        })
        .expect("serialize managed worker session");
        db.set_setting(PROXY_RUNTIME_SESSION_KEY, &serialized)
            .expect("persist managed worker session");
        db.set_proxy_flags_sync(app_type, true, false)
            .unwrap_or_else(|_| panic!("seed {app_type} proxy routing"));
    }

    struct ManagedRuntimeEnvGuard {
        old_kind: Option<OsString>,
        old_token: Option<OsString>,
    }

    impl ManagedRuntimeEnvGuard {
        fn set(token: &str) -> Self {
            let old_kind = std::env::var_os(PROXY_RUNTIME_KIND_ENV_KEY);
            let old_token = std::env::var_os(PROXY_RUNTIME_SESSION_TOKEN_ENV_KEY);
            std::env::set_var(
                PROXY_RUNTIME_KIND_ENV_KEY,
                PersistedProxyRuntimeSessionKind::ManagedExternal.as_env_value(),
            );
            std::env::set_var(PROXY_RUNTIME_SESSION_TOKEN_ENV_KEY, token);
            Self {
                old_kind,
                old_token,
            }
        }
    }

    impl Drop for ManagedRuntimeEnvGuard {
        fn drop(&mut self) {
            match &self.old_kind {
                Some(value) => std::env::set_var(PROXY_RUNTIME_KIND_ENV_KEY, value),
                None => std::env::remove_var(PROXY_RUNTIME_KIND_ENV_KEY),
            }
            match &self.old_token {
                Some(value) => std::env::set_var(PROXY_RUNTIME_SESSION_TOKEN_ENV_KEY, value),
                None => std::env::remove_var(PROXY_RUNTIME_SESSION_TOKEN_ENV_KEY),
            }
        }
    }

    struct TestHomeEnvGuard {
        _lock: crate::test_support::TestHomeSettingsLock,
        home: PathBuf,
        old_home: Option<OsString>,
        old_userprofile: Option<OsString>,
        old_xdg_config_home: Option<OsString>,
        old_xdg_runtime_dir: Option<OsString>,
        old_xdg_state_home: Option<OsString>,
        old_config_dir: Option<OsString>,
        old_claude_config_dir: Option<OsString>,
        old_codex_home: Option<OsString>,
    }

    impl TestHomeEnvGuard {
        fn set(home: &Path) -> Self {
            let lock = lock_test_home_and_settings();
            let old_home = std::env::var_os("HOME");
            let old_userprofile = std::env::var_os("USERPROFILE");
            let old_xdg_config_home = std::env::var_os("XDG_CONFIG_HOME");
            let old_xdg_runtime_dir = std::env::var_os("XDG_RUNTIME_DIR");
            let old_xdg_state_home = std::env::var_os("XDG_STATE_HOME");
            let old_config_dir = std::env::var_os("CC_SWITCH_CONFIG_DIR");
            let old_claude_config_dir = std::env::var_os("CLAUDE_CONFIG_DIR");
            let old_codex_home = std::env::var_os("CODEX_HOME");
            std::env::set_var("HOME", home);
            std::env::set_var("USERPROFILE", home);
            std::env::set_var("XDG_CONFIG_HOME", home.join(".config"));
            std::env::set_var("XDG_RUNTIME_DIR", home.join(".runtime"));
            std::env::set_var("XDG_STATE_HOME", home.join(".state"));
            std::env::set_var("CC_SWITCH_CONFIG_DIR", home.join(".cc-switch"));
            std::env::set_var("CLAUDE_CONFIG_DIR", home.join(".claude"));
            std::env::set_var("CODEX_HOME", home.join(".codex"));
            set_test_home_override(Some(home));
            crate::settings::reload_test_settings();
            Self {
                _lock: lock,
                home: home.to_path_buf(),
                old_home,
                old_userprofile,
                old_xdg_config_home,
                old_xdg_runtime_dir,
                old_xdg_state_home,
                old_config_dir,
                old_claude_config_dir,
                old_codex_home,
            }
        }
    }

    impl Drop for TestHomeEnvGuard {
        fn drop(&mut self) {
            cleanup_test_processes_under(&self.home);
            restore_env("HOME", &self.old_home);
            restore_env("USERPROFILE", &self.old_userprofile);
            restore_env("XDG_CONFIG_HOME", &self.old_xdg_config_home);
            restore_env("XDG_RUNTIME_DIR", &self.old_xdg_runtime_dir);
            restore_env("XDG_STATE_HOME", &self.old_xdg_state_home);
            restore_env("CC_SWITCH_CONFIG_DIR", &self.old_config_dir);
            restore_env("CLAUDE_CONFIG_DIR", &self.old_claude_config_dir);
            restore_env("CODEX_HOME", &self.old_codex_home);
            set_test_home_override(self.old_home.as_deref().map(Path::new));
            crate::settings::reload_test_settings();
        }
    }

    #[tokio::test]
    #[serial]
    async fn enable_auto_failover_for_app_switches_to_queue_head_and_generates_snapshots() {
        let temp_home = TempDir::new().expect("create temp home");
        let _env = TestHomeEnvGuard::set(temp_home.path());

        let db = Arc::new(Database::memory().expect("create database"));
        let service = ProxyService::new(db.clone());
        let mut provider_a = Provider::with_id(
            "provider-a".to_string(),
            "Provider A".to_string(),
            json!({"env":{"ANTHROPIC_BASE_URL":"https://a.example","ANTHROPIC_AUTH_TOKEN":"a"}}),
            None,
        );
        provider_a.sort_index = Some(2);
        let mut provider_b = Provider::with_id(
            "provider-b".to_string(),
            "Provider B".to_string(),
            json!({"env":{"ANTHROPIC_BASE_URL":"https://b.example","ANTHROPIC_AUTH_TOKEN":"b"}}),
            None,
        );
        provider_b.sort_index = Some(1);
        let mut provider_c = Provider::with_id(
            "provider-c".to_string(),
            "Provider C".to_string(),
            json!({"env":{"ANTHROPIC_BASE_URL":"https://c.example","ANTHROPIC_AUTH_TOKEN":"c"}}),
            None,
        );
        provider_c.sort_index = Some(3);
        db.save_provider("claude", &provider_a)
            .expect("save provider a");
        db.save_provider("claude", &provider_b)
            .expect("save provider b");
        db.save_provider("claude", &provider_c)
            .expect("save provider c");
        db.set_current_provider("claude", &provider_a.id)
            .expect("set current provider");
        crate::settings::set_current_provider(&AppType::Claude, Some(&provider_a.id))
            .expect("set settings current provider");
        db.add_to_failover_queue("claude", &provider_b.id)
            .expect("queue provider b");
        db.add_to_failover_queue("claude", &provider_a.id)
            .expect("queue provider a");
        db.add_to_failover_queue("claude", &provider_c.id)
            .expect("queue provider c");
        let original_live = json!({
            "env": {
                "ANTHROPIC_BASE_URL": "https://local.example",
                "ANTHROPIC_AUTH_TOKEN": "local",
                "LOCAL_ONLY": "kept"
            }
        });
        db.save_live_backup("claude", &original_live.to_string())
            .await
            .expect("seed original live backup");
        let (_server, port) = spawn_status_server_for_test("claude-test-token").await;
        seed_managed_worker_for_app(db.as_ref(), "claude", port);

        service
            .enable_auto_failover_for_app("claude")
            .await
            .expect("enable auto failover");

        let config = db
            .get_proxy_config_for_app("claude")
            .await
            .expect("load claude proxy config");
        assert!(config.auto_failover_enabled);
        assert_eq!(
            db.get_current_provider("claude")
                .expect("load database current provider")
                .as_deref(),
            Some("provider-b")
        );
        assert_eq!(
            crate::settings::get_effective_current_provider(db.as_ref(), &AppType::Claude)
                .expect("load effective current provider")
                .as_deref(),
            Some("provider-b")
        );

        let backup = db
            .get_live_backup("claude")
            .await
            .expect("get original live backup")
            .expect("backup exists");
        let stored_backup: Value =
            serde_json::from_str(&backup.original_config).expect("parse original live backup");
        assert_eq!(
            stored_backup
                .pointer("/env/ANTHROPIC_BASE_URL")
                .and_then(Value::as_str),
            Some("https://b.example"),
            "enabling auto-failover should refresh the restore backup to the queue head"
        );
        assert_eq!(
            stored_backup
                .pointer("/env/ANTHROPIC_AUTH_TOKEN")
                .and_then(Value::as_str),
            Some("b")
        );
        assert_eq!(
            stored_backup
                .pointer("/env/LOCAL_ONLY")
                .and_then(Value::as_str),
            Some("kept")
        );

        for (provider_id, token, base_url) in [
            ("provider-a", "a", "https://a.example"),
            ("provider-b", "b", "https://b.example"),
            ("provider-c", "c", "https://c.example"),
        ] {
            let snapshot = db
                .get_failover_live_snapshot("claude", provider_id)
                .await
                .expect("get failover snapshot")
                .unwrap_or_else(|| panic!("snapshot exists for {provider_id}"));
            let stored: Value =
                serde_json::from_str(&snapshot.config_json).expect("parse failover snapshot");
            assert_eq!(
                stored
                    .pointer("/env/ANTHROPIC_AUTH_TOKEN")
                    .and_then(Value::as_str),
                Some(token)
            );
            assert_eq!(
                stored
                    .pointer("/env/ANTHROPIC_BASE_URL")
                    .and_then(Value::as_str),
                Some(base_url)
            );
            assert_eq!(
                stored.pointer("/env/LOCAL_ONLY").and_then(Value::as_str),
                Some("kept")
            );
        }
    }

    #[tokio::test]
    #[serial]
    async fn enable_auto_failover_for_app_rejects_when_proxy_is_not_routed() {
        let temp_home = TempDir::new().expect("create temp home");
        let _env = TestHomeEnvGuard::set(temp_home.path());

        let db = Arc::new(Database::memory().expect("create database"));
        let service = ProxyService::new(db.clone());
        let provider = Provider::with_id(
            "queue-head".to_string(),
            "Queue Head".to_string(),
            json!({"env":{"ANTHROPIC_BASE_URL":"https://a.example","ANTHROPIC_AUTH_TOKEN":"a"}}),
            None,
        );
        db.save_provider("claude", &provider)
            .expect("save queued provider");
        db.add_to_failover_queue("claude", &provider.id)
            .expect("queue provider");

        let error = service
            .enable_auto_failover_for_app("claude")
            .await
            .expect_err("failover should require active proxy routing");

        assert!(
            error.contains("daemon-managed proxy routing")
                || error.contains("proxy takeover")
                || error.contains("local proxy"),
            "{error}"
        );
        let config = db
            .get_proxy_config_for_app("claude")
            .await
            .expect("load claude proxy config");
        assert!(!config.auto_failover_enabled);
    }

    #[tokio::test]
    #[serial]
    async fn enable_proxy_and_auto_failover_rolls_back_takeover_when_managed_session_start_fails() {
        let temp_home = TempDir::new().expect("create temp home");
        let _env = TestHomeEnvGuard::set(temp_home.path());
        std::fs::create_dir_all(
            get_claude_settings_path()
                .parent()
                .expect("claude settings parent dir"),
        )
        .expect("create ~/.claude");
        let original_live = json!({
            "env": {
                "ANTHROPIC_BASE_URL": "https://local.example",
                "ANTHROPIC_AUTH_TOKEN": "local-token",
                "LOCAL_ONLY": "kept"
            }
        });
        write_json_file(&get_claude_settings_path(), &original_live)
            .expect("seed claude live config");

        let db = Arc::new(Database::memory().expect("create database"));
        let service = ProxyService::new(db.clone());
        use_ephemeral_app_proxy_port(db.as_ref(), "claude");
        let previous_provider = Provider::with_id(
            "previous".to_string(),
            "Previous".to_string(),
            json!({
                "env": {
                    "ANTHROPIC_BASE_URL": "https://previous.example",
                    "ANTHROPIC_AUTH_TOKEN": "previous-token"
                }
            }),
            None,
        );
        let provider = Provider::with_id(
            "queue-head".to_string(),
            "Queue Head".to_string(),
            json!({
                "env": {
                    "ANTHROPIC_BASE_URL": "https://queue.example",
                    "ANTHROPIC_AUTH_TOKEN": "queue-token"
                }
            }),
            None,
        );
        db.save_provider("claude", &previous_provider)
            .expect("save previous provider");
        db.save_provider("claude", &provider)
            .expect("save queued provider");
        db.set_current_provider("claude", &previous_provider.id)
            .expect("set previous database current provider");
        crate::settings::set_current_provider(&AppType::Claude, Some(&previous_provider.id))
            .expect("set previous local current provider");
        db.add_to_failover_queue("claude", &provider.id)
            .expect("queue provider");

        let mut runtime_config = service.get_config().await.expect("get proxy config");
        runtime_config.listen_port = 0;
        service
            .start_with_runtime_config(runtime_config)
            .await
            .expect("start foreground proxy runtime");

        let error = service
            .enable_proxy_and_auto_failover_for_app("claude")
            .await
            .expect_err("managed session start should fail while foreground runtime is active");

        assert!(
            error.contains("proxy is already running in foreground mode"),
            "{error}"
        );
        service.stop().await.expect("stop foreground proxy runtime");

        let live: Value =
            read_json_file(&get_claude_settings_path()).expect("read restored claude live config");
        assert_eq!(live, original_live);
        assert!(
            db.get_live_backup("claude")
                .await
                .expect("load claude live backup")
                .is_none(),
            "rollback should remove temporary live backup"
        );
        assert!(
            db.list_failover_live_snapshots("claude")
                .await
                .expect("list failover snapshots")
                .is_empty(),
            "rollback should clear generated failover snapshots"
        );
        let config = db
            .get_proxy_config_for_app("claude")
            .await
            .expect("load claude proxy config");
        assert!(!config.enabled);
        assert!(!config.auto_failover_enabled);
        assert_eq!(
            db.get_current_provider("claude")
                .expect("load database current provider")
                .as_deref(),
            Some("previous")
        );
        assert_eq!(
            crate::settings::get_current_provider(&AppType::Claude).as_deref(),
            Some("previous")
        );
    }

    #[tokio::test]
    #[serial]
    async fn disable_takeover_for_app_clears_auto_failover_without_stopping_other_takeovers() {
        let db = Arc::new(Database::memory().expect("create database"));
        let service = ProxyService::new(db.clone());
        db.set_proxy_flags_sync("claude", true, true)
            .expect("seed claude takeover and failover");
        db.set_proxy_flags_sync("codex", true, false)
            .expect("seed codex takeover");

        service
            .disable_takeover_for_app_unlocked(&AppType::Claude, true)
            .await
            .expect("disable claude takeover");

        assert_eq!(db.get_proxy_flags_sync("claude"), (false, false));
        assert_eq!(db.get_proxy_flags_sync("codex"), (true, false));
    }

    #[tokio::test]
    #[serial]
    async fn disabling_global_proxy_clears_auto_failover_and_reports_count() {
        let temp_home = TempDir::new().expect("create temp home");
        let _home = TestHomeEnvGuard::set(temp_home.path());
        let db = Arc::new(Database::memory().expect("create database"));
        let service = ProxyService::new(db.clone());
        save_queue_provider(&db, "claude", "claude-p1");
        save_queue_provider(&db, "codex", "codex-p1");
        db.set_proxy_flags_sync("claude", true, true)
            .expect("seed claude takeover and failover");
        db.set_proxy_flags_sync("codex", true, true)
            .expect("seed codex takeover and failover");

        let update = service
            .set_global_enabled(false)
            .await
            .expect("disable global proxy");

        assert!(!update.config.proxy_enabled);
        assert_eq!(update.cleared_auto_failover, 2);
        assert_eq!(db.get_proxy_flags_sync("claude"), (true, false));
        assert_eq!(db.get_proxy_flags_sync("codex"), (true, false));
    }

    #[tokio::test]
    #[serial]
    async fn startup_recovery_clears_orphaned_auto_failover() {
        let temp_home = TempDir::new().expect("create temp home");
        let _env = TestHomeEnvGuard::set(temp_home.path());

        let db = Arc::new(Database::memory().expect("create database"));
        let service = ProxyService::new(db.clone());
        seed_proxy_flags_raw(&db, "claude", false, true);

        service
            .recover_takeovers_on_startup()
            .await
            .expect("recover takeovers");

        assert_eq!(db.get_proxy_flags_sync("claude"), (false, false));
    }

    #[tokio::test]
    #[serial]
    async fn startup_recovery_preserves_live_managed_worker_takeover_state() {
        let temp_home = TempDir::new().expect("create temp home");
        let _env = TestHomeEnvGuard::set(temp_home.path());
        let (status_server, port) = spawn_status_server_for_test("daemon-token").await;
        std::fs::create_dir_all(
            get_claude_settings_path()
                .parent()
                .expect("claude settings parent dir"),
        )
        .expect("create ~/.claude");
        write_json_file(
            &get_claude_settings_path(),
            &json!({
                "env": {
                    "ANTHROPIC_AUTH_TOKEN": PROXY_TOKEN_PLACEHOLDER,
                    "ANTHROPIC_BASE_URL": format!("http://127.0.0.1:{port}")
                }
            }),
        )
        .expect("seed taken-over claude live config");

        let db = Arc::new(Database::memory().expect("create database"));
        let service = ProxyService::new(db.clone());
        db.set_setting(
            PROXY_RUNTIME_SESSION_KEY,
            &json!({
                "workers": {
                    "claude": {
                        "pid": std::process::id(),
                        "address": "127.0.0.1",
                        "port": port,
                        "started_at": chrono::Utc::now().to_rfc3339(),
                        "kind": "managed_external",
                        "session_token": "daemon-token"
                    }
                }
            })
            .to_string(),
        )
        .expect("write daemon worker marker");

        service
            .recover_takeovers_on_startup()
            .await
            .expect("recover takeovers");

        assert_eq!(db.get_proxy_flags_sync("claude"), (true, false));
        assert!(
            db.get_global_proxy_config()
                .await
                .expect("load global config")
                .proxy_enabled
        );
        let live: Value =
            read_json_file(&get_claude_settings_path()).expect("read claude live config");
        assert_eq!(
            live.pointer("/env/ANTHROPIC_BASE_URL")
                .and_then(Value::as_str),
            Some(format!("http://127.0.0.1:{port}").as_str())
        );
        assert_eq!(
            live.pointer("/env/ANTHROPIC_AUTH_TOKEN")
                .and_then(Value::as_str),
            Some(PROXY_TOKEN_PLACEHOLDER)
        );
        status_server
            .await
            .expect("fake status server should finish");
    }

    #[tokio::test]
    #[serial]
    async fn startup_recovery_rebuilds_stale_codex_takeover_route_without_syncing_official_api_key()
    {
        let temp_home = TempDir::new().expect("create temp home");
        let _env = TestHomeEnvGuard::set(temp_home.path());
        crate::settings::update_settings(crate::settings::AppSettings {
            preserve_codex_official_auth_on_switch: false,
            ..Default::default()
        })
        .expect("disable direct-switch Codex official auth preservation");
        let (status_server, port) = spawn_status_server_for_test("codex-daemon-token").await;
        let stale_port = if port == u16::MAX { port - 1 } else { port + 1 };
        let official_auth = json!({
            "OPENAI_API_KEY": "official-api-key"
        });

        std::fs::create_dir_all(
            get_codex_auth_path()
                .parent()
                .expect("Codex auth parent directory"),
        )
        .expect("create CODEX_HOME");
        write_json_file(&get_codex_auth_path(), &official_auth).expect("seed native Codex auth");
        write_text_file(
            &get_codex_config_path(),
            &format!(
                r#"model = "gpt-5.4"
model_provider = "custom"

[model_providers.custom]
name = "Stale Proxy"
base_url = "http://127.0.0.1:{stale_port}/v1"
wire_api = "responses"
experimental_bearer_token = "PROXY_MANAGED"
"#
            ),
        )
        .expect("seed stale taken-over Codex config");

        let original_live = json!({
            "auth": {},
            "config": r#"model = "gpt-5.4"
model_provider = "third-party"

[model_providers.third-party]
name = "Third Party"
base_url = "https://provider.example/v1"
wire_api = "responses"
"#
        });

        let db = Arc::new(Database::memory().expect("create database"));
        let service = ProxyService::new(db.clone());
        let third_party = Provider::with_id(
            "third-party".to_string(),
            "Third Party".to_string(),
            json!({
                "auth": {
                    "OPENAI_API_KEY": "third-party-key"
                },
                "config": r#"model = "gpt-5.4"
model_provider = "third-party"

[model_providers.third-party]
name = "Third Party"
base_url = "https://provider.example/v1"
wire_api = "responses"
"#
            }),
            None,
        );
        db.save_provider("codex", &third_party)
            .expect("save current third-party Codex provider");
        db.set_current_provider("codex", &third_party.id)
            .expect("set database current Codex provider");
        crate::settings::set_current_provider(&AppType::Codex, Some(&third_party.id))
            .expect("set effective current Codex provider");
        db.save_live_backup(
            "codex",
            &serde_json::to_string(&original_live).expect("serialize Codex backup"),
        )
        .await
        .expect("save Codex live backup");
        seed_proxy_flags_raw(&db, "codex", true, false);
        db.set_setting(
            PROXY_RUNTIME_SESSION_KEY,
            &json!({
                "workers": {
                    "codex": {
                        "pid": std::process::id(),
                        "address": "127.0.0.1",
                        "port": port,
                        "started_at": chrono::Utc::now().to_rfc3339(),
                        "kind": "managed_external",
                        "session_token": "codex-daemon-token",
                        "app_type": "codex"
                    }
                }
            })
            .to_string(),
        )
        .expect("write Codex daemon worker marker");

        service
            .recover_takeovers_on_startup()
            .await
            .expect("recover active Codex takeover");

        let rebuilt_auth: Value =
            read_json_file(&get_codex_auth_path()).expect("read rebuilt Codex auth");
        assert_eq!(
            rebuilt_auth, official_auth,
            "startup recovery should restore the official login before rebuilding takeover"
        );
        let rebuilt_config =
            std::fs::read_to_string(get_codex_config_path()).expect("read rebuilt Codex config");
        assert_eq!(
            crate::codex_config::extract_codex_experimental_bearer_token(&rebuilt_config)
                .as_deref(),
            Some(PROXY_TOKEN_PLACEHOLDER),
            "rebuilt takeover should move the proxy marker into config.toml"
        );
        assert!(
            rebuilt_config.contains(&format!("http://127.0.0.1:{port}/v1")),
            "rebuilt takeover should keep routing through the active managed worker"
        );
        let retained_provider = db
            .get_provider_by_id(&third_party.id, "codex")
            .expect("read current third-party Codex provider")
            .expect("current third-party Codex provider should exist");
        assert_eq!(
            retained_provider
                .settings_config
                .pointer("/auth/OPENAI_API_KEY")
                .and_then(Value::as_str),
            Some("third-party-key"),
            "restoring a takeover backup must not sync the official API key into the third-party provider"
        );
        assert_eq!(db.get_proxy_flags_sync("codex"), (true, false));
        let retained_backup = db
            .get_live_backup("codex")
            .await
            .expect("read Codex live backup")
            .expect("active takeover recovery should retain the restore backup");
        let retained_live: Value =
            serde_json::from_str(&retained_backup.original_config).expect("parse retained backup");
        assert_eq!(
            retained_live, original_live,
            "rebuilding takeover must not replace the clean restore backup"
        );

        status_server
            .await
            .expect("fake status server should finish");
    }

    #[tokio::test]
    #[serial]
    async fn disabling_codex_takeover_rejects_dirty_backup_and_restores_provider_route() {
        let temp_home = TempDir::new().expect("create temp home");
        let _env = TestHomeEnvGuard::set(temp_home.path());
        std::fs::create_dir_all(
            get_codex_auth_path()
                .parent()
                .expect("Codex auth parent directory"),
        )
        .expect("create CODEX_HOME");

        let taken_over_config = r#"model = "gpt-5.4"
model_provider = "custom"

[model_providers.custom]
name = "Legacy Proxy"
base_url = "http://127.0.0.1:15721/v1"
wire_api = "responses"
experimental_bearer_token = "PROXY_MANAGED"
"#;
        write_json_file(
            &get_codex_auth_path(),
            &json!({ "OPENAI_API_KEY": PROXY_TOKEN_PLACEHOLDER }),
        )
        .expect("seed legacy taken-over Codex auth");
        write_text_file(&get_codex_config_path(), taken_over_config)
            .expect("seed legacy taken-over Codex config");

        let db = Arc::new(Database::memory().expect("create database"));
        let service = ProxyService::new(db.clone());
        let mut provider = Provider::with_id(
            "third-party".to_string(),
            "Third Party".to_string(),
            json!({
                "auth": { "OPENAI_API_KEY": "third-party-key" },
                "config": r#"model = "gpt-5.4"
model_provider = "third-party"

[model_providers.third-party]
name = "Third Party"
base_url = "https://provider.example/v1"
wire_api = "responses"
"#
            }),
            None,
        );
        provider.category = Some("custom".to_string());
        db.save_provider("codex", &provider)
            .expect("save current third-party Codex provider");
        db.set_current_provider("codex", &provider.id)
            .expect("set database current Codex provider");
        crate::settings::set_current_provider(&AppType::Codex, Some(&provider.id))
            .expect("set effective current Codex provider");
        db.save_live_backup(
            "codex",
            &serde_json::to_string(&json!({
                "auth": {
                    "auth_mode": "chatgpt",
                    "tokens": { "access_token": "official-access-token" }
                },
                "config": taken_over_config
            }))
            .expect("serialize dirty Codex backup"),
        )
        .await
        .expect("save dirty Codex live backup");
        seed_proxy_flags_raw(&db, "codex", true, false);

        service
            .disable_takeover_for_app_unlocked(&AppType::Codex, false)
            .await
            .expect("disable Codex takeover with dirty backup");

        let restored_config =
            std::fs::read_to_string(get_codex_config_path()).expect("read restored Codex config");
        assert!(!get_codex_auth_path().exists());
        assert_eq!(
            crate::codex_config::extract_codex_experimental_bearer_token(&restored_config)
                .as_deref(),
            Some("third-party-key")
        );
        assert!(
            restored_config.contains("https://provider.example/v1"),
            "an untrusted backup should fall back to the current provider route"
        );
        assert!(
            !restored_config.contains(PROXY_TOKEN_PLACEHOLDER)
                && !restored_config.contains("127.0.0.1:15721"),
            "disabling takeover must not restore stale proxy routing from an untrusted backup"
        );
        assert!(
            !service.detect_takeover_in_live_config_for_app(&AppType::Codex),
            "fallback restoration should clear the legacy takeover state when preservation is disabled"
        );
        assert_eq!(db.get_proxy_flags_sync("codex"), (false, false));
        assert!(
            db.get_live_backup("codex")
                .await
                .expect("read Codex live backup")
                .is_none(),
            "the untrusted backup should be discarded after fallback restoration"
        );
    }

    #[tokio::test]
    #[serial]
    async fn prepare_proxy_and_auto_failover_activation_uses_queue_head_without_existing_current_provider(
    ) {
        let temp_home = TempDir::new().expect("create temp home");
        let _env = TestHomeEnvGuard::set(temp_home.path());

        let db = Arc::new(Database::init().expect("create database"));
        let service = ProxyService::new(db.clone());
        let provider = Provider::with_id(
            "queue-head".to_string(),
            "Queue Head".to_string(),
            json!({
                "env": {
                    "ANTHROPIC_BASE_URL": "https://api.anthropic.com",
                    "ANTHROPIC_AUTH_TOKEN": "token"
                }
            }),
            None,
        );
        db.save_provider("claude", &provider)
            .expect("save queued provider");
        db.add_to_failover_queue("claude", &provider.id)
            .expect("queue provider");

        let activation = service
            .prepare_proxy_and_auto_failover_activation("claude")
            .await
            .expect("prepare proxy and auto failover activation");

        assert_eq!(activation.app_type, AppType::Claude);
        assert_eq!(
            crate::settings::get_effective_current_provider(db.as_ref(), &AppType::Claude)
                .expect("load effective current provider")
                .as_deref(),
            Some("queue-head")
        );
    }

    #[tokio::test]
    #[serial]
    async fn takeover_activation_rejects_missing_current_provider_when_failover_disabled() {
        let temp_home = TempDir::new().expect("create temp home");
        let _env = TestHomeEnvGuard::set(temp_home.path());

        let db = Arc::new(Database::memory().expect("create database"));
        let service = ProxyService::new(db.clone());
        use_ephemeral_app_proxy_port(db.as_ref(), "claude");

        let error = service
            .set_takeover_for_app("claude", true)
            .await
            .expect_err("takeover should require an active provider when failover is disabled");

        assert!(
            error.contains("cannot enable proxy because no active provider is selected"),
            "{error}"
        );
        assert!(
            !db.get_proxy_config_for_app("claude")
                .await
                .expect("load claude proxy config")
                .enabled,
            "failed validation should not enable takeover state"
        );
    }

    #[tokio::test]
    #[serial]
    async fn takeover_activation_allows_current_provider_when_failover_disabled() {
        let temp_home = TempDir::new().expect("create temp home");
        let _env = TestHomeEnvGuard::set(temp_home.path());
        std::fs::create_dir_all(
            get_claude_settings_path()
                .parent()
                .expect("claude settings parent dir"),
        )
        .expect("create ~/.claude");
        write_json_file(
            &get_claude_settings_path(),
            &json!({
                "env": {
                    "ANTHROPIC_BASE_URL": "https://api.anthropic.com",
                    "ANTHROPIC_AUTH_TOKEN": "fresh-live-token"
                }
            }),
        )
        .expect("seed claude live config");

        let db = Arc::new(Database::memory().expect("create database"));
        let service = ProxyService::new(db.clone());
        let provider = Provider::with_id(
            "claude-provider".to_string(),
            "Claude Provider".to_string(),
            json!({
                "env": {
                    "ANTHROPIC_BASE_URL": "https://api.anthropic.com",
                    "ANTHROPIC_AUTH_TOKEN": "stale-provider-token"
                }
            }),
            None,
        );
        db.save_provider("claude", &provider)
            .expect("save claude provider");
        db.set_current_provider("claude", &provider.id)
            .expect("set current claude provider");
        use_ephemeral_app_proxy_port(db.as_ref(), "claude");

        service
            .set_takeover_for_app("claude", true)
            .await
            .expect("takeover should allow an active provider when failover is disabled");

        assert!(
            db.get_proxy_config_for_app("claude")
                .await
                .expect("load claude proxy config")
                .enabled
        );
        service.stop().await.expect("stop proxy runtime");
    }

    #[tokio::test]
    #[serial]
    async fn takeover_activation_uses_app_preferred_port_from_settings_kv() {
        let temp_home = TempDir::new().expect("create temp home");
        let _env = TestHomeEnvGuard::set(temp_home.path());
        std::fs::create_dir_all(
            get_claude_settings_path()
                .parent()
                .expect("claude settings parent dir"),
        )
        .expect("create ~/.claude");
        write_json_file(
            &get_claude_settings_path(),
            &json!({
                "env": {
                    "ANTHROPIC_BASE_URL": "https://api.anthropic.com",
                    "ANTHROPIC_AUTH_TOKEN": "fresh-live-token"
                }
            }),
        )
        .expect("seed claude live config");

        let db = Arc::new(Database::memory().expect("create database"));
        let service = ProxyService::new(db.clone());
        let provider = Provider::with_id(
            "claude-provider".to_string(),
            "Claude Provider".to_string(),
            json!({
                "env": {
                    "ANTHROPIC_BASE_URL": "https://api.anthropic.com",
                    "ANTHROPIC_AUTH_TOKEN": "provider-token"
                }
            }),
            None,
        );
        db.save_provider("claude", &provider)
            .expect("save claude provider");
        db.set_current_provider("claude", &provider.id)
            .expect("set current claude provider");

        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("reserve free local port");
        let preferred_port = listener
            .local_addr()
            .expect("read reserved listener address")
            .port();
        drop(listener);
        db.set_app_proxy_preferred_port("claude", preferred_port)
            .expect("persist claude preferred proxy port");

        service
            .set_takeover_for_app("claude", true)
            .await
            .expect("enable claude takeover");

        let status = service.get_status().await;
        assert_eq!(status.port, preferred_port);
        let live: Value =
            read_json_file(&get_claude_settings_path()).expect("read claude live config");
        let expected_proxy_url = format!("http://127.0.0.1:{preferred_port}");
        assert_eq!(
            live.pointer("/env/ANTHROPIC_BASE_URL")
                .and_then(Value::as_str),
            Some(expected_proxy_url.as_str())
        );

        service.stop().await.expect("stop proxy runtime");
    }

    #[tokio::test]
    #[serial]
    async fn takeover_activation_rejects_empty_queue_when_failover_enabled() {
        let temp_home = TempDir::new().expect("create temp home");
        let _env = TestHomeEnvGuard::set(temp_home.path());

        let db = Arc::new(Database::memory().expect("create database"));
        let service = ProxyService::new(db.clone());
        let provider = Provider::with_id(
            "claude-provider".to_string(),
            "Claude Provider".to_string(),
            json!({
                "env": {
                    "ANTHROPIC_BASE_URL": "https://api.anthropic.com",
                    "ANTHROPIC_AUTH_TOKEN": "token"
                }
            }),
            None,
        );
        db.save_provider("claude", &provider)
            .expect("save claude provider");
        db.set_current_provider("claude", &provider.id)
            .expect("set current claude provider");
        let app_proxy = db
            .get_proxy_config_for_app("claude")
            .await
            .expect("load claude proxy config");
        seed_proxy_flags_raw(&db, &app_proxy.app_type, app_proxy.enabled, true);

        let error = service
            .set_takeover_for_app("claude", true)
            .await
            .expect_err("takeover should require a non-empty failover queue");

        assert!(
            error.contains(
                "cannot enable proxy because automatic failover is enabled and the failover queue is empty"
            ),
            "{error}"
        );
        assert!(
            !db.get_proxy_config_for_app("claude")
                .await
                .expect("load claude proxy config")
                .enabled,
            "failed validation should not enable takeover state"
        );
    }

    #[tokio::test]
    #[serial]
    async fn takeover_activation_allows_non_empty_queue_when_failover_enabled() {
        let temp_home = TempDir::new().expect("create temp home");
        let _env = TestHomeEnvGuard::set(temp_home.path());
        std::fs::create_dir_all(
            get_claude_settings_path()
                .parent()
                .expect("claude settings parent dir"),
        )
        .expect("create ~/.claude");
        write_json_file(
            &get_claude_settings_path(),
            &json!({
                "env": {
                    "ANTHROPIC_BASE_URL": "https://api.anthropic.com",
                    "ANTHROPIC_AUTH_TOKEN": "fresh-live-token"
                }
            }),
        )
        .expect("seed claude live config");

        let db = Arc::new(Database::memory().expect("create database"));
        let service = ProxyService::new(db.clone());
        let provider = Provider::with_id(
            "claude-provider".to_string(),
            "Claude Provider".to_string(),
            json!({
                "env": {
                    "ANTHROPIC_BASE_URL": "https://api.anthropic.com",
                    "ANTHROPIC_AUTH_TOKEN": "stale-provider-token"
                }
            }),
            None,
        );
        db.save_provider("claude", &provider)
            .expect("save claude provider");
        db.add_to_failover_queue("claude", &provider.id)
            .expect("queue claude provider");
        let app_proxy = db
            .get_proxy_config_for_app("claude")
            .await
            .expect("load claude proxy config");
        seed_proxy_flags_raw(&db, &app_proxy.app_type, app_proxy.enabled, true);
        use_ephemeral_app_proxy_port(db.as_ref(), "claude");

        service
            .set_takeover_for_app("claude", true)
            .await
            .expect("takeover should allow a non-empty failover queue");

        assert!(
            db.get_proxy_config_for_app("claude")
                .await
                .expect("load claude proxy config")
                .enabled
        );
        service.stop().await.expect("stop proxy runtime");
    }

    #[tokio::test]
    #[serial]
    async fn recover_takeovers_on_startup_cleans_claude_placeholder_only_residue_without_backup() {
        let temp_home = TempDir::new().expect("create temp home");
        let _env = TestHomeEnvGuard::set(temp_home.path());
        std::fs::create_dir_all(
            get_claude_settings_path()
                .parent()
                .expect("claude settings parent dir"),
        )
        .expect("create ~/.claude");

        write_json_file(
            &get_claude_settings_path(),
            &json!({
                "env": {
                    "ANTHROPIC_AUTH_TOKEN": PROXY_TOKEN_PLACEHOLDER,
                    "ANTHROPIC_BASE_URL": "https://api.anthropic.com"
                }
            }),
        )
        .expect("seed placeholder-only claude live config");

        let db = Arc::new(Database::memory().expect("create database"));
        let service = ProxyService::new(db);

        service
            .recover_takeovers_on_startup()
            .await
            .expect("startup recovery should clean placeholder-only residue");

        let live: Value =
            read_json_file(&get_claude_settings_path()).expect("read claude live config");
        let env = live
            .get("env")
            .and_then(Value::as_object)
            .expect("claude env should be object");
        assert!(
            !env.contains_key("ANTHROPIC_AUTH_TOKEN"),
            "startup recovery should remove stale proxy placeholder tokens even without loopback base_url"
        );
        assert_eq!(
            env.get("ANTHROPIC_BASE_URL").and_then(Value::as_str),
            None,
            "without a direct provider, upstream's empty projection clears owned routing fields"
        );
    }

    #[tokio::test]
    #[serial]
    async fn enabling_claude_takeover_syncs_live_token_back_to_current_provider() {
        let temp_home = TempDir::new().expect("create temp home");
        let _env = TestHomeEnvGuard::set(temp_home.path());
        std::fs::create_dir_all(
            get_claude_settings_path()
                .parent()
                .expect("claude settings parent dir"),
        )
        .expect("create ~/.claude");

        write_json_file(
            &get_claude_settings_path(),
            &json!({
                "env": {
                    "ANTHROPIC_BASE_URL": "https://api.anthropic.com",
                    "ANTHROPIC_AUTH_TOKEN": "fresh-live-token"
                }
            }),
        )
        .expect("seed claude live config");

        let db = Arc::new(Database::memory().expect("create database"));
        let service = ProxyService::new(db.clone());

        let provider = Provider::with_id(
            "claude-provider".to_string(),
            "Claude Provider".to_string(),
            json!({
                "env": {
                    "ANTHROPIC_BASE_URL": "https://api.anthropic.com",
                    "ANTHROPIC_AUTH_TOKEN": "stale-provider-token"
                }
            }),
            None,
        );
        db.save_provider("claude", &provider)
            .expect("save claude provider");
        db.set_current_provider("claude", &provider.id)
            .expect("set current claude provider");

        use_ephemeral_app_proxy_port(db.as_ref(), "claude");

        service
            .set_takeover_for_app("claude", true)
            .await
            .expect("enable claude takeover");
        service.stop().await.expect("stop proxy runtime");

        let updated = db
            .get_provider_by_id("claude-provider", "claude")
            .expect("read claude provider")
            .expect("claude provider exists");
        let env = updated
            .settings_config
            .get("env")
            .and_then(Value::as_object)
            .expect("provider env should exist");

        assert_eq!(
            env.get("ANTHROPIC_AUTH_TOKEN").and_then(Value::as_str),
            Some("fresh-live-token"),
            "enabling takeover should sync the live Claude token back to the current provider before takeover rewrites it"
        );
        assert!(
            !env.contains_key("ANTHROPIC_API_KEY"),
            "sync should not introduce ANTHROPIC_API_KEY when the provider only used ANTHROPIC_AUTH_TOKEN"
        );
    }

    #[tokio::test]
    #[serial]
    async fn enabling_claude_takeover_does_not_sync_live_token_to_managed_account_provider() {
        let temp_home = TempDir::new().expect("create temp home");
        let _env = TestHomeEnvGuard::set(temp_home.path());

        write_json_file(
            &get_claude_settings_path(),
            &json!({
                "env": {
                    "ANTHROPIC_BASE_URL": "https://api.anthropic.com",
                    "ANTHROPIC_AUTH_TOKEN": "fresh-live-token"
                }
            }),
        )
        .expect("seed claude live config");

        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("reserve free local port");
        let preferred_port = listener
            .local_addr()
            .expect("read reserved listener address")
            .port();
        drop(listener);

        let db = Arc::new(Database::memory().expect("create database"));
        db.set_app_proxy_preferred_port("claude", preferred_port)
            .expect("persist claude preferred proxy port");
        let service = ProxyService::new(db.clone());

        let mut provider = Provider::with_id(
            "codex-provider".to_string(),
            "Codex OAuth".to_string(),
            json!({
                "env": {
                    "ANTHROPIC_BASE_URL": "https://chatgpt.com/backend-api/codex",
                    "ANTHROPIC_DEFAULT_HAIKU_MODEL": "gpt-5.4-mini",
                    "ANTHROPIC_DEFAULT_SONNET_MODEL": "gpt-5.4"
                }
            }),
            None,
        );
        provider.meta = Some(ProviderMeta {
            provider_type: Some("codex_oauth".to_string()),
            ..Default::default()
        });
        db.save_provider("claude", &provider)
            .expect("save managed provider");
        db.set_current_provider("claude", &provider.id)
            .expect("set current claude provider");

        service
            .set_takeover_for_app("claude", true)
            .await
            .expect("enable claude takeover");
        service.stop().await.expect("stop proxy runtime");

        let updated = db
            .get_provider_by_id("codex-provider", "claude")
            .expect("read claude provider")
            .expect("claude provider exists");
        let provider_env = env_object(&updated.settings_config);
        assert_env_str(provider_env, "ANTHROPIC_AUTH_TOKEN", None);
        assert_env_str(provider_env, "ANTHROPIC_API_KEY", None);

        let live = service.read_claude_live().expect("read live config");
        let live_env = env_object(&live);
        assert_env_str(
            live_env,
            "ANTHROPIC_BASE_URL",
            Some(format!("http://127.0.0.1:{preferred_port}").as_str()),
        );
        assert_env_str(live_env, "ANTHROPIC_API_KEY", None);
        assert_env_str(
            live_env,
            "ANTHROPIC_AUTH_TOKEN",
            Some(PROXY_TOKEN_PLACEHOLDER),
        );
    }

    /// 验证多供应商故障转移不会把 live key 覆盖到当前 Codex provider。
    #[tokio::test]
    #[serial]
    async fn codex_failover_queue_does_not_sync_live_token_to_current_provider() {
        let temp_home = TempDir::new().expect("create temp home");
        let _env = TestHomeEnvGuard::set(temp_home.path());
        std::fs::create_dir_all(
            get_codex_auth_path()
                .parent()
                .expect("codex auth parent dir"),
        )
        .expect("create ~/.codex");
        write_json_file(
            &get_codex_auth_path(),
            &json!({"OPENAI_API_KEY": "ciii-key"}),
        )
        .expect("seed Ciii live auth");
        write_text_file(
            &get_codex_config_path(),
            r#"model_provider = "ciii"

[model_providers.ciii]
base_url = "https://ciii.example/v1"
"#,
        )
        .expect("seed Ciii live config");

        let db = Arc::new(Database::memory().expect("create database"));
        let service = ProxyService::new(db.clone());
        let ciii = Provider::with_id(
            "ciii".to_string(),
            "Ciii".to_string(),
            json!({
                "auth": {"OPENAI_API_KEY": "ciii-key"},
                "config": r#"model_provider = "ciii"

[model_providers.ciii]
base_url = "https://ciii.example/v1"
"#
            }),
            None,
        );
        let ylscode = Provider::with_id(
            "ylscode".to_string(),
            "ylscode".to_string(),
            json!({
                "auth": {"OPENAI_API_KEY": "ylscode-key"},
                "config": r#"model_provider = "ylscode"

[model_providers.ylscode]
base_url = "https://ylscode.example/v1"
"#
            }),
            None,
        );
        let mut official = Provider::with_id(
            "official".to_string(),
            "Official".to_string(),
            json!({
                "auth": {"OPENAI_API_KEY": "official-key"},
                "config": r#"model_provider = "official"

[model_providers.official]
base_url = "https://api.openai.com/v1"
"#
            }),
            None,
        );
        official.category = Some("official".to_string());
        db.save_provider("codex", &ciii)
            .expect("save Ciii provider");
        db.save_provider("codex", &ylscode)
            .expect("save ylscode provider");
        db.save_provider("codex", &official)
            .expect("save official provider");
        db.set_current_provider("codex", &ylscode.id)
            .expect("set ylscode current provider");
        crate::settings::set_current_provider(&AppType::Codex, Some(&ylscode.id))
            .expect("set effective current provider");
        db.add_to_failover_queue("codex", &ciii.id)
            .expect("queue Ciii provider");
        db.add_to_failover_queue("codex", &ylscode.id)
            .expect("queue ylscode provider");
        db.add_to_failover_queue("codex", &official.id)
            .expect("queue official provider");

        service
            .regenerate_failover_live_snapshots_for_app(&AppType::Codex, Some(&ciii.id))
            .await
            .expect("generate provider-scoped failover snapshots");
        db.set_proxy_flags_sync("codex", true, true)
            .expect("enable codex automatic failover");

        service
            .sync_live_config_to_current_provider(
                &AppType::Codex,
                &json!({"auth": {"OPENAI_API_KEY": "ciii-key"}}),
            )
            .await
            .expect("skip ambiguous live token sync");

        for (provider_id, expected_key) in [
            ("ciii", "ciii-key"),
            ("ylscode", "ylscode-key"),
            ("official", "official-key"),
        ] {
            let unchanged = db
                .get_provider_by_id(provider_id, "codex")
                .expect("read Codex provider")
                .expect("Codex provider exists");
            assert_eq!(
                unchanged
                    .settings_config
                    .pointer("/auth/OPENAI_API_KEY")
                    .and_then(Value::as_str),
                Some(expected_key)
            );

            let stored_snapshot = db
                .get_failover_live_snapshot("codex", provider_id)
                .await
                .expect("read Codex failover snapshot")
                .expect("Codex failover snapshot exists");
            let snapshot: Value = serde_json::from_str(&stored_snapshot.config_json)
                .expect("parse Codex failover snapshot");
            assert_eq!(
                snapshot
                    .pointer("/auth/OPENAI_API_KEY")
                    .and_then(Value::as_str),
                Some(expected_key)
            );
        }
    }

    #[tokio::test]
    #[serial]
    async fn enabling_codex_takeover_syncs_live_token_back_to_current_provider() {
        let temp_home = TempDir::new().expect("create temp home");
        let _env = TestHomeEnvGuard::set(temp_home.path());
        std::fs::create_dir_all(
            get_codex_auth_path()
                .parent()
                .expect("codex auth parent dir"),
        )
        .expect("create ~/.codex");

        write_json_file(
            &get_codex_auth_path(),
            &json!({
                "OPENAI_API_KEY": "fresh-live-token"
            }),
        )
        .expect("seed codex auth.json");
        write_text_file(
            &get_codex_config_path(),
            r#"model_provider = "default"

[model_providers.default]
base_url = "https://api.openai.com/v1"
"#,
        )
        .expect("seed codex config.toml");

        let db = Arc::new(Database::memory().expect("create database"));
        let service = ProxyService::new(db.clone());

        let provider = Provider::with_id(
            "codex-provider".to_string(),
            "Codex Provider".to_string(),
            json!({
                "auth": {
                    "OPENAI_API_KEY": "stale-provider-token"
                },
                "config": r#"model_provider = "default"

[model_providers.default]
base_url = "https://api.openai.com/v1"
"#
            }),
            None,
        );
        db.save_provider("codex", &provider)
            .expect("save codex provider");
        db.set_current_provider("codex", &provider.id)
            .expect("set current codex provider");
        let queued_provider = Provider::with_id(
            "queued-codex-provider".to_string(),
            "Queued Codex Provider".to_string(),
            json!({
                "auth": {
                    "OPENAI_API_KEY": "queued-provider-token"
                },
                "config": r#"model_provider = "queued"

[model_providers.queued]
base_url = "https://queued.example/v1"
"#
            }),
            None,
        );
        db.save_provider("codex", &queued_provider)
            .expect("save queued codex provider");
        db.add_to_failover_queue("codex", &provider.id)
            .expect("queue current codex provider");
        db.add_to_failover_queue("codex", &queued_provider.id)
            .expect("queue secondary codex provider");

        use_ephemeral_app_proxy_port(db.as_ref(), "codex");

        service
            .set_takeover_for_app("codex", true)
            .await
            .expect("enable codex takeover");
        service.stop().await.expect("stop proxy runtime");

        let updated = db
            .get_provider_by_id("codex-provider", "codex")
            .expect("read codex provider")
            .expect("codex provider exists");
        let auth = updated
            .settings_config
            .get("auth")
            .and_then(Value::as_object)
            .expect("provider auth should exist");

        assert_eq!(
            auth.get("OPENAI_API_KEY").and_then(Value::as_str),
            Some("fresh-live-token"),
            "enabling takeover should sync the live Codex token back to the current provider before takeover rewrites it"
        );
    }

    #[tokio::test]
    #[serial]
    async fn enabling_codex_takeover_syncs_live_token_to_effective_current_provider() {
        let temp_home = TempDir::new().expect("create temp home");
        let _env = TestHomeEnvGuard::set(temp_home.path());
        std::fs::create_dir_all(
            get_codex_auth_path()
                .parent()
                .expect("codex auth parent dir"),
        )
        .expect("create ~/.codex");

        write_json_file(
            &get_codex_auth_path(),
            &json!({
                "OPENAI_API_KEY": "fresh-live-token"
            }),
        )
        .expect("seed codex auth.json");
        write_text_file(
            &get_codex_config_path(),
            r#"model_provider = "default"

[model_providers.default]
base_url = "https://api.openai.com/v1"
"#,
        )
        .expect("seed codex config.toml");

        let db = Arc::new(Database::memory().expect("create database"));
        let service = ProxyService::new(db.clone());

        let db_current = Provider::with_id(
            "codex-db-current".to_string(),
            "Codex DB Current".to_string(),
            json!({
                "auth": {
                    "OPENAI_API_KEY": "db-current-token"
                },
                "config": r#"model_provider = "default"

[model_providers.default]
base_url = "https://api.openai.com/v1"
"#
            }),
            None,
        );
        let local_current = Provider::with_id(
            "codex-local-current".to_string(),
            "Codex Local Current".to_string(),
            json!({
                "auth": {
                    "OPENAI_API_KEY": "local-current-token"
                },
                "config": r#"model_provider = "default"

[model_providers.default]
base_url = "https://api.openai.com/v1"
"#
            }),
            None,
        );
        db.save_provider("codex", &db_current)
            .expect("save db-current codex provider");
        db.save_provider("codex", &local_current)
            .expect("save local-current codex provider");
        db.set_current_provider("codex", &db_current.id)
            .expect("set db current codex provider");
        crate::settings::set_current_provider(&AppType::Codex, Some(&local_current.id))
            .expect("set local current codex provider");

        use_ephemeral_app_proxy_port(db.as_ref(), "codex");

        service
            .set_takeover_for_app("codex", true)
            .await
            .expect("enable codex takeover");
        service.stop().await.expect("stop proxy runtime");

        let updated_local = db
            .get_provider_by_id("codex-local-current", "codex")
            .expect("read local-current codex provider")
            .expect("local-current codex provider exists");
        let local_auth = updated_local
            .settings_config
            .get("auth")
            .and_then(Value::as_object)
            .expect("local-current provider auth should exist");
        assert_eq!(
            local_auth.get("OPENAI_API_KEY").and_then(Value::as_str),
            Some("fresh-live-token"),
            "takeover sync should follow the effective current provider from local settings"
        );

        let unchanged_db = db
            .get_provider_by_id("codex-db-current", "codex")
            .expect("read db-current codex provider")
            .expect("db-current codex provider exists");
        let db_auth = unchanged_db
            .settings_config
            .get("auth")
            .and_then(Value::as_object)
            .expect("db-current provider auth should exist");
        assert_eq!(
            db_auth.get("OPENAI_API_KEY").and_then(Value::as_str),
            Some("db-current-token"),
            "DB current provider should remain unchanged when local settings override it"
        );
    }

    #[tokio::test]
    #[serial]
    async fn enabling_gemini_takeover_syncs_live_token_to_effective_current_provider() {
        let temp_home = TempDir::new().expect("create temp home");
        let _env = TestHomeEnvGuard::set(temp_home.path());

        let db = Arc::new(Database::memory().expect("create database"));
        let service = ProxyService::new(db.clone());

        std::fs::create_dir_all(crate::gemini_config::get_gemini_dir()).unwrap();
        std::fs::write(get_gemini_env_path(), "GEMINI_API_KEY=fresh-live-token\n").unwrap();

        let db_current = Provider::with_id(
            "gemini-db-current".to_string(),
            "Gemini DB Current".to_string(),
            json!({
                "env": {
                    "GEMINI_API_KEY": "db-current-token"
                }
            }),
            None,
        );
        let local_current = Provider::with_id(
            "gemini-local-current".to_string(),
            "Gemini Local Current".to_string(),
            json!({
                "env": {
                    "GEMINI_API_KEY": "local-current-token"
                }
            }),
            None,
        );
        db.save_provider("gemini", &db_current)
            .expect("save db-current gemini provider");
        db.save_provider("gemini", &local_current)
            .expect("save local-current gemini provider");
        db.set_current_provider("gemini", &db_current.id)
            .expect("set db current gemini provider");
        crate::settings::set_current_provider(&AppType::Gemini, Some(&local_current.id))
            .expect("set local current gemini provider");

        use_ephemeral_app_proxy_port(db.as_ref(), "gemini");

        service
            .set_takeover_for_app("gemini", true)
            .await
            .expect("enable gemini takeover");
        service.stop().await.expect("stop proxy runtime");

        let updated_local = db
            .get_provider_by_id("gemini-local-current", "gemini")
            .expect("read local-current gemini provider")
            .expect("local-current gemini provider exists");
        let local_env = updated_local
            .settings_config
            .get("env")
            .and_then(Value::as_object)
            .expect("local-current provider env should exist");
        assert_eq!(
            local_env.get("GEMINI_API_KEY").and_then(Value::as_str),
            Some("fresh-live-token"),
            "takeover sync should follow the effective current provider from local settings"
        );

        let unchanged_db = db
            .get_provider_by_id("gemini-db-current", "gemini")
            .expect("read db-current gemini provider")
            .expect("db-current gemini provider exists");
        let db_env = unchanged_db
            .settings_config
            .get("env")
            .and_then(Value::as_object)
            .expect("db-current provider env should exist");
        assert_eq!(
            db_env.get("GEMINI_API_KEY").and_then(Value::as_str),
            Some("db-current-token"),
            "DB current provider should remain unchanged when local settings override it"
        );
    }

    #[tokio::test]
    #[serial]
    async fn foreground_runtime_start_and_stop_syncs_global_proxy_switch() {
        let temp_home = TempDir::new().expect("create temp home");
        let _home = TestHomeEnvGuard::set(temp_home.path());
        let db = Arc::new(Database::memory().expect("create database"));
        seed_proxy_flags_raw(&db, "claude", false, true);
        let service = ProxyService::new(db.clone());

        assert!(
            !service
                .get_global_config()
                .await
                .expect("read initial global proxy config")
                .proxy_enabled,
            "precondition: global proxy switch should start disabled"
        );

        let mut runtime_config = service.get_config().await.expect("get proxy config");
        runtime_config.listen_port = 0;
        service
            .start_with_runtime_config(runtime_config)
            .await
            .expect("start foreground proxy runtime");

        assert!(
            service
                .get_global_config()
                .await
                .expect("read global proxy config after start")
                .proxy_enabled,
            "starting the foreground proxy runtime should enable the persisted global proxy switch"
        );

        service.stop().await.expect("stop foreground proxy runtime");

        assert!(
            !service
                .get_global_config()
                .await
                .expect("read global proxy config after stop")
                .proxy_enabled,
            "stopping the foreground proxy runtime should disable the persisted global proxy switch"
        );
        assert_eq!(
            db.get_proxy_flags_sync("claude"),
            (false, false),
            "stopping the proxy runtime should also clear app auto failover"
        );
    }

    #[tokio::test]
    #[serial]
    async fn managed_external_runtime_does_not_publish_session_before_ready_signal() {
        let temp_home = TempDir::new().expect("create temp home");
        let _home = TestHomeEnvGuard::set(temp_home.path());
        let _env = ManagedRuntimeEnvGuard::set("test-managed-session-token");
        let db = Arc::new(Database::memory().expect("create database"));
        let service = ProxyService::new(db.clone());

        let mut runtime_config = service.get_config().await.expect("get proxy config");
        runtime_config.listen_port = 0;
        service
            .start_with_runtime_config(runtime_config)
            .await
            .expect("start proxy runtime");

        assert!(
            db.get_setting(PROXY_RUNTIME_SESSION_KEY)
                .expect("read runtime session")
                .is_none(),
            "managed external runtime should wait to publish its session until takeover is finished"
        );

        service.stop().await.expect("stop proxy runtime");
    }

    #[test]
    fn loads_per_app_managed_runtime_sessions() {
        let db = Arc::new(Database::memory().expect("create database"));
        db.set_setting(
            PROXY_RUNTIME_SESSION_KEY,
            &json!({
                "workers": {
                    "claude": {
                        "pid": std::process::id(),
                        "address": "127.0.0.1",
                        "port": 15721,
                        "started_at": chrono::Utc::now().to_rfc3339(),
                        "kind": "managed_external",
                        "session_token": "claude-token"
                    },
                    "codex": {
                        "pid": std::process::id(),
                        "address": "127.0.0.1",
                        "port": 15722,
                        "started_at": chrono::Utc::now().to_rfc3339(),
                        "kind": "managed_external",
                        "session_token": "codex-token"
                    }
                }
            })
            .to_string(),
        )
        .expect("write runtime sessions");
        let service = ProxyService::new(db);

        let claude = service
            .load_persisted_runtime_session_for_app(&AppType::Claude)
            .expect("claude session");
        let codex = service
            .load_persisted_runtime_session_for_app(&AppType::Codex)
            .expect("codex session");

        assert_eq!(claude.app_type.as_deref(), Some("claude"));
        assert_eq!(claude.port, 15721);
        assert_eq!(codex.app_type.as_deref(), Some("codex"));
        assert_eq!(codex.port, 15722);
    }

    #[test]
    fn loads_legacy_managed_runtime_session_only_from_single_session_shape() {
        let db = Arc::new(Database::memory().expect("create database"));
        let service = ProxyService::new(db.clone());
        db.set_setting(
            PROXY_RUNTIME_SESSION_KEY,
            &serde_json::to_string(&PersistedProxyRuntimeSession {
                pid: 4242,
                address: "127.0.0.1".to_string(),
                port: 15721,
                started_at: "2026-03-10T00:00:00Z".to_string(),
                kind: PersistedProxyRuntimeSessionKind::ManagedExternal,
                session_token: Some("legacy-token".to_string()),
                app_type: None,
            })
            .expect("serialize legacy runtime session"),
        )
        .expect("write legacy runtime session");

        assert!(
            service.load_legacy_persisted_runtime_session().is_some(),
            "single-session managed runtime marker should be recognized as legacy"
        );

        db.set_setting(
            PROXY_RUNTIME_SESSION_KEY,
            &json!({
                "workers": {
                    "claude": {
                        "pid": 4242,
                        "address": "127.0.0.1",
                        "port": 15721,
                        "started_at": "2026-03-10T00:00:00Z",
                        "kind": "managed_external",
                        "session_token": "daemon-token"
                    }
                }
            })
            .to_string(),
        )
        .expect("write daemon runtime sessions");

        assert!(
            service.load_legacy_persisted_runtime_session().is_none(),
            "daemon workers map must not be treated as legacy upgrade residue"
        );
    }

    #[tokio::test]
    async fn get_status_snapshot_does_not_clear_invalid_runtime_session() {
        let db = Arc::new(Database::memory().expect("create database"));
        let service = ProxyService::new(db.clone());

        db.set_setting(PROXY_RUNTIME_SESSION_KEY, "not-json")
            .expect("write invalid runtime session");

        let status = service.get_status_snapshot().await;
        assert!(!status.running);
        assert_eq!(
            db.get_setting(PROXY_RUNTIME_SESSION_KEY)
                .expect("read runtime session after snapshot status")
                .as_deref(),
            Some("not-json"),
            "snapshot status reads must not repair or clear persisted runtime state"
        );

        let _ = service.get_status().await;
        assert!(
            db.get_setting(PROXY_RUNTIME_SESSION_KEY)
                .expect("read runtime session after normal status")
                .is_none(),
            "normal status keeps the existing cleanup behavior"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn legacy_managed_runtime_cleanup_terminates_owned_unreachable_session() {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("bind unused legacy proxy status port");
        let port = listener
            .local_addr()
            .expect("read unused legacy proxy status port")
            .port();
        drop(listener);

        let mut command = std::process::Command::new("sleep");
        command.arg("30");
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child = command.spawn().expect("spawn detached legacy worker");
        let pid = child.id();
        let reaper = std::thread::spawn(move || child.wait());

        let db = Arc::new(Database::memory().expect("create database"));
        let service = ProxyService::new(db.clone());
        db.set_setting(
            PROXY_RUNTIME_SESSION_KEY,
            &serde_json::to_string(&PersistedProxyRuntimeSession {
                pid,
                address: "127.0.0.1".to_string(),
                port,
                started_at: "2026-03-10T00:00:00Z".to_string(),
                kind: PersistedProxyRuntimeSessionKind::ManagedExternal,
                session_token: Some("legacy-token".to_string()),
                app_type: None,
            })
            .expect("serialize legacy runtime session"),
        )
        .expect("write legacy runtime session");

        service
            .cleanup_legacy_managed_runtime_session_before_daemon_start()
            .await
            .expect("cleanup legacy owned worker");

        let stopped = !ProxyService::is_process_alive(pid);
        if !stopped {
            let _ = unsafe { libc::kill(pid as i32, libc::SIGKILL) };
        }
        let _ = reaper.join();

        assert!(
            stopped,
            "legacy owned managed worker should be stopped even when /status is unreachable"
        );
        assert!(
            db.get_setting(PROXY_RUNTIME_SESSION_KEY)
                .expect("read runtime session after cleanup")
                .is_none(),
            "legacy runtime marker should be cleared after cleanup"
        );
    }

    #[tokio::test]
    #[serial]
    async fn daemon_known_worker_takeover_does_not_bind_proxy_port_again() {
        let temp_home = TempDir::new().expect("create temp home");
        let _env = TestHomeEnvGuard::set(temp_home.path());
        std::fs::create_dir_all(
            get_claude_settings_path()
                .parent()
                .expect("claude settings parent dir"),
        )
        .expect("create ~/.claude");

        write_json_file(
            &get_claude_settings_path(),
            &json!({
                "env": {
                    "ANTHROPIC_BASE_URL": "https://api.anthropic.com",
                    "ANTHROPIC_AUTH_TOKEN": "live-token"
                }
            }),
        )
        .expect("seed claude live config");

        let db = Arc::new(Database::memory().expect("create database"));
        let service = ProxyService::new(db.clone());
        let provider = Provider::with_id(
            "claude-provider".to_string(),
            "Claude Provider".to_string(),
            json!({
                "env": {
                    "ANTHROPIC_BASE_URL": "https://api.anthropic.com",
                    "ANTHROPIC_AUTH_TOKEN": "provider-token"
                }
            }),
            None,
        );
        db.save_provider("claude", &provider)
            .expect("save claude provider");
        db.set_current_provider("claude", &provider.id)
            .expect("set current claude provider");

        let occupied = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("reserve daemon worker port");
        let occupied_port = occupied
            .local_addr()
            .expect("read occupied listener address")
            .port();
        db.set_app_proxy_preferred_port("claude", occupied_port)
            .expect("persist occupied preferred port");

        db.set_setting(
            PROXY_RUNTIME_SESSION_KEY,
            &json!({
                "workers": {
                    "claude": {
                        "pid": std::process::id(),
                        "address": "127.0.0.1",
                        "port": occupied_port,
                        "started_at": chrono::Utc::now().to_rfc3339(),
                        "kind": "managed_external",
                        "session_token": "daemon-token"
                    }
                }
            })
            .to_string(),
        )
        .expect("write daemon worker marker");

        service
            .enable_takeover_for_daemon_worker("claude", None)
            .await
            .expect("daemon-owned worker should skip a second bind attempt");

        let live: Value =
            read_json_file(&get_claude_settings_path()).expect("read claude live config");
        let expected_proxy_url = format!("http://127.0.0.1:{occupied_port}");
        assert_eq!(
            live.pointer("/env/ANTHROPIC_BASE_URL")
                .and_then(Value::as_str),
            Some(expected_proxy_url.as_str())
        );

        drop(occupied);
    }

    #[tokio::test]
    #[serial]
    async fn managed_external_runtime_publishes_session_when_ready_signal_is_sent() {
        let temp_home = TempDir::new().expect("create temp home");
        let _home = TestHomeEnvGuard::set(temp_home.path());
        let _env = ManagedRuntimeEnvGuard::set("test-managed-session-token");
        let db = Arc::new(Database::memory().expect("create database"));
        let service = ProxyService::new(db.clone());

        let mut runtime_config = service.get_config().await.expect("get proxy config");
        runtime_config.listen_port = 0;
        let info = service
            .start_with_runtime_config(runtime_config)
            .await
            .expect("start proxy runtime");

        service
            .publish_runtime_session_if_needed(&info)
            .expect("publish managed runtime session");

        let session: PersistedProxyRuntimeSession = serde_json::from_str(
            &db.get_setting(PROXY_RUNTIME_SESSION_KEY)
                .expect("read runtime session")
                .expect("persisted runtime session"),
        )
        .expect("parse runtime session");
        assert!(session.kind.is_managed_external());
        assert_eq!(
            session.session_token.as_deref(),
            Some("test-managed-session-token")
        );

        service.stop().await.expect("stop proxy runtime");
    }

    #[tokio::test]
    #[serial]
    async fn takeover_mutation_waits_for_shared_restore_guard() {
        let temp_home = TempDir::new().expect("create temp home");
        let _env = TestHomeEnvGuard::set(temp_home.path());
        std::fs::create_dir_all(
            get_claude_settings_path()
                .parent()
                .expect("claude settings parent dir"),
        )
        .expect("create claude settings dir");
        write_json_file(
            &get_claude_settings_path(),
            &json!({
                "env": {
                    "ANTHROPIC_API_KEY": "live-key"
                }
            }),
        )
        .expect("seed claude live config");

        let db = Arc::new(Database::init().expect("create database"));
        let provider = Provider::with_id(
            "claude-provider".to_string(),
            "Claude Provider".to_string(),
            json!({
                "env": {
                    "ANTHROPIC_API_KEY": "db-key"
                }
            }),
            Some("claude".to_string()),
        );
        db.save_provider("claude", &provider)
            .expect("save claude provider");
        db.set_current_provider("claude", &provider.id)
            .expect("set current claude provider");

        let service = ProxyService::new(db.clone());
        use_ephemeral_app_proxy_port(db.as_ref(), "claude");

        let guard = crate::services::state_coordination::acquire_restore_mutation_guard()
            .await
            .expect("acquire shared restore guard");
        let completed = Arc::new(AtomicBool::new(false));
        let completed_bg = Arc::clone(&completed);
        let service_bg = service.clone();
        let handle = tokio::spawn(async move {
            service_bg
                .set_takeover_for_app("claude", true)
                .await
                .expect("enable takeover after guard release");
            completed_bg.store(true, Ordering::SeqCst);
        });

        tokio::time::sleep(Duration::from_millis(150)).await;
        assert!(
            !completed.load(Ordering::SeqCst),
            "takeover mutation should wait behind the shared restore guard"
        );
        assert!(
            !handle.is_finished(),
            "spawned takeover task should still be blocked on the shared guard"
        );

        drop(guard);

        tokio::time::timeout(Duration::from_secs(5), handle)
            .await
            .expect("takeover task should complete after guard release")
            .expect("takeover task should succeed");
        assert!(
            completed.load(Ordering::SeqCst),
            "takeover mutation should complete once the shared guard is released"
        );

        service
            .set_takeover_for_app("claude", false)
            .await
            .expect("disable takeover for cleanup");
    }

    #[tokio::test]
    #[serial]
    async fn proxy_config_update_waits_for_shared_restore_guard() {
        let temp_home = TempDir::new().expect("create temp home");
        let _home = TestHomeEnvGuard::set(temp_home.path());
        let db = Arc::new(Database::memory().expect("create database"));
        let service = ProxyService::new(db.clone());

        let initial = service.get_config().await.expect("read initial config");
        let mut updated = initial.clone();
        updated.listen_port = if initial.listen_port == 15721 {
            15722
        } else {
            initial.listen_port.saturating_add(1)
        };
        let expected_port = updated.listen_port;

        let guard = crate::services::state_coordination::acquire_restore_mutation_guard()
            .await
            .expect("acquire shared restore guard");
        let completed = Arc::new(AtomicBool::new(false));
        let completed_bg = Arc::clone(&completed);
        let service_bg = service.clone();
        let handle = tokio::spawn(async move {
            service_bg
                .update_config(&updated)
                .await
                .expect("update proxy config after guard release");
            completed_bg.store(true, Ordering::SeqCst);
        });

        tokio::time::sleep(Duration::from_millis(150)).await;
        assert!(
            !completed.load(Ordering::SeqCst),
            "proxy config update should wait behind the shared restore guard"
        );
        assert!(
            !handle.is_finished(),
            "spawned config-update task should still be blocked on the shared guard"
        );

        drop(guard);

        tokio::time::timeout(Duration::from_secs(5), handle)
            .await
            .expect("config update task should complete after guard release")
            .expect("config update task should succeed");
        assert!(
            completed.load(Ordering::SeqCst),
            "proxy config update should complete once the shared guard is released"
        );

        assert_eq!(
            service
                .get_config()
                .await
                .expect("read config after guard release")
                .listen_port,
            expected_port
        );
    }

    #[tokio::test]
    #[serial]
    async fn managed_session_ready_info_accepts_persisted_session_without_status_probe() {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("bind unused proxy status port");
        let port = listener
            .local_addr()
            .expect("read unused proxy status port")
            .port();
        drop(listener);

        let db = Arc::new(Database::memory().expect("create database"));
        let service = ProxyService::new(db.clone());

        db.set_setting(
            PROXY_RUNTIME_SESSION_KEY,
            &serde_json::to_string(&PersistedProxyRuntimeSession {
                pid: 4242,
                address: "127.0.0.1".to_string(),
                port,
                started_at: "2026-03-10T00:00:00Z".to_string(),
                kind: PersistedProxyRuntimeSessionKind::ManagedExternal,
                session_token: Some("expected-session-token".to_string()),
                app_type: Some("claude".to_string()),
            })
            .expect("serialize runtime session"),
        )
        .expect("persist runtime session");

        let info = service
            .managed_session_ready_info(4242, "expected-session-token")
            .await
            .expect("persisted managed runtime marker should be treated as ready");

        assert_eq!(info.address, "127.0.0.1");
        assert_eq!(info.port, port);
        assert_eq!(info.started_at, "2026-03-10T00:00:00Z");
    }

    #[tokio::test]
    async fn managed_session_ready_info_prefers_matching_status_snapshot_when_available() {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("bind fake proxy status listener");
        let port = listener
            .local_addr()
            .expect("read fake proxy listener addr")
            .port();
        let status = serde_json::json!({
            "running": true,
            "address": "127.0.0.1",
            "port": port,
            "active_connections": 0,
            "total_requests": 0,
            "success_requests": 0,
            "failed_requests": 0,
            "success_rate": 0.0,
            "uptime_seconds": 12,
            "current_provider": null,
            "current_provider_id": null,
            "last_request_at": null,
            "last_error": null,
            "failover_count": 0,
            "managed_session_token": "expected-session-token"
        });

        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.expect("accept status request");
            let response = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                status.to_string().len(),
                status
            );
            use tokio::io::AsyncWriteExt;
            socket
                .write_all(response.as_bytes())
                .await
                .expect("write fake status response");
        });

        let db = Arc::new(Database::memory().expect("create database"));
        let service = ProxyService::new(db.clone());
        db.set_setting(
            PROXY_RUNTIME_SESSION_KEY,
            &serde_json::to_string(&PersistedProxyRuntimeSession {
                pid: 4242,
                address: "127.0.0.1".to_string(),
                port,
                started_at: "2026-03-10T00:00:00Z".to_string(),
                kind: PersistedProxyRuntimeSessionKind::ManagedExternal,
                session_token: Some("expected-session-token".to_string()),
                app_type: Some("claude".to_string()),
            })
            .expect("serialize runtime session"),
        )
        .expect("persist runtime session");

        let info = service
            .managed_session_ready_info(4242, "expected-session-token")
            .await
            .expect("matching external status should make the session ready");

        assert_eq!(info.address, "127.0.0.1");
        assert_eq!(info.port, port);

        server.await.expect("fake status server should finish");
    }

    #[tokio::test]
    async fn managed_session_ready_info_rejects_mismatched_status_snapshot() {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("bind fake proxy status listener");
        let port = listener
            .local_addr()
            .expect("read fake proxy listener addr")
            .port();
        let status = serde_json::json!({
            "running": true,
            "address": "127.0.0.1",
            "port": port,
            "active_connections": 0,
            "total_requests": 0,
            "success_requests": 0,
            "failed_requests": 0,
            "success_rate": 0.0,
            "uptime_seconds": 12,
            "current_provider": null,
            "current_provider_id": null,
            "last_request_at": null,
            "last_error": null,
            "failover_count": 0,
            "managed_session_token": "other-session-token"
        });

        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.expect("accept status request");
            let response = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                status.to_string().len(),
                status
            );
            use tokio::io::AsyncWriteExt;
            socket
                .write_all(response.as_bytes())
                .await
                .expect("write fake status response");
        });

        let db = Arc::new(Database::memory().expect("create database"));
        let service = ProxyService::new(db.clone());
        db.set_setting(
            PROXY_RUNTIME_SESSION_KEY,
            &serde_json::to_string(&PersistedProxyRuntimeSession {
                pid: 4242,
                address: "127.0.0.1".to_string(),
                port,
                started_at: "2026-03-10T00:00:00Z".to_string(),
                kind: PersistedProxyRuntimeSessionKind::ManagedExternal,
                session_token: Some("expected-session-token".to_string()),
                app_type: Some("claude".to_string()),
            })
            .expect("serialize runtime session"),
        )
        .expect("persist runtime session");

        assert!(
            service
                .managed_session_ready_info(4242, "expected-session-token")
                .await
                .is_none(),
            "startup should keep waiting when /status reports a different managed session token"
        );

        server.await.expect("fake status server should finish");
    }

    #[tokio::test]
    #[serial]
    async fn hot_updating_running_breaker_configs_refreshes_existing_breakers() {
        let temp_home = TempDir::new().expect("create temp home");
        let _home = TestHomeEnvGuard::set(temp_home.path());
        let db = Arc::new(Database::memory().expect("create database"));
        let service = ProxyService::new(db.clone());

        let provider = Provider::with_id(
            "p1".to_string(),
            "Provider One".to_string(),
            json!({}),
            None,
        );
        db.save_provider("claude", &provider)
            .expect("save provider");

        let mut app_proxy = db
            .get_proxy_config_for_app("claude")
            .await
            .expect("load app proxy config");
        app_proxy.circuit_failure_threshold = 1;
        app_proxy.circuit_timeout_seconds = 3600;
        db.update_proxy_config_for_app(app_proxy)
            .await
            .expect("persist initial breaker config");

        let mut runtime_config = service.get_config().await.expect("get proxy config");
        runtime_config.listen_port = 0;
        service
            .start_with_runtime_config(runtime_config)
            .await
            .expect("start proxy");

        let router = {
            let server_guard = service.runtime.server.read().await;
            server_guard
                .as_ref()
                .expect("running server")
                .provider_router()
        };

        router
            .record_result("p1", "claude", false, false, Some("fail".to_string()))
            .await
            .expect("open breaker");
        assert!(!router.allow_provider_request("p1", "claude").await.allowed);

        let updated = CircuitBreakerConfig {
            failure_threshold: 1,
            success_threshold: 2,
            timeout_seconds: 0,
            error_rate_threshold: 1.0,
            min_requests: u32::MAX,
        };
        db.update_circuit_breaker_config(&updated)
            .await
            .expect("persist updated breaker config");
        service
            .update_circuit_breaker_configs(updated)
            .await
            .expect("hot update running breaker config");

        let permit = router.allow_provider_request("p1", "claude").await;
        assert!(permit.allowed);
        assert!(permit.used_half_open_permit);

        service.stop().await.expect("stop proxy");
    }

    #[tokio::test]
    #[serial]
    async fn resetting_running_provider_breaker_clears_existing_breaker_state() {
        let temp_home = TempDir::new().expect("create temp home");
        let _home = TestHomeEnvGuard::set(temp_home.path());
        let db = Arc::new(Database::memory().expect("create database"));
        let service = ProxyService::new(db.clone());

        let provider = Provider::with_id(
            "p1".to_string(),
            "Provider One".to_string(),
            json!({}),
            None,
        );
        db.save_provider("claude", &provider)
            .expect("save provider");

        let mut app_proxy = db
            .get_proxy_config_for_app("claude")
            .await
            .expect("load app proxy config");
        app_proxy.circuit_failure_threshold = 1;
        app_proxy.circuit_timeout_seconds = 3600;
        db.update_proxy_config_for_app(app_proxy)
            .await
            .expect("persist breaker config");

        let mut runtime_config = service.get_config().await.expect("get proxy config");
        runtime_config.listen_port = 0;
        service
            .start_with_runtime_config(runtime_config)
            .await
            .expect("start proxy");

        let router = {
            let server_guard = service.runtime.server.read().await;
            server_guard
                .as_ref()
                .expect("running server")
                .provider_router()
        };

        router
            .record_result("p1", "claude", false, false, Some("fail".to_string()))
            .await
            .expect("open breaker");
        assert!(!router.allow_provider_request("p1", "claude").await.allowed);

        service
            .reset_provider_circuit_breaker("p1", "claude")
            .await
            .expect("reset running breaker");

        let permit = router.allow_provider_request("p1", "claude").await;
        assert!(permit.allowed);
        assert!(!permit.used_half_open_permit);

        service.stop().await.expect("stop proxy");
    }

    #[tokio::test]
    #[serial]
    async fn update_live_backup_from_provider_preserves_codex_mcp_servers() {
        let db = Arc::new(Database::memory().expect("init db"));
        let service = ProxyService::new(db.clone());

        db.save_live_backup(
            "codex",
            &serde_json::to_string(&json!({
                "auth": {
                    "OPENAI_API_KEY": "old-token"
                },
                "config": r#"model_provider = "any"
model = "gpt-4"

[model_providers.any]
base_url = "https://old.example/v1"

[mcp_servers.echo]
command = "npx"
args = ["echo-server"]
"#
            }))
            .expect("serialize seed backup"),
        )
        .await
        .expect("seed live backup");

        let provider = Provider::with_id(
            "p2".to_string(),
            "P2".to_string(),
            json!({
                "auth": {
                    "OPENAI_API_KEY": "new-token"
                },
                "config": r#"model_provider = "any"
model = "gpt-5"

[model_providers.any]
base_url = "https://new.example/v1"
"#
            }),
            None,
        );

        service
            .update_live_backup_from_provider("codex", &provider)
            .await
            .expect("update live backup");

        let backup = db
            .get_live_backup("codex")
            .await
            .expect("get live backup")
            .expect("backup exists");
        let stored: Value =
            serde_json::from_str(&backup.original_config).expect("parse backup json");
        let config = stored
            .get("config")
            .and_then(|v| v.as_str())
            .expect("config string");

        assert!(
            config.contains("[mcp_servers.echo]"),
            "existing Codex MCP section should survive proxy hot-switch backup update"
        );
        assert!(
            config.contains("https://new.example/v1"),
            "provider-specific base_url should still update to the new provider"
        );
    }

    #[tokio::test]
    #[serial]
    async fn update_live_backup_from_provider_removes_unified_bucket_when_disabled() {
        let temp_home = TempDir::new().expect("create temp home");
        let _env = TestHomeEnvGuard::set(temp_home.path());

        let db = Arc::new(Database::memory().expect("init db"));
        let service = ProxyService::new(db.clone());
        let mut provider = Provider::with_id(
            "official".to_string(),
            "OpenAI Official".to_string(),
            json!({
                "auth": {
                    "auth_mode": "chatgpt",
                    "tokens": { "access_token": "official-oauth-token" }
                },
                "config": "model = \"gpt-5.4\"\n"
            }),
            None,
        );
        provider.category = Some("official".to_string());

        db.save_live_backup(
            "codex",
            &serde_json::to_string(&json!({
                "auth": {
                    "auth_mode": "chatgpt",
                    "tokens": { "access_token": "official-oauth-token" }
                },
                "config": "[mcp_servers.echo]\ncommand = \"npx\"\n"
            }))
            .expect("serialize seed backup"),
        )
        .await
        .expect("seed live backup");

        let mut settings = crate::settings::get_settings();
        settings.unify_codex_session_history = true;
        crate::settings::update_settings(settings).expect("enable unified session history");
        service
            .update_live_backup_from_provider("codex", &provider)
            .await
            .expect("write enabled backup");

        let enabled = db
            .get_live_backup("codex")
            .await
            .expect("read enabled backup")
            .expect("enabled backup");
        let enabled: Value =
            serde_json::from_str(&enabled.original_config).expect("parse enabled backup");
        let enabled_config = enabled
            .get("config")
            .and_then(Value::as_str)
            .expect("enabled config");
        assert!(enabled_config.contains("model_provider = \"custom\""));
        assert!(enabled_config.contains("[model_providers.custom]"));
        assert!(enabled_config.contains("[mcp_servers.echo]"));

        let mut settings = crate::settings::get_settings();
        settings.unify_codex_session_history = false;
        crate::settings::update_settings(settings).expect("disable unified session history");
        service
            .update_live_backup_from_provider("codex", &provider)
            .await
            .expect("write disabled backup");

        let disabled = db
            .get_live_backup("codex")
            .await
            .expect("read disabled backup")
            .expect("disabled backup");
        let disabled: Value =
            serde_json::from_str(&disabled.original_config).expect("parse disabled backup");
        let disabled_config = disabled
            .get("config")
            .and_then(Value::as_str)
            .expect("disabled config");
        assert!(!disabled_config.contains("model_provider = \"custom\""));
        assert!(!disabled_config.contains("[model_providers.custom]"));
        assert!(disabled_config.contains("[mcp_servers.echo]"));
        assert_eq!(
            provider
                .settings_config
                .get("config")
                .and_then(Value::as_str),
            Some("model = \"gpt-5.4\"\n"),
            "the stored provider template must remain clean"
        );
    }

    #[test]
    #[serial]
    fn claude_initial_takeover_reconciles_provider_owned_env() {
        let temp_home = TempDir::new().expect("create temp home");
        let _env = TestHomeEnvGuard::set(temp_home.path());
        let service = ProxyService::new(Arc::new(Database::memory().expect("init db")));

        let mut codex_oauth = Provider::with_id(
            "codex-oauth".to_string(),
            "Codex".to_string(),
            json!({
                "env": {
                    "ANTHROPIC_MODEL": "gpt-5.6-sol",
                    "ANTHROPIC_DEFAULT_HAIKU_MODEL": "gpt-5.6-luna",
                    "ANTHROPIC_DEFAULT_SONNET_MODEL": "gpt-5.6-sol",
                    "ANTHROPIC_DEFAULT_OPUS_MODEL": "gpt-5.6-sol"
                }
            }),
            None,
        );
        codex_oauth.meta = Some(ProviderMeta {
            provider_type: Some("codex_oauth".to_string()),
            ..Default::default()
        });
        let mut live = json!({
            "env": {
                "CLAUDE_CODE_MAX_CONTEXT_TOKENS": "111",
                "CLAUDE_CODE_AUTO_COMPACT_WINDOW": "111",
                "ANTHROPIC_DEFAULT_FABLE_MODEL": "stale-fable[1M]",
                "CLAUDE_CODE_SUBAGENT_MODEL": "stale-subagent",
                "USER_LOCAL_SETTING": "preserve"
            }
        });

        service
            .rewrite_live_for_proxy(
                &AppType::Claude,
                &mut live,
                "http://127.0.0.1:15721",
                "http://127.0.0.1:15721/v1",
                Some(&codex_oauth),
            )
            .expect("rewrite Codex OAuth Claude live config");
        let env = env_object(&live);
        for key in CLAUDE_CONTEXT_WINDOW_ENV_KEYS {
            assert_eq!(
                env.get(key).and_then(Value::as_str),
                None,
                "{key} must not be injected when absent from the provider"
            );
        }
        assert_eq!(
            env.get("USER_LOCAL_SETTING").and_then(Value::as_str),
            Some("preserve")
        );

        let regular_provider = Provider::with_id(
            "regular".to_string(),
            "Regular".to_string(),
            json!({
                "env": {
                    "ANTHROPIC_BASE_URL": "https://api.example.com",
                    "ANTHROPIC_MODEL": "claude-sonnet-5"
                }
            }),
            None,
        );
        service
            .rewrite_live_for_proxy(
                &AppType::Claude,
                &mut live,
                "http://127.0.0.1:15721",
                "http://127.0.0.1:15721/v1",
                Some(&regular_provider),
            )
            .expect("rewrite regular Claude live config");
        let env = env_object(&live);
        for key in CLAUDE_CONTEXT_WINDOW_ENV_KEYS {
            assert!(
                !env.contains_key(key),
                "{key} must not leak into a regular provider takeover"
            );
        }
        assert!(
            !env.contains_key("ANTHROPIC_DEFAULT_FABLE_MODEL"),
            "the prior provider's Fable route must not leak into takeover"
        );
        assert!(
            !env.contains_key("CLAUDE_CODE_SUBAGENT_MODEL"),
            "the prior provider's Subagent route must not leak into takeover"
        );
        assert_eq!(
            env.get("USER_LOCAL_SETTING").and_then(Value::as_str),
            Some("preserve")
        );
    }

    #[test]
    #[serial]
    fn claude_failover_snapshot_reconciles_provider_owned_env() {
        let temp_home = TempDir::new().expect("create temp home");
        let _env = TestHomeEnvGuard::set(temp_home.path());
        let service = ProxyService::new(Arc::new(Database::memory().expect("init db")));
        let original_live = json!({
            "env": {
                "CLAUDE_CODE_MAX_CONTEXT_TOKENS": "372000",
                "CLAUDE_CODE_AUTO_COMPACT_WINDOW": "372000",
                "USER_LOCAL_SETTING": "preserve"
            }
        });

        let regular_provider = Provider::with_id(
            "regular".to_string(),
            "Regular".to_string(),
            json!({
                "env": {
                    "ANTHROPIC_BASE_URL": "https://api.example.com",
                    "ANTHROPIC_MODEL": "claude-sonnet-5",
                    "ANTHROPIC_DEFAULT_SONNET_MODEL": "provider-sonnet[1M]",
                    "ANTHROPIC_DEFAULT_FABLE_MODEL": "provider-fable",
                    "CLAUDE_CODE_SUBAGENT_MODEL": "provider-subagent"
                }
            }),
            None,
        );
        let regular_snapshot = service
            .build_failover_live_snapshot(&AppType::Claude, &original_live, &regular_provider)
            .expect("build regular Claude failover snapshot");
        let regular_env = env_object(&regular_snapshot);
        for key in CLAUDE_CONTEXT_WINDOW_ENV_KEYS {
            assert!(
                !regular_env.contains_key(key),
                "{key} must not leak from the previous provider"
            );
        }
        assert_eq!(
            regular_env
                .get("USER_LOCAL_SETTING")
                .and_then(Value::as_str),
            Some("preserve"),
            "unrelated local-only settings should retain generic merge semantics"
        );

        let mut codex_oauth = Provider::with_id(
            "codex-oauth".to_string(),
            "Codex".to_string(),
            json!({
                "env": {
                    "ANTHROPIC_MODEL": "gpt-5.6-sol",
                    "ANTHROPIC_DEFAULT_HAIKU_MODEL": "gpt-5.6-luna",
                    "ANTHROPIC_DEFAULT_SONNET_MODEL": "gpt-5.6-sol",
                    "ANTHROPIC_DEFAULT_OPUS_MODEL": "gpt-5.6-sol"
                }
            }),
            None,
        );
        codex_oauth.meta = Some(ProviderMeta {
            provider_type: Some("codex_oauth".to_string()),
            ..Default::default()
        });
        let codex_snapshot = service
            .build_failover_live_snapshot(&AppType::Claude, &json!({"env": {}}), &codex_oauth)
            .expect("build Codex OAuth failover snapshot");
        let codex_env = env_object(&codex_snapshot);
        for key in CLAUDE_CONTEXT_WINDOW_ENV_KEYS {
            assert_eq!(
                codex_env.get(key).and_then(Value::as_str),
                None,
                "{key} must not be injected when absent from the provider"
            );
        }
    }

    #[tokio::test]
    #[serial]
    async fn cached_claude_failover_snapshot_reconciles_current_provider_env() {
        let temp_home = TempDir::new().expect("create temp home");
        let _env = TestHomeEnvGuard::set(temp_home.path());
        let db = Arc::new(Database::memory().expect("init db"));
        let service = ProxyService::new(db.clone());

        let regular_provider = Provider::with_id(
            "regular".to_string(),
            "Regular".to_string(),
            json!({
                "env": {
                    "ANTHROPIC_BASE_URL": "https://api.example.com",
                    "ANTHROPIC_MODEL": "claude-sonnet-5",
                    "ANTHROPIC_DEFAULT_SONNET_MODEL": "provider-sonnet[1M]",
                    "ANTHROPIC_DEFAULT_FABLE_MODEL": "provider-fable",
                    "CLAUDE_CODE_SUBAGENT_MODEL": "provider-subagent"
                }
            }),
            None,
        );
        db.save_provider("claude", &regular_provider)
            .expect("save regular provider");
        db.save_failover_live_snapshot(
            "claude",
            &regular_provider.id,
            &serde_json::to_string(&json!({
                "env": {
                    "CLAUDE_CODE_MAX_CONTEXT_TOKENS": "372000",
                    "CLAUDE_CODE_AUTO_COMPACT_WINDOW": "372000",
                    "ANTHROPIC_DEFAULT_SONNET_MODEL": "stale-sonnet",
                    "ANTHROPIC_DEFAULT_FABLE_MODEL": "stale-fable",
                    "CLAUDE_CODE_SUBAGENT_MODEL": "stale-subagent",
                    "USER_LOCAL_SETTING": "preserve"
                }
            }))
            .expect("serialize stale regular snapshot"),
        )
        .await
        .expect("seed stale regular snapshot");

        let regular_snapshot = service
            .failover_live_snapshot_for_provider(&AppType::Claude, &regular_provider)
            .await
            .expect("load normalized regular snapshot");
        let regular_env = env_object(&regular_snapshot);
        for key in CLAUDE_CONTEXT_WINDOW_ENV_KEYS {
            assert!(
                !regular_env.contains_key(key),
                "{key} must be removed from a stale regular-provider cache"
            );
        }
        assert_eq!(
            regular_env
                .get("USER_LOCAL_SETTING")
                .and_then(Value::as_str),
            Some("preserve")
        );
        for (key, expected) in [
            ("ANTHROPIC_MODEL", "claude-sonnet-5"),
            ("ANTHROPIC_DEFAULT_SONNET_MODEL", "provider-sonnet[1M]"),
            ("ANTHROPIC_DEFAULT_FABLE_MODEL", "provider-fable"),
            ("CLAUDE_CODE_SUBAGENT_MODEL", "provider-subagent"),
        ] {
            assert_eq!(
                regular_env.get(key).and_then(Value::as_str),
                Some(expected),
                "{key} should be refreshed from the current provider"
            );
        }

        let persisted = db
            .get_failover_live_snapshot("claude", &regular_provider.id)
            .await
            .expect("read normalized cache")
            .expect("normalized cache should exist");
        let persisted: Value =
            serde_json::from_str(&persisted.config_json).expect("parse normalized cache");
        for key in CLAUDE_CONTEXT_WINDOW_ENV_KEYS {
            assert!(
                !env_object(&persisted).contains_key(key),
                "{key} should also be removed from the persisted cache"
            );
        }
        for (key, expected) in [
            ("ANTHROPIC_MODEL", "claude-sonnet-5"),
            ("ANTHROPIC_DEFAULT_SONNET_MODEL", "provider-sonnet[1M]"),
            ("ANTHROPIC_DEFAULT_FABLE_MODEL", "provider-fable"),
            ("CLAUDE_CODE_SUBAGENT_MODEL", "provider-subagent"),
        ] {
            assert_eq!(
                env_object(&persisted).get(key).and_then(Value::as_str),
                Some(expected),
                "{key} should also be refreshed in the persisted cache"
            );
        }

        let mut codex_oauth = Provider::with_id(
            "codex-oauth".to_string(),
            "Codex".to_string(),
            json!({
                "env": {
                    "ANTHROPIC_MODEL": "gpt-5.6-sol",
                    "ANTHROPIC_DEFAULT_HAIKU_MODEL": "gpt-5.6-luna",
                    "ANTHROPIC_DEFAULT_SONNET_MODEL": "gpt-5.6-sol",
                    "ANTHROPIC_DEFAULT_OPUS_MODEL": "gpt-5.6-sol"
                }
            }),
            None,
        );
        codex_oauth.meta = Some(ProviderMeta {
            provider_type: Some("codex_oauth".to_string()),
            ..Default::default()
        });
        db.save_provider("claude", &codex_oauth)
            .expect("save Codex OAuth provider");
        db.save_failover_live_snapshot(
            "claude",
            &codex_oauth.id,
            &serde_json::to_string(&json!({
                "env": {
                    "USER_LOCAL_SETTING": "preserve"
                }
            }))
            .expect("serialize stale Codex OAuth snapshot"),
        )
        .await
        .expect("seed stale Codex OAuth snapshot");

        let codex_snapshot = service
            .failover_live_snapshot_for_provider(&AppType::Claude, &codex_oauth)
            .await
            .expect("load normalized Codex OAuth snapshot");
        let codex_env = env_object(&codex_snapshot);
        for key in CLAUDE_CONTEXT_WINDOW_ENV_KEYS {
            assert_eq!(
                codex_env.get(key).and_then(Value::as_str),
                None,
                "{key} must not be injected when absent from the provider"
            );
        }
        assert_eq!(
            codex_env.get("USER_LOCAL_SETTING").and_then(Value::as_str),
            Some("preserve")
        );
    }

    #[test]
    #[serial]
    fn build_failover_snapshot_removes_stale_unified_bucket_when_disabled() {
        let temp_home = TempDir::new().expect("create temp home");
        let _env = TestHomeEnvGuard::set(temp_home.path());
        let service = ProxyService::new(Arc::new(Database::memory().expect("init db")));

        let mut provider = Provider::with_id(
            "official".to_string(),
            "OpenAI Official".to_string(),
            json!({
                "auth": {},
                "config": "model = \"gpt-5.4\"\n"
            }),
            None,
        );
        provider.category = Some("official".to_string());

        let stale_config = crate::codex_config::inject_codex_unified_session_bucket(
            "[mcp_servers.echo]\ncommand = \"npx\"\n",
        )
        .expect("build stale unified config");
        let original_live = json!({
            "auth": {
                "auth_mode": "chatgpt",
                "tokens": { "access_token": "official-oauth-token" },
                "OPENAI_API_KEY": "foreign-live-key"
            },
            "config": stale_config
        });

        let snapshot = service
            .build_failover_live_snapshot(&AppType::Codex, &original_live, &provider)
            .expect("build failover snapshot");
        let config = snapshot
            .get("config")
            .and_then(Value::as_str)
            .expect("snapshot config");
        assert!(!config.contains("model_provider = \"custom\""));
        assert!(!config.contains("[model_providers.custom]"));
        assert!(config.contains("[mcp_servers.echo]"));
        assert_eq!(
            snapshot
                .pointer("/auth/tokens/access_token")
                .and_then(Value::as_str),
            Some("official-oauth-token")
        );
        assert!(
            snapshot.pointer("/auth/OPENAI_API_KEY").is_none(),
            "official OAuth snapshot must not inherit a live API key"
        );
    }

    #[tokio::test]
    #[serial]
    async fn cached_codex_failover_snapshot_refreshes_provider_config_and_policy() {
        let temp_home = TempDir::new().expect("create temp home");
        let _env = TestHomeEnvGuard::set(temp_home.path());
        let db = Arc::new(Database::memory().expect("init db"));
        let service = ProxyService::new(db.clone());

        let mut provider = Provider::with_id(
            "official".to_string(),
            "OpenAI Official".to_string(),
            json!({ "auth": {}, "config": "model = \"gpt-5.6-sol\"\n" }),
            None,
        );
        provider.category = Some("official".to_string());
        db.save_provider("codex", &provider)
            .expect("save official provider");
        let stale_config = crate::codex_config::inject_codex_unified_session_bucket(
            "model = \"gpt-5.4\"\n\n[mcp_servers.echo]\ncommand = \"npx\"\n",
        )
        .expect("build stale unified config");
        db.save_failover_live_snapshot(
            "codex",
            &provider.id,
            &serde_json::to_string(&json!({
                "auth": {"OPENAI_API_KEY": "foreign-live-key"},
                "config": stale_config
            }))
                .expect("serialize stale snapshot"),
        )
        .await
        .expect("seed stale snapshot");

        let normalized = service
            .failover_live_snapshot_for_provider(&AppType::Codex, &provider)
            .await
            .expect("load normalized snapshot");
        let config = normalized
            .get("config")
            .and_then(Value::as_str)
            .expect("normalized config");
        assert!(!config.contains("model_provider = \"custom\""));
        assert!(!config.contains("[model_providers.custom]"));
        assert!(config.contains("model = \"gpt-5.6-sol\""));
        assert!(!config.contains("model = \"gpt-5.4\""));
        assert!(config.contains("[mcp_servers.echo]"));
        assert!(
            normalized.pointer("/auth/OPENAI_API_KEY").is_none(),
            "cached failover snapshot must drop a key absent from provider settings"
        );

        let cached = db
            .get_failover_live_snapshot("codex", &provider.id)
            .await
            .expect("read normalized cache")
            .expect("normalized cache");
        let cached_value: Value =
            serde_json::from_str(&cached.config_json).expect("parse refreshed cache");
        let cached_config = cached_value
            .get("config")
            .and_then(Value::as_str)
            .expect("cached config");
        assert!(!cached_config.contains("model_provider = \"custom\""));
        assert!(cached_config.contains("model = \"gpt-5.6-sol\""));
        assert!(cached_config.contains("[mcp_servers.echo]"));
        assert!(!cached.config_json.contains("foreign-live-key"));
    }

    #[tokio::test]
    #[serial]
    async fn restore_codex_live_backup_applies_current_unified_session_policy() {
        let temp_home = TempDir::new().expect("create temp home");
        let _env = TestHomeEnvGuard::set(temp_home.path());
        let db = Arc::new(Database::memory().expect("init db"));
        let service = ProxyService::new(db.clone());

        let mut provider = Provider::with_id(
            "official".to_string(),
            "OpenAI Official".to_string(),
            json!({ "auth": {}, "config": "model = \"gpt-5.4\"\n" }),
            None,
        );
        provider.category = Some("official".to_string());
        db.save_provider("codex", &provider)
            .expect("save official provider");
        db.set_current_provider("codex", &provider.id)
            .expect("set current provider");

        let stale_config = crate::codex_config::inject_codex_unified_session_bucket(
            "[mcp_servers.echo]\ncommand = \"npx\"\n",
        )
        .expect("build stale unified config");
        db.save_live_backup(
            "codex",
            &serde_json::to_string(&json!({
                "auth": {
                    "auth_mode": "chatgpt",
                    "tokens": { "access_token": "official-oauth-token" }
                },
                "config": stale_config
            }))
            .expect("serialize stale backup"),
        )
        .await
        .expect("seed stale live backup");

        service
            .restore_live_config_for_app(&AppType::Codex)
            .await
            .expect("restore live backup");
        let restored = service.read_codex_live().expect("read restored config");
        let config = restored
            .get("config")
            .and_then(Value::as_str)
            .expect("restored config text");
        assert!(!config.contains("model_provider = \"custom\""));
        assert!(!config.contains("[model_providers.custom]"));
        assert!(config.contains("[mcp_servers.echo]"));
    }

    #[tokio::test]
    #[serial]
    async fn codex_takeover_preserves_oauth_auth_when_provider_category_is_misclassified() {
        let temp_home = TempDir::new().expect("create temp home");
        let _env = TestHomeEnvGuard::set(temp_home.path());
        crate::settings::update_settings(crate::settings::AppSettings {
            preserve_codex_official_auth_on_switch: false,
            ..Default::default()
        })
        .expect("disable direct-switch Codex official auth preservation");

        let oauth_auth = json!({
            "auth_mode": "chatgpt",
            "tokens": {
                "id_token": "oauth-id",
                "access_token": "oauth-access"
            }
        });
        crate::codex_config::write_codex_live_atomic(
            &oauth_auth,
            Some(
                r#"model_provider = "deepseek"
model = "deepseek-v4-flash"

[model_providers.deepseek]
name = "DeepSeek"
base_url = "https://api.deepseek.com/v1"
wire_api = "responses"
"#,
            ),
        )
        .expect("seed live Codex OAuth config");
        let original_auth =
            std::fs::read(get_codex_auth_path()).expect("read seeded Codex auth.json");

        let db = Arc::new(Database::memory().expect("create database"));
        let service = ProxyService::new(db.clone());
        let mut provider = Provider::with_id(
            "deepseek".to_string(),
            "DeepSeek".to_string(),
            json!({
                "auth": {
                    "OPENAI_API_KEY": "deepseek-key"
                },
                "config": r#"model_provider = "deepseek"
model = "deepseek-v4-flash"

[model_providers.deepseek]
name = "DeepSeek"
base_url = "https://api.deepseek.com/v1"
wire_api = "responses"
"#,
                "modelCatalog": {
                    "models": [
                        {
                            "model": "deepseek-v4-flash",
                            "displayName": "DeepSeek V4 Flash"
                        }
                    ]
                }
            }),
            None,
        );
        provider.category = Some("official".to_string());
        db.save_provider("codex", &provider)
            .expect("save misclassified Codex provider");
        db.set_current_provider("codex", &provider.id)
            .expect("set database current Codex provider");
        crate::settings::set_current_provider(&AppType::Codex, Some(&provider.id))
            .expect("set effective current Codex provider");

        service
            .enable_takeover_for_app_unlocked_with_options(
                &AppType::Codex,
                None,
                EnableTakeoverOptions {
                    runtime_already_known: true,
                    ..Default::default()
                },
            )
            .await
            .expect("enable Codex takeover");

        let taken_over_auth =
            std::fs::read(get_codex_auth_path()).expect("read taken-over Codex auth.json");
        assert_eq!(
            taken_over_auth, original_auth,
            "takeover must leave the OAuth auth.json byte-identical regardless of the direct-switch setting"
        );

        let live_config =
            std::fs::read_to_string(get_codex_config_path()).expect("read Codex config.toml");
        assert!(
            live_config.contains(PROXY_TOKEN_PLACEHOLDER),
            "the proxy placeholder should move into config.toml"
        );
        assert!(
            live_config.contains("model_catalog_json"),
            "takeover should retain the provider model catalog projection"
        );
        let generated_catalog: Value =
            read_json_file(&crate::codex_config::get_codex_model_catalog_path())
                .expect("read generated Codex model catalog");
        assert_eq!(
            generated_catalog
                .pointer("/models/0/slug")
                .and_then(Value::as_str),
            Some("deepseek-v4-flash")
        );
    }

    #[test]
    #[serial]
    fn codex_takeover_preserves_oauth_when_direct_switch_preservation_is_disabled() {
        let temp_home = TempDir::new().expect("create temp home");
        let _env = TestHomeEnvGuard::set(temp_home.path());
        crate::settings::update_settings(crate::settings::AppSettings {
            preserve_codex_official_auth_on_switch: false,
            ..Default::default()
        })
        .expect("disable direct-switch Codex official auth preservation");

        let service = ProxyService::new(Arc::new(Database::memory().expect("create database")));
        let oauth_auth = json!({
            "auth_mode": "chatgpt",
            "tokens": {
                "id_token": "oauth-id",
                "access_token": "oauth-access"
            }
        });
        crate::codex_config::write_codex_live_atomic(
            &oauth_auth,
            Some(
                r#"model_provider = "deepseek"

[model_providers.deepseek]
base_url = "https://api.deepseek.com/v1"
wire_api = "responses"
"#,
            ),
        )
        .expect("seed live Codex OAuth config");

        let mut provider = Provider::with_id(
            "deepseek".to_string(),
            "DeepSeek".to_string(),
            json!({}),
            None,
        );
        provider.category = Some("cn_official".to_string());
        service
            .write_codex_takeover_live_for_provider(
                &json!({
                    "auth": {
                        "OPENAI_API_KEY": PROXY_TOKEN_PLACEHOLDER
                    },
                    "config": r#"model_provider = "deepseek"

[model_providers.deepseek]
base_url = "http://127.0.0.1:15721/v1"
wire_api = "responses"
"#
                }),
                Some(&provider),
            )
            .expect("write Codex takeover with direct-switch preservation disabled");

        let live_auth: Value = read_json_file(&get_codex_auth_path()).expect("read live auth");
        assert_eq!(
            live_auth, oauth_auth,
            "takeover must preserve OAuth independently of the direct-switch setting"
        );
        let live_config =
            std::fs::read_to_string(get_codex_config_path()).expect("read live config");
        assert!(
            live_config.contains("experimental_bearer_token"),
            "takeover should move the proxy placeholder into config.toml"
        );
        assert!(
            live_config.contains(PROXY_TOKEN_PLACEHOLDER),
            "takeover config should carry the proxy placeholder"
        );
    }

    #[test]
    #[serial]
    fn codex_custom_provider_live_write_preserves_oauth_auth_json() {
        let temp_home = TempDir::new().expect("create temp home");
        let _env = TestHomeEnvGuard::set(temp_home.path());
        crate::settings::update_settings(crate::settings::AppSettings {
            preserve_codex_official_auth_on_switch: true,
            ..Default::default()
        })
        .expect("enable Codex official auth preservation");

        let db = Arc::new(Database::memory().expect("init db"));
        let service = ProxyService::new(db);
        let oauth_auth = json!({
            "auth_mode": "chatgpt",
            "tokens": {
                "id_token": "oauth-id",
                "access_token": "oauth-access"
            }
        });
        crate::codex_config::write_codex_live_atomic(
            &oauth_auth,
            Some(
                r#"model_provider = "openai"
model = "gpt-5.4"
"#,
            ),
        )
        .expect("seed live OAuth auth");

        let mut provider = Provider::with_id(
            "rightcode".to_string(),
            "RightCode".to_string(),
            json!({
                "auth": {
                    "OPENAI_API_KEY": "rightcode-key"
                },
                "config": r#"model_provider = "rightcode"
model = "gpt-5.4"

[model_providers.rightcode]
name = "RightCode"
base_url = "https://rightcode.example/v1"
wire_api = "responses"
"#,
                "modelCatalog": {
                    "models": [
                        {
                            "model": "rightcode-fast",
                            "displayName": "RightCode Fast",
                            "contextWindow": "64000"
                        }
                    ]
                }
            }),
            None,
        );
        provider.category = Some("custom".to_string());
        write_json_file(
            &crate::codex_config::get_codex_config_dir().join("models_cache.json"),
            &json!({
                "models": [
                    {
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
                        "service_tiers": [],
                        "availability_nux": {
                            "message": "GPT-5.5 is now available."
                        },
                        "upgrade": {
                            "target": "gpt-5.5"
                        },
                        "context_window": 272000,
                        "max_context_window": 272000
                    }
                ]
            }),
        )
        .expect("seed Codex model cache");
        let takeover_settings = json!({
            "auth": {
                "OPENAI_API_KEY": PROXY_TOKEN_PLACEHOLDER
            },
            "config": r#"model_provider = "rightcode"
model = "gpt-5.4"

[model_providers.rightcode]
name = "RightCode"
base_url = "http://127.0.0.1:15721/v1"
wire_api = "responses"
"#
        });

        service
            .write_codex_live_for_provider(&takeover_settings, Some(&provider))
            .expect("write provider-driven Codex live config");

        let live_auth: Value = read_json_file(&get_codex_auth_path()).expect("read live auth");
        assert_eq!(
            live_auth, oauth_auth,
            "third-party Codex proxy writes must not overwrite ChatGPT OAuth login state"
        );

        let live_config =
            std::fs::read_to_string(get_codex_config_path()).expect("read live config");
        assert!(
            live_config.contains("experimental_bearer_token"),
            "proxy placeholder should move into config.toml instead of auth.json"
        );
        assert!(
            live_config.contains(PROXY_TOKEN_PLACEHOLDER),
            "live config should carry the proxy placeholder token"
        );
        assert!(
            live_config.contains("model_catalog_json"),
            "provider-aware proxy writes should project the provider model catalog"
        );
        let generated_catalog: Value =
            read_json_file(&crate::codex_config::get_codex_model_catalog_path())
                .expect("read generated Codex model catalog");
        assert_eq!(
            generated_catalog
                .pointer("/models/0/slug")
                .and_then(Value::as_str),
            Some("rightcode-fast")
        );
    }

    #[test]
    #[serial]
    fn codex_proxy_route_preserves_native_login_even_when_direct_preserve_is_disabled() {
        let temp_home = TempDir::new().expect("create temp home");
        let _env = TestHomeEnvGuard::set(temp_home.path());

        let db = Arc::new(Database::memory().expect("init db"));
        let service = ProxyService::new(db);
        let oauth_auth = json!({
            "auth_mode": "chatgpt",
            "tokens": {
                "id_token": "oauth-id",
                "access_token": "oauth-access"
            }
        });
        crate::codex_config::write_codex_live_atomic(
            &oauth_auth,
            Some(
                r#"model_provider = "openai"
model = "gpt-5.4"
"#,
            ),
        )
        .expect("seed live OAuth auth");

        let mut provider = Provider::with_id(
            "rightcode".to_string(),
            "RightCode".to_string(),
            json!({
                "auth": {
                    "OPENAI_API_KEY": "rightcode-key"
                },
                "config": r#"model_provider = "rightcode"
model = "gpt-5.4"

[model_providers.rightcode]
name = "RightCode"
base_url = "https://rightcode.example/v1"
wire_api = "responses"
"#
            }),
            None,
        );
        provider.category = Some("custom".to_string());
        let takeover_settings = json!({
            "auth": {
                "OPENAI_API_KEY": PROXY_TOKEN_PLACEHOLDER
            },
            "config": r#"model_provider = "rightcode"
model = "gpt-5.4"

[model_providers.rightcode]
name = "RightCode"
base_url = "http://127.0.0.1:15721/v1"
wire_api = "responses"
"#
        });

        service
            .write_codex_live_for_provider(&takeover_settings, Some(&provider))
            .expect("write provider-driven Codex live config");

        let live_auth: Value = read_json_file(&get_codex_auth_path()).expect("read live auth");
        assert_eq!(live_auth, oauth_auth);
        let live_config =
            std::fs::read_to_string(get_codex_config_path()).expect("read live config");
        assert_eq!(
            crate::codex_config::extract_codex_experimental_bearer_token(&live_config).as_deref(),
            Some(PROXY_TOKEN_PLACEHOLDER)
        );
    }

    #[test]
    #[serial]
    fn codex_config_only_restore_preserves_oauth_auth_json() {
        let temp_home = TempDir::new().expect("create temp home");
        let _env = TestHomeEnvGuard::set(temp_home.path());

        let service = ProxyService::new(Arc::new(Database::memory().expect("init db")));
        let oauth_auth = json!({
            "auth_mode": "chatgpt",
            "tokens": {
                "id_token": "oauth-id",
                "access_token": "oauth-access"
            }
        });
        crate::codex_config::write_codex_live_atomic(
            &oauth_auth,
            Some(
                r#"model_provider = "openai"
model = "gpt-5.4"
"#,
            ),
        )
        .expect("seed live OAuth auth");

        service
            .write_codex_live(&json!({
                "config": r#"model_provider = "custom"

[model_providers.custom]
base_url = "https://custom.example/v1"
"#
            }))
            .expect("write config-only Codex live config");

        let live_auth: Value = read_json_file(&get_codex_auth_path()).expect("read live auth");
        assert_eq!(
            live_auth, oauth_auth,
            "config-only Codex restores must not delete ChatGPT OAuth login state"
        );
    }

    #[test]
    #[serial]
    fn codex_config_placeholder_marks_live_taken_over() {
        let live = json!({
            "auth": {
                "auth_mode": "chatgpt",
                "tokens": {
                    "access_token": "oauth-access"
                }
            },
            "config": r#"model_provider = "rightcode"
model = "gpt-5.4"

[model_providers.rightcode]
name = "RightCode"
base_url = "http://127.0.0.1:15721/v1"
wire_api = "responses"
experimental_bearer_token = "PROXY_MANAGED"
"#
        });

        assert!(
            ProxyService::is_codex_live_taken_over(&live),
            "config.toml proxy placeholder should mark Codex live config as taken over"
        );
    }

    #[test]
    #[serial]
    fn codex_takeover_cleanup_removes_config_placeholder_without_touching_oauth_auth() {
        let temp_home = TempDir::new().expect("create temp home");
        let _env = TestHomeEnvGuard::set(temp_home.path());

        let service = ProxyService::new(Arc::new(Database::memory().expect("init db")));
        let oauth_auth = json!({
            "auth_mode": "chatgpt",
            "tokens": {
                "id_token": "oauth-id",
                "access_token": "oauth-access"
            }
        });
        crate::codex_config::write_codex_live_atomic(
            &oauth_auth,
            Some(
                r#"model_provider = "rightcode"
model = "gpt-5.4"

[model_providers.rightcode]
name = "RightCode"
base_url = "http://127.0.0.1:15721/v1"
wire_api = "responses"
experimental_bearer_token = "PROXY_MANAGED"
"#,
            ),
        )
        .expect("seed taken-over Codex live config");

        assert!(
            service.detect_takeover_in_live_config_for_app(&AppType::Codex),
            "config.toml proxy placeholder should be detected before cleanup"
        );

        service
            .clear_stale_takeover_from_live_config(&AppType::Codex)
            .expect("clear stale Codex takeover");

        let live_auth: Value = read_json_file(&get_codex_auth_path()).expect("read live auth");
        assert_eq!(
            live_auth, oauth_auth,
            "cleanup should preserve ChatGPT OAuth auth.json"
        );

        let live_config =
            std::fs::read_to_string(get_codex_config_path()).expect("read live config");
        assert!(
            !live_config.contains(PROXY_TOKEN_PLACEHOLDER),
            "cleanup should remove config.toml proxy bearer placeholder"
        );
        assert!(
            !live_config.contains("http://127.0.0.1:15721"),
            "cleanup should remove local proxy base_url"
        );
    }

    #[test]
    #[serial]
    fn codex_takeover_write_without_provider_preserves_oauth_auth_json() {
        let temp_home = TempDir::new().expect("create temp home");
        let _env = TestHomeEnvGuard::set(temp_home.path());
        crate::settings::update_settings(crate::settings::AppSettings {
            preserve_codex_official_auth_on_switch: true,
            ..Default::default()
        })
        .expect("enable Codex official auth preservation");

        let service = ProxyService::new(Arc::new(Database::memory().expect("init db")));
        let oauth_auth = json!({
            "auth_mode": "chatgpt",
            "tokens": {
                "id_token": "oauth-id",
                "access_token": "oauth-access"
            }
        });
        crate::codex_config::write_codex_live_atomic(
            &oauth_auth,
            Some(
                r#"model_provider = "openai"
model = "gpt-5.4"
"#,
            ),
        )
        .expect("seed live OAuth auth");

        service
            .write_codex_takeover_live_for_provider(
                &json!({
                    "auth": {
                        "OPENAI_API_KEY": PROXY_TOKEN_PLACEHOLDER
                    },
                    "config": r#"model_provider = "rightcode"
model = "gpt-5.4"

[model_providers.rightcode]
name = "RightCode"
base_url = "http://127.0.0.1:15721/v1"
wire_api = "responses"
"#
                }),
                None,
            )
            .expect("write takeover config without provider");

        let live_auth: Value = read_json_file(&get_codex_auth_path()).expect("read live auth");
        assert_eq!(
            live_auth, oauth_auth,
            "provider-less takeover write should not overwrite ChatGPT OAuth auth.json"
        );

        let live_config =
            std::fs::read_to_string(get_codex_config_path()).expect("read live config");
        assert!(
            live_config.contains(PROXY_TOKEN_PLACEHOLDER),
            "proxy placeholder should be carried by config.toml"
        );
    }

    #[test]
    #[serial]
    fn codex_takeover_write_without_provider_preserves_oauth_when_direct_switch_setting_disabled() {
        let temp_home = TempDir::new().expect("create temp home");
        let _env = TestHomeEnvGuard::set(temp_home.path());
        crate::settings::update_settings(crate::settings::AppSettings {
            preserve_codex_official_auth_on_switch: false,
            ..Default::default()
        })
        .expect("disable direct-switch Codex official auth preservation");

        let service = ProxyService::new(Arc::new(Database::memory().expect("init db")));
        let oauth_auth = json!({
            "auth_mode": "chatgpt",
            "tokens": {
                "id_token": "oauth-id",
                "access_token": "oauth-access"
            }
        });
        crate::codex_config::write_codex_live_atomic(
            &oauth_auth,
            Some(
                r#"model_provider = "openai"
model = "gpt-5.4"
"#,
            ),
        )
        .expect("seed live OAuth auth");

        service
            .write_codex_takeover_live_for_provider(
                &json!({
                    "auth": {
                        "OPENAI_API_KEY": PROXY_TOKEN_PLACEHOLDER
                    },
                    "config": r#"model_provider = "rightcode"
model = "gpt-5.4"

[model_providers.rightcode]
name = "RightCode"
base_url = "http://127.0.0.1:15721/v1"
wire_api = "responses"
"#
                }),
                None,
            )
            .expect("write takeover config without provider");

        let live_auth: Value = read_json_file(&get_codex_auth_path()).expect("read live auth");
        assert_eq!(
            live_auth, oauth_auth,
            "provider-less takeover must preserve OAuth independently of the direct-switch setting"
        );

        let live_config =
            std::fs::read_to_string(get_codex_config_path()).expect("read live config");
        assert!(
            live_config.contains("experimental_bearer_token"),
            "provider-less takeover should move the placeholder into config.toml"
        );
        assert!(
            live_config.contains(PROXY_TOKEN_PLACEHOLDER),
            "provider-less takeover config should carry the proxy placeholder"
        );
    }

    #[test]
    #[serial]
    fn codex_empty_auth_restore_preserves_existing_auth_json() {
        let temp_home = TempDir::new().expect("create temp home");
        let _env = TestHomeEnvGuard::set(temp_home.path());

        let service = ProxyService::new(Arc::new(Database::memory().expect("init db")));
        let official_auth = json!({
            "auth_mode": "chatgpt",
            "tokens": {
                "access_token": "oauth-access"
            }
        });
        crate::codex_config::write_codex_live_atomic(
            &official_auth,
            Some(
                r#"model_provider = "openai"
model = "gpt-5.4"
"#,
            ),
        )
        .expect("seed live OAuth auth");

        service
            .write_codex_live(&json!({
                "auth": {},
                "config": r#"model_provider = "rightcode"
model = "gpt-5.4"

[model_providers.rightcode]
name = "RightCode"
base_url = "https://rightcode.example/v1"
wire_api = "responses"
"#
            }))
            .expect("restore Codex live config with empty auth");

        let restored_auth: Value =
            read_json_file(&get_codex_auth_path()).expect("read preserved Codex auth");
        assert_eq!(
            restored_auth, official_auth,
            "empty auth restore must preserve a native login created while takeover was active"
        );
        let live_config =
            std::fs::read_to_string(get_codex_config_path()).expect("read live config");
        assert!(
            live_config.contains("model_provider = \"rightcode\""),
            "config.toml should still be restored when auth is empty"
        );
    }

    #[tokio::test]
    #[serial]
    async fn hot_switch_codex_provider_refreshes_restore_backup_to_selected_provider() {
        let temp_home = TempDir::new().expect("create temp home");
        let _env = TestHomeEnvGuard::set(temp_home.path());

        let db = Arc::new(Database::memory().expect("init db"));
        let service = ProxyService::new(db.clone());

        let provider_a = Provider::with_id(
            "a".to_string(),
            "RightCode".to_string(),
            json!({
                "auth": {
                    "OPENAI_API_KEY": "rightcode-key"
                },
                "config": r#"model_provider = "rightcode"
model = "gpt-5.4"

[model_providers.rightcode]
name = "RightCode"
base_url = "https://rightcode.example/v1"
wire_api = "responses"
requires_openai_auth = true
"#
            }),
            None,
        );
        let provider_b = Provider::with_id(
            "b".to_string(),
            "AiHubMix".to_string(),
            json!({
                "auth": {
                    "OPENAI_API_KEY": "aihubmix-key"
                },
                "config": r#"model_provider = "aihubmix"
model = "gpt-5.4"

[model_providers.aihubmix]
name = "AiHubMix"
base_url = "https://aihubmix.example/v1"
wire_api = "responses"
requires_openai_auth = true
"#
            }),
            None,
        );

        db.save_provider("codex", &provider_a)
            .expect("save provider a");
        db.save_provider("codex", &provider_b)
            .expect("save provider b");
        db.set_current_provider("codex", "a")
            .expect("set current provider");
        crate::settings::set_current_provider(&AppType::Codex, Some("a"))
            .expect("set local current provider");
        let original_backup = json!({
            "auth": {
                "OPENAI_API_KEY": "rightcode-key"
            },
            "config": r#"model_provider = "rightcode"
model = "gpt-5.4"
local_only = "kept"

[model_providers.rightcode]
name = "RightCode"
base_url = "https://rightcode.example/v1"
wire_api = "responses"
requires_openai_auth = true
"#
        });
        db.save_live_backup(
            "codex",
            &serde_json::to_string(&original_backup).expect("serialize provider a"),
        )
        .await
        .expect("seed live backup");
        service
            .write_codex_live(&json!({
                "auth": {
                    "OPENAI_API_KEY": PROXY_TOKEN_PLACEHOLDER
                },
                "config": r#"model_provider = "rightcode"
model = "gpt-5.4"

[model_providers.rightcode]
name = "RightCode"
base_url = "http://127.0.0.1:15721/v1"
wire_api = "responses"
requires_openai_auth = true
"#
            }))
            .expect("seed taken-over Codex live config");

        service
            .hot_switch_provider("codex", "b")
            .await
            .expect("hot switch Codex provider");

        let backup = db
            .get_live_backup("codex")
            .await
            .expect("get live backup")
            .expect("backup exists");
        let stored_backup: Value =
            serde_json::from_str(&backup.original_config).expect("parse backup json");
        assert_eq!(
            stored_backup
                .get("auth")
                .and_then(|auth| auth.get("OPENAI_API_KEY"))
                .and_then(Value::as_str),
            Some("aihubmix-key"),
            "hot switch should refresh the restore backup auth to the selected provider"
        );
        let backup_config = stored_backup
            .get("config")
            .and_then(Value::as_str)
            .expect("backup config string");
        let parsed_backup: toml::Value =
            toml::from_str(backup_config).expect("parse backup config");
        assert_eq!(
            parsed_backup.get("model_provider").and_then(|v| v.as_str()),
            Some("aihubmix"),
            "hot switch should refresh the restore backup config to the selected provider"
        );
        assert_eq!(
            parsed_backup.get("local_only").and_then(|v| v.as_str()),
            None,
            "Codex restore backups should be rebuilt from the selected provider instead of retaining unrelated local-only fields"
        );
        let backup_model_providers = parsed_backup
            .get("model_providers")
            .and_then(|v| v.as_table())
            .expect("backup model_providers");
        assert!(
            backup_model_providers.get("rightcode").is_none(),
            "hot switch should remove stale provider-owned config sections from the restore backup"
        );
        assert_eq!(
            backup_model_providers
                .get("aihubmix")
                .and_then(|v| v.get("base_url"))
                .and_then(|v| v.as_str()),
            Some("https://aihubmix.example/v1"),
            "hot switch should keep the selected provider config section in the restore backup"
        );

        let snapshot = db
            .get_failover_live_snapshot("codex", "b")
            .await
            .expect("get Codex failover snapshot")
            .expect("snapshot exists");
        let stored: Value =
            serde_json::from_str(&snapshot.config_json).expect("parse snapshot json");
        assert_eq!(
            stored
                .get("auth")
                .and_then(|auth| auth.get("OPENAI_API_KEY"))
                .and_then(Value::as_str),
            Some("aihubmix-key")
        );
        let snapshot_config = stored
            .get("config")
            .and_then(Value::as_str)
            .expect("snapshot config string");
        let parsed_snapshot: toml::Value =
            toml::from_str(snapshot_config).expect("parse snapshot config");
        assert_eq!(
            parsed_snapshot
                .get("model_provider")
                .and_then(|v| v.as_str()),
            Some("aihubmix"),
            "provider-derived snapshot should preserve the selected provider template"
        );
        let snapshot_model_providers = parsed_snapshot
            .get("model_providers")
            .and_then(|v| v.as_table())
            .expect("snapshot model_providers");
        assert_eq!(
            snapshot_model_providers
                .get("aihubmix")
                .and_then(|v| v.get("base_url"))
                .and_then(|v| v.as_str()),
            Some("https://aihubmix.example/v1"),
            "selected provider id should point at the hot-switched provider endpoint"
        );

        let live = service.read_codex_live().expect("read Codex live config");
        let live_config = live
            .get("config")
            .and_then(Value::as_str)
            .expect("live config string");
        let parsed_live: toml::Value = toml::from_str(live_config).expect("parse live config");
        assert_eq!(
            parsed_live.get("model_provider").and_then(|v| v.as_str()),
            Some("aihubmix"),
            "active Codex live config should use the hot-switched provider snapshot"
        );
        assert_eq!(
            live.get("auth")
                .and_then(|auth| auth.get("OPENAI_API_KEY"))
                .and_then(Value::as_str),
            Some(PROXY_TOKEN_PLACEHOLDER),
            "active live auth should be proxy-managed during takeover"
        );
        let live_model_providers = parsed_live
            .get("model_providers")
            .and_then(|v| v.as_table())
            .expect("live model_providers");
        assert!(
            live_model_providers
                .get("aihubmix")
                .and_then(|v| v.get("base_url"))
                .and_then(|v| v.as_str())
                .is_some_and(crate::services::proxy::codex_toml::is_loopback_proxy_url),
            "active live provider endpoint should be rewritten to the local proxy"
        );

        service
            .restore_live_config_for_app(&AppType::Codex)
            .await
            .expect("restore Codex live config");

        let restored = service
            .read_codex_live()
            .expect("read restored Codex live config");
        let restored_config = restored
            .get("config")
            .and_then(Value::as_str)
            .expect("restored config string");
        let parsed_restored: toml::Value =
            toml::from_str(restored_config).expect("parse restored config");
        assert_eq!(
            parsed_restored
                .get("model_provider")
                .and_then(|v| v.as_str()),
            Some("aihubmix"),
            "restore should use the hot-switched provider backup"
        );
        assert_eq!(
            parsed_restored.get("local_only").and_then(|v| v.as_str()),
            None,
            "restore should use the provider-rebuilt Codex backup"
        );
        let restored_model_providers = parsed_restored
            .get("model_providers")
            .and_then(|v| v.as_table())
            .expect("restored model_providers");
        assert!(
            restored_model_providers.get("rightcode").is_none(),
            "restore should not bring back stale provider-owned config sections"
        );
        assert_eq!(
            restored_model_providers
                .get("aihubmix")
                .and_then(|v| v.get("base_url"))
                .and_then(|v| v.as_str()),
            Some("https://aihubmix.example/v1"),
            "restore should keep the selected provider config section"
        );
        assert_eq!(
            restored
                .get("auth")
                .and_then(|auth| auth.get("OPENAI_API_KEY"))
                .and_then(Value::as_str),
            Some("aihubmix-key"),
            "restore should use the hot-switched provider backup auth"
        );
    }

    #[tokio::test]
    #[serial]
    async fn update_live_backup_from_provider_for_gemini_keeps_settings_snapshot() {
        let temp_home = TempDir::new().expect("create temp home");
        let _env = TestHomeEnvGuard::set(temp_home.path());

        let settings_path = crate::gemini_config::get_gemini_settings_path();
        std::fs::create_dir_all(
            settings_path
                .parent()
                .expect("gemini settings parent directory"),
        )
        .expect("create gemini settings directory");
        write_json_file(
            &settings_path,
            &json!({
                "mcpServers": {
                    "echo": {
                        "command": "npx",
                        "args": ["echo-server"]
                    }
                }
            }),
        )
        .expect("seed gemini settings.json");

        let db = Arc::new(Database::memory().expect("init db"));
        let service = ProxyService::new(db.clone());
        db.save_live_backup("gemini", r#"{"env":{"GEMINI_API_KEY":"stale-token"}}"#)
            .await
            .expect("seed active gemini backup");
        let provider = Provider::with_id(
            "gemini-provider".to_string(),
            "Gemini Provider".to_string(),
            json!({
                "env": {
                    "GEMINI_API_KEY": "gemini-token"
                },
                "config": {
                    "theme": "solarized"
                }
            }),
            None,
        );

        service
            .update_live_backup_from_provider("gemini", &provider)
            .await
            .expect("update gemini live backup");

        let backup = db
            .get_live_backup("gemini")
            .await
            .expect("get gemini live backup")
            .expect("gemini backup exists");
        let stored: Value =
            serde_json::from_str(&backup.original_config).expect("parse gemini backup json");

        assert_eq!(
            stored.get("env"),
            Some(&json!({
                "GEMINI_API_KEY": "gemini-token"
            })),
            "Gemini live backup should keep the provider env for takeover restore"
        );
        assert_eq!(stored["config"], provider.settings_config["config"]);
    }

    #[tokio::test]
    #[serial]
    async fn hot_switch_gemini_provider_refreshes_restore_backup_to_selected_provider() {
        let temp_home = TempDir::new().expect("create temp home");
        let _env = TestHomeEnvGuard::set(temp_home.path());

        let db = Arc::new(Database::memory().expect("init db"));
        let service = ProxyService::new(db.clone());

        let provider_a = Provider::with_id(
            "a".to_string(),
            "A".to_string(),
            json!({
                "env": {
                    "GEMINI_API_KEY": "a-key"
                }
            }),
            None,
        );
        let provider_b = Provider::with_id(
            "b".to_string(),
            "B".to_string(),
            json!({
                "env": {
                    "GEMINI_API_KEY": "b-key"
                },
                "config": {
                    "theme": "selected", "model": {"name":"model-b"}
                }
            }),
            None,
        );
        db.save_provider("gemini", &provider_a)
            .expect("save provider a");
        db.save_provider("gemini", &provider_b)
            .expect("save provider b");
        db.set_current_provider("gemini", "a")
            .expect("set current provider");
        crate::settings::set_current_provider(&AppType::Gemini, Some("a"))
            .expect("set local current provider");
        db.save_live_backup(
            "gemini",
            r#"{"env":{"GEMINI_API_KEY":"a-key","LOCAL_ONLY":"kept","GOOGLE_CLOUD_PROJECT":"old-project"},"config":{"model":{"name":"model-a"}}}"#,
        )
        .await
        .expect("seed live backup");
        std::fs::create_dir_all(crate::gemini_config::get_gemini_dir()).unwrap();
        std::fs::write(get_gemini_env_path(), "LOCAL_ONLY=kept\n").expect("seed user environment");
        service
            .write_gemini_live(&json!({
                "env": {
                    "GOOGLE_GEMINI_BASE_URL": "http://127.0.0.1:15723",
                    "GEMINI_API_KEY": PROXY_TOKEN_PLACEHOLDER
                }
            }))
            .expect("seed taken-over Gemini live config");

        service
            .hot_switch_provider("gemini", "b")
            .await
            .expect("hot switch Gemini provider");

        let backup = db
            .get_live_backup("gemini")
            .await
            .expect("get live backup")
            .expect("backup exists");
        let stored_backup: Value =
            serde_json::from_str(&backup.original_config).expect("parse backup json");
        assert_eq!(
            stored_backup
                .pointer("/env/GEMINI_API_KEY")
                .and_then(Value::as_str),
            Some("b-key"),
            "hot switch should refresh Gemini restore backup to the selected provider"
        );
        assert_eq!(
            stored_backup
                .pointer("/env/LOCAL_ONLY")
                .and_then(Value::as_str),
            Some("kept"),
            "hot switch should preserve local-only Gemini backup values"
        );
        assert_eq!(
            stored_backup.pointer("/config/model/name"),
            Some(&json!("model-b"))
        );

        let live = service.read_gemini_live().expect("read Gemini live config");
        assert_eq!(
            live.pointer("/env/GEMINI_API_KEY").and_then(Value::as_str),
            Some(PROXY_TOKEN_PLACEHOLDER),
            "active Gemini live config should remain proxy-managed during takeover"
        );
        assert_eq!(
            live.pointer("/env/GOOGLE_GEMINI_BASE_URL")
                .and_then(Value::as_str),
            Some("http://127.0.0.1:15723"),
            "active Gemini live config should keep the proxy base URL"
        );

        service
            .restore_live_config_for_app(&AppType::Gemini)
            .await
            .expect("restore Gemini live config");
        let restored = service
            .read_gemini_live()
            .expect("read restored Gemini live config");
        assert_eq!(
            restored.pointer("/config/model/name"),
            Some(&json!("model-b"))
        );
        assert_eq!(
            restored
                .pointer("/env/GEMINI_API_KEY")
                .and_then(Value::as_str),
            Some("b-key"),
            "restore should use the hot-switched Gemini provider backup"
        );
        assert!(restored.pointer("/env/GOOGLE_CLOUD_PROJECT").is_none());
        assert_eq!(
            restored.pointer("/env/LOCAL_ONLY").and_then(Value::as_str),
            Some("kept"),
            "restore should preserve local-only Gemini backup values"
        );
    }

    #[tokio::test]
    #[serial]
    async fn update_live_backup_does_not_replay_claude_common_config() {
        let temp_home = TempDir::new().expect("create temp home");
        let _env = TestHomeEnvGuard::set(temp_home.path());

        let db = Arc::new(Database::memory().expect("init db"));
        db.set_config_snippet(
            "claude",
            Some(
                serde_json::json!({
                    "includeCoAuthoredBy": false
                })
                .to_string(),
            ),
        )
        .expect("set common config snippet");

        let service = ProxyService::new(db.clone());

        let mut provider = Provider::with_id(
            "claude-provider".to_string(),
            "Claude Provider".to_string(),
            json!({
                "env": {
                    "ANTHROPIC_AUTH_TOKEN": "token",
                    "ANTHROPIC_BASE_URL": "https://claude.example"
                }
            }),
            None,
        );
        provider.meta = Some(ProviderMeta {
            apply_common_config: Some(true),
            ..Default::default()
        });

        service
            .update_live_backup_from_provider("claude", &provider)
            .await
            .expect("update claude live backup");

        let backup = db
            .get_live_backup("claude")
            .await
            .expect("get claude live backup")
            .expect("claude backup exists");
        let stored: Value =
            serde_json::from_str(&backup.original_config).expect("parse claude backup json");

        assert_eq!(
            stored.get("includeCoAuthoredBy").and_then(Value::as_bool),
            None,
            "provider snapshots must not replay global common settings"
        );
    }

    #[tokio::test]
    #[serial]
    async fn update_live_backup_from_provider_requires_explicit_common_config_opt_in() {
        let temp_home = TempDir::new().expect("create temp home");
        let _env = TestHomeEnvGuard::set(temp_home.path());

        let db = Arc::new(Database::memory().expect("init db"));
        db.set_config_snippet(
            "claude",
            Some(
                serde_json::json!({
                    "includeCoAuthoredBy": false
                })
                .to_string(),
            ),
        )
        .expect("set common config snippet");

        let service = ProxyService::new(db.clone());
        let provider = Provider::with_id(
            "claude-provider".to_string(),
            "Claude Provider".to_string(),
            json!({
                "env": {
                    "ANTHROPIC_AUTH_TOKEN": "token",
                    "ANTHROPIC_BASE_URL": "https://claude.example"
                }
            }),
            None,
        );

        service
            .update_live_backup_from_provider("claude", &provider)
            .await
            .expect("update claude live backup");

        let backup = db
            .get_live_backup("claude")
            .await
            .expect("get claude live backup")
            .expect("claude backup exists");
        let stored: Value =
            serde_json::from_str(&backup.original_config).expect("parse claude backup json");

        assert!(
            stored.get("includeCoAuthoredBy").is_none(),
            "proxy backup must not apply common config when provider did not opt in"
        );
    }

    #[tokio::test]
    #[serial]
    async fn switch_proxy_target_refreshes_restore_backup_to_selected_provider() {
        let temp_home = TempDir::new().expect("create temp home");
        let _env = TestHomeEnvGuard::set(temp_home.path());

        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("reserve free local port");
        let preferred_port = listener
            .local_addr()
            .expect("read reserved listener address")
            .port();
        drop(listener);

        let db = Arc::new(Database::memory().expect("init db"));
        db.set_app_proxy_preferred_port("claude", preferred_port)
            .expect("persist claude preferred proxy port");
        let service = ProxyService::new(db.clone());

        let provider_a = Provider::with_id(
            "a".to_string(),
            "A".to_string(),
            json!({
                "env": {
                    "ANTHROPIC_API_KEY": "a-key"
                }
            }),
            None,
        );
        let provider_b = Provider::with_id(
            "b".to_string(),
            "B".to_string(),
            json!({
                "env": {
                    "ANTHROPIC_API_KEY": "b-key"
                }
            }),
            None,
        );
        db.save_provider("claude", &provider_a)
            .expect("save provider a");
        db.save_provider("claude", &provider_b)
            .expect("save provider b");
        db.set_current_provider("claude", "a")
            .expect("set current provider");
        crate::settings::set_current_provider(&AppType::Claude, Some("a"))
            .expect("set settings current provider");

        let original_live = json!({"env":{"LOCAL_ONLY":"kept"}});
        write_json_file(&get_claude_settings_path(), &original_live)
            .expect("seed user-owned live settings");
        db.save_live_backup("claude", &original_live.to_string())
            .await
            .expect("seed live backup");

        service
            .switch_proxy_target("claude", "b")
            .await
            .expect("switch proxy target");

        assert_eq!(
            crate::settings::get_current_provider(&AppType::Claude).as_deref(),
            Some("b")
        );

        let backup = db
            .get_live_backup("claude")
            .await
            .expect("get live backup")
            .expect("backup exists");
        let stored_backup: Value =
            serde_json::from_str(&backup.original_config).expect("parse live backup");
        assert_eq!(
            stored_backup
                .pointer("/env/ANTHROPIC_API_KEY")
                .and_then(Value::as_str),
            Some("b-key"),
            "switching proxy target should refresh the restore backup to the selected provider"
        );
        assert_eq!(
            stored_backup
                .pointer("/env/LOCAL_ONLY")
                .and_then(Value::as_str),
            Some("kept"),
            "switching proxy target should preserve local-only backup values"
        );

        let snapshot = db
            .get_failover_live_snapshot("claude", "b")
            .await
            .expect("get failover snapshot")
            .expect("snapshot exists");
        let stored_snapshot: Value =
            serde_json::from_str(&snapshot.config_json).expect("parse failover snapshot");
        assert_eq!(
            stored_snapshot
                .pointer("/env/ANTHROPIC_API_KEY")
                .and_then(Value::as_str),
            Some("b-key")
        );
        assert_eq!(
            stored_snapshot
                .pointer("/env/LOCAL_ONLY")
                .and_then(Value::as_str),
            Some("kept")
        );

        let live = service.read_claude_live().expect("read Claude live config");
        let env = env_object(&live);
        assert_env_str(
            env,
            "ANTHROPIC_BASE_URL",
            Some(format!("http://127.0.0.1:{preferred_port}").as_str()),
        );
        assert_env_str(env, "ANTHROPIC_AUTH_TOKEN", Some(PROXY_TOKEN_PLACEHOLDER));
        assert_env_str(env, "ANTHROPIC_API_KEY", None);
        assert_env_str(env, "LOCAL_ONLY", Some("kept"));
    }

    #[tokio::test]
    #[serial]
    async fn hot_switch_provider_refreshes_claude_live_for_managed_account_provider() {
        let temp_home = TempDir::new().expect("create temp home");
        let _env = TestHomeEnvGuard::set(temp_home.path());

        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("reserve free local port");
        let preferred_port = listener
            .local_addr()
            .expect("read reserved listener address")
            .port();
        drop(listener);

        let db = Arc::new(Database::memory().expect("init db"));
        db.set_app_proxy_preferred_port("claude", preferred_port)
            .expect("persist claude preferred proxy port");
        let service = ProxyService::new(db.clone());

        let provider_a = Provider::with_id(
            "a".to_string(),
            "A".to_string(),
            json!({
                "env": {
                    "ANTHROPIC_API_KEY": "a-key",
                    "ANTHROPIC_BASE_URL": "https://api.a.example",
                    "ANTHROPIC_MODEL": "stale-provider-model",
                    "CLAUDE_CODE_DISABLE_ARTIFACT": "1"
                },
                "permissions": { "allow": ["Bash"] }
            }),
            None,
        );
        let mut provider_b = Provider::with_id(
            "b".to_string(),
            "Codex OAuth".to_string(),
            json!({
                "env": {
                    "ANTHROPIC_AUTH_TOKEN": "provider-token-should-not-be-written",
                    "ANTHROPIC_API_KEY": "provider-api-key-should-not-be-written",
                    "ANTHROPIC_BASE_URL": "https://chatgpt.com/backend-api/codex",
                    "ANTHROPIC_DEFAULT_HAIKU_MODEL": "gpt-5.4-mini",
                    "ANTHROPIC_DEFAULT_SONNET_MODEL": "gpt-5.4-pro[1M]",
                    "ANTHROPIC_DEFAULT_SONNET_MODEL_NAME": "GPT 5.4 Pro",
                    "ANTHROPIC_DEFAULT_OPUS_MODEL": "gpt-5.4-ultra [1m]",
                    "ANTHROPIC_DEFAULT_FABLE_MODEL": "gpt-5.4-fable[1M]",
                    "ANTHROPIC_DEFAULT_FABLE_MODEL_NAME": "GPT 5.4 Fable",
                    "CLAUDE_CODE_SUBAGENT_MODEL": "gpt-5.4-mini[1M]"
                },
                "permissions": { "allow": ["Read"] }
            }),
            None,
        );
        provider_b.meta = Some(ProviderMeta {
            provider_type: Some("codex_oauth".to_string()),
            ..Default::default()
        });
        db.save_provider("claude", &provider_a)
            .expect("save provider a");
        db.save_provider("claude", &provider_b)
            .expect("save provider b");
        db.set_current_provider("claude", "a")
            .expect("set current provider");
        crate::settings::set_current_provider(&AppType::Claude, Some("a"))
            .expect("set settings current provider");
        db.save_live_backup(
            "claude",
            &serde_json::to_string(&provider_a.settings_config).expect("serialize provider a"),
        )
        .await
        .expect("seed live backup");
        write_json_file(
            &get_claude_settings_path(),
            &json!({"permissions":{"allow":["Bash"]}}),
        )
        .expect("seed user-owned live permissions");
        service
            .write_claude_live(&json!({
                "env": {
                    "ANTHROPIC_BASE_URL": format!("http://127.0.0.1:{preferred_port}"),
                    "ANTHROPIC_AUTH_TOKEN": PROXY_TOKEN_PLACEHOLDER,
                    "ANTHROPIC_MODEL": "stale-model",
                    "CLAUDE_CODE_DISABLE_ARTIFACT": "1",
                    "ANTHROPIC_DEFAULT_SONNET_MODEL_NAME": "Stale Sonnet",
                    "ANTHROPIC_DEFAULT_FABLE_MODEL": "stale-fable",
                    "ANTHROPIC_DEFAULT_FABLE_MODEL_NAME": "Stale Fable",
                    "CLAUDE_CODE_SUBAGENT_MODEL": "stale-subagent"
                },
                "permissions": { "allow": ["Bash"] }
            }))
            .expect("seed taken-over live file");

        service
            .hot_switch_provider("claude", "b")
            .await
            .expect("hot switch provider");

        let live = service.read_claude_live().expect("read live config");
        assert_eq!(
            live.get("permissions"),
            Some(&json!({"allow":["Bash"]})),
            "user-owned permissions must survive provider changes"
        );
        let env = env_object(&live);
        assert_env_str(env, "CLAUDE_CODE_DISABLE_ARTIFACT", None);
        assert_env_str(
            env,
            "ANTHROPIC_BASE_URL",
            Some(format!("http://127.0.0.1:{preferred_port}").as_str()),
        );
        assert_env_str(env, "ANTHROPIC_API_KEY", None);
        assert_env_str(env, "ANTHROPIC_AUTH_TOKEN", Some(PROXY_TOKEN_PLACEHOLDER));
        assert_env_str(env, "OPENROUTER_API_KEY", None);
        assert_env_str(env, "OPENAI_API_KEY", None);
        assert_env_str(env, "ANTHROPIC_MODEL", None);
        assert_env_str(
            env,
            "ANTHROPIC_DEFAULT_HAIKU_MODEL",
            Some("claude-haiku-4-5"),
        );
        assert_env_str(
            env,
            "ANTHROPIC_DEFAULT_HAIKU_MODEL_NAME",
            Some("gpt-5.4-mini"),
        );
        assert_env_str(
            env,
            "ANTHROPIC_DEFAULT_SONNET_MODEL",
            Some("claude-sonnet-5[1M]"),
        );
        assert_env_str(
            env,
            "ANTHROPIC_DEFAULT_SONNET_MODEL_NAME",
            Some("GPT 5.4 Pro"),
        );
        assert_env_str(
            env,
            "ANTHROPIC_DEFAULT_OPUS_MODEL",
            Some("claude-opus-5[1M]"),
        );
        assert_env_str(
            env,
            "ANTHROPIC_DEFAULT_OPUS_MODEL_NAME",
            Some("gpt-5.4-ultra"),
        );
        assert_env_str(
            env,
            "ANTHROPIC_DEFAULT_FABLE_MODEL",
            Some("claude-fable-5[1M]"),
        );
        assert_env_str(
            env,
            "ANTHROPIC_DEFAULT_FABLE_MODEL_NAME",
            Some("GPT 5.4 Fable"),
        );
        assert_env_str(env, "CLAUDE_CODE_SUBAGENT_MODEL", Some("gpt-5.4-mini[1M]"));
    }

    #[tokio::test]
    #[serial]
    async fn restore_live_from_current_provider_applies_codex_common_config() {
        let temp_home = TempDir::new().expect("create temp home");
        let _env = TestHomeEnvGuard::set(temp_home.path());

        let db = Arc::new(Database::memory().expect("init db"));
        db.set_config_snippet(
            "codex",
            Some("disable_response_storage = true\n".to_string()),
        )
        .expect("set codex common config snippet");

        let service = ProxyService::new(db.clone());
        let mut provider = Provider::with_id(
            "codex-provider".to_string(),
            "Codex Provider".to_string(),
            json!({
                "auth": {
                    "OPENAI_API_KEY": "codex-token"
                },
                "config": r#"model_provider = "default"
model = "gpt-5.2-codex"

[model_providers.default]
base_url = "https://api.example/v1"
"#
            }),
            None,
        );
        provider.meta = Some(ProviderMeta {
            apply_common_config: Some(true),
            ..Default::default()
        });
        db.save_provider("codex", &provider)
            .expect("save codex provider");
        db.set_current_provider("codex", &provider.id)
            .expect("set current codex provider");

        service
            .restore_live_from_current_provider(&AppType::Codex)
            .await
            .expect("restore codex live from current provider");

        let config_text =
            std::fs::read_to_string(get_codex_config_path()).expect("read codex config.toml");
        assert!(
            config_text.contains("disable_response_storage = true"),
            "Codex fallback restore should apply the common config snippet like upstream"
        );
        let parsed: toml::Value = toml::from_str(&config_text).expect("parse codex config.toml");
        assert_eq!(
            parsed
                .get("model_providers")
                .and_then(|v| v.get("default"))
                .and_then(|v| v.get("experimental_bearer_token"))
                .and_then(|v| v.as_str()),
            Some("codex-token"),
            "Codex fallback restore should move the provider token into config.toml"
        );
        assert!(
            !get_codex_auth_path().exists(),
            "custom provider restore should not create auth.json"
        );
    }
    #[tokio::test]
    #[serial]
    async fn gemini_recovery_without_provider_uses_empty_projection() {
        for backup in [
            None,
            Some(
                json!({"env":{}, "config":{"security":{"auth":{"selectedType":"oauth-personal"}}}}),
            ),
        ] {
            let home = TempDir::new().unwrap();
            let _env = TestHomeEnvGuard::set(home.path());
            std::fs::create_dir_all(crate::gemini_config::get_gemini_dir()).unwrap();
            std::fs::write(get_gemini_env_path(), "# user\nUSER_ENV=keep\nGEMINI_API_KEY=PROXY_MANAGED\nGOOGLE_GEMINI_BASE_URL=http://127.0.0.1:15723\nGEMINI_MODEL=old\n").unwrap();
            let settings = crate::gemini_config::get_gemini_settings_path();
            write_json_file(
                &settings,
                &json!({
                    "security":{"auth":{"selectedType":"gemini-api-key", "userSetting":true}},
                    "model":{"name":"old", "maxSessionTurns":10}, "theme":"user-theme"
                }),
            )
            .unwrap();
            let db = Arc::new(Database::memory().unwrap());
            let service = ProxyService::new(db.clone());
            if let Some(backup) = backup {
                db.save_live_backup("gemini", &backup.to_string())
                    .await
                    .unwrap();
                assert!(service
                    .restore_live_config_for_app(&AppType::Gemini)
                    .await
                    .unwrap());
            } else {
                service
                    .restore_live_from_current_provider(&AppType::Gemini)
                    .await
                    .unwrap();
            }
            let env = std::fs::read_to_string(get_gemini_env_path()).unwrap();
            assert_eq!(env, "# user\nUSER_ENV=keep\n");
            let live: Value = read_json_file(&settings).unwrap();
            assert!(live.pointer("/security/auth/selectedType").is_none());
            assert!(live.pointer("/model/name").is_none());
            assert_eq!(live["security"]["auth"]["userSetting"], true);
            assert_eq!(live["model"]["maxSessionTurns"], 10);
            assert_eq!(live["theme"], "user-theme");
        }
    }

    #[tokio::test]
    #[serial]
    async fn claude_stale_recovery_without_provider_clears_key_fields_only() {
        let home = TempDir::new().unwrap();
        let _env = TestHomeEnvGuard::set(home.path());
        write_json_file(&get_claude_settings_path(), &json!({
            "env":{"ANTHROPIC_AUTH_TOKEN":"PROXY_MANAGED", "ANTHROPIC_BASE_URL":"http://127.0.0.1:15721", "ANTHROPIC_DEFAULT_SONNET_MODEL":"claude-sonnet-5", "USER_ENV":"keep"},
            "permissions":{"allow":["Read"]}
        })).unwrap();
        let service = ProxyService::new(Arc::new(Database::memory().unwrap()));
        service
            .restore_live_from_current_provider(&AppType::Claude)
            .await
            .unwrap();
        let live: Value = read_json_file(&get_claude_settings_path()).unwrap();
        assert_eq!(live["env"], json!({"USER_ENV":"keep"}));
        assert_eq!(live["permissions"], json!({"allow":["Read"]}));
        let polluted = Provider::with_id(
            "polluted".into(),
            "Polluted".into(),
            json!({
                "env":{"ANTHROPIC_AUTH_TOKEN":"PROXY_MANAGED", "ANTHROPIC_BASE_URL":"http://127.0.0.1:15721"}
            }),
            None,
        );
        service.db.save_provider("claude", &polluted).unwrap();
        service
            .db
            .set_current_provider("claude", "polluted")
            .unwrap();
        service
            .restore_live_from_current_provider(&AppType::Claude)
            .await
            .unwrap();
        let after: Value = read_json_file(&get_claude_settings_path()).unwrap();
        assert_eq!(after, live);
    }

    #[tokio::test]
    #[serial]
    async fn takeover_active_sync_matches_async_and_recovery_fast_path_succeeds() {
        let home = TempDir::new().unwrap();
        let _env = TestHomeEnvGuard::set(home.path());
        let db = Arc::new(Database::memory().unwrap());
        let service = ProxyService::new(db.clone());

        assert!(!service
            .is_app_takeover_active_sync(&AppType::Claude)
            .unwrap());
        assert!(service
            .recover_takeovers_on_startup_if_not_running_blocking()
            .unwrap());

        db.save_live_backup("claude", "{}").await.unwrap();
        assert!(service
            .is_app_takeover_active_sync(&AppType::Claude)
            .unwrap());
        assert_eq!(
            service
                .is_app_takeover_active_sync(&AppType::Claude)
                .unwrap(),
            service
                .is_app_takeover_active(&AppType::Claude)
                .await
                .unwrap()
        );
    }

    #[tokio::test]
    #[serial]
    async fn agy_empty_live_write_and_snapshot_preserve_user_settings() {
        let home = TempDir::new().unwrap();
        let _env = TestHomeEnvGuard::set(home.path());
        let config_path = crate::agy_config::gateway_config_path();
        write_json_file(
            &config_path,
            &json!({
                "gateway": {
                    "enabled": true,
                    "url": "https://old.example",
                    "apiKey": "sk-old",
                    "wireProtocol": "genai"
                },
                "userSettings": {
                    "keep": true
                }
            }),
        )
        .unwrap();

        let service = ProxyService::new(Arc::new(Database::memory().unwrap()));
        service.write_agy_live(&json!({})).unwrap();
        let after_clear: Value = read_json_file(&config_path).unwrap();
        assert_eq!(after_clear["userSettings"], json!({"keep": true}));
        assert!(after_clear.get("gateway").is_none());

        let gateway_provider = Provider::with_id(
            "agy-gw".into(),
            "Agy GW".into(),
            json!({
                "env": {
                    "GEMINI_API_KEY": "sk-new",
                    "GOOGLE_GEMINI_BASE_URL": "https://new.example"
                },
                "gateway": {
                    "wireProtocol": "openai",
                    "models": ["gpt-5"],
                    "customHeaders": {"X-Env": "staging"}
                }
            }),
            None,
        );
        let snapshot = crate::services::ProviderService::build_effective_live_snapshot(
            &AppType::Agy,
            &gateway_provider,
            None,
            false,
        )
        .unwrap();
        assert_eq!(snapshot["userSettings"], json!({"keep": true}));
        assert_eq!(snapshot["gateway"]["enabled"], json!(true));
        assert_eq!(snapshot["gateway"]["url"], json!("https://new.example"));
        assert_eq!(snapshot["gateway"]["apiKey"], json!("sk-new"));
        assert_eq!(snapshot["gateway"]["wireProtocol"], json!("openai"));
    }
}
