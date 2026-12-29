//! Transport-independent cloud-sync protocol.
//!
//! WebDAV and S3 deliberately share the same manifest and artifact format so
//! either transport receives the same validation and restore guarantees.

use std::collections::BTreeMap;
use std::error::Error as _;
use std::future::Future;
use std::sync::OnceLock;
use std::time::Duration;

use chrono::Utc;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tempfile::tempdir;

use crate::database::{Database, SCHEMA_VERSION};
use crate::error::AppError;
use crate::store::AppState;

use super::skill::{skill_state_read_guard, skill_state_write_guard};
use super::sync_crypto;
use super::webdav_sync::archive::{restore_skills_zip, zip_skills_ssot, SkillsBackup};

pub(crate) const PROTOCOL_FORMAT: &str = "cc-switch-webdav-sync";
pub(crate) const PROTOCOL_VERSION: u32 = 2;
pub(crate) const DB_COMPAT_VERSION: u32 = 6;
pub(crate) const LEGACY_DB_COMPAT_VERSION: u32 = 5;
pub(crate) const REMOTE_DB_SQL: &str = "db.sql";
pub(crate) const REMOTE_SKILLS_ZIP: &str = "skills.zip";
pub(crate) const REMOTE_MANIFEST: &str = "manifest.json";
pub(crate) const MAX_MANIFEST_BYTES: usize = 1024 * 1024;
pub(crate) const MAX_SYNC_ARTIFACT_BYTES: u64 = 512 * 1024 * 1024;
/// Download size cap allowing for encryption framing overhead on top of [`MAX_SYNC_ARTIFACT_BYTES`].
pub(crate) const MAX_SYNC_DOWNLOAD_BYTES: usize =
    MAX_SYNC_ARTIFACT_BYTES as usize + sync_crypto::ENCRYPTION_OVERHEAD;

// ─── Transfer timeouts ──────────────────────────────────────

/// Floor of the overall timeout for large transfers (`db.sql`, `skills.zip`).
const TRANSFER_BASE_TIMEOUT_SECS: u64 = 300;
/// Slowest throughput the overall timeout still accommodates (16 KiB/s).
const TRANSFER_MIN_BYTES_PER_SEC: u64 = 16 * 1024;
/// A transfer making no progress for this long (headers or between body chunks) stalls.
pub(crate) const TRANSFER_IDLE_TIMEOUT: Duration = Duration::from_secs(120);

/// Overall timeout for transferring up to `len` bytes.
pub(crate) fn transfer_timeout(len: u64) -> Duration {
    Duration::from_secs(TRANSFER_BASE_TIMEOUT_SECS.saturating_add(len / TRANSFER_MIN_BYTES_PER_SEC))
}

fn describe_reqwest_error(err: reqwest::Error) -> String {
    let err = err.without_url();
    let mut parts = vec![err.to_string()];
    let mut source = err.source();
    while let Some(cause) = source {
        let msg = cause.to_string();
        if !msg.is_empty() && parts.last().is_none_or(|prev| prev != &msg) {
            parts.push(msg);
        }
        source = cause.source();
    }
    parts.join(": ")
}

/// Describe a WebDAV/S3 transport failure as `(zh, en)` with the underlying cause chain.
pub(crate) fn transport_failure_reason(err: reqwest::Error) -> (String, String) {
    let (zh, en) = if err.is_timeout() {
        ("请求超时", "request timed out")
    } else if err.is_connect() {
        ("连接失败", "connection failed")
    } else if err.is_builder() {
        ("请求构造失败", "request build failed")
    } else if err.is_request() {
        ("发送失败", "failed to send")
    } else {
        ("网络请求失败", "network request failed")
    };
    let detail = describe_reqwest_error(err);
    (format!("{zh}: {detail}"), format!("{en}: {detail}"))
}

pub(crate) const MAX_DEVICE_NAME_LEN: usize = 64;

/// Serialize uploads and downloads across every cloud transport. Separate
/// WebDAV and S3 locks allowed both to replace the database and Skills SSOT at
/// the same time.
pub(crate) fn sync_mutex() -> &'static tokio::sync::Mutex<()> {
    static LOCK: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| tokio::sync::Mutex::new(()))
}

pub(crate) async fn run_with_sync_lock<T, Fut>(operation: Fut) -> Result<T, AppError>
where
    Fut: Future<Output = Result<T, AppError>>,
{
    let _guard = sync_mutex().lock().await;
    operation.await
}

pub(crate) fn run_with_sync_lock_sync<T>(
    operation: impl FnOnce() -> Result<T, AppError>,
) -> Result<T, AppError> {
    // Only drive lock acquisition in LocalPool. The synchronous restore and
    // post-import projection call async helpers through block_on themselves.
    // Keep the guard alive across the operation without nesting executors.
    let _guard = futures::executor::block_on(sync_mutex().lock());
    operation()
}

pub(crate) fn project_restored_state_best_effort(
    state: &AppState,
    context: &str,
) -> Option<String> {
    match super::ProviderService::sync_current_to_live(state) {
        Ok(()) => None,
        Err(error) => {
            log::warn!("{context} completed but live config sync failed: {error}");
            Some(error.to_string())
        }
    }
}

pub(crate) fn project_current_restored_state_best_effort(context: &str) -> Option<String> {
    match AppState::try_new() {
        Ok(state) => project_restored_state_best_effort(&state, context),
        Err(error) => {
            log::warn!("{context} completed but state reload failed: {error}");
            Some(error.to_string())
        }
    }
}

