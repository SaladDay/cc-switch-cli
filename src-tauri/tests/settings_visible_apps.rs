#![allow(dead_code)]

use serde_json::json;
use serial_test::serial;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

mod app_config {
    #[derive(Debug, Clone, PartialEq, Eq, Hash)]
    pub enum AppType {
        Claude,
        Codex,
        Gemini,
        OpenCode,
        OpenClaw,
        Hermes,
        Pi,
        Agy,
    }

    impl AppType {
        pub fn as_str(&self) -> &'static str {
            match self {
                AppType::Claude => "claude",
                AppType::Codex => "codex",
                AppType::Gemini => "gemini",
                AppType::OpenCode => "opencode",
                AppType::OpenClaw => "openclaw",
                AppType::Hermes => "hermes",
                AppType::Pi => "pi",
                AppType::Agy => "agy",
            }
        }
    }
}

mod claude_mcp {
    use crate::error::AppError;

    pub fn set_has_completed_onboarding() -> Result<(), AppError> {
        Ok(())
    }

    pub fn clear_has_completed_onboarding() -> Result<(), AppError> {
        Ok(())
    }
}

mod config {
    use serde::Serialize;
    use std::fs;
    use std::path::{Path, PathBuf};

    use crate::error::AppError;

    pub(crate) fn home_dir() -> Option<PathBuf> {
        dirs::home_dir()
    }

    pub(crate) fn get_app_config_dir() -> PathBuf {
        if let Some(custom) = std::env::var_os("CC_SWITCH_CONFIG_DIR") {
            let custom = PathBuf::from(custom);
            if !custom.to_string_lossy().trim().is_empty() {
                return custom;
            }
        }

        home_dir().expect("无法获取用户主目录").join(".cc-switch")
    }

    pub(crate) fn write_json_file<T: Serialize>(path: &Path, data: &T) -> Result<(), AppError> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| AppError::io(parent, e))?;
        }
        let json = serde_json::to_string_pretty(data)
            .map_err(|e| AppError::JsonSerialize { source: e })?;
        fs::write(path, json).map_err(|e| AppError::io(path, e))
    }
}

mod database {
    use super::error::AppError;
    use indexmap::IndexMap;
    use std::collections::HashMap;

    #[derive(Debug, Clone, Default)]
    pub struct Database {
        providers: HashMap<String, IndexMap<String, serde_json::Value>>,
        current: HashMap<String, String>,
    }

    impl Database {
        pub fn insert_provider(&mut self, app_type: &str, id: &str) {
            self.providers
                .entry(app_type.to_string())
                .or_default()
                .insert(id.to_string(), serde_json::json!({}));
        }

        pub fn set_db_current(&mut self, app_type: &str, id: &str) {
            self.current.insert(app_type.to_string(), id.to_string());
        }

        pub fn get_all_providers(
            &self,
            app_type: &str,
        ) -> Result<IndexMap<String, serde_json::Value>, AppError> {
            Ok(self.providers.get(app_type).cloned().unwrap_or_default())
        }

        pub fn get_current_provider(&self, app_type: &str) -> Result<Option<String>, AppError> {
            Ok(self.current.get(app_type).cloned())
        }
    }
}

mod error {
    use std::path::Path;
    use std::sync::PoisonError;

    use thiserror::Error;

    #[derive(Debug, Error)]
    pub enum AppError {
        #[error("配置错误: {0}")]
        Config(String),
        #[error("无效输入: {0}")]
        InvalidInput(String),
        #[error("IO 错误: {path}: {source}")]
        Io {
            path: String,
            #[source]
            source: std::io::Error,
        },
        #[error("JSON 序列化失败: {source}")]
        JsonSerialize {
            #[source]
            source: serde_json::Error,
        },
        #[error("锁获取失败: {0}")]
        Lock(String),
    }

    impl AppError {
        pub fn io(path: impl AsRef<Path>, source: std::io::Error) -> Self {
            Self::Io {
                path: path.as_ref().display().to_string(),
                source,
            }
        }

        pub fn localized(
            _key: &'static str,
            _zh: impl Into<String>,
            en: impl Into<String>,
        ) -> Self {
            Self::InvalidInput(en.into())
        }
    }

    impl<T> From<PoisonError<T>> for AppError {
        fn from(err: PoisonError<T>) -> Self {
            Self::Lock(err.to_string())
        }
    }
}

mod services {
    pub mod skill {
        use serde::{Deserialize, Serialize};

        #[derive(Debug, Clone, Copy, Serialize, Deserialize, Default)]
        #[serde(rename_all = "lowercase")]
        pub enum SyncMethod {
            #[default]
            Auto,
            Symlink,
            Copy,
        }

