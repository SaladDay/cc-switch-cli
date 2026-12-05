use clap::Subcommand;

use crate::cli::ui::{highlight, info, success, warning};
use crate::error::AppError;
use crate::{
    get_webdav_sync_settings, set_webdav_sync_settings, webdav_jianguoyun_preset,
    WebDavSyncService, WebDavSyncSettings,
};

#[derive(Subcommand, Debug, Clone)]
pub enum WebDavCommand {
    /// Show current WebDAV sync settings
    Show,

    /// Create or update WebDAV sync settings
    Set {
        #[arg(long)]
        base_url: Option<String>,

        #[arg(long)]
        remote_root: Option<String>,

        #[arg(long)]
        profile: Option<String>,

        #[arg(long)]
        username: Option<String>,

        #[arg(long)]
        password: Option<String>,

        #[arg(long, conflicts_with = "disable")]
        enable: bool,

        #[arg(long, conflicts_with = "enable")]
        disable: bool,

        #[arg(long, conflicts_with = "no_auto_sync")]
        auto_sync: bool,

        #[arg(long, conflicts_with = "auto_sync")]
        no_auto_sync: bool,

        /// Cloud data encryption key. When set, uploads are encrypted locally
        /// with AES-256-GCM (same format as the CC Switch desktop app) and
        /// downloads are decrypted with it. Never printed back.
        #[arg(long, value_name = "KEY", conflicts_with = "clear_encryption_key")]
        encryption_key: Option<String>,

        /// Remove the stored cloud data encryption key (future uploads are plaintext)
        #[arg(long, conflicts_with = "encryption_key")]
        clear_encryption_key: bool,
    },

    /// Clear stored WebDAV sync settings
    Clear,

    /// Apply Jianguoyun preset settings
    Jianguoyun {
        #[arg(long)]
        username: String,

        #[arg(long)]
        password: String,

        #[arg(long)]
        remote_root: Option<String>,

        #[arg(long)]
        profile: Option<String>,

        #[arg(long, conflicts_with = "no_auto_sync")]
        auto_sync: bool,

        #[arg(long, conflicts_with = "auto_sync")]
        no_auto_sync: bool,
    },

    /// Check whether the current WebDAV settings can connect successfully
    CheckConnection,

    /// Upload the current local snapshot to WebDAV
    Upload {
        /// Explicitly confirm replacing an encrypted remote snapshot with
        /// plaintext when no encryption key is configured on this device
        #[arg(long)]
        allow_plaintext_overwrite: bool,
    },

    /// Download the current remote snapshot from WebDAV
    Download,

    /// Migrate legacy V1 remote data to V2 protocol
    MigrateV1ToV2,
}

pub fn execute(cmd: WebDavCommand) -> Result<(), AppError> {
    match cmd {
        WebDavCommand::Show => show(),
        WebDavCommand::Set {
            base_url,
            remote_root,
            profile,
            username,
            password,
            enable,
            disable,
            auto_sync,
            no_auto_sync,
            encryption_key,
            clear_encryption_key,
        } => set(
            base_url,
            remote_root,
            profile,
            username,
            password,
            enable,
            disable,
            auto_sync,
            no_auto_sync,
            encryption_key_update(encryption_key, clear_encryption_key),
        ),
        WebDavCommand::Clear => clear(),
        WebDavCommand::Jianguoyun {
            username,
            password,
            remote_root,
            profile,
            auto_sync,
            no_auto_sync,
        } => jianguoyun(
            username,
            password,
            remote_root,
            profile,
            auto_sync,
            no_auto_sync,
        ),
        WebDavCommand::CheckConnection => check_connection(),
        WebDavCommand::Upload {
            allow_plaintext_overwrite,
        } => upload(allow_plaintext_overwrite),
        WebDavCommand::Download => download(),
        WebDavCommand::MigrateV1ToV2 => migrate_v1_to_v2(),
    }
}

