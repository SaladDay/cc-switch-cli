use crate::provider::ProviderProxyConfig;
use reqwest::Client;
use std::collections::HashMap;
use std::env;
use std::net::IpAddr;
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::Duration;

struct ProxyHttpState {
    configured: bool,
    proxy_url: Option<String>,
    client: Option<Client>,
    generation: u64,
    no_redirect: Option<Client>,
}

static PROXY_STATE: RwLock<ProxyHttpState> = RwLock::new(ProxyHttpState {
    configured: false,
    proxy_url: None,
    client: None,
    generation: 0,
    no_redirect: None,
});

static DIRECT_CLIENT: OnceLock<Client> = OnceLock::new();
static DIRECT_NO_REDIRECT_CLIENT: OnceLock<Client> = OnceLock::new();
static CC_SWITCH_PROXY_PORT: OnceLock<RwLock<u16>> = OnceLock::new();
static ACTIVE_PROXY_LISTENERS: OnceLock<RwLock<Vec<(String, u16)>>> = OnceLock::new();
type ProviderClientSlot = Arc<Mutex<Option<ProviderClientCacheEntry>>>;
static PROVIDER_CLIENTS: OnceLock<Mutex<HashMap<(String, String), ProviderClientSlot>>> =
    OnceLock::new();

pub(crate) struct ActiveProxyListenerGuard {
    address: String,
    port: u16,
}

impl Drop for ActiveProxyListenerGuard {
    fn drop(&mut self) {
        if let Some(lock) = ACTIVE_PROXY_LISTENERS.get() {
            if let Ok(mut list) = lock.write() {
                if let Some(pos) = list
                    .iter()
                    .position(|(addr, port)| addr == &self.address && *port == self.port)
                {
                    list.swap_remove(pos);
                }
            }
        }
    }
}

pub(crate) fn register_active_proxy_listener(
    address: impl Into<String>,
    port: u16,
) -> ActiveProxyListenerGuard {
    let address = address.into();
    let lock = ACTIVE_PROXY_LISTENERS.get_or_init(|| RwLock::new(Vec::new()));
    if let Ok(mut list) = lock.write() {
        list.push((address.clone(), port));
    }
    ActiveProxyListenerGuard { address, port }
}

pub(crate) fn active_proxy_listeners() -> Vec<(String, u16)> {
    ACTIVE_PROXY_LISTENERS
        .get()
        .and_then(|lock| lock.read().ok())
        .map(|list| list.clone())
        .unwrap_or_default()
}

struct ProviderClientCacheEntry {
    proxy_url: String,
    client: Client,
}

pub fn set_proxy_port(port: u16) {
    if let Some(lock) = CC_SWITCH_PROXY_PORT.get() {
        if let Ok(mut current_port) = lock.write() {
            *current_port = port;
            log::debug!("[GlobalProxy] Updated CC Switch proxy port to {port}");
        }
    } else {
        let _ = CC_SWITCH_PROXY_PORT.set(RwLock::new(port));
        log::debug!("[GlobalProxy] Initialized CC Switch proxy port to {port}");
    }

    let initialized = PROXY_STATE
        .read()
        .ok()
        .is_some_and(|state| state.client.is_some());
    if initialized {
        let current_proxy = get_current_proxy_url();
        if let Err(error) = apply_proxy(current_proxy.as_deref()) {
            log::error!("[GlobalProxy] Failed to refresh client for local proxy port: {error}");
        }
    }
}

fn get_proxy_port() -> u16 {
    CC_SWITCH_PROXY_PORT
        .get()
        .and_then(|lock| lock.read().ok())
        .map(|port| *port)
        .unwrap_or(15721)
}

fn validate_proxy_url(proxy_url: Option<&str>) -> Result<Option<&str>, String> {
    let effective_url = proxy_url.filter(|value| !value.trim().is_empty());
    if let Some(url) = effective_url {
        let parsed = url::Url::parse(url)
            .map_err(|error| format!("Invalid proxy URL '{}': {}", mask_url(url), error))?;

        let scheme = parsed.scheme();
        if !["http", "https", "socks5", "socks5h"].contains(&scheme) {
            return Err(format!(
                "Invalid proxy scheme '{}' in URL '{}'. Supported: http, https, socks5, socks5h",
                scheme,
                mask_url(url)
            ));
        }

        reqwest::Proxy::all(url)
            .map_err(|error| format!("Invalid proxy URL '{}': {}", mask_url(url), error))?;
    }
    Ok(effective_url)
}