        #[derive(Debug, Clone, Copy, Serialize, Deserialize, Default)]
        #[serde(rename_all = "snake_case")]
        pub enum SkillStorageLocation {
            #[default]
            CcSwitch,
            Unified,
        }
    }

    pub mod webdav {
        use crate::error::AppError;
        use url::Url;

        pub fn parse_base_url(raw: &str) -> Result<Url, AppError> {
            let trimmed = raw.trim().trim_end_matches('/');
            let url = Url::parse(trimmed).map_err(|e| {
                AppError::InvalidInput(format!("WebDAV base_url 不是合法 URL: {e}"))
            })?;
            let scheme = url.scheme();
            if scheme != "http" && scheme != "https" {
                return Err(AppError::InvalidInput(
                    "WebDAV base_url 仅支持 http/https".to_string(),
                ));
            }

            validate_provider_base_url(&url)?;
            Ok(url)
        }

        fn validate_provider_base_url(url: &Url) -> Result<(), AppError> {
            let Some((provider_name, dav_example)) = detect_provider(url) else {
                return Ok(());
            };

            let points_under_dav = url
                .path_segments()
                .and_then(|mut segments| segments.next())
                .is_some_and(|segment| segment == "dav");
            if points_under_dav {
                return Ok(());
            }

            Err(AppError::InvalidInput(format!(
                "{provider_name} WebDAV base_url 必须指向 /dav 下的目录，例如 {dav_example}"
            )))
        }

        fn detect_provider(url: &Url) -> Option<(&'static str, &'static str)> {
            match url.host_str()? {
                host if host.eq_ignore_ascii_case("dav.jianguoyun.com") => {
                    Some(("坚果云", "https://dav.jianguoyun.com/dav/..."))
                }
                host if host.eq_ignore_ascii_case("dav.nutstore.net") => {
                    Some(("Nutstore", "https://dav.nutstore.net/dav/..."))
                }
                _ => None,
            }
        }
    }
}

mod test_support {
    use std::ffi::OsString;
    use std::path::Path;
    use std::sync::{Mutex, MutexGuard, OnceLock};

    pub(crate) struct TestEnvGuard {
        _lock: MutexGuard<'static, ()>,
        old_home: Option<OsString>,
        old_userprofile: Option<OsString>,
        old_cc_switch_config_dir: Option<OsString>,
    }

    pub(crate) fn lock_test_env() -> MutexGuard<'static, ()> {
        static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        LOCK.get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    impl TestEnvGuard {
        pub(crate) fn isolated(home: &Path) -> Self {
            let lock = lock_test_env();
            let old_home = std::env::var_os("HOME");
            let old_userprofile = std::env::var_os("USERPROFILE");
            let old_cc_switch_config_dir = std::env::var_os("CC_SWITCH_CONFIG_DIR");
            std::env::set_var("HOME", home);
            std::env::set_var("USERPROFILE", home);
            std::env::set_var("CC_SWITCH_CONFIG_DIR", home.join(".cc-switch"));
            crate::settings_impl::reload_test_settings();
            Self {
                _lock: lock,
                old_home,
                old_userprofile,
                old_cc_switch_config_dir,
            }
        }
    }

    impl Drop for TestEnvGuard {
        fn drop(&mut self) {
            restore("HOME", &self.old_home);
            restore("USERPROFILE", &self.old_userprofile);
            restore("CC_SWITCH_CONFIG_DIR", &self.old_cc_switch_config_dir);
            crate::settings_impl::reload_test_settings();
        }
    }

    fn restore(key: &str, value: &Option<OsString>) {
        match value {
            Some(value) => std::env::set_var(key, value),
            None => std::env::remove_var(key),
        }
    }
}

#[path = "../src/settings.rs"]
mod settings_impl;

use app_config::AppType;
use error::AppError;
use settings_impl::{
    default_visible_apps, get_settings, get_visible_apps, next_visible_app, reload_test_settings,
    set_visible_apps, update_settings, AppSettings, VisibleApps, VisibleAppsMode,
};

struct HomeGuard {
    _lock: std::sync::MutexGuard<'static, ()>,
    _temp: TempDir,
    old_home: Option<OsString>,
    old_userprofile: Option<OsString>,
    old_cc_switch_config_dir: Option<OsString>,
}