fn show() -> Result<(), AppError> {
    let Some(settings) = get_webdav_sync_settings() else {
        println!(
            "{}",
            info(crate::t!(
                "WebDAV sync is not configured.",
                "WebDAV 同步尚未配置。"
            ))
        );
        return Ok(());
    };

    println!("{}", highlight(crate::t!("WebDAV Sync", "WebDAV 同步")));
    println!("{}", "═".repeat(60));
    println!("Enabled:      {}", yes_no(settings.enabled));
    println!("Base URL:     {}", settings.base_url);
    println!("Remote Root:  {}", settings.remote_root);
    println!("Profile:      {}", settings.profile);
    println!("Username:     {}", blank_as_na(&settings.username));
    println!("Password:     {}", blank_as_na(&settings.password));
    println!("Auto Sync:    {}", yes_no(settings.auto_sync));
    println!(
        "Encryption:   {}",
        encryption_label(&settings.encryption_key)
    );
    println!(
        "Last Sync:    {}",
        settings
            .status
            .last_sync_at
            .map(|value| value.to_string())
            .unwrap_or_else(|| "N/A".to_string())
    );
    println!(
        "Last Error:   {}",
        settings
            .status
            .last_error
            .clone()
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| "N/A".to_string())
    );

    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn set(
    base_url: Option<String>,
    remote_root: Option<String>,
    profile: Option<String>,
    username: Option<String>,
    password: Option<String>,
    enable: bool,
    disable: bool,
    auto_sync: bool,
    no_auto_sync: bool,
    encryption_key: Option<String>,
) -> Result<(), AppError> {
    let mut settings = merged_settings(
        get_webdav_sync_settings(),
        base_url,
        remote_root,
        profile,
        username,
        password,
        enable,
        disable,
        auto_sync,
        no_auto_sync,
        encryption_key,
    );
    settings.normalize();
    set_webdav_sync_settings(Some(settings))?;
    println!(
        "{}",
        success(crate::t!(
            "✓ WebDAV settings saved.",
            "✓ WebDAV 设置已保存。"
        ))
    );
    Ok(())
}

fn clear() -> Result<(), AppError> {
    set_webdav_sync_settings(None)?;
    println!(
        "{}",
        success(crate::t!(
            "✓ WebDAV settings cleared.",
            "✓ WebDAV 设置已清空。"
        ))
    );
    Ok(())
}

fn jianguoyun(
    username: String,
    password: String,
    remote_root: Option<String>,
    profile: Option<String>,
    auto_sync: bool,
    no_auto_sync: bool,
) -> Result<(), AppError> {
    let mut settings = webdav_jianguoyun_preset(&username, &password);
    if let Some(remote_root) = remote_root {
        settings.remote_root = remote_root;
    }
    if let Some(profile) = profile {
        settings.profile = profile;
    }
    if auto_sync {
        settings.auto_sync = true;
    }
    if no_auto_sync {
        settings.auto_sync = false;
    }
    settings.normalize();
    set_webdav_sync_settings(Some(settings))?;
    WebDavSyncService::check_connection()?;
    println!(
        "{}",
        success(crate::t!(
            "✓ Jianguoyun WebDAV preset applied.",
            "✓ 已应用坚果云 WebDAV 预设。"
        ))
    );
    Ok(())
}

fn check_connection() -> Result<(), AppError> {
    WebDavSyncService::check_connection()?;
    println!(
        "{}",
        success(crate::t!(
            "✓ WebDAV connection succeeded.",
            "✓ WebDAV 连接成功。"
        ))
    );
    Ok(())
}

fn upload(allow_plaintext_overwrite: bool) -> Result<(), AppError> {
    let summary = WebDavSyncService::upload_with_options(allow_plaintext_overwrite)
        .map_err(with_plaintext_overwrite_hint)?;
    println!("{}", success(&summary.message));
    Ok(())
}

fn download() -> Result<(), AppError> {
    let (summary, post_sync_warning) = WebDavSyncService::download_with_warning()?;
    if let Some(error) = &post_sync_warning {
        let en = format!("Live config sync after WebDAV operation failed: {error}");
        let zh = format!("WebDAV 操作后同步 live 配置失败: {error}");
        println!("{}", warning(crate::t!(&en, &zh)));
    }
    println!("{}", success(&summary.message));
    Ok(())
}

fn migrate_v1_to_v2() -> Result<(), AppError> {
    let (summary, post_sync_warning) = WebDavSyncService::migrate_v1_to_v2_with_warning()?;
    if let Some(error) = &post_sync_warning {
        let en = format!("Live config sync after WebDAV operation failed: {error}");
        let zh = format!("WebDAV 操作后同步 live 配置失败: {error}");
        println!("{}", warning(crate::t!(&en, &zh)));
    }
    println!("{}", success(&summary.message));
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn merged_settings(
    current: Option<WebDavSyncSettings>,
    base_url: Option<String>,
    remote_root: Option<String>,
    profile: Option<String>,
    username: Option<String>,
    password: Option<String>,
    enable: bool,
    disable: bool,
    auto_sync: bool,
    no_auto_sync: bool,
    encryption_key: Option<String>,
) -> WebDavSyncSettings {
    let mut settings = current.unwrap_or_default();

    if let Some(base_url) = base_url {
        settings.base_url = base_url;
    }
    if let Some(remote_root) = remote_root {
        settings.remote_root = remote_root;
    }
    if let Some(profile) = profile {
        settings.profile = profile;
    }
    if let Some(username) = username {
        settings.username = username;
    }
    if let Some(password) = password {
        settings.password = password;
    }
    if enable {
        settings.enabled = true;
    }
    if disable {
        settings.enabled = false;
    }
    if auto_sync {
        settings.auto_sync = true;
    }
    if no_auto_sync {
        settings.auto_sync = false;
    }
    if let Some(encryption_key) = encryption_key {
        settings.encryption_key = encryption_key;
    }

    settings
}

pub(super) fn encryption_key_update(encryption_key: Option<String>, clear: bool) -> Option<String> {
    if clear {
        Some(String::new())
    } else {
        encryption_key
    }
}

/// Describes the sync encryption state without ever revealing the key.
pub(super) fn encryption_label(key: &str) -> &'static str {
    if key.trim().is_empty() {
        "disabled"
    } else {
        "enabled (key set)"
    }
}