pub(crate) fn localized(
    key: &'static str,
    zh: impl Into<String>,
    en: impl Into<String>,
) -> AppError {
    AppError::localized(key, zh, en)
}

fn io_context_localized(
    _key: &'static str,
    zh: impl Into<String>,
    en: impl Into<String>,
    source: std::io::Error,
) -> AppError {
    let zh_message = zh.into();
    let en_message = en.into();
    AppError::IoContext {
        context: format!("{zh_message} ({en_message})"),
        source,
    }
}

// ─── Cloud-data encryption helpers ───────────────────────────
//
// Mirrors the desktop app (v4.0.47 `sync_protocol.rs`): artifacts are sealed
// after the manifest records their *plaintext* size and SHA-256, so download
// must decrypt before `verify_artifact`.

/// Seal an artifact before upload when an encryption key is configured.
///
/// Returns `(bytes, content_type)`. Encrypted payloads are opaque binary
/// (`application/octet-stream`); without a key the plaintext and its original
/// content type pass through unchanged.
pub(crate) fn encrypt_artifact_for_upload(
    plaintext: Vec<u8>,
    plaintext_content_type: &'static str,
    key: &str,
) -> Result<(Vec<u8>, &'static str), AppError> {
    let key = key.trim();
    if key.is_empty() {
        return Ok((plaintext, plaintext_content_type));
    }
    let sealed = sync_crypto::encrypt(&plaintext, key)
        .map_err(|e| AppError::Config(format!("Encryption failed: {e}")))?;
    Ok((sealed, "application/octet-stream"))
}

/// Open a downloaded artifact when it is encrypted.
///
/// Encrypted artifacts are detected by their header, so plaintext artifacts
/// from older/other clients are returned unchanged. An encrypted artifact
/// without a configured key is a hard error.
pub(crate) fn decrypt_artifact_from_download(
    bytes: Vec<u8>,
    key: &str,
    artifact_name: &str,
) -> Result<Vec<u8>, AppError> {
    if !sync_crypto::is_encrypted(&bytes) {
        return Ok(bytes);
    }
    let key = key.trim();
    if key.is_empty() {
        return Err(localized(
            "sync.encryption.missing_key",
            format!(
                "远端 artifact {artifact_name} 已加密，但未配置加密密钥。请在同步设置中填写云数据加密密钥。"
            ),
            format!(
                "Remote artifact {artifact_name} is encrypted but no encryption key is configured. Set the cloud data encryption key in sync settings."
            ),
        ));
    }
    sync_crypto::decrypt(&bytes, key)
        .map_err(|e| AppError::Config(format!("Decryption of {artifact_name} failed: {e}")))
}

/// Result of inspecting a remote manifest's encryption metadata against this device's key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RemoteEncryptionStatus {
    Unencrypted,
    Matched,
    MissingKey,
    KeyMismatch,
    UnsupportedVersion(u32),
    Malformed,
}

impl RemoteEncryptionStatus {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Unencrypted => "none",
            Self::Matched => "matched",
            Self::MissingKey => "missing_key",
            Self::KeyMismatch => "key_mismatch",
            Self::UnsupportedVersion(_) => "unsupported_version",
            Self::Malformed => "malformed",
        }
    }
}

/// Inspect whether the remote manifest is encrypted and whether `local_key` matches it.
pub(crate) fn inspect_remote_encryption(
    remote_manifest: Option<&SyncManifest>,
    local_key: &str,
) -> RemoteEncryptionStatus {
    let Some(enc) = remote_manifest.and_then(|m| m.encryption.as_ref()) else {
        return RemoteEncryptionStatus::Unencrypted;
    };

    if enc.version != sync_crypto::FORMAT_VERSION {
        return RemoteEncryptionStatus::UnsupportedVersion(enc.version);
    }

    let key = local_key.trim();
    if key.is_empty() {
        return RemoteEncryptionStatus::MissingKey;
    }

    match sync_crypto::verify_key_check(key, enc.version, &enc.salt, &enc.key_check) {
        sync_crypto::KeyCheckResult::Matched => RemoteEncryptionStatus::Matched,
        sync_crypto::KeyCheckResult::Mismatched => RemoteEncryptionStatus::KeyMismatch,
        sync_crypto::KeyCheckResult::UnsupportedVersion => {
            RemoteEncryptionStatus::UnsupportedVersion(enc.version)
        }
        sync_crypto::KeyCheckResult::MalformedMetadata => RemoteEncryptionStatus::Malformed,
    }
}