impl HomeGuard {
    fn new() -> Self {
        let lock = test_support::lock_test_env();
        let temp = tempfile::tempdir().expect("create tempdir");
        let old_home = std::env::var_os("HOME");
        let old_userprofile = std::env::var_os("USERPROFILE");
        let old_cc_switch_config_dir = std::env::var_os("CC_SWITCH_CONFIG_DIR");
        std::env::set_var("HOME", temp.path());
        std::env::set_var("USERPROFILE", temp.path());
        std::env::set_var("CC_SWITCH_CONFIG_DIR", temp.path().join(".cc-switch"));
        reload_test_settings();

        Self {
            _lock: lock,
            _temp: temp,
            old_home,
            old_userprofile,
            old_cc_switch_config_dir,
        }
    }

    fn path(&self) -> &Path {
        self._temp.path()
    }
}

impl Drop for HomeGuard {
    fn drop(&mut self) {
        if let Some(value) = self.old_home.take() {
            std::env::set_var("HOME", value);
        } else {
            std::env::remove_var("HOME");
        }

        if let Some(value) = self.old_userprofile.take() {
            std::env::set_var("USERPROFILE", value);
        } else {
            std::env::remove_var("USERPROFILE");
        }

        if let Some(value) = self.old_cc_switch_config_dir.take() {
            std::env::set_var("CC_SWITCH_CONFIG_DIR", value);
        } else {
            std::env::remove_var("CC_SWITCH_CONFIG_DIR");
        }

        reload_test_settings();
    }
}

fn settings_path(home: &HomeGuard) -> PathBuf {
    home.path().join(".cc-switch").join("settings.json")
}

fn write_settings_json(home: &HomeGuard, value: serde_json::Value) {
    let path = settings_path(home);
    fs::create_dir_all(path.parent().expect("settings parent")).expect("create settings dir");
    fs::write(
        &path,
        serde_json::to_string_pretty(&value).expect("serialize settings json"),
    )
    .expect("write settings json");
}

fn read_settings_json(home: &HomeGuard) -> serde_json::Value {
    let content = fs::read_to_string(settings_path(home)).expect("read settings json");
    serde_json::from_str(&content).expect("parse settings json")
}

#[test]
#[serial]
fn default_visible_apps_hide_gemini() {
    let _home = HomeGuard::new();

    let visible = default_visible_apps();
    assert_eq!(visible, get_visible_apps());
    assert_eq!(
        visible.ordered_enabled(),
        vec![
            AppType::Claude,
            AppType::Codex,
            AppType::OpenCode,
            AppType::Hermes,
            AppType::OpenClaw,
            AppType::Pi,
            AppType::Agy,
        ]
    );
    assert!(!visible.is_enabled_for(&AppType::Gemini));
}

#[test]
#[serial]
fn set_visible_apps_persists_visible_apps_as_camel_case_json() {
    let home = HomeGuard::new();

    set_visible_apps(VisibleApps {
        claude: false,
        codex: true,
        gemini: true,
        agy: false,
        opencode: false,
        openclaw: true,
        pi: false,
        hermes: true,
    })
    .expect("persist visible apps");

    let raw = fs::read_to_string(settings_path(&home)).expect("read settings json");
    assert!(raw.contains("\"visibleApps\""));
    assert!(!raw.contains("\"visible_apps\""));

    let value = read_settings_json(&home);
    assert_eq!(
        value["visibleApps"],
        json!({
            "claude": false,
            "codex": true,
            "gemini": true,
            "agy": false,
            "opencode": false,
            "openclaw": true,
            "hermes": true,
            "pi": false,
        })
    );
}

#[test]
#[serial]
fn settings_writes_preserve_desktop_keys() {
    let home = HomeGuard::new();
    write_settings_json(
        &home,
        json!({
            "showProviderSearch": true,
            "sessionAutoSyncEnabled": false,
            "codexQuotaProtection": { "enabled": false },
            "visibleApps": { "claude": false, "codex": true, "claude-desktop": true },
            "localMigrations": { "codexQuotaProtectionDefaultOnV1": true }
        }),
    );
    reload_test_settings();

    settings_impl::mark_codex_provider_template_migrated(
        settings_impl::CodexProviderTemplateMigration {
            completed_at: "2026-01-01T00:00:00Z".into(),
            migrated_provider_ids: Vec::new(),
        },
    )
    .expect("record startup migration");

    let assert_preserved = |value: &serde_json::Value| {
        assert_eq!(value["showProviderSearch"], true);
        assert_eq!(value["sessionAutoSyncEnabled"], false);
        assert_eq!(value["codexQuotaProtection"], json!({ "enabled": false }));
        assert_eq!(value["visibleApps"]["claude"], false);
        assert_eq!(value["visibleApps"]["claude-desktop"], true);
        let migrations = &value["localMigrations"];
        assert_eq!(migrations["codexQuotaProtectionDefaultOnV1"], true);
        assert!(migrations["codexProviderTemplateV2"].is_object());
    };
    assert_preserved(&read_settings_json(&home));

    reload_test_settings();
    settings_impl::set_skill_sync_method(services::skill::SyncMethod::Copy)
        .expect("change skill sync method");
    let saved = read_settings_json(&home);
    assert_eq!(saved["skillSyncMethod"], "copy");
    assert_preserved(&saved);
}

