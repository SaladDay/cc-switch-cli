use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;

use crate::error::AppError;
use crate::live::project::agy::{direct_patch, AgyProjection};
use crate::provider::Provider;
use crate::services::provider::agy::{is_official_agy, validate_agy_provider};

#[derive(Debug, Clone)]
pub(crate) struct PreparedAgyLaunch {
    pub(crate) executable: PathBuf,
    pub(crate) gemini_dir: PathBuf,
}

impl PreparedAgyLaunch {
    pub(crate) fn cleanup_dir(&self) -> Result<(), AppError> {
        cleanup_temp_gemini_dir(&self.gemini_dir)
    }
}

pub(crate) fn prepare_launch(
    provider: &Provider,
    temp_dir: &Path,
) -> Result<PreparedAgyLaunch, AppError> {
    prepare_launch_with(provider, temp_dir, resolve_agy_binary)
}

pub(crate) fn prepare_launch_with<Resolve>(
    provider: &Provider,
    temp_dir: &Path,
    resolve_binary: Resolve,
) -> Result<PreparedAgyLaunch, AppError>
where
    Resolve: FnOnce() -> Result<PathBuf, AppError>,
{
    let executable = resolve_binary()?;
    let projection = validate_launch_settings(provider)?;
    let gemini_dir = write_temp_gemini_dir(temp_dir, provider, &projection)?;
    Ok(PreparedAgyLaunch {
        executable,
        gemini_dir,
    })
}

pub(crate) fn preview_launch_with<Resolve>(
    provider: &Provider,
    temp_dir: &Path,
    resolve_binary: Resolve,
) -> Result<PreparedAgyLaunch, AppError>
where
    Resolve: FnOnce() -> Result<PathBuf, AppError>,
{
    let executable = resolve_binary()?;
    let _ = validate_launch_settings(provider)?;
    Ok(PreparedAgyLaunch {
        executable,
        gemini_dir: temp_gemini_dir_path(temp_dir, &provider.id),
    })
}

pub(crate) fn resolve_agy_binary() -> Result<PathBuf, AppError> {
    which::which("agy").map_err(|_| {
        AppError::localized(
            "agy.temp_launch_missing_binary",
            "未找到 agy 命令，请先安装 Antigravity CLI。".to_string(),
            "Could not find `agy` in PATH. Install Antigravity CLI first.".to_string(),
        )
    })
}

pub(crate) fn ensure_temp_launch_supported() -> Result<(), AppError> {
    Ok(())
}

#[cfg(unix)]
pub(crate) fn build_handoff_command(
    prepared: &PreparedAgyLaunch,
    native_args: &[OsString],
) -> std::process::Command {
    let mut command = std::process::Command::new("/bin/sh");
    command.arg("-c").arg(
        "gemini_dir=\"$1\"; agy_bin=\"$2\"; shift 2; exit_status=0; cleanup() { rm -rf -- \"$gemini_dir\"; cleanup_status=$?; if [ \"$cleanup_status\" -ne 0 ]; then printf '%s\\n' \"cc-switch: failed to remove temporary Antigravity home: $gemini_dir\" >&2; if [ \"$exit_status\" -eq 0 ]; then exit_status=$cleanup_status; fi; fi; }; on_signal() { exit_status=\"$1\"; trap - INT TERM HUP; cleanup; exit \"$exit_status\"; }; trap 'on_signal 130' INT; trap 'on_signal 143' TERM; trap 'on_signal 129' HUP; \"$agy_bin\" \"--gemini_dir=$gemini_dir\" \"$@\"; exit_status=$?; cleanup; exit \"$exit_status\"",
    );
    command.arg("cc-switch-agy-handoff");
    command.arg(&prepared.gemini_dir);
    command.arg(&prepared.executable);
    command.args(native_args);
    command
}

#[cfg(unix)]
pub(crate) fn exec_prepared_agy(
    prepared: &PreparedAgyLaunch,
    native_args: &[OsString],
) -> Result<(), AppError> {
    use std::os::unix::process::CommandExt;

    let exec_err = build_handoff_command(prepared, native_args).exec();
    Err(AppError::localized(
        "agy.temp_launch_exec_failed",
        format!("启动 Antigravity 失败: {exec_err}"),
        format!("Failed to launch Antigravity: {exec_err}"),
    ))
}

#[cfg(windows)]
pub(crate) fn exec_prepared_agy(
    prepared: &PreparedAgyLaunch,
    native_args: &[OsString],
) -> Result<(), AppError> {
    let mut command = std::process::Command::new(&prepared.executable);
    command
        .arg(format!(
            "--gemini_dir={}",
            prepared.gemini_dir.to_string_lossy()
        ))
        .args(native_args);
    let code = crate::cli::windows_launch::run_and_wait(command, "Antigravity")?;
    let mut failed = false;
    if let Err(err) = prepared.cleanup_dir() {
        eprintln!("cc-switch: failed to remove temporary Antigravity home: {err}");
        failed = true;
    }
    std::process::exit(if failed && code == 0 { 1 } else { code });
}