/// Guard uploads so a device without the encryption key (or with a mismatched key)
/// cannot silently overwrite an encrypted remote snapshot.
///
/// - Mismatched keys and unsupported/malformed encryption metadata are always refused.
/// - Downgrading an encrypted remote back to plaintext (`MissingKey`) is only allowed
///   when `allow_plaintext_overwrite` is explicitly `true`.
pub(crate) fn validate_upload_against_remote_encryption(
    remote_manifest: Option<&SyncManifest>,
    local_key: &str,
    allow_plaintext_overwrite: bool,
) -> Result<(), AppError> {
    match inspect_remote_encryption(remote_manifest, local_key) {
        RemoteEncryptionStatus::Unencrypted | RemoteEncryptionStatus::Matched => Ok(()),
        RemoteEncryptionStatus::MissingKey => {
            if allow_plaintext_overwrite {
                Ok(())
            } else {
                Err(localized(
                    "sync.encryption.remote_encrypted_missing_key",
                    "远端同步数据已加密，但当前设备未配置加密密钥，已阻止明文覆盖。请填写与其他设备一致的云数据加密密钥后再上传。",
                    "Remote sync data is encrypted, but this device has no encryption key configured. Enter the same Cloud Data Encryption Key used on your other devices before uploading.",
                ))
            }
        }
        RemoteEncryptionStatus::KeyMismatch => Err(localized(
            "sync.encryption.key_mismatch",
            "当前设备的云数据加密密钥与远端不匹配，已阻止上传。请填写与其他设备一致的云数据加密密钥。",
            "This device's Cloud Data Encryption Key does not match the encrypted remote snapshot. Enter the same key used on your other devices before uploading.",
        )),
        RemoteEncryptionStatus::UnsupportedVersion(version) => Err(localized(
            "sync.encryption.unsupported_version",
            format!("远端同步数据使用了不受支持的加密格式 (v{version})，请升级 CC Switch 后重试。"),
            format!("Remote sync data uses an unsupported encryption format (v{version}). Upgrade CC Switch and try again."),
        )),
        RemoteEncryptionStatus::Malformed => Err(localized(
            "sync.encryption.invalid_metadata",
            "远端 manifest 中的加密校验信息无效，已阻止上传。",
            "Remote manifest contains invalid encryption metadata; upload refused.",
        )),
    }
}

