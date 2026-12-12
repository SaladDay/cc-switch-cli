use crate::error::AppError;
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};

/// 设置里为 Antigravity 指定的覆盖根目录（自动归一 `antigravity-cli` / `antigravity` / `config` 子目录）。
pub(crate) fn override_root_dir() -> Option<PathBuf> {
    crate::settings::get_agy_override_dir().map(|dir| agy_root_from_override(&dir))
}

/// Antigravity 根目录（支持设置覆盖，自动归一 `antigravity-cli` / `antigravity` / `config` 子目录）。
pub(crate) fn agy_root_dir() -> PathBuf {
    override_root_dir().unwrap_or_else(|| {
        crate::config::home_dir()
            .expect("无法获取用户主目录")
            .join(".gemini")
    })
}

fn agy_root_from_override(dir: &Path) -> PathBuf {
    let is_subdir = dir
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| matches!(name, "antigravity-cli" | "antigravity" | "config"));
    if is_subdir {
        if let Some(parent) = dir.parent().filter(|parent| !parent.as_os_str().is_empty()) {
            return parent.to_path_buf();
        }
    }
    dir.to_path_buf()
}

/// `~/.gemini/antigravity-cli`
pub fn agy_dir() -> PathBuf {
    agy_root_dir().join("antigravity-cli")
}

/// `~/.gemini/antigravity`：Antigravity 桌面应用的数据目录（会话、状态、内置插件）。
pub fn desktop_dir() -> PathBuf {
    agy_root_dir().join("antigravity")
}

/// `~/.gemini/config`：CLI、桌面版与 IDE 共用的 MCP / Skills / 提示词 / 网关配置目录。
pub fn customizations_dir() -> PathBuf {
    agy_root_dir().join("config")
}

/// `~/.gemini/config/config.json`：CLI 与桌面版读取的 Enterprise Gateway 配置文件。
pub fn gateway_config_path() -> PathBuf {
    customizations_dir().join("config.json")
}

/// `~/.gemini/antigravity-cli/settings.json`
pub fn settings_path() -> PathBuf {
    agy_dir().join("settings.json")
}

fn has_shared_customizations(dir: &Path) -> bool {
    if !dir.is_dir() {
        return false;
    }
    ["config.json", "mcp_config.json", "AGENTS.md"]
        .iter()
        .any(|file| dir.join(file).is_file())
        || ["skills", "plugins"]
            .iter()
            .any(|sub| dir.join(sub).is_dir())
}

/// 有效配置目录（供打开目录 / 配置定位使用）。
pub fn effective_config_dir() -> PathBuf {
    resolve_config_dir_in(&agy_dir(), &desktop_dir(), &customizations_dir())
}

fn resolve_config_dir_in(cli_dir: &Path, desktop_dir: &Path, customizations_dir: &Path) -> PathBuf {
    if cli_dir.join("settings.json").is_file() {
        return cli_dir.to_path_buf();
    }
    if desktop_dir.is_dir() {
        return if customizations_dir.is_dir() {
            customizations_dir.to_path_buf()
        } else {
            desktop_dir.to_path_buf()
        };
    }
    if has_shared_customizations(customizations_dir) {
        return customizations_dir.to_path_buf();
    }
    if cli_dir.is_dir() {
        return cli_dir.to_path_buf();
    }
    customizations_dir.to_path_buf()
}

/// 判断本机磁盘上是否已初始化过 Antigravity CLI / Desktop 配置目录。
pub fn is_agy_installed_on_disk() -> bool {
    let cli_dir = agy_dir();
    let desk_dir = desktop_dir();
    let custom_dir = customizations_dir();
    cli_dir.join("settings.json").is_file()
        || desk_dir.is_dir()
        || has_shared_customizations(&custom_dir)
}

/// 读取 `~/.gemini/config/config.json`；文件不存在或为空白时返回 `{}`。
pub fn read_gateway_config() -> Result<Value, AppError> {
    let path = gateway_config_path();
    let text = match fs::read_to_string(&path) {
        Ok(content) => content,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(json!({})),
        Err(err) => return Err(AppError::io(&path, err)),
    };
    if text.trim().is_empty() {
        return Ok(json!({}));
    }
    let value: Value = serde_json::from_str(&text).map_err(|e| AppError::json(&path, e))?;
    if !value.is_object() {
        return Err(AppError::Config(format!(
            "Antigravity live config {} must be a JSON object",
            path.display()
        )));
    }
    Ok(value)
}

/// Key 模式各供应商私有 `--gemini_dir` 的上级目录。
pub fn key_profiles_root() -> PathBuf {
    crate::config::get_app_config_dir().join("agy")
}

/// 生成会话页的恢复命令；自定义 root 或私有 profile 会附加 `--gemini_dir`。
pub fn resume_command(gemini_dir: Option<&Path>, conversation: &str) -> String {
    match gemini_dir {
        Some(dir) => format!(
            "agy --gemini_dir={} --conversation={conversation}",
            shell_word(&dir.to_string_lossy())
        ),
        None => format!("agy --conversation={conversation}"),
    }
}

fn shell_word(value: &str) -> String {
    let plain = !value.is_empty()
        && value.chars().all(|c| {
            c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/' | ':' | '~' | '\\')
        });
    if plain {
        return value.to_string();
    }
    if cfg!(windows) {
        format!("\"{}\"", value.replace('"', "\\\""))
    } else {
        format!("'{}'", value.replace('\'', "'\\''"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn override_dir_normalizes_known_subdirectories_to_root() {
        for sub in ["antigravity-cli", "antigravity", "config"] {
            let root = PathBuf::from("/tmp/custom-gemini");
            assert_eq!(agy_root_from_override(&root.join(sub)), root);
        }
        let custom_root = PathBuf::from("/tmp/custom-gemini");
        assert_eq!(agy_root_from_override(&custom_root), custom_root);
    }

    #[test]
    fn resolve_config_dir_prefers_initialized_cli_or_shared_config() {
        let dir = TempDir::new().expect("tempdir");
        let cli_dir = dir.path().join("antigravity-cli");
        let desk_dir = dir.path().join("antigravity");
        let custom_dir = dir.path().join("config");

        assert_eq!(
            resolve_config_dir_in(&cli_dir, &desk_dir, &custom_dir),
            custom_dir
        );

        fs::create_dir_all(&custom_dir).unwrap();
        fs::write(custom_dir.join("config.json"), "{}").unwrap();
        assert_eq!(
            resolve_config_dir_in(&cli_dir, &desk_dir, &custom_dir),
            custom_dir
        );

        fs::create_dir_all(&cli_dir).unwrap();
        fs::write(cli_dir.join("settings.json"), "{}").unwrap();
        assert_eq!(
            resolve_config_dir_in(&cli_dir, &desk_dir, &custom_dir),
            cli_dir
        );
    }

    #[test]
    fn resume_command_formats_default_and_quoted_gemini_dir() {
        assert_eq!(
            resume_command(None, "conv-123"),
            "agy --conversation=conv-123"
        );
        assert_eq!(
            resume_command(Some(Path::new("/tmp/gemini")), "conv-123"),
            "agy --gemini_dir=/tmp/gemini --conversation=conv-123"
        );
        #[cfg(not(windows))]
        assert_eq!(
            resume_command(Some(Path::new("/tmp/my agy's dir")), "conv-123"),
            "agy --gemini_dir='/tmp/my agy'\\''s dir' --conversation=conv-123"
        );
    }
}