pub fn init(proxy_url: Option<&str>) -> Result<(), String> {
    let effective_url = validate_proxy_url(proxy_url)?;

    let mut state = PROXY_STATE.write().map_err(|error| {
        log::error!("[GlobalProxy] [GP-001] Failed to acquire write lock: {error}");
        "Failed to initialize proxy: lock poisoned".to_string()
    })?;
    if state.configured && state.proxy_url.as_deref() == effective_url {
        return Ok(());
    }

    let next = ProxyHttpState {
        configured: true,
        proxy_url: effective_url.map(str::to_owned),
        client: None,
        generation: state.generation.wrapping_add(1),
        no_redirect: None,
    };
    let previous = std::mem::replace(&mut *state, next);
    drop(state);
    drop(previous);

    log::info!(
        "[GlobalProxy] Configured (lazy): {}",
        effective_url
            .map(mask_url)
            .unwrap_or_else(|| "direct connection".to_string())
    );

    Ok(())
}

#[allow(dead_code)]
pub fn validate_proxy(proxy_url: Option<&str>) -> Result<(), String> {
    validate_proxy_url(proxy_url).map(|_| ())
}

pub fn apply_proxy(proxy_url: Option<&str>) -> Result<(), String> {
    let effective_url = validate_proxy_url(proxy_url)?;
    let new_client = build_client(effective_url)?;

    let mut state = PROXY_STATE.write().map_err(|error| {
        log::error!("[GlobalProxy] [GP-001] Failed to acquire write lock: {error}");
        "Failed to update proxy: lock poisoned".to_string()
    })?;
    let next = ProxyHttpState {
        configured: true,
        proxy_url: effective_url.map(str::to_owned),
        client: Some(new_client),
        generation: state.generation.wrapping_add(1),
        no_redirect: None,
    };
    let previous = std::mem::replace(&mut *state, next);
    drop(state);
    drop(previous);

    log::info!(
        "[GlobalProxy] Applied: {}",
        effective_url
            .map(mask_url)
            .unwrap_or_else(|| "direct connection".to_string())
    );

    Ok(())
}

#[allow(dead_code)]
pub fn update_proxy(proxy_url: Option<&str>) -> Result<(), String> {
    apply_proxy(proxy_url)
}

fn fallback_client() -> Client {
    log::warn!("[GlobalProxy] [GP-004] Client not initialized, using fallback");
    build_client(None).unwrap_or_default()
}

pub fn get() -> Client {
    let (configured, proxy_url, observed_gen) = match PROXY_STATE.read() {
        Ok(state) => {
            if let Some(client) = state.client.clone() {
                return client;
            }
            (state.configured, state.proxy_url.clone(), state.generation)
        }
        Err(_) => return fallback_client(),
    };

    if !configured {
        return fallback_client();
    }

    let client = match build_client(proxy_url.as_deref()) {
        Ok(client) => client,
        Err(error) => {
            log::error!("[GlobalProxy] Failed to lazily build HTTP client: {error}");
            return fallback_client();
        }
    };

    if let Ok(mut state) = PROXY_STATE.write() {
        if state.configured && state.generation == observed_gen && state.client.is_none() {
            state.client = Some(client.clone());
        }
    }

    client
}

pub fn get_current_proxy_url() -> Option<String> {
    PROXY_STATE
        .read()
        .ok()
        .and_then(|state| state.proxy_url.clone())
}

#[allow(dead_code)]
pub fn is_proxy_enabled() -> bool {
    get_current_proxy_url().is_some()
}

pub(crate) fn direct_client() -> Client {
    DIRECT_CLIENT
        .get_or_init(|| base_client_builder().no_proxy().build().unwrap_or_default())
        .clone()
}

fn direct_no_redirect_client() -> Result<Client, String> {
    if let Some(client) = DIRECT_NO_REDIRECT_CLIENT.get() {
        return Ok(client.clone());
    }
    let client = base_client_builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|error| format!("Failed to build HTTP client: {error}"))?;
    let _ = DIRECT_NO_REDIRECT_CLIENT.set(client.clone());
    Ok(DIRECT_NO_REDIRECT_CLIENT.get().cloned().unwrap_or(client))
}