/// Fail-fast check on download before fetching potentially large artifacts.
pub(crate) fn validate_download_against_remote_encryption(
    remote_manifest: &SyncManifest,
    local_key: &str,
) -> Result<(), AppError> {
    match inspect_remote_encryption(Some(remote_manifest), local_key) {
        RemoteEncryptionStatus::Unencrypted | RemoteEncryptionStatus::Matched => Ok(()),
        RemoteEncryptionStatus::MissingKey => Err(localized(
            "sync.encryption.missing_key",
            "远端同步数据已加密，但当前设备未配置加密密钥。请在同步设置中填写云数据加密密钥。",
            "Remote sync data is encrypted, but no encryption key is configured. Set the Cloud Data Encryption Key in sync settings.",
        )),
        RemoteEncryptionStatus::KeyMismatch => Err(localized(
            "sync.encryption.download_key_mismatch",
            "当前设备的云数据加密密钥与远端不匹配，无法解密。请检查密钥是否与其他设备一致。",
            "This device's Cloud Data Encryption Key does not match the remote snapshot. Check that it matches your other devices.",
        )),
        RemoteEncryptionStatus::UnsupportedVersion(version) => Err(localized(
            "sync.encryption.unsupported_version",
            format!("远端同步数据使用了不受支持的加密格式 (v{version})，请升级 CC Switch 后重试。"),
            format!("Remote sync data uses an unsupported encryption format (v{version}). Upgrade CC Switch and try again."),
        )),
        RemoteEncryptionStatus::Malformed => Err(localized(
            "sync.encryption.invalid_metadata",
            "远端 manifest 中的加密校验信息无效，无法解密。",
            "Remote manifest contains invalid encryption metadata.",
        )),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SyncEncryptionMeta {
    pub version: u32,
    pub salt: String,
    pub key_check: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SyncManifest {
    pub format: String,
    pub version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub db_compat_version: Option<u32>,
    pub device_name: String,
    pub created_at: String,
    pub artifacts: BTreeMap<String, ArtifactMeta>,
    pub snapshot_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub encryption: Option<SyncEncryptionMeta>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct ArtifactMeta {
    pub sha256: String,
    pub size: u64,
}

pub(crate) struct LocalSnapshot {
    pub db_sql: Vec<u8>,
    pub skills_zip: Vec<u8>,
    pub manifest_bytes: Vec<u8>,
    pub manifest_hash: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RemoteLayout {
    Current,
    Legacy,
}

impl RemoteLayout {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Current => "current",
            Self::Legacy => "legacy",
        }
    }
}

pub(super) struct RemoteSnapshot {
    pub layout: RemoteLayout,
    pub manifest: SyncManifest,
    pub manifest_bytes: Vec<u8>,
    pub manifest_etag: Option<String>,
}

impl RemoteSnapshot {
    pub(super) fn parse(
        layout: RemoteLayout,
        response: Option<(Vec<u8>, Option<String>)>,
    ) -> Result<Option<Self>, AppError> {
        let Some((manifest_bytes, manifest_etag)) = response else {
            return Ok(None);
        };
        let manifest = serde_json::from_slice(&manifest_bytes)
            .map_err(|e| AppError::json(REMOTE_MANIFEST, e))?;
        Ok(Some(Self {
            layout,
            manifest,
            manifest_bytes,
            manifest_etag,
        }))
    }
}

pub(crate) fn build_local_snapshot(encryption_key: &str) -> Result<LocalSnapshot, AppError> {
    let db = Database::init()?;
    // Keep Skills database rows and the filesystem SSOT at one logical point
    // in time while the two snapshot artifacts are built.
    let _skill_state_guard = skill_state_read_guard();
    let db_sql = db.export_sql_string_for_sync()?.into_bytes();

    let temp = tempdir().map_err(|error| {
        io_context_localized(
            "sync.snapshot_tmpdir_failed",
            "创建同步快照临时目录失败",
            "Failed to create temporary directory for sync snapshot",
            error,
        )
    })?;
    let skills_zip_path = temp.path().join(REMOTE_SKILLS_ZIP);
    zip_skills_ssot(&skills_zip_path)?;
    let skills_zip =
        std::fs::read(&skills_zip_path).map_err(|error| AppError::io(&skills_zip_path, error))?;

    let mut artifacts = BTreeMap::new();
    artifacts.insert(
        REMOTE_DB_SQL.to_string(),
        ArtifactMeta {
            sha256: sha256_hex(&db_sql),
            size: db_sql.len() as u64,
        },
    );
    artifacts.insert(
        REMOTE_SKILLS_ZIP.to_string(),
        ArtifactMeta {
            sha256: sha256_hex(&skills_zip),
            size: skills_zip.len() as u64,
        },
    );

    let encryption_key = encryption_key.trim();
    let encryption = if encryption_key.is_empty() {
        None
    } else {
        let (salt, key_check) = sync_crypto::compute_key_check(encryption_key).map_err(|e| {
            AppError::Config(format!("Failed to compute encryption key check: {e}"))
        })?;
        Some(SyncEncryptionMeta {
            version: sync_crypto::FORMAT_VERSION,
            salt,
            key_check,
        })
    };

    let manifest = SyncManifest {
        format: PROTOCOL_FORMAT.to_string(),
        version: PROTOCOL_VERSION,
        db_compat_version: Some(DB_COMPAT_VERSION),
        device_name: detect_system_device_name().unwrap_or_else(|| "Unknown Device".to_string()),
        created_at: Utc::now().to_rfc3339(),
        snapshot_id: compute_snapshot_id(&artifacts),
        artifacts,
        encryption,
    };
    let manifest_bytes = serde_json::to_vec_pretty(&manifest)
        .map_err(|source| AppError::JsonSerialize { source })?;
    let manifest_hash = sha256_hex(&manifest_bytes);

    Ok(LocalSnapshot {
        db_sql,
        skills_zip,
        manifest_bytes,
        manifest_hash,
    })
}

pub(crate) fn effective_db_compat_version(
    manifest: &SyncManifest,
    layout: RemoteLayout,
) -> Option<u32> {
    manifest
        .db_compat_version
        .or_else(|| (layout == RemoteLayout::Legacy).then_some(LEGACY_DB_COMPAT_VERSION))
}

pub(crate) fn validate_manifest_compat(
    manifest: &SyncManifest,
    layout: RemoteLayout,
) -> Result<(), AppError> {
    if manifest.format != PROTOCOL_FORMAT {
        return Err(localized(
            "sync.manifest_format_incompatible",
            format!("远端 manifest 格式不兼容: {}", manifest.format),
            format!(
                "Remote manifest format is incompatible: {}",
                manifest.format
            ),
        ));
    }
    if manifest.version != PROTOCOL_VERSION {
        return Err(localized(
            "sync.manifest_version_incompatible",
            format!(
                "远端 manifest 协议版本不兼容: v{} (本地 v{PROTOCOL_VERSION})",
                manifest.version
            ),
            format!(
                "Remote manifest protocol version is incompatible: v{} (local v{PROTOCOL_VERSION})",
                manifest.version
            ),
        ));
    }

    let Some(db_compat_version) = effective_db_compat_version(manifest, layout) else {
        return Err(localized(
            "sync.manifest_db_version_missing",
            "远端 manifest 缺少数据库兼容版本",
            "Remote manifest is missing the database compatibility version.",
        ));
    };

    match layout {
        RemoteLayout::Current if db_compat_version != DB_COMPAT_VERSION => {
            return Err(localized(
                "sync.manifest_db_version_incompatible",
                format!(
                    "远端数据库快照版本不兼容: db-v{db_compat_version} (本地 db-v{DB_COMPAT_VERSION})"
                ),
                format!(
                    "Remote database snapshot version is incompatible: db-v{db_compat_version} (local db-v{DB_COMPAT_VERSION})"
                ),
            ));
        }
        RemoteLayout::Legacy if db_compat_version > DB_COMPAT_VERSION => {
            return Err(localized(
                "sync.manifest_db_version_incompatible",
                format!(
                    "远端数据库快照版本不兼容: db-v{db_compat_version} (本地最高支持 db-v{DB_COMPAT_VERSION})"
                ),
                format!(
                    "Remote database snapshot version is incompatible: db-v{db_compat_version} (local supports up to db-v{DB_COMPAT_VERSION})"
                ),
            ));
        }
        _ => {}
    }
    Ok(())
}

pub(crate) fn validate_artifact_size_limit(name: &str, size: u64) -> Result<(), AppError> {
    if size > MAX_SYNC_ARTIFACT_BYTES {
        let max_mb = MAX_SYNC_ARTIFACT_BYTES / 1024 / 1024;
        return Err(localized(
            "sync.artifact_too_large",
            format!("artifact {name} 超过下载上限（{max_mb} MB）"),
            format!("Artifact {name} exceeds download limit ({max_mb} MB)"),
        ));
    }
    Ok(())
}

pub(crate) fn verify_artifact(
    bytes: &[u8],
    artifact_name: &str,
    meta: &ArtifactMeta,
) -> Result<(), AppError> {
    if bytes.len() as u64 != meta.size {
        return Err(localized(
            "sync.artifact_size_mismatch",
            format!(
                "artifact {artifact_name} 大小不匹配 (expected: {}, got: {})",
                meta.size,
                bytes.len()
            ),
            format!(
                "Artifact {artifact_name} size mismatch (expected: {}, got: {})",
                meta.size,
                bytes.len()
            ),
        ));
    }

    let actual_hash = sha256_hex(bytes);
    if actual_hash != meta.sha256 {
        return Err(localized(
            "sync.artifact_hash_mismatch",
            format!(
                "artifact {artifact_name} SHA256 校验失败 (expected: {}..., got: {}...)",
                meta.sha256.get(..8).unwrap_or(&meta.sha256),
                actual_hash.get(..8).unwrap_or(&actual_hash)
            ),
            format!(
                "Artifact {artifact_name} SHA256 verification failed (expected: {}..., got: {}...)",
                meta.sha256.get(..8).unwrap_or(&meta.sha256),
                actual_hash.get(..8).unwrap_or(&actual_hash)
            ),
        ));
    }
    Ok(())
}

/// Apply a verified snapshot while preserving the local WebDAV implementation's
/// future-schema preflight and Skills rollback guarantees.
pub(crate) fn apply_snapshot(db_sql: &[u8], skills_zip: &[u8]) -> Result<(), AppError> {
    let sql = std::str::from_utf8(db_sql).map_err(|error| {
        localized(
            "sync.sql_not_utf8",
            format!("SQL 非 UTF-8: {error}"),
            format!("SQL is not valid UTF-8: {error}"),
        )
    })?;
    validate_sql_user_version_for_import(sql)?;

    // Exclude local Skills mutations while both the SSOT and its database rows
    // are replaced. The outer sync/restore guards are acquired before this lock.
    let _skill_state_guard = skill_state_write_guard();
    let skills_backup = SkillsBackup::backup_current_skills()?;
    restore_skills_zip(skills_zip)?;

    let db = match Database::init().and_then(|db| db.import_sql_string_for_sync(sql).map(|_| db)) {
        Ok(db) => db,
        Err(db_error) => {
            if let Err(rollback_error) = skills_backup.restore() {
                return Err(localized(
                    "sync.db_import_and_rollback_failed",
                    format!("导入数据库失败: {db_error}; 同时回滚 Skills 失败: {rollback_error}"),
                    format!(
                        "Database import failed: {db_error}; skills rollback also failed: {rollback_error}"
                    ),
                ));
            }
            return Err(db_error);
        }
    };
    if let Err(error) = crate::services::global_proxy::reload_global_proxy_from_db(&db) {
        log::warn!("云同步导入后重建全局代理失败: {error}");
    }
    #[cfg(unix)]
    if let Err(error) = crate::daemon::notify_outbound_proxy_reload() {
        log::warn!("云同步导入后通知 daemon 重载全局代理失败: {error}");
    }

    Ok(())
}

pub(crate) async fn apply_snapshot_with_restore_guard(
    db_sql: &[u8],
    skills_zip: &[u8],
) -> Result<(), AppError> {
    let _guard = super::state_coordination::acquire_restore_mutation_guard()
        .await
        .map_err(AppError::Message)?;
    ensure_restore_allowed().await?;
    apply_snapshot(db_sql, skills_zip)
}

async fn ensure_restore_allowed() -> Result<(), AppError> {
    let db = std::sync::Arc::new(Database::init()?);
    let proxy_service = super::ProxyService::new(db);
    if proxy_service.get_status().await.running {
        return Err(localized(
            "sync.restore_proxy_running",
            "本地代理正在运行，请先停止代理后再执行云同步恢复",
            "The local proxy is running. Stop it before restoring a cloud-sync snapshot.",
        ));
    }

    let takeover_active = proxy_service
        .is_app_takeover_active(&crate::AppType::Claude)
        .await
        .map_err(AppError::Message)?
        || proxy_service
            .is_app_takeover_active(&crate::AppType::Codex)
            .await
            .map_err(AppError::Message)?
        || proxy_service
            .is_app_takeover_active(&crate::AppType::Gemini)
            .await
            .map_err(AppError::Message)?;
    if takeover_active {
        return Err(localized(
            "sync.restore_takeover_active",
            "当前仍有应用处于代理接管状态，请先关闭接管后再执行云同步恢复",
            "An app takeover is still active. Disable takeover before restoring a cloud-sync snapshot.",
        ));
    }
    Ok(())
}

pub(crate) fn validate_sql_user_version_for_import(sql: &str) -> Result<(), AppError> {
    let Some(version) = extract_sql_user_version(sql) else {
        return Ok(());
    };
    if version > SCHEMA_VERSION {
        return Err(localized(
            "sync.db_schema_too_new",
            format!(
                "远端数据库版本过新（{version}），当前应用仅支持 {SCHEMA_VERSION}，请先升级应用后再同步"
            ),
            format!(
                "Remote database schema is too new ({version}); this app supports up to {SCHEMA_VERSION}. Upgrade before syncing."
            ),
        ));
    }
    Ok(())
}

pub(crate) fn extract_sql_user_version(sql: &str) -> Option<i32> {
    sql.lines().find_map(|line| {
        let trimmed = line.trim_start_matches('\u{feff}').trim();
        let value = trimmed
            .strip_prefix("PRAGMA user_version")
            .and_then(|rest| rest.trim_start().strip_prefix('='))
            .map(|rest| rest.trim().trim_end_matches(';').trim())
            .or_else(|| trimmed.strip_prefix("-- user_version:").map(str::trim))?;
        value.parse::<i32>().ok()
    })
}

pub(crate) fn compute_snapshot_id(artifacts: &BTreeMap<String, ArtifactMeta>) -> String {
    let combined = artifacts
        .iter()
        .map(|(name, meta)| format!("{name}:{}", meta.sha256))
        .collect::<Vec<_>>()
        .join("|");
    sha256_hex(combined.as_bytes())
}

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

pub(crate) fn detect_system_device_name() -> Option<String> {
    let env_name = ["CC_SWITCH_DEVICE_NAME", "COMPUTERNAME", "HOSTNAME"]
        .iter()
        .filter_map(|key| std::env::var(key).ok())
        .find_map(|value| normalize_device_name(&value));
    if env_name.is_some() {
        return env_name;
    }

    let output = std::process::Command::new("hostname").output().ok()?;
    if !output.status.success() {
        return None;
    }
    normalize_device_name(&String::from_utf8(output.stdout).ok()?)
}

pub(crate) fn normalize_device_name(raw: &str) -> Option<String> {
    let compact = raw
        .chars()
        .fold(String::with_capacity(raw.len()), |mut result, character| {
            if character.is_whitespace() {
                result.push(' ');
            } else if !character.is_control() {
                result.push(character);
            }
            result
        });
    let normalized = compact.split_whitespace().collect::<Vec<_>>().join(" ");
    let limited = normalized
        .trim()
        .chars()
        .take(MAX_DEVICE_NAME_LEN)
        .collect::<String>();
    (!limited.is_empty()).then_some(limited)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synchronous_restore_can_run_async_helpers_while_holding_sync_lock() {
        let value = run_with_sync_lock_sync(|| {
            assert!(sync_mutex().try_lock().is_err());
            // Post-import projection acquires its own async mutation guard.
            // It must be able to drive that future without nesting LocalPool.
            let value = futures::executor::block_on(async { 42 });
            assert!(sync_mutex().try_lock().is_err());
            Ok(value)
        })
        .expect("synchronous restore should allow async helpers");
        assert_eq!(value, 42);
    }

    #[test]
    fn synchronous_restore_releases_sync_lock_after_error() {
        let error = run_with_sync_lock_sync::<()>(|| {
            assert!(sync_mutex().try_lock().is_err());
            Err(AppError::Message("restore failed".to_string()))
        })
        .expect_err("restore error should propagate");
        assert_eq!(error.to_string(), "restore failed");
        run_with_sync_lock_sync(|| Ok(())).expect("next restore can acquire the lock");
    }

    #[tokio::test]
    async fn cloud_and_synchronous_restore_paths_share_one_sync_mutex() {
        let webdav_lock = crate::services::webdav_sync::sync_mutex();
        let s3_lock = crate::services::s3_sync::sync_mutex();
        assert!(std::ptr::eq(webdav_lock, s3_lock));

        let guard = webdav_lock.lock().await;
        assert!(s3_lock.try_lock().is_err());
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let waiter = std::thread::spawn(move || {
            started_tx.send(()).expect("announce synchronous restore");
            run_with_sync_lock_sync(|| {
                entered_tx.send(()).expect("enter synchronous restore");
                Ok(())
            })
            .expect("run synchronous restore");
        });
        started_rx.recv().expect("wait for synchronous restore");
        assert!(
            entered_rx
                .recv_timeout(std::time::Duration::from_millis(100))
                .is_err(),
            "the synchronous restore path must wait for the cloud sync lock"
        );
        drop(guard);
        entered_rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .expect("synchronous restore enters after cloud sync");
        waiter.join().expect("join synchronous restore");
    }

    fn manifest(db_compat_version: Option<u32>) -> SyncManifest {
        SyncManifest {
            format: PROTOCOL_FORMAT.to_string(),
            version: PROTOCOL_VERSION,
            db_compat_version,
            device_name: "test-device".to_string(),
            created_at: "2026-01-01T00:00:00Z".to_string(),
            artifacts: BTreeMap::new(),
            snapshot_id: "snapshot".to_string(),
            encryption: None,
        }
    }

    #[test]
    fn future_database_schema_is_rejected_before_restore() {
        let sql = format!("PRAGMA user_version={};\n", SCHEMA_VERSION + 1);
        assert!(validate_sql_user_version_for_import(&sql).is_err());
    }

    #[test]
    fn current_database_schema_is_accepted() {
        let sql = format!("PRAGMA user_version={SCHEMA_VERSION};\n");
        assert!(validate_sql_user_version_for_import(&sql).is_ok());
    }

    #[test]
    fn upstream_v19_through_current_database_schemas_are_accepted() {
        for version in 19..=SCHEMA_VERSION {
            let sql = format!("PRAGMA user_version={version};\n");
            assert!(validate_sql_user_version_for_import(&sql).is_ok());
        }
    }

    #[test]
    fn custom_endpoint_behavior_remains_a_transport_concern() {
        assert_eq!(PROTOCOL_FORMAT, "cc-switch-webdav-sync");
        assert_eq!(PROTOCOL_VERSION, 2);
        assert_eq!(DB_COMPAT_VERSION, 6);
    }

    #[test]
    fn normalize_device_name_is_bounded_and_human_readable() {
        assert_eq!(
            normalize_device_name("  Mac\tBook \n Pro\u{0007} "),
            Some("Mac Book Pro".to_string())
        );
        assert_eq!(normalize_device_name(&"a".repeat(80)).unwrap().len(), 64);
    }

    #[test]
    fn current_layout_requires_exact_database_compatibility() {
        assert!(validate_manifest_compat(
            &manifest(Some(DB_COMPAT_VERSION)),
            RemoteLayout::Current
        )
        .is_ok());
        assert!(validate_manifest_compat(
            &manifest(Some(DB_COMPAT_VERSION + 1)),
            RemoteLayout::Current
        )
        .is_err());
        assert!(validate_manifest_compat(
            &manifest(Some(DB_COMPAT_VERSION - 1)),
            RemoteLayout::Current
        )
        .is_err());
    }

    #[test]
    fn artifact_verification_checks_size_and_hash() {
        let bytes = b"snapshot";
        let metadata = ArtifactMeta {
            sha256: sha256_hex(bytes),
            size: bytes.len() as u64,
        };
        assert!(verify_artifact(bytes, "db.sql", &metadata).is_ok());
        assert!(verify_artifact(b"changed", "db.sql", &metadata).is_err());
    }

    // ─── Cloud-data encryption (ported from desktop v4.0.47 tests) ───

    use crate::services::sync_crypto::desktop_vectors;

    fn encrypted_manifest(passphrase: &str) -> SyncManifest {
        let (salt, key_check) = sync_crypto::compute_key_check(passphrase).unwrap();
        let mut manifest = manifest(Some(DB_COMPAT_VERSION));
        manifest.encryption = Some(SyncEncryptionMeta {
            version: sync_crypto::FORMAT_VERSION,
            salt,
            key_check,
        });
        manifest
    }

    #[test]
    fn encrypt_artifact_passthrough_when_key_blank() {
        let (bytes, mime) =
            encrypt_artifact_for_upload(b"plain sql".to_vec(), "application/sql", "   ").unwrap();
        assert_eq!(bytes, b"plain sql");
        assert_eq!(mime, "application/sql");
        let opened = decrypt_artifact_from_download(bytes, "", "db.sql").unwrap();
        assert_eq!(opened, b"plain sql");
    }

    #[test]
    fn encrypt_and_decrypt_artifact_roundtrip() {
        let (bytes, mime) =
            encrypt_artifact_for_upload(b"secret sql".to_vec(), "application/sql", " my-key ")
                .unwrap();
        assert_eq!(mime, "application/octet-stream");
        assert!(sync_crypto::is_encrypted(&bytes));
        assert_ne!(bytes, b"secret sql");

        let opened = decrypt_artifact_from_download(bytes, "my-key", "db.sql").unwrap();
        assert_eq!(opened, b"secret sql");
    }

    #[test]
    fn decrypt_artifact_requires_key_when_encrypted() {
        let (bytes, _) =
            encrypt_artifact_for_upload(b"secret sql".to_vec(), "application/sql", "my-key")
                .unwrap();
        let err = decrypt_artifact_from_download(bytes, "", "db.sql").unwrap_err();
        assert!(
            err.to_string().contains("encryption key") || err.to_string().contains("加密密钥"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn decrypt_artifact_rejects_wrong_key() {
        let (bytes, _) =
            encrypt_artifact_for_upload(b"secret sql".to_vec(), "application/sql", "right-key")
                .unwrap();
        assert!(decrypt_artifact_from_download(bytes, "wrong-key", "db.sql").is_err());
    }

    #[test]
    fn manifest_omits_encryption_field_when_unencrypted() {
        let plain = manifest(Some(DB_COMPAT_VERSION));
        let val = serde_json::to_value(&plain).unwrap();
        assert!(val.get("encryption").is_none());

        let enc = encrypted_manifest("my-key");
        let enc_val = serde_json::to_value(&enc).unwrap();
        assert_eq!(
            enc_val
                .pointer("/encryption/version")
                .and_then(|v| v.as_u64()),
            Some(sync_crypto::FORMAT_VERSION as u64)
        );
        assert!(enc_val.pointer("/encryption/salt").is_some());
        assert!(enc_val.pointer("/encryption/keyCheck").is_some());
    }

    #[test]
    fn upload_guard_allows_unencrypted_or_empty_remote() {
        assert!(validate_upload_against_remote_encryption(None, "", false).is_ok());
        assert!(validate_upload_against_remote_encryption(None, "new-key", false).is_ok());

        let plain = manifest(Some(DB_COMPAT_VERSION));
        assert!(validate_upload_against_remote_encryption(Some(&plain), "", false).is_ok());
        assert!(validate_upload_against_remote_encryption(Some(&plain), "new-key", false).is_ok());
    }

    #[test]
    fn upload_guard_blocks_plaintext_overwrite_unless_explicitly_confirmed() {
        let remote = encrypted_manifest("shared-key");
        assert!(validate_upload_against_remote_encryption(Some(&remote), "", false).is_err());
        assert!(validate_upload_against_remote_encryption(Some(&remote), "   ", false).is_err());
        assert!(validate_upload_against_remote_encryption(Some(&remote), "", true).is_ok());
    }

    #[test]
    fn upload_guard_always_refuses_mismatched_key_even_when_flag_set() {
        let remote = encrypted_manifest("device-a-key");
        assert!(
            validate_upload_against_remote_encryption(Some(&remote), "device-a-key", false).is_ok()
        );
        assert!(
            validate_upload_against_remote_encryption(Some(&remote), "device-b-key", false)
                .is_err()
        );
        assert!(
            validate_upload_against_remote_encryption(Some(&remote), "device-b-key", true).is_err()
        );
    }

    #[test]
    fn upload_guard_refuses_unsupported_encryption_version() {
        let mut remote = encrypted_manifest("shared-key");
        remote.encryption.as_mut().unwrap().version = sync_crypto::FORMAT_VERSION + 1;
        assert!(
            validate_upload_against_remote_encryption(Some(&remote), "shared-key", false).is_err()
        );
        assert!(validate_upload_against_remote_encryption(Some(&remote), "", true).is_err());
    }

    #[test]
    fn download_guard_validates_key_before_fetching_artifacts() {
        let remote = encrypted_manifest("shared-key");
        assert!(validate_download_against_remote_encryption(&remote, "shared-key").is_ok());
        assert!(validate_download_against_remote_encryption(&remote, "").is_err());
        assert!(validate_download_against_remote_encryption(&remote, "wrong-key").is_err());
    }

    /// Reproduces the reported failure against a desktop v4.0.47 snapshot
    /// (`size mismatch (expected: N, got: N + 59)`) and proves the fix: the
    /// manifest describes the plaintext, so the artifact is opened first.
    #[test]
    fn desktop_v4_0_47_encrypted_snapshot_verifies_after_decryption() {
        let plaintext = desktop_vectors::DESKTOP_PLAINTEXT;
        let manifest_json = serde_json::json!({
            "format": PROTOCOL_FORMAT,
            "version": PROTOCOL_VERSION,
            "dbCompatVersion": DB_COMPAT_VERSION,
            "deviceName": "desktop",
            "createdAt": "2026-12-02T00:00:00+00:00",
            "artifacts": {
                "db.sql": { "sha256": sha256_hex(plaintext), "size": plaintext.len() }
            },
            "snapshotId": "desktop-snapshot",
            "encryption": {
                "version": 2,
                "salt": desktop_vectors::DESKTOP_KEY_CHECK_SALT,
                "keyCheck": desktop_vectors::DESKTOP_KEY_CHECK
            }
        });
        let remote: SyncManifest = serde_json::from_value(manifest_json).unwrap();
        let meta = &remote.artifacts[REMOTE_DB_SQL];
        let ciphertext = desktop_vectors::desktop_ciphertext();

        assert_eq!(
            inspect_remote_encryption(Some(&remote), desktop_vectors::DESKTOP_KEY),
            RemoteEncryptionStatus::Matched
        );
        assert_eq!(
            inspect_remote_encryption(Some(&remote), "other"),
            RemoteEncryptionStatus::KeyMismatch
        );
        assert_eq!(
            inspect_remote_encryption(Some(&remote), ""),
            RemoteEncryptionStatus::MissingKey
        );

        let old_behavior = verify_artifact(&ciphertext, REMOTE_DB_SQL, meta).unwrap_err();
        assert!(old_behavior.to_string().contains(&format!(
            "expected: {}, got: {}",
            plaintext.len(),
            plaintext.len() + sync_crypto::ENCRYPTION_OVERHEAD
        )));

        let opened =
            decrypt_artifact_from_download(ciphertext, desktop_vectors::DESKTOP_KEY, REMOTE_DB_SQL)
                .unwrap();
        verify_artifact(&opened, REMOTE_DB_SQL, meta).expect("plaintext matches manifest");
        assert_eq!(opened, plaintext);
    }

    #[test]
    fn local_snapshot_manifest_carries_key_check_only_when_key_set() {
        let temp = tempfile::tempdir().expect("create temp dir");
        let _env = crate::test_support::TestEnvGuard::isolated(temp.path());

        let plain = build_local_snapshot("  ").expect("plain snapshot");
        let plain_manifest: SyncManifest = serde_json::from_slice(&plain.manifest_bytes).unwrap();
        assert!(plain_manifest.encryption.is_none());

        let sealed = build_local_snapshot(" shared-key ").expect("encrypted snapshot");
        let manifest: SyncManifest = serde_json::from_slice(&sealed.manifest_bytes).unwrap();
        assert_eq!(
            inspect_remote_encryption(Some(&manifest), "shared-key"),
            RemoteEncryptionStatus::Matched
        );
        let db_meta = &manifest.artifacts[REMOTE_DB_SQL];
        assert_eq!(db_meta.size, sealed.db_sql.len() as u64);
        assert_eq!(db_meta.sha256, sha256_hex(&sealed.db_sql));
        assert!(!String::from_utf8_lossy(&sealed.manifest_bytes).contains("shared-key"));
    }

    #[test]
    fn transfer_timeout_scales_above_base_for_large_payloads() {
        assert_eq!(transfer_timeout(0), Duration::from_secs(300));
        assert_eq!(transfer_timeout(16 * 1024 * 100), Duration::from_secs(400));
    }

    #[tokio::test]
    async fn transport_failure_reason_reports_send_failure_with_cause() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            if let Ok((socket, _)) = listener.accept().await {
                drop(socket);
            }
        });

        let err = reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .put(format!(
                "http://127.0.0.1:{port}/dav/db.sql?token=secret-token"
            ))
            .body(vec![0u8; 64 * 1024])
            .send()
            .await
            .expect_err("connection is dropped before a response");
        let (zh, en) = transport_failure_reason(err);
        assert!(zh.starts_with("发送失败: "), "unexpected zh: {zh}");
        assert!(en.starts_with("failed to send: "), "unexpected en: {en}");
        assert!(!en.contains("secret-token"), "url secret leaked: {en}");
    }
}