#[test]
#[serial]
fn settings_save_keeps_new_desktop_fields_but_does_not_restore_cleared_fields() {
    let home = HomeGuard::new();
    write_settings_json(&home, json!({ "preferredEditor": "vim" }));
    reload_test_settings();

    // The desktop app can edit the file while the CLI has settings cached.
    let mut desktop = read_settings_json(&home);
    desktop["visibleApps"] = json!({ "claude-desktop": false });
    desktop["sessionAutoSyncEnabled"] = json!(false);
    write_settings_json(&home, desktop);

    let mut settings = get_settings();
    settings.preferred_editor = None;
    settings.visible_apps = VisibleApps {
        codex: false,
        ..default_visible_apps()
    };
    update_settings(settings).expect("clear editor and replace visible apps");
    let saved = read_settings_json(&home);
    assert!(saved.get("preferredEditor").is_none());
    assert_eq!(saved["visibleApps"]["codex"], false);
    assert_eq!(saved["visibleApps"]["claude-desktop"], false);
    assert_eq!(saved["sessionAutoSyncEnabled"], false);
    assert!(saved.get("localMigrations").is_none());
}

#[test]
#[serial]
fn settings_save_leaves_unparseable_settings_untouched() {
    let home = HomeGuard::new();
    write_settings_json(&home, json!({ "visibleApps": null, "language": "zh" }));
    let original = fs::read(settings_path(&home)).unwrap();
    let settings = AppSettings::load();
    assert!(settings.save().is_err());
    assert_eq!(fs::read(settings_path(&home)).unwrap(), original);
}

#[test]
#[serial]
fn load_reads_valid_non_default_visible_apps_from_settings_json() {
    let home = HomeGuard::new();
    write_settings_json(
        &home,
        json!({
            "visibleApps": {
                "claude": false,
                "codex": true,
                "gemini": true,
                "opencode": true,
                "openclaw": false,
                "hermes": true,
            }
        }),
    );

    reload_test_settings();

    let visible = get_visible_apps();
    assert_eq!(
        visible,
        VisibleApps {
            claude: false,
            codex: true,
            gemini: true,
            agy: true,
            opencode: true,
            openclaw: false,
            pi: true,
            hermes: true,
        }
    );
    assert_eq!(
        visible.ordered_enabled(),
        vec![
            AppType::Codex,
            AppType::Gemini,
            AppType::OpenCode,
            AppType::Hermes,
            AppType::Pi,
            AppType::Agy,
        ]
    );
}

#[test]
#[serial]
fn load_partial_visible_apps_object_uses_defaults_for_missing_keys() {
    let home = HomeGuard::new();
    write_settings_json(
        &home,
        json!({
            "visibleApps": {
                "claude": false
            }
        }),
    );

    reload_test_settings();

    assert_eq!(
        get_visible_apps(),
        VisibleApps {
            claude: false,
            codex: true,
            gemini: false,
            agy: true,
            opencode: true,
            openclaw: true,
            pi: true,
            hermes: true,
        }
    );
}

#[test]
#[serial]
fn missing_visible_apps_field_uses_defaults_without_losing_other_fields() {
    let home = HomeGuard::new();
    write_settings_json(
        &home,
        json!({
            "showInTray": false,
            "language": "zh"
        }),
    );

    reload_test_settings();

    assert_eq!(get_visible_apps(), default_visible_apps());

    let settings = get_settings();
    assert!(!settings.show_in_tray);
    assert_eq!(settings.language.as_deref(), Some("zh"));
}

#[test]
#[serial]
fn new_settings_default_to_auto_visible_apps_mode_with_pending_prompt() {
    let _home = HomeGuard::new();

    let settings = get_settings();
    assert_eq!(settings.visible_apps_settings.mode, VisibleAppsMode::Auto);
    assert!(!settings.visible_apps_settings.auto_prompt_decided);
}