#[cfg(test)]
pub(crate) fn upstream_for_url(url: &str) -> (Option<String>, Client) {
    if is_loopback_url(url) {
        return (None, direct_client());
    }
    let is_configured = PROXY_STATE
        .read()
        .ok()
        .is_some_and(|state| state.configured || state.client.is_some());
    if is_configured {
        (get_current_proxy_url(), get())
    } else {
        (None, fallback_client())
    }
}

pub(crate) fn system_proxy_candidate() -> Option<(Client, u64)> {
    let generation = {
        let state = PROXY_STATE.read().ok()?;
        if state.proxy_url.is_some() {
            return None;
        }
        state.generation
    };
    let client = build_client(None).ok()?;
    Some((client, generation))
}

pub(crate) fn adopt_system_proxy_candidate(candidate: Client, generation: u64) {
    let Ok(mut state) = PROXY_STATE.write() else {
        log::warn!("[GlobalProxy] [GP-010] Failed to adopt system-proxy client: lock poisoned");
        return;
    };
    if state.generation != generation {
        return;
    }
    state.client = Some(candidate);
    state.generation = generation.wrapping_add(1);
    state.no_redirect = None;
    drop(state);
    log::info!("[GlobalProxy] [GP-011] System proxy changed, rebuilt client for the current one");
}

#[cfg(test)]
pub(crate) fn generation() -> u64 {
    PROXY_STATE
        .read()
        .map(|state| state.generation)
        .unwrap_or(0)
}

fn base_client_builder() -> reqwest::ClientBuilder {
    Client::builder()
        .timeout(Duration::from_secs(600))
        .connect_timeout(Duration::from_secs(30))
        .pool_max_idle_per_host(10)
        .tcp_keepalive(Duration::from_secs(60))
}

fn configure_client_from(
    mut builder: reqwest::ClientBuilder,
    proxy_url: Option<&str>,
) -> Result<Client, String> {
    if let Some(url) = validate_proxy_url(proxy_url)? {
        let proxy = reqwest::Proxy::all(url)
            .map_err(|error| format!("Invalid proxy URL '{}': {}", mask_url(url), error))?;
        builder = builder.proxy(proxy);
        log::debug!("[GlobalProxy] Proxy configured: {}", mask_url(url));
    } else if system_proxy_points_to_loopback() {
        builder = builder.no_proxy();
        log::warn!("[GlobalProxy] System proxy points to localhost, bypassing to avoid recursion");
    } else {
        log::debug!("[GlobalProxy] Following system proxy (no explicit proxy configured)");
    }

    builder
        .build()
        .map_err(|error| format!("Failed to build HTTP client: {error}"))
}

fn build_client(proxy_url: Option<&str>) -> Result<Client, String> {
    configure_client_from(base_client_builder(), proxy_url)
}

pub fn no_redirect_for_url(url: &str) -> Result<Client, String> {
    if is_loopback_url(url) {
        return direct_no_redirect_client();
    }
    if let Ok(state) = PROXY_STATE.read() {
        if let Some(client) = state.no_redirect.clone() {
            return Ok(client);
        }
    }
    let (proxy_url, observed_gen) = PROXY_STATE
        .read()
        .map(|s| (s.proxy_url.clone(), s.generation))
        .unwrap_or((None, 0));
    let client = configure_client_from(
        base_client_builder().redirect(reqwest::redirect::Policy::none()),
        proxy_url.as_deref(),
    )?;
    if let Ok(mut state) = PROXY_STATE.write() {
        if state.generation == observed_gen && state.no_redirect.is_none() {
            state.no_redirect = Some(client.clone());
        }
    }
    Ok(client)
}

pub(crate) fn is_loopback_url(url: &str) -> bool {
    let Ok(parsed) = url::Url::parse(url.trim()) else {
        return false;
    };
    match parsed.host() {
        Some(url::Host::Domain(domain)) => host_is_loopback_domain(domain),
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => {
            ip.is_loopback() || ip.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback())
        }
        None => false,
    }
}