fn validate_launch_settings(provider: &Provider) -> Result<AgyProjection, AppError> {
    if is_official_agy(provider) {
        return Err(AppError::localized(
            "agy.temp_launch_official_unsupported",
            "官方 Google 登录供应商暂不支持独立目录启动；请先切换到该供应商，或选择网关/API Key 供应商。",
            "Official Google login providers do not support isolated launches. Switch to this provider or choose a gateway/API key provider.",
        ));
    }
    validate_agy_provider(provider)?;
    let projection = AgyProjection::of(&provider.settings_config, false);
    if projection.top.is_empty() {
        return Err(AppError::localized(
            "agy.temp_launch_missing_api_key",
            format!(
                "供应商 {} 缺少 GEMINI_API_KEY 或有效网关配置，无法生成独立 Antigravity 启动配置。",
                provider.id
            ),
            format!(
                "Provider {} is missing GEMINI_API_KEY or valid gateway settings for an isolated Antigravity launch.",
                provider.id
            ),
        ));
    }
    Ok(projection)
}

fn write_temp_gemini_dir(
    temp_dir: &Path,
    provider: &Provider,
    projection: &AgyProjection,
) -> Result<PathBuf, AppError> {
    let gemini_dir = temp_gemini_dir_path(temp_dir, &provider.id);
    let config_dir = gemini_dir.join("config");
    let config_path = config_dir.join("config.json");

    let write_result = (|| {
        fs::create_dir_all(&config_dir).map_err(|err| AppError::io(&config_dir, err))?;
        finalize_private_dir(&gemini_dir)?;
        finalize_private_dir(&config_dir)?;

        let mut doc = Value::Object(serde_json::Map::new());
        direct_patch(None, projection)
            .apply_to(&config_path, &mut doc)
            .map_err(|err| AppError::Config(err.to_string()))?;
        let rendered =
            serde_json::to_vec_pretty(&doc).map_err(|source| AppError::JsonSerialize { source })?;
        write_secret_file(&config_path, &rendered)?;

        link_customizations(&config_dir);
        Ok(())
    })();

    match write_result {
        Ok(()) => Ok(gemini_dir),
        Err(err) => match cleanup_temp_gemini_dir(&gemini_dir) {
            Ok(()) => Err(err),
            Err(cleanup_err) => Err(AppError::localized(
                "agy.temp_launch_tempdir_cleanup_failed",
                format!("写入临时 Antigravity 配置目录失败: {err}；同时清理失败: {cleanup_err}"),
                format!(
                    "Failed to write the temporary Antigravity home: {err}; also failed to clean it up: {cleanup_err}"
                ),
            )),
        },
    }
}

#[cfg(unix)]
fn link_customizations(target_config_dir: &Path) {
    let source_dir = crate::agy_config::customizations_dir();
    for entry in ["mcp_config.json", "AGENTS.md", "skills"] {
        let src = source_dir.join(entry);
        let dst = target_config_dir.join(entry);
        if src.exists() && !dst.exists() {
            let _ = std::os::unix::fs::symlink(&src, &dst);
        }
    }
}

#[cfg(not(unix))]
fn link_customizations(_target_config_dir: &Path) {}

fn temp_gemini_dir_path(temp_dir: &Path, provider_id: &str) -> PathBuf {
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let dir_name = format!(
        "cc-switch-agy-{}-{}-{timestamp}",
        sanitize_filename_fragment(provider_id),
        std::process::id()
    );
    temp_dir.join(dir_name)
}

#[cfg(unix)]
fn finalize_private_dir(path: &Path) -> Result<(), AppError> {
    use std::os::unix::fs::PermissionsExt;

    fs::set_permissions(path, fs::Permissions::from_mode(0o700))
        .map_err(|err| AppError::io(path, err))
}

#[cfg(not(unix))]
fn finalize_private_dir(_path: &Path) -> Result<(), AppError> {
    Ok(())
}

fn write_secret_file(path: &Path, content: &[u8]) -> Result<(), AppError> {
    let mut file = create_secret_temp_file(path)?;
    file.write_all(content)
        .and_then(|()| file.flush())
        .map_err(|err| AppError::io(path, err))
}

#[cfg(unix)]
fn create_secret_temp_file(path: &Path) -> Result<File, AppError> {
    use std::os::unix::fs::OpenOptionsExt;

    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .map_err(|err| AppError::io(path, err))
}

#[cfg(not(unix))]
fn create_secret_temp_file(path: &Path) -> Result<File, AppError> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|err| AppError::io(path, err))
}

fn cleanup_temp_gemini_dir(path: &Path) -> Result<(), AppError> {
    match fs::remove_dir_all(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(AppError::io(path, err)),
    }
}