/// The shared guard error speaks in GUI terms; point CLI users at the flag that
/// confirms replacing encrypted cloud data with plaintext.
pub(super) fn with_plaintext_overwrite_hint(error: AppError) -> AppError {
    match error {
        AppError::Localized {
            key: key @ "sync.encryption.remote_encrypted_missing_key",
            zh,
            en,
        } => AppError::Localized {
            key,
            zh: format!("{zh}如确需用明文覆盖远端加密数据，请使用 --allow-plaintext-overwrite 重新上传。"),
            en: format!("{en} To replace the encrypted remote data with plaintext anyway, rerun upload with --allow-plaintext-overwrite."),
        },
        other => other,
    }
}

fn yes_no(value: bool) -> &'static str {
    if value {
        "yes"
    } else {
        "no"
    }
}

fn blank_as_na(value: &str) -> &str {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        "N/A"
    } else {
        trimmed
    }
}

#[cfg(test)]
mod tests {
    use super::merged_settings;
    use crate::{WebDavSyncSettings, WebDavSyncStatus};

    #[test]
    fn merged_settings_updates_selected_fields_only() {
        let current = WebDavSyncSettings {
            enabled: true,
            base_url: "https://dav.example.com/root".to_string(),
            remote_root: "sync-root".to_string(),
            profile: "default".to_string(),
            username: "demo".to_string(),
            password: "secret".to_string(),
            auto_sync: false,
            encryption_key: "shared-key".to_string(),
            status: WebDavSyncStatus {
                last_error: Some("boom".to_string()),
                ..WebDavSyncStatus::default()
            },
        };

        let merged = merged_settings(
            Some(current),
            None,
            Some("next-root".to_string()),
            None,
            None,
            None,
            false,
            false,
            true,
            false,
            None,
        );

        assert!(merged.enabled);
        assert_eq!(merged.base_url, "https://dav.example.com/root");
        assert_eq!(merged.remote_root, "next-root");
        assert_eq!(merged.profile, "default");
        assert_eq!(merged.username, "demo");
        assert_eq!(merged.password, "secret");
        assert!(merged.auto_sync);
        assert_eq!(merged.encryption_key, "shared-key");
        assert_eq!(merged.status.last_error.as_deref(), Some("boom"));
    }

    #[test]
    fn merged_settings_sets_and_clears_encryption_key() {
        let set = merged_settings(
            None,
            None,
            None,
            None,
            None,
            None,
            false,
            false,
            false,
            false,
            super::encryption_key_update(Some("k1".to_string()), false),
        );
        assert_eq!(set.encryption_key, "k1");

        let cleared = merged_settings(
            Some(set),
            None,
            None,
            None,
            None,
            None,
            false,
            false,
            false,
            false,
            super::encryption_key_update(None, true),
        );
        assert!(cleared.encryption_key.is_empty());
        assert_eq!(super::encryption_label(&cleared.encryption_key), "disabled");
        assert!(!super::encryption_label("k1").contains("k1"));
    }

    #[test]
    fn missing_key_upload_refusal_points_to_the_confirmation_flag() {
        use crate::error::AppError;

        let hinted = super::with_plaintext_overwrite_hint(AppError::localized(
            "sync.encryption.remote_encrypted_missing_key",
            "zh",
            "en",
        ));
        let AppError::Localized { key, zh, en } = hinted else {
            panic!("expected localized error");
        };
        assert_eq!(key, "sync.encryption.remote_encrypted_missing_key");
        assert!(zh.contains("--allow-plaintext-overwrite"));
        assert!(en.contains("--allow-plaintext-overwrite"));

        let mismatch = super::with_plaintext_overwrite_hint(AppError::localized(
            "sync.encryption.key_mismatch",
            "zh",
            "en",
        ));
        assert!(!mismatch.to_string().contains("--allow-plaintext-overwrite"));
    }
}