fn host_is_loopback_domain(host: &str) -> bool {
    let host = host.trim_end_matches('.');
    if host.eq_ignore_ascii_case("localhost") || host.to_ascii_lowercase().ends_with(".localhost") {
        return true;
    }
    host.trim_start_matches('[')
        .trim_end_matches(']')
        .parse::<IpAddr>()
        .map(|ip| ip.is_loopback())
        .unwrap_or(false)
}

fn system_proxy_points_to_loopback() -> bool {
    const KEYS: [&str; 6] = [
        "HTTP_PROXY",
        "http_proxy",
        "HTTPS_PROXY",
        "https_proxy",
        "ALL_PROXY",
        "all_proxy",
    ];

    KEYS.iter()
        .filter_map(|key| env::var(key).ok())
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .any(|value| proxy_points_to_loopback(&value))
}

fn proxy_points_to_loopback(value: &str) -> bool {
    fn host_is_loopback(host: &str) -> bool {
        if host.eq_ignore_ascii_case("localhost") {
            return true;
        }

        host.parse::<IpAddr>()
            .map(|ip| ip.is_loopback())
            .unwrap_or(false)
    }

    fn is_cc_switch_proxy_port(port: Option<u16>) -> bool {
        port == Some(get_proxy_port())
    }

    if let Ok(parsed) = url::Url::parse(value) {
        if let Some(host) = parsed.host_str() {
            return host_is_loopback(host) && is_cc_switch_proxy_port(parsed.port());
        }
        return false;
    }

    let with_scheme = format!("http://{value}");
    if let Ok(parsed) = url::Url::parse(&with_scheme) {
        if let Some(host) = parsed.host_str() {
            return host_is_loopback(host) && is_cc_switch_proxy_port(parsed.port());
        }
    }

    false
}

pub fn mask_url(url: &str) -> String {
    if let Ok(parsed) = url::Url::parse(url) {
        let host = parsed.host_str().unwrap_or("?");
        return match parsed.port() {
            Some(port) => format!("{}://{}:{}", parsed.scheme(), host, port),
            None => format!("{}://{}", parsed.scheme(), host),
        };
    }

    "<invalid proxy URL>".to_string()
}

fn build_proxy_url_from_config(config: &ProviderProxyConfig) -> Option<String> {
    let proxy_type = config.proxy_type.as_deref().unwrap_or("http");
    let host = config.proxy_host.as_deref()?;
    let port = config.proxy_port?;

    if let (Some(username), Some(password)) = (&config.proxy_username, &config.proxy_password) {
        if !username.is_empty() && !password.is_empty() {
            return Some(format!(
                "{proxy_type}://{username}:{password}@{host}:{port}"
            ));
        }
    }

    Some(format!("{proxy_type}://{host}:{port}"))
}

fn build_provider_proxy_client(proxy_url: &str) -> Option<Client> {
    log::debug!(
        "[ProviderProxy] Building client with proxy: {}",
        mask_url(proxy_url)
    );

    let proxy = match reqwest::Proxy::all(proxy_url) {
        Ok(proxy) => proxy,
        Err(error) => {
            log::error!(
                "[ProviderProxy] Failed to create proxy from '{}': {}",
                mask_url(proxy_url),
                error
            );
            return None;
        }
    };

    match Client::builder()
        .timeout(Duration::from_secs(600))
        .connect_timeout(Duration::from_secs(30))
        .pool_max_idle_per_host(10)
        .tcp_keepalive(Duration::from_secs(60))
        .proxy(proxy)
        .build()
    {
        Ok(client) => {
            log::info!(
                "[ProviderProxy] Client built with proxy: {}",
                mask_url(proxy_url)
            );
            Some(client)
        }
        Err(error) => {
            log::error!("[ProviderProxy] Failed to build client: {error}");
            None
        }
    }
}