#[test]
#[serial]
fn existing_settings_without_visible_apps_settings_migrate_to_manual_mode() {
    let home = HomeGuard::new();
    write_settings_json(
        &home,
        json!({
            "visibleApps": {
                "claude": true,
                "codex": false,
                "gemini": true,
                "opencode": false,
                "hermes": false,
                "openclaw": true
            }
        }),
    );

    reload_test_settings();

    let settings = get_settings();
    assert_eq!(settings.visible_apps_settings.mode, VisibleAppsMode::Manual);
    assert!(settings.visible_apps_settings.auto_prompt_decided);
    assert!(settings.visible_apps.claude);
    assert!(settings.visible_apps.gemini);
    assert!(settings.visible_apps.openclaw);
}

#[test]
#[serial]
fn set_visible_apps_rejects_zero_selection() {
    let _home = HomeGuard::new();

    let err = set_visible_apps(VisibleApps {
        claude: false,
        codex: false,
        gemini: false,
        agy: false,
        opencode: false,
        openclaw: false,
        pi: false,
        hermes: false,
    })
    .expect_err("zero visible apps should be rejected");

    match err {
        AppError::InvalidInput(message) => assert!(message.contains("At least one app")),
        other => panic!("unexpected error: {other:?}"),
    }
}

#[test]
#[serial]
fn update_settings_rejects_all_false_visible_apps() {
    let _home = HomeGuard::new();

    let settings = AppSettings {
        visible_apps: VisibleApps {
            claude: false,
            codex: false,
            gemini: false,
            agy: false,
            opencode: false,
            openclaw: false,
            pi: false,
            hermes: false,
        },
        ..Default::default()
    };

    let err =
        update_settings(settings).expect_err("update_settings should reject zero visible apps");

    match err {
        AppError::InvalidInput(message) => assert!(message.contains("At least one app")),
        other => panic!("unexpected error: {other:?}"),
    }
}

#[test]
#[serial]
fn empty_visible_apps_object_normalizes_without_resetting_the_file() {
    let home = HomeGuard::new();
    let path = settings_path(&home);
    write_settings_json(
        &home,
        json!({
            "showInTray": false,
            "visibleApps": {}
        }),
    );

    let original = fs::read_to_string(&path).expect("read original settings json");
    reload_test_settings();

    assert_eq!(get_visible_apps(), default_visible_apps());
    assert!(!get_settings().show_in_tray);
    assert_eq!(
        fs::read_to_string(&path).expect("read settings json after load"),
        original
    );
}

#[test]
#[serial]
fn load_normalizes_all_false_visible_apps_to_defaults() {
    let home = HomeGuard::new();
    write_settings_json(
        &home,
        json!({
            "visibleApps": {
                "claude": false,
                "codex": false,
                "gemini": false,
                "opencode": false,
                "openclaw": false,
                "hermes": false,
                "pi": false,
                "agy": false
            }
        }),
    );

    reload_test_settings();

    let settings = AppSettings::load();
    assert_eq!(settings.visible_apps, default_visible_apps());
    assert_eq!(get_visible_apps(), default_visible_apps());
}

#[test]
#[serial]
fn malformed_visible_apps_json_falls_back_to_full_defaults() {
    let home = HomeGuard::new();
    write_settings_json(
        &home,
        json!({
            "showInTray": false,
            "language": "zh",
            "visibleApps": {
                "claude": "yes"
            }
        }),
    );

    reload_test_settings();

    let settings = get_settings();
    assert_eq!(settings.show_in_tray, AppSettings::default().show_in_tray);
    assert_eq!(settings.language, AppSettings::default().language);
    assert_eq!(settings.visible_apps, default_visible_apps());
}

#[test]
#[serial]
fn next_visible_app_wraps_and_skips_hidden_entries() {
    let visible = VisibleApps {
        claude: true,
        codex: false,
        gemini: false,
        agy: false,
        opencode: true,
        openclaw: true,
        pi: false,
        hermes: true,
    };

    assert_eq!(
        next_visible_app(&visible, &AppType::Claude, 1),
        Some(AppType::OpenCode)
    );
    assert_eq!(
        next_visible_app(&visible, &AppType::OpenClaw, 1),
        Some(AppType::Claude)
    );
    assert_eq!(
        next_visible_app(&visible, &AppType::Hermes, 1),
        Some(AppType::OpenClaw)
    );
    assert_eq!(
        next_visible_app(&visible, &AppType::Claude, -1),
        Some(AppType::OpenClaw)
    );
    assert_eq!(
        next_visible_app(&visible, &AppType::Hermes, -1),
        Some(AppType::OpenCode)
    );
    assert_eq!(
        next_visible_app(&visible, &AppType::OpenCode, -1),
        Some(AppType::Claude)
    );
}
