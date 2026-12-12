// The library exposes a curated facade. Without the CLI, shared modules retain
// private helpers that are only reached by CLI workflows.
#![cfg_attr(not(feature = "cli"), allow(dead_code))]

// Core modules
pub mod agy_config;
mod app_config;
mod claude_mcp;
mod claude_model_config;
mod claude_plugin;
mod codex_config;
mod codex_history_migration;
mod codex_state_db;
pub mod commands;
mod config;
#[cfg(unix)]
pub mod daemon;
mod database;
mod deeplink;
mod error;
mod gemini_config;
mod gemini_mcp;
pub mod hermes_config;
mod import_export;
#[allow(dead_code)]
mod init_status;
mod mcp;
mod model_capabilities;
mod openclaw_config;
mod opencode_config;
mod pi_config;
mod prompt;
mod prompt_files;
mod provider;
mod provider_defaults;
mod provider_preset_builtin;
mod provider_preset_models;
mod provider_preset_pi;
mod provider_preset_sponsors;
mod proxy;
mod secrets;
mod services;
mod session_manager;
mod settings;
mod store;
mod sync_policy;
mod usage_events;
mod usage_script;

#[cfg(test)]
mod formal_repro_tests;
#[cfg(test)]
mod property_bug_tests;
#[cfg(test)]
pub(crate) mod test_support;

// Localized validation text is also used by the library-only build.
#[path = "cli/i18n.rs"]
pub mod i18n;

// CLI module
#[cfg(feature = "cli")]
pub mod cli;

// Public exports
pub use app_config::{AppType, McpApps, McpServer, MultiAppConfig, SkillApps};
pub use claude_plugin::{
    sync_claude_plugin_on_provider_switch, sync_claude_plugin_on_settings_toggle,
};
pub use codex_config::{get_codex_auth_path, get_codex_config_path, write_codex_live_atomic};
pub use config::{
    get_app_config_dir, get_claude_mcp_path, get_claude_settings_path, read_json_file,
    validate_config_dir,
};
pub use database::{Database, FailoverQueueItem};
pub use deeplink::{
    import_mcp_from_deeplink, import_prompt_from_deeplink, import_provider_from_deeplink,
    import_skill_from_deeplink, parse_deeplink_url, DeepLinkImportRequest, McpImportResult,
};
pub use error::AppError;
pub use import_export::export_config_to_file;
pub use mcp::{
    import_from_claude, import_from_codex, import_from_gemini, remove_server_from_claude,
    remove_server_from_codex, remove_server_from_gemini, sync_enabled_to_claude,
    sync_enabled_to_codex, sync_enabled_to_gemini, sync_single_server_to_claude,
    sync_single_server_to_codex, sync_single_server_to_gemini,
};
pub use provider::{Provider, ProviderMeta, UsageScript};
pub use proxy::{ProxyConfig, ProxyServerInfo, ProxyStatus};
pub use services::{
    reapply_current_codex_official_live, AuthService, ConfigService, CredentialStatus,
    EndpointLatency, ExtraUsage, GlobalOutboundProxyConfig, HealthStatus, ImportSkillSelection,
    ManagedAuthAccount, ManagedAuthDeviceCodeResponse, ManagedAuthStatus, McpService,
    MigrationResult, PromptService, ProviderService, ProxyService, QuotaTier, S3RemoteInfo,
    S3SyncService, S3SyncSummary, SkillService, SkillStorageLocation, SpeedtestService,
    StreamCheckConfig, StreamCheckResult, StreamCheckService, SubscriptionQuota, SyncDecision,
    WebDavSyncService, WebDavSyncSummary,
};
pub use settings::{
    get_enable_claude_plugin_integration, get_s3_sync_settings, get_skip_claude_onboarding,
    get_webdav_sync_settings, set_enable_claude_plugin_integration, set_s3_sync_settings,
    set_skip_claude_onboarding, set_webdav_sync_settings, update_s3_sync_status, update_settings,
    update_webdav_sync_status, webdav_jianguoyun_preset, AppSettings, S3SyncSettings,
    WebDavSyncSettings, WebDavSyncStatus,
};
pub use store::AppState;

pub mod live;
pub mod mode;

pub(crate) fn redact_known_secrets_strict(text: &str, known_secrets: &[String]) -> String {
    let mut output = text.to_string();
    for secret in known_secrets {
        if !secret.is_empty() {
            output = output.replace(secret.as_str(), "[REDACTED]");
        }
    }
    output
}

pub(crate) fn redact_url_origin_for_log(url_str: &str) -> String {
    let scheme_relative = url_str.starts_with("//");
    let parsed = if scheme_relative {
        url::Url::parse(&format!("https:{url_str}"))
    } else {
        url::Url::parse(url_str)
    };

    match parsed {
        Ok(url) if url.has_host() => {
            let authority = &url[url::Position::BeforeHost..url::Position::AfterPort];
            if scheme_relative {
                format!("//{authority}")
            } else {
                format!("{}://{authority}", url.scheme())
            }
        }
        _ => "[invalid target]".to_string(),
    }
}