fn sanitize_filename_fragment(value: &str) -> String {
    let sanitized: String = value
        .chars()
        .map(|ch| match ch {
            'a'..='z' | 'A'..='Z' | '0'..='9' | '-' | '_' => ch,
            _ => '-',
        })
        .collect();
    if sanitized.is_empty() {
        "provider".to_string()
    } else {
        sanitized
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use serial_test::serial;
    use tempfile::TempDir;

    fn gateway_provider(id: &str) -> Provider {
        Provider::with_id(
            id.to_string(),
            format!("Agy {id}"),
            json!({
                "env": {
                    "GEMINI_API_KEY": "sk-agy-secret",
                    "GOOGLE_GEMINI_BASE_URL": "https://relay.example.com"
                },
                "gateway": {
                    "wireProtocol": "genai",
                    "models": ["gemini-3.8-flash"],
                    "defaultModel": "gemini-3.8-flash"
                }
            }),
            None,
        )
    }

    #[test]
    fn rejects_official_or_keyless_provider() {
        let temp_dir = TempDir::new().unwrap();
        let official = Provider::with_id(
            "official".to_string(),
            "Google Login".to_string(),
            json!({}),
            Some("official".to_string()),
        );
        let err = prepare_launch_with(&official, temp_dir.path(), || {
            Ok(PathBuf::from("/usr/bin/agy"))
        })
        .expect_err("official provider must be rejected");
        assert!(err.to_string().contains("isolated") || err.to_string().contains("官方"));

        let keyless = Provider::with_id(
            "keyless".to_string(),
            "Broken".to_string(),
            json!({"env": {"GOOGLE_GEMINI_BASE_URL": "https://relay.example.com"}}),
            None,
        );
        let err2 = prepare_launch_with(&keyless, temp_dir.path(), || {
            Ok(PathBuf::from("/usr/bin/agy"))
        })
        .expect_err("keyless provider must be rejected");
        assert!(err2.to_string().contains("GEMINI_API_KEY"));
    }

    #[test]
    #[serial]
    fn prepare_launch_writes_gateway_config_and_symlinks_customizations() {
        let home = TempDir::new().unwrap();
        let _env = crate::test_support::TestEnvGuard::set_home(home.path());
        let custom_dir = crate::agy_config::customizations_dir();
        fs::create_dir_all(custom_dir.join("skills")).unwrap();
        fs::write(custom_dir.join("mcp_config.json"), "{}").unwrap();
        fs::write(custom_dir.join("AGENTS.md"), "# Rules").unwrap();

        let temp_dir = TempDir::new().unwrap();
        let provider = gateway_provider("relay-1");
        let prepared = prepare_launch_with(&provider, temp_dir.path(), || {
            Ok(PathBuf::from("/usr/bin/agy"))
        })
        .expect("prepare agy launch");

        let config_path = prepared.gemini_dir.join("config").join("config.json");
        assert!(config_path.is_file());
        let written: Value =
            serde_json::from_str(&fs::read_to_string(&config_path).unwrap()).unwrap();
        assert_eq!(written["gateway"]["apiKey"], "sk-agy-secret");
        assert_eq!(written["gateway"]["url"], "https://relay.example.com");

        #[cfg(unix)]
        {
            assert!(prepared
                .gemini_dir
                .join("config")
                .join("mcp_config.json")
                .is_symlink());
            assert!(prepared
                .gemini_dir
                .join("config")
                .join("AGENTS.md")
                .is_symlink());
            assert!(prepared
                .gemini_dir
                .join("config")
                .join("skills")
                .is_symlink());
        }

        prepared.cleanup_dir().expect("cleanup");
        assert!(!prepared.gemini_dir.exists());
    }

    #[test]
    fn preview_launch_writes_nothing_to_temp_dir() {
        let temp_dir = TempDir::new().unwrap();
        let provider = gateway_provider("relay-1");
        let preview = preview_launch_with(&provider, temp_dir.path(), || {
            Ok(PathBuf::from("/usr/bin/agy"))
        })
        .expect("preview launch");
        assert_eq!(preview.executable, PathBuf::from("/usr/bin/agy"));
        assert!(!preview.gemini_dir.exists());
        assert!(fs::read_dir(temp_dir.path()).unwrap().next().is_none());
    }

    #[cfg(unix)]
    #[test]
    fn unix_handoff_command_passes_gemini_dir_and_native_args() {
        let prepared = PreparedAgyLaunch {
            executable: PathBuf::from("/usr/local/bin/agy"),
            gemini_dir: PathBuf::from("/tmp/cc-switch-agy-home"),
        };
        let native_args = vec![
            OsString::from("--model"),
            OsString::from("gemini-3.8-flash"),
        ];
        let command = build_handoff_command(&prepared, &native_args);
        let args: Vec<OsString> = command.get_args().map(|arg| arg.to_os_string()).collect();

        assert_eq!(command.get_program(), Path::new("/bin/sh"));
        assert_eq!(args[0], OsString::from("-c"));
        assert!(args[1]
            .to_string_lossy()
            .contains("--gemini_dir=$gemini_dir"));
        assert_eq!(args[2], OsString::from("cc-switch-agy-handoff"));
        assert_eq!(args[3], OsString::from("/tmp/cc-switch-agy-home"));
        assert_eq!(args[4], OsString::from("/usr/local/bin/agy"));
        assert_eq!(args[5], OsString::from("--model"));
        assert_eq!(args[6], OsString::from("gemini-3.8-flash"));
    }
}