pub fn get_for_provider(
    app_type: &str,
    provider_id: &str,
    proxy_config: Option<&ProviderProxyConfig>,
) -> Client {
    if is_proxy_enabled() {
        return get();
    }
    let Some(config) = proxy_config.filter(|config| config.enabled) else {
        return get();
    };
    let Some(proxy_url) = build_proxy_url_from_config(config) else {
        return get();
    };

    let key = (app_type.to_string(), provider_id.to_string());
    let slot = {
        let clients = PROVIDER_CLIENTS.get_or_init(|| Mutex::new(HashMap::new()));
        let mut clients = clients
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        clients
            .entry(key)
            .or_insert_with(|| Arc::new(Mutex::new(None)))
            .clone()
    };
    let mut entry = slot.lock().unwrap_or_else(|poisoned| poisoned.into_inner());

    if let Some(entry) = entry.as_ref() {
        if entry.proxy_url == proxy_url {
            return entry.client.clone();
        }
    }

    let Some(client) = build_provider_proxy_client(&proxy_url) else {
        return get();
    };
    *entry = Some(ProviderClientCacheEntry {
        proxy_url,
        client: client.clone(),
    });
    client
}

#[cfg(test)]
pub(crate) fn lock_proxy_env() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(test)]
pub(crate) mod test_support {
    use super::{apply_proxy, get_current_proxy_url, lock_proxy_env};
    use std::ffi::OsString;
    use std::sync::MutexGuard;

    const PROXY_KEYS: [&str; 6] = [
        "HTTP_PROXY",
        "http_proxy",
        "HTTPS_PROXY",
        "https_proxy",
        "ALL_PROXY",
        "all_proxy",
    ];
    const BYPASS_KEYS: [&str; 2] = ["NO_PROXY", "no_proxy"];

    pub(crate) struct SystemProxyEnv {
        _lock: MutexGuard<'static, ()>,
        saved_vars: Vec<(&'static str, Option<OsString>)>,
        previous_proxy_url: Option<String>,
    }

    impl SystemProxyEnv {
        pub(crate) fn enter() -> Self {
            let lock = lock_proxy_env();
            let saved_vars: Vec<_> = PROXY_KEYS
                .iter()
                .chain(BYPASS_KEYS.iter())
                .map(|&key| {
                    let old = std::env::var_os(key);
                    std::env::remove_var(key);
                    (key, old)
                })
                .collect();
            let env = Self {
                _lock: lock,
                saved_vars,
                previous_proxy_url: get_current_proxy_url(),
            };
            env.set(None);
            env
        }

        pub(crate) fn set(&self, proxy: Option<&str>) {
            std::env::remove_var("NO_PROXY");
            match proxy {
                Some(proxy) => std::env::set_var("HTTP_PROXY", proxy),
                None => std::env::set_var("NO_PROXY", "0.0.0.0/0,::/0"),
            }
        }
    }

    impl Drop for SystemProxyEnv {
        fn drop(&mut self) {
            for (key, old) in self.saved_vars.drain(..) {
                crate::test_support::restore_env(key, &old);
            }
            let _ = apply_proxy(self.previous_proxy_url.as_deref());
        }
    }

    pub(crate) fn spawn_ok_server() -> String {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            for stream in listener.incoming().take(4) {
                let Ok(mut stream) = stream else {
                    continue;
                };
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf);
                let _ = stream.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                );
            }
        });
        format!("http://{addr}")
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::spawn_ok_server;
    use super::*;

    fn env_lock() -> std::sync::MutexGuard<'static, ()> {
        lock_proxy_env()
    }

    #[test]
    fn test_mask_url() {
        assert_eq!(mask_url("http://127.0.0.1:7890"), "http://127.0.0.1:7890");
        assert_eq!(
            mask_url("http://user:pass@127.0.0.1:7890"),
            "http://127.0.0.1:7890"
        );
        assert_eq!(
            mask_url("socks5://admin:secret@proxy.example.com:1080"),
            "socks5://proxy.example.com:1080"
        );
        assert_eq!(
            mask_url("http://proxy.example.com"),
            "http://proxy.example.com"
        );
        assert_eq!(
            mask_url("https://user:pass@proxy.example.com"),
            "https://proxy.example.com"
        );
        assert_eq!(mask_url("http://alice:secret@[@"), "<invalid proxy URL>");
    }

    #[test]
    fn test_build_client_direct() {
        assert!(build_client(None).is_ok());
    }

    #[test]
    fn reqwest_enables_webpki_and_native_root_stores() {
        Client::builder()
            .tls_built_in_webpki_certs(true)
            .tls_built_in_native_certs(true)
            .build()
            .expect("build reqwest client with WebPKI and native root stores");
    }

    #[test]
    fn provider_proxy_cache_replaces_changed_config() {
        let mut config = ProviderProxyConfig {
            enabled: true,
            proxy_type: Some("http".to_string()),
            proxy_host: Some("127.0.0.1".to_string()),
            proxy_port: Some(7890),
            ..ProviderProxyConfig::default()
        };
        let _ = get_for_provider("cache-test", "replace-config", Some(&config));

        config.proxy_port = Some(7891);
        let _ = get_for_provider("cache-test", "replace-config", Some(&config));

        let clients = PROVIDER_CLIENTS
            .get()
            .expect("provider cache initialized")
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let slot = clients
            .get(&("cache-test".to_string(), "replace-config".to_string()))
            .expect("provider cache entry");
        let entry = slot.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let entry = entry.as_ref().expect("initialized provider client");
        assert_eq!(entry.proxy_url, "http://127.0.0.1:7891");
    }

    #[test]
    fn test_build_client_with_http_proxy() {
        assert!(build_client(Some("http://127.0.0.1:7890")).is_ok());
    }

    #[test]
    fn test_build_client_with_socks5_proxy() {
        assert!(build_client(Some("socks5://127.0.0.1:1080")).is_ok());
    }

    #[test]
    fn test_build_client_invalid_url() {
        let result = build_client(Some("invalid-scheme://127.0.0.1:7890"));
        assert!(result.is_err(), "Should reject invalid proxy scheme");
    }

    #[test]
    fn test_proxy_points_to_loopback() {
        set_proxy_port(15721);

        assert!(proxy_points_to_loopback("http://127.0.0.1:15721"));
        assert!(proxy_points_to_loopback("socks5://localhost:15721"));
        assert!(proxy_points_to_loopback("127.0.0.1:15721"));

        assert!(!proxy_points_to_loopback("http://127.0.0.1:7890"));
        assert!(!proxy_points_to_loopback("socks5://localhost:1080"));
        assert!(!proxy_points_to_loopback("http://192.168.1.10:7890"));
        assert!(!proxy_points_to_loopback("http://192.168.1.10:15721"));
    }

    #[test]
    #[serial_test::serial]
    fn test_system_proxy_points_to_loopback() {
        let _guard = env_lock();
        set_proxy_port(15721);

        let keys = [
            "HTTP_PROXY",
            "http_proxy",
            "HTTPS_PROXY",
            "https_proxy",
            "ALL_PROXY",
            "all_proxy",
        ];

        for key in &keys {
            std::env::remove_var(key);
        }

        std::env::set_var("HTTP_PROXY", "http://127.0.0.1:15721");
        assert!(system_proxy_points_to_loopback());

        std::env::set_var("HTTP_PROXY", "http://127.0.0.1:7890");
        assert!(!system_proxy_points_to_loopback());

        std::env::set_var("HTTP_PROXY", "http://10.0.0.2:7890");
        assert!(!system_proxy_points_to_loopback());

        for key in &keys {
            std::env::remove_var(key);
        }
    }

    #[tokio::test]
    async fn test_loopback_target_bypasses_unreachable_proxy() {
        let url = format!("{}/v1/models", spawn_ok_server());
        assert!(is_loopback_url(&url));
        let (proxy_url, client) = upstream_for_url(&url);
        assert!(proxy_url.is_none());
        let resp = client
            .get(&url)
            .timeout(Duration::from_secs(5))
            .send()
            .await
            .expect("loopback target should bypass proxy");
        assert_eq!(resp.status().as_u16(), 200);
    }

    #[tokio::test]
    async fn test_no_redirect_for_url_reuses_keep_alive_connection() {
        use std::sync::{
            atomic::{AtomicUsize, Ordering},
            Arc,
        };
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let accepts = Arc::new(AtomicUsize::new(0));
        let accepts_srv = accepts.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                accepts_srv.fetch_add(1, Ordering::SeqCst);
                tokio::spawn(async move {
                    let mut buf = [0u8; 1024];
                    while let Ok(n) = stream.read(&mut buf).await {
                        if n == 0 {
                            break;
                        }
                        let resp =
                            b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: keep-alive\r\n\r\nok";
                        if stream.write_all(resp).await.is_err() {
                            break;
                        }
                    }
                });
            }
        });

        let url = format!("http://{addr}/ping");
        for _ in 0..10 {
            let body = no_redirect_for_url(&url)
                .unwrap()
                .get(&url)
                .send()
                .await
                .unwrap()
                .bytes()
                .await
                .unwrap();
            assert_eq!(body.as_ref(), b"ok");
        }
        server.abort();

        assert!(
            accepts.load(Ordering::SeqCst) <= 2,
            "cached no_redirect_for_url client should reuse keep-alive TCP connection"
        );
    }

    #[tokio::test]
    #[serial_test::serial]
    async fn test_system_proxy_is_resolved_when_client_is_built() {
        let env = test_support::SystemProxyEnv::enter();
        let url = spawn_ok_server();

        env.set(Some("http://127.0.0.1:1"));
        let while_proxy_running = build_client(None).expect("build client while proxy is running");
        let error = while_proxy_running
            .get(&url)
            .timeout(Duration::from_secs(5))
            .send()
            .await
            .expect_err("client built with the proxy keeps tunneling to it");
        assert!(error.is_connect() && !error.is_timeout(), "{error}");

        env.set(None);
        let after_proxy_quit = build_client(None).expect("build client after proxy quits");
        let response = after_proxy_quit
            .get(&url)
            .timeout(Duration::from_secs(5))
            .send()
            .await
            .expect("client built afterwards connects directly");
        assert_eq!(response.status().as_u16(), 200);
    }

    #[test]
    #[serial_test::serial]
    fn test_system_proxy_candidate_not_offered_for_explicit_proxy() {
        let _env = test_support::SystemProxyEnv::enter();
        apply_proxy(Some("http://127.0.0.1:1")).expect("apply explicit proxy");
        assert!(system_proxy_candidate().is_none());
    }

    #[tokio::test]
    #[serial_test::serial]
    async fn test_adopted_system_proxy_candidate_replaces_global_client() {
        let env = test_support::SystemProxyEnv::enter();
        let url = spawn_ok_server();

        env.set(Some("http://127.0.0.1:1"));
        apply_proxy(None).expect("build global client while proxy is running");
        env.set(None);
        assert!(get()
            .get(&url)
            .timeout(Duration::from_secs(5))
            .send()
            .await
            .is_err());

        let (candidate, seen) = system_proxy_candidate().expect("no explicit proxy");
        assert_eq!(
            candidate
                .get(&url)
                .timeout(Duration::from_secs(5))
                .send()
                .await
                .expect("candidate follows the current system proxy")
                .status()
                .as_u16(),
            200
        );

        adopt_system_proxy_candidate(candidate.clone(), seen.wrapping_sub(1));
        assert_eq!(generation(), seen);
        assert!(get()
            .get(&url)
            .timeout(Duration::from_secs(5))
            .send()
            .await
            .is_err());

        adopt_system_proxy_candidate(candidate, seen);
        assert_eq!(generation(), seen.wrapping_add(1));
        assert_eq!(
            get()
                .get(&url)
                .timeout(Duration::from_secs(5))
                .send()
                .await
                .expect("global client replaced by the candidate")
                .status()
                .as_u16(),
            200
        );
    }

    #[test]
    #[serial_test::serial]
    fn test_lazy_init_defers_client_build_until_get_and_validates_url() {
        let previous = get_current_proxy_url();
        apply_proxy(Some("http://127.0.0.1:7890")).expect("apply valid explicit proxy");
        let gen_before_invalid = generation();
        assert!(init(Some("invalid-scheme://127.0.0.1:7890")).is_err());
        assert_eq!(generation(), gen_before_invalid);
        assert_eq!(
            get_current_proxy_url().as_deref(),
            Some("http://127.0.0.1:7890")
        );

        init(None).expect("lazy init direct");
        assert!(
            PROXY_STATE
                .read()
                .expect("read proxy state")
                .client
                .is_none(),
            "init must defer building reqwest::Client until first get()"
        );
        let _ = get();
        assert!(
            PROXY_STATE
                .read()
                .expect("read proxy state")
                .client
                .is_some(),
            "first get() must populate cached reqwest::Client"
        );

        apply_proxy(previous.as_deref()).expect("restore proxy state");
    }
}
