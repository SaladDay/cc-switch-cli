use std::ffi::OsString;

use clap::Subcommand;
use indexmap::IndexMap;

use crate::app_config::AppType;
use crate::cli::agy_temp_launch::{
    ensure_temp_launch_supported as ensure_agy_temp_launch_supported, exec_prepared_agy,
    prepare_launch as prepare_agy_launch, preview_launch_with as preview_agy_launch_with,
    resolve_agy_binary, PreparedAgyLaunch,
};
use crate::cli::claude_temp_launch::{
    ensure_temp_launch_supported, exec_prepared_claude, prepare_launch_from_settings_with,
    preview_launch_from_settings_with, resolve_claude_binary, PreparedClaudeLaunch,
};
use crate::cli::codex_temp_launch::{
    ensure_temp_launch_supported as ensure_codex_temp_launch_supported, exec_prepared_codex,
    prepare_launch as prepare_codex_launch, preview_launch_with as preview_codex_launch_with,
    resolve_codex_binary, PreparedCodexLaunch,
};
use crate::cli::ui::{highlight, info};
use crate::error::AppError;
use crate::provider::Provider;
use crate::services::ProviderService;
use crate::store::AppState;

const CLAUDE_RESERVED_NATIVE_ARGS: &[&str] = &["--settings"];
const CLAUDE_START_AFTER_LONG_HELP: &str = "\
Examples:
  cc-switch start claude demo
  cc-switch start claude demo --dry-run
  cc-switch start claude demo -- --dangerously-skip-permissions";

const CODEX_START_AFTER_LONG_HELP: &str = "\
Examples:
  cc-switch start codex demo
  cc-switch start codex demo --shared-sessions
  cc-switch start codex demo --dry-run
  cc-switch start codex demo -- --model gpt-5.4";

const AGY_RESERVED_NATIVE_ARGS: &[&str] = &["--gemini_dir", "--gemini-dir"];
const AGY_START_AFTER_LONG_HELP: &str = "\
Examples:
  cc-switch start agy demo
  cc-switch start agy demo --dry-run
  cc-switch start antigravity demo -- --model gemini-3.8-flash";

#[derive(Subcommand)]
pub enum StartCommand {
    /// Start Claude with a provider selector without switching the global current provider
    #[command(after_long_help = CLAUDE_START_AFTER_LONG_HELP)]
    Claude {
        /// Provider selector: exact ID first, then exact Name
        selector: String,
        /// Preview the resolved launch without starting Claude
        #[arg(long)]
        dry_run: bool,
        /// Native Claude CLI arguments to pass through after `--`
        #[arg(last = true, value_name = "NATIVE_ARGS")]
        native_args: Vec<OsString>,
    },
    /// Start Codex with a provider selector without switching the global current provider
    #[command(after_long_help = CODEX_START_AFTER_LONG_HELP)]
    Codex {
        /// Provider selector: exact ID first, then exact Name
        selector: String,
        /// Preview the resolved launch without starting Codex
        #[arg(long)]
        dry_run: bool,
        /// Share persistent Codex history while keeping provider credentials isolated
        #[arg(long)]
        shared_sessions: bool,
        /// Native Codex CLI arguments to pass through after `--`
        #[arg(last = true, value_name = "NATIVE_ARGS")]
        native_args: Vec<OsString>,
    },
    /// Start Antigravity with a provider selector without switching the global current provider
    #[command(alias = "antigravity", after_long_help = AGY_START_AFTER_LONG_HELP)]
    Agy {
        /// Provider selector: exact ID first, then exact Name
        selector: String,
        /// Preview the resolved launch without starting Antigravity
        #[arg(long)]
        dry_run: bool,
        /// Native Antigravity CLI arguments to pass through after `--`
        #[arg(last = true, value_name = "NATIVE_ARGS")]
        native_args: Vec<OsString>,
    },
}

pub fn execute(cmd: StartCommand) -> Result<(), AppError> {
    execute_with_state(cmd, None)
}

pub fn execute_with_state(
    cmd: StartCommand,
    initial_state: Option<AppState>,
) -> Result<(), AppError> {
    match cmd {
        StartCommand::Claude {
            selector,
            dry_run,
            native_args,
        } => start_claude(&selector, dry_run, &native_args, initial_state),
        StartCommand::Codex {
            selector,
            dry_run,
            shared_sessions,
            native_args,
        } => start_codex(
            &selector,
            dry_run,
            shared_sessions,
            &native_args,
            initial_state,
        ),
        StartCommand::Agy {
            selector,
            dry_run,
            native_args,
        } => start_agy(&selector, dry_run, &native_args, initial_state),
    }
}

fn resolve_state(initial_state: Option<AppState>) -> Result<AppState, AppError> {
    match initial_state {
        Some(state) => Ok(state),
        None => AppState::try_new(),
    }
}

fn start_claude(
    selector: &str,
    dry_run: bool,
    native_args: &[OsString],
    initial_state: Option<AppState>,
) -> Result<(), AppError> {
    reject_reserved_native_args(native_args, "Claude", CLAUDE_RESERVED_NATIVE_ARGS)?;
    let state = resolve_state(initial_state)?;
    let providers = ProviderService::list(&state, AppType::Claude)?;
    let provider = resolve_provider_selector(&providers, selector, "Claude")?;

    ensure_temp_launch_supported()?;
    if dry_run {
        let prepared = preview_claude_launch_with(
            &state,
            &provider,
            &std::env::temp_dir(),
            resolve_claude_binary,
        )?;
        return print_claude_dry_run(&provider, &prepared, native_args);
    }
    let prepared = prepare_claude_launch_with(
        &state,
        &provider,
        &std::env::temp_dir(),
        resolve_claude_binary,
    )?;
    handoff_claude_and_cleanup(&prepared, native_args)
}

fn start_codex(
    selector: &str,
    dry_run: bool,
    shared_sessions: bool,
    native_args: &[OsString],
    initial_state: Option<AppState>,
) -> Result<(), AppError> {
    let mut initial_state = initial_state;
    start_with(
        selector,
        "Codex",
        || {
            let state = resolve_state(initial_state.take())?;
            ProviderService::list(&state, AppType::Codex)
        },
        |provider| {
            ensure_codex_temp_launch_supported()?;
            #[cfg(unix)]
            if shared_sessions {
                return crate::cli::codex_shared_launch::launch(provider, native_args, dry_run);
            }
            #[cfg(not(unix))]
            if shared_sessions {
                return Err(AppError::localized(
                    "codex.shared_sessions_unsupported_platform",
                    "--shared-sessions 仅支持 macOS/Linux。".to_string(),
                    "--shared-sessions is only supported on macOS/Linux.".to_string(),
                ));
            }
            if dry_run {
                let prepared = preview_codex_launch_with(
                    provider,
                    &std::env::temp_dir(),
                    resolve_codex_binary,
                )?;
                return print_codex_dry_run(provider, &prepared, native_args);
            }
            let prepared = prepare_codex_launch(provider, &std::env::temp_dir())?;
            handoff_codex_and_cleanup(&prepared, native_args)
        },
    )
}

fn start_agy(
    selector: &str,
    dry_run: bool,
    native_args: &[OsString],
    initial_state: Option<AppState>,
) -> Result<(), AppError> {
    reject_reserved_native_args(native_args, "Antigravity", AGY_RESERVED_NATIVE_ARGS)?;
    let mut initial_state = initial_state;
    start_with(
        selector,
        "Antigravity",
        || {
            let state = resolve_state(initial_state.take())?;
            ProviderService::list(&state, AppType::Agy)
        },
        |provider| {
            ensure_agy_temp_launch_supported()?;
            if dry_run {
                let prepared =
                    preview_agy_launch_with(provider, &std::env::temp_dir(), resolve_agy_binary)?;
                return print_agy_dry_run(provider, &prepared, native_args);
            }
            let prepared = prepare_agy_launch(provider, &std::env::temp_dir())?;
            handoff_agy_and_cleanup(&prepared, native_args)
        },
    )
}

fn reject_reserved_native_args(
    native_args: &[OsString],
    app_name: &str,
    reserved_args: &[&str],
) -> Result<(), AppError> {
    let Some(conflicting_arg) = native_args.iter().find(|arg| {
        reserved_args
            .iter()
            .any(|reserved| is_reserved_native_arg(arg, reserved))
    }) else {
        return Ok(());
    };

    let conflicting_arg = conflicting_arg.to_string_lossy();
    let app_slug = app_name.to_ascii_lowercase();
    Err(AppError::localized(
        "cli.start.reserved_native_arg",
        format!(
            "`{conflicting_arg}` 不能通过 `cc-switch start {app_slug}` 透传，因为该参数由 cc-switch 管理。"
        ),
        format!(
            "`{conflicting_arg}` cannot be passed through `cc-switch start {app_slug}` because this flag is managed by cc-switch."
        ),
    ))
}

fn is_reserved_native_arg(arg: &OsString, reserved_arg: &str) -> bool {
    let arg = arg.to_string_lossy();
    arg == reserved_arg
        || arg
            .strip_prefix(reserved_arg)
            .is_some_and(|suffix| suffix.starts_with('='))
}

fn start_with<Load, Launch>(
    selector: &str,
    app_name: &str,
    load_providers: Load,
    launch_provider: Launch,
) -> Result<(), AppError>
where
    Load: FnOnce() -> Result<IndexMap<String, Provider>, AppError>,
    Launch: FnOnce(&Provider) -> Result<(), AppError>,
{
    let providers = load_providers()?;
    let provider = resolve_provider_selector(&providers, selector, app_name)?;
    launch_provider(&provider)
}

fn prepare_claude_launch_with<Resolve>(
    state: &AppState,
    provider: &Provider,
    temp_dir: &std::path::Path,
    resolve_claude_binary: Resolve,
) -> Result<PreparedClaudeLaunch, AppError>
where
    Resolve: FnOnce() -> Result<std::path::PathBuf, AppError>,
{
    let settings = ProviderService::build_claude_temp_launch_settings_from_state(state, provider)?;
    prepare_launch_from_settings_with(&provider.id, &settings, temp_dir, resolve_claude_binary)
}

fn preview_claude_launch_with<Resolve>(
    state: &AppState,
    provider: &Provider,
    temp_dir: &std::path::Path,
    resolve_claude_binary: Resolve,
) -> Result<PreparedClaudeLaunch, AppError>
where
    Resolve: FnOnce() -> Result<std::path::PathBuf, AppError>,
{
    let settings = ProviderService::build_claude_temp_launch_settings_from_state(state, provider)?;
    preview_launch_from_settings_with(&provider.id, &settings, temp_dir, resolve_claude_binary)
}

fn handoff_claude_and_cleanup(
    prepared: &PreparedClaudeLaunch,
    native_args: &[OsString],
) -> Result<(), AppError> {
    finish_launch(
        exec_prepared_claude(prepared, native_args),
        prepared.cleanup_settings_file(),
        "Claude",
        "临时设置文件",
        "temporary settings file",
        "claude.temp_launch_cleanup_failed",
    )
}

fn handoff_codex_and_cleanup(
    prepared: &PreparedCodexLaunch,
    native_args: &[OsString],
) -> Result<(), AppError> {
    finish_launch(
        exec_prepared_codex(prepared, native_args),
        prepared.cleanup_home_dir(),
        "Codex",
        "临时配置目录",
        "temporary config directory",
        "codex.temp_launch_cleanup_failed",
    )
}

fn handoff_agy_and_cleanup(
    prepared: &PreparedAgyLaunch,
    native_args: &[OsString],
) -> Result<(), AppError> {
    finish_launch(
        exec_prepared_agy(prepared, native_args),
        prepared.cleanup_dir(),
        "Antigravity",
        "临时配置目录",
        "temporary config directory",
        "agy.temp_launch_cleanup_failed",
    )
}

fn print_claude_dry_run(
    provider: &Provider,
    prepared: &PreparedClaudeLaunch,
    native_args: &[OsString],
) -> Result<(), AppError> {
    print_dry_run_header("Claude", provider);
    println!(
        "{} {}",
        info(crate::t!("Executable:", "可执行文件：")),
        prepared.executable.display()
    );
    println!(
        "{} {}",
        info(crate::t!("Settings path preview:", "设置文件路径预览：")),
        prepared.settings_path.display()
    );
    println!(
        "{} {}",
        info(crate::t!("Launch command:", "启动命令：")),
        format_command_preview(
            &prepared.executable,
            &[
                OsString::from("--settings"),
                prepared.settings_path.as_os_str().to_os_string(),
            ],
            native_args,
        )
    );
    print_native_args(native_args);
    print_dry_run_note()
}

fn print_codex_dry_run(
    provider: &Provider,
    prepared: &PreparedCodexLaunch,
    native_args: &[OsString],
) -> Result<(), AppError> {
    print_dry_run_header("Codex", provider);
    println!(
        "{} {}",
        info(crate::t!("Executable:", "可执行文件：")),
        prepared.executable.display()
    );
    println!(
        "{} {}",
        info(crate::t!("CODEX_HOME preview:", "CODEX_HOME 预览：")),
        prepared.codex_home.display()
    );
    println!(
        "{} CODEX_HOME={}",
        info(crate::t!("Environment:", "环境变量：")),
        quote_display(&prepared.codex_home.as_os_str().to_string_lossy())
    );
    println!(
        "{} {}",
        info(crate::t!("Launch command:", "启动命令：")),
        format_command_preview(&prepared.executable, &[], native_args)
    );
    println!(
        "{} {} internal capture-codex-temp {} {}",
        info(crate::t!("Persist command:", "持久化命令：")),
        quote_display(&prepared.cc_switch_executable.as_os_str().to_string_lossy()),
        quote_display(&prepared.provider_id),
        quote_display(&prepared.codex_home.as_os_str().to_string_lossy())
    );
    print_native_args(native_args);
    print_dry_run_note()
}

fn print_agy_dry_run(
    provider: &Provider,
    prepared: &PreparedAgyLaunch,
    native_args: &[OsString],
) -> Result<(), AppError> {
    print_dry_run_header("Antigravity", provider);
    println!(
        "{} {}",
        info(crate::t!("Executable:", "可执行文件：")),
        prepared.executable.display()
    );
    println!(
        "{} {}",
        info(crate::t!("--gemini_dir preview:", "--gemini_dir 预览：")),
        prepared.gemini_dir.display()
    );
    let managed = [OsString::from(format!(
        "--gemini_dir={}",
        prepared.gemini_dir.to_string_lossy()
    ))];
    println!(
        "{} {}",
        info(crate::t!("Launch command:", "启动命令：")),
        format_command_preview(&prepared.executable, &managed, native_args)
    );
    print_native_args(native_args);
    print_dry_run_note()
}

fn print_dry_run_header(app_name: &str, provider: &Provider) {
    let title = if crate::cli::i18n::is_chinese() {
        format!("{app_name} 启动预览")
    } else {
        format!("{app_name} dry run")
    };
    println!("{}", highlight(&title));
    println!(
        "{} {}",
        info(crate::t!("Provider ID:", "供应商 ID：")),
        provider.id
    );
    println!(
        "{} {}",
        info(crate::t!("Provider name:", "供应商名称：")),
        provider.name
    );
}

fn print_native_args(native_args: &[OsString]) {
    let rendered = if native_args.is_empty() {
        crate::t!("(none)", "（无）").to_string()
    } else {
        native_args
            .iter()
            .map(|arg| quote_display(&arg.to_string_lossy()))
            .collect::<Vec<_>>()
            .join(" ")
    };
    println!(
        "{} {}",
        info(crate::t!("Passthrough args:", "透传参数：")),
        rendered
    );
}

fn print_dry_run_note() -> Result<(), AppError> {
    println!(
        "{}",
        info(crate::t!(
            "Dry run only; no temporary files were written and the app was not started.",
            "仅 dry-run；未写入临时文件，也未启动应用。"
        ))
    );
    Ok(())
}

fn format_command_preview(
    executable: &std::path::Path,
    managed_args: &[OsString],
    native_args: &[OsString],
) -> String {
    std::iter::once(executable.as_os_str())
        .chain(managed_args.iter().map(OsString::as_os_str))
        .chain(native_args.iter().map(OsString::as_os_str))
        .map(|arg| quote_display(&arg.to_string_lossy()))
        .collect::<Vec<_>>()
        .join(" ")
}

fn quote_display(value: &str) -> String {
    if value.is_empty() {
        return "''".to_string();
    }
    if value
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '/' | '.' | '_' | '-' | ':' | '='))
    {
        return value.to_string();
    }

    format!("'{}'", value.replace('\'', "'\\''"))
}

fn finish_launch(
    handoff_result: Result<(), AppError>,
    cleanup_result: Result<(), AppError>,
    app_name: &str,
    cleanup_target_zh: &str,
    cleanup_target_en: &str,
    cleanup_failed_key: &'static str,
) -> Result<(), AppError> {
    match (handoff_result, cleanup_result) {
        (Ok(()), Ok(())) => Ok(()),
        (Ok(()), Err(cleanup_err)) => Err(cleanup_err),
        (Err(err), Ok(())) => Err(err),
        (Err(err), Err(cleanup_err)) => Err(AppError::localized(
            cleanup_failed_key,
            format!(
                "启动 {app_name} 失败: {err}；同时清理{cleanup_target_zh}失败: {cleanup_err}"
            ),
            format!(
                "Failed to launch {app_name}: {err}; also failed to remove the {cleanup_target_en}: {cleanup_err}"
            ),
        )),
    }
}

fn resolve_provider_selector(
    providers: &IndexMap<String, Provider>,
    selector: &str,
    app_name: &str,
) -> Result<Provider, AppError> {
    if let Some(provider) = providers.get(selector) {
        return Ok(provider.clone());
    }

    let exact_name_matches: Vec<_> = providers
        .values()
        .filter(|provider| provider.name == selector)
        .cloned()
        .collect();

    match exact_name_matches.as_slice() {
        [] => Err(AppError::localized(
            "cli.start.provider_selector_not_found",
            format!(
                "供应商选择器 '{}' 未匹配到任何 {} 供应商的 ID 或名称",
                selector, app_name
            ),
            format!(
                "Provider selector '{}' did not match any {} provider by ID or name",
                selector, app_name
            ),
        )),
        [provider] => Ok(provider.clone()),
        matches => {
            let ids = matches
                .iter()
                .map(|provider| provider.id.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            Err(AppError::localized(
                "cli.start.provider_selector_ambiguous",
                format!(
                    "供应商选择器 '{}' 存在歧义，匹配到这些 ID: {}",
                    selector, ids
                ),
                format!(
                    "Provider selector '{}' is ambiguous. Matching IDs: {}",
                    selector, ids
                ),
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::ffi::OsString;
    use tempfile::TempDir;

    fn provider(id: &str, name: &str) -> Provider {
        Provider::with_id(
            id.to_string(),
            name.to_string(),
            json!({
                "env": {
                    "ANTHROPIC_AUTH_TOKEN": format!("sk-{id}")
                }
            }),
            None,
        )
    }

    fn state_from_config(config: crate::app_config::MultiAppConfig) -> AppState {
        let db = std::sync::Arc::new(crate::Database::memory().expect("create memory database"));
        db.migrate_from_json(&config)
            .expect("seed memory database from config");
        AppState {
            db: db.clone(),
            config: std::sync::RwLock::new(config),
            proxy_service: crate::ProxyService::new(db),
        }
    }

    #[test]
    fn claude_rejects_reserved_settings_native_arg() {
        let err = reject_reserved_native_args(
            &[OsString::from("--settings")],
            "Claude",
            CLAUDE_RESERVED_NATIVE_ARGS,
        )
        .expect_err("reserved Claude args should be rejected");

        assert!(err.to_string().contains("--settings"));
        assert!(err.to_string().contains("cc-switch start claude"));
    }

    #[test]
    fn claude_rejects_reserved_settings_equals_native_arg() {
        let err = reject_reserved_native_args(
            &[OsString::from("--settings=/tmp/other.json")],
            "Claude",
            CLAUDE_RESERVED_NATIVE_ARGS,
        )
        .expect_err("reserved Claude args should be rejected");

        assert!(err.to_string().contains("--settings=/tmp/other.json"));
    }

    #[test]
    fn codex_allows_non_reserved_native_args() {
        reject_reserved_native_args(&[OsString::from("--model")], "Codex", &[])
            .expect("Codex passthrough args should remain allowed");
    }

    #[test]
    fn selector_prefers_exact_id_over_name() {
        let providers = IndexMap::from([
            ("demo".to_string(), provider("demo", "Shared Name")),
            ("other".to_string(), provider("other", "demo")),
        ]);

        let resolved =
            resolve_provider_selector(&providers, "demo", "Claude").expect("resolve provider");

        assert_eq!(resolved.id, "demo");
    }

    #[test]
    fn selector_accepts_exact_name_when_id_is_missing() {
        let providers = IndexMap::from([("demo".to_string(), provider("demo", "Claude Demo"))]);

        let resolved = resolve_provider_selector(&providers, "Claude Demo", "Claude")
            .expect("resolve by name");

        assert_eq!(resolved.id, "demo");
    }

    #[test]
    fn selector_rejects_ambiguous_names() {
        let providers = IndexMap::from([
            ("demo-a".to_string(), provider("demo-a", "Shared Name")),
            ("demo-b".to_string(), provider("demo-b", "Shared Name")),
        ]);

        let err = resolve_provider_selector(&providers, "Shared Name", "Claude")
            .expect_err("ambiguous name should fail");

        assert!(err.to_string().contains("Shared Name"));
        assert!(err.to_string().contains("demo-a"));
        assert!(err.to_string().contains("demo-b"));
    }

    #[test]
    fn start_claude_launches_resolved_provider() {
        let providers = IndexMap::from([("demo".to_string(), provider("demo", "Claude Demo"))]);
        let launched = std::cell::RefCell::new(None::<String>);

        start_with(
            "Claude Demo",
            "Claude",
            || Ok(providers),
            |provider| {
                launched.replace(Some(provider.id.clone()));
                Ok(())
            },
        )
        .expect("start command should launch matching provider");

        assert_eq!(launched.into_inner().as_deref(), Some("demo"));
    }

    #[test]
    fn start_codex_launches_resolved_provider() {
        let providers = IndexMap::from([("demo".to_string(), provider("demo", "Codex Demo"))]);
        let launched = std::cell::RefCell::new(None::<String>);

        start_with(
            "Codex Demo",
            "Codex",
            || Ok(providers),
            |provider| {
                launched.replace(Some(provider.id.clone()));
                Ok(())
            },
        )
        .expect("start command should launch matching provider");

        assert_eq!(launched.into_inner().as_deref(), Some("demo"));
    }

    #[test]
    #[serial_test::serial]
    fn prepare_claude_launch_preserves_live_globals_without_replaying_saved_snapshots() {
        let home = TempDir::new().unwrap();
        let _env = crate::test_support::TestEnvGuard::isolated(home.path());
        let live_path = crate::config::get_claude_settings_path();
        let live = json!({
            "env":{"ANTHROPIC_AUTH_TOKEN":"old", "USER_ENV":"keep"},
            "permissions":{"allow":["Read"]},
            "hooks":{"UserPromptSubmit":[]},
            "includeCoAuthoredBy":false
        });
        crate::config::write_json_file(&live_path, &live).unwrap();
        let live_before = std::fs::read(&live_path).unwrap();
        let temp_dir = TempDir::new().expect("create temp dir");
        let mut config = crate::app_config::MultiAppConfig::default();
        config.ensure_app(&AppType::Claude);
        config.common_config_snippets.claude = Some(
            r#"{"env":{"CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC":1,"ANTHROPIC_BASE_URL":"https://common.example"},"includeCoAuthoredBy":false,"permissions":{"allow":["Bash(ls)"]}}"#
                .to_string(),
        );
        let state = state_from_config(config);
        let provider = Provider::with_id(
            "demo".to_string(),
            "Claude Demo".to_string(),
            json!({
                "env": {
                    "ANTHROPIC_AUTH_TOKEN": "sk-demo",
                    "ANTHROPIC_BASE_URL": "https://provider.example"
                },
                "includeCoAuthoredBy": true,
                "permissions": {
                    "allow": ["Bash(git status)"]
                }
            }),
            None,
        );

        let prepared = prepare_claude_launch_with(&state, &provider, temp_dir.path(), || {
            Ok(std::path::PathBuf::from("/usr/bin/claude"))
        })
        .expect("prepare launch");
        let written: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(&prepared.settings_path).expect("read temp settings"),
        )
        .expect("parse temp settings");
        assert_eq!(written["env"]["ANTHROPIC_AUTH_TOKEN"], "sk-demo");
        assert_eq!(
            written["env"]["ANTHROPIC_BASE_URL"],
            "https://provider.example"
        );
        assert_eq!(written["env"]["USER_ENV"], "keep");
        assert!(written["env"]
            .get("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC")
            .is_none());
        assert_eq!(written["permissions"], live["permissions"]);
        assert_eq!(written["hooks"], live["hooks"]);
        assert_eq!(written["includeCoAuthoredBy"], false);
        assert_eq!(std::fs::read(&live_path).unwrap(), live_before);
    }

    #[test]
    #[serial_test::serial]
    fn prepare_claude_launch_masks_global_provider_keys_missing_from_target() {
        let home = TempDir::new().unwrap();
        let _env = crate::test_support::TestEnvGuard::isolated(home.path());
        let live_path = crate::config::get_claude_settings_path();
        let a_settings = json!({
            "env": {
                "ANTHROPIC_AUTH_TOKEN": "sk-a",
                "ANTHROPIC_BASE_URL": "https://a.example",
                "ANTHROPIC_MODEL": "a-model"
            },
            "model": "a-top-model",
            "apiKeyHelper": "/opt/a/helper.sh"
        });
        let live = json!({
            "env": {
                "ANTHROPIC_AUTH_TOKEN": "sk-a",
                "ANTHROPIC_BASE_URL": "https://a.example",
                "ANTHROPIC_MODEL": "a-model",
                "USER_ENV": "keep"
            },
            "model": "a-top-model",
            "apiKeyHelper": "/opt/a/helper.sh",
            "modelOverrides": {"a-top-model": "a-override"},
            "permissions": {"allow": ["Read"]},
            "hooks": {"UserPromptSubmit": []}
        });
        crate::config::write_json_file(&live_path, &live).unwrap();
        let live_before = std::fs::read(&live_path).unwrap();
        let temp_dir = TempDir::new().expect("create temp dir");
        let mut config = crate::app_config::MultiAppConfig::default();
        config.ensure_app(&AppType::Claude);
        {
            let manager = config
                .get_manager_mut(&AppType::Claude)
                .expect("claude manager");
            manager.current = "a".to_string();
            manager.providers.insert(
                "a".to_string(),
                Provider::with_id("a".to_string(), "A".to_string(), a_settings, None),
            );
        }
        let state = state_from_config(config);
        let provider_b = Provider::with_id(
            "b".to_string(),
            "B".to_string(),
            json!({
                "env": {
                    "ANTHROPIC_API_KEY": "sk-b",
                    "ANTHROPIC_BASE_URL": "https://b.example"
                }
            }),
            None,
        );

        let prepared = prepare_claude_launch_with(&state, &provider_b, temp_dir.path(), || {
            Ok(std::path::PathBuf::from("/usr/bin/claude"))
        })
        .expect("prepare launch");
        let written: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(&prepared.settings_path).expect("read temp settings"),
        )
        .expect("parse temp settings");

        // Claude Code layers --settings over ~/.claude/settings.json key by key,
        // so anything A owns must be explicitly blanked in the overlay.
        assert_eq!(written["env"]["ANTHROPIC_AUTH_TOKEN"], "");
        assert_eq!(written["env"]["ANTHROPIC_MODEL"], "");
        assert_eq!(written["model"], "");
        assert_eq!(written["apiKeyHelper"], "");
        assert_eq!(written["env"]["ANTHROPIC_API_KEY"], "sk-b");
        assert_eq!(written["env"]["ANTHROPIC_BASE_URL"], "https://b.example");
        assert_eq!(written["env"]["USER_ENV"], "keep");
        assert_eq!(written["permissions"], live["permissions"]);
        assert_eq!(written["hooks"], live["hooks"]);
        // Non-string floor values cannot be blanked with "" (type mismatch).
        assert!(written.get("modelOverrides").is_none());
        assert_eq!(std::fs::read(&live_path).unwrap(), live_before);

        let preview = preview_claude_launch_with(&state, &provider_b, temp_dir.path(), || {
            Ok(std::path::PathBuf::from("/usr/bin/claude"))
        })
        .expect("preview launch");
        assert_eq!(preview.executable, prepared.executable);
    }

    #[test]
    fn dry_run_command_preview_quotes_space_and_single_quote_args() {
        let preview = format_command_preview(
            std::path::Path::new("/usr/local/bin/claude"),
            &[
                OsString::from("--settings"),
                OsString::from("/tmp/demo settings.json"),
            ],
            &[OsString::from("fix Bob's bug")],
        );

        assert_eq!(
            preview,
            "/usr/local/bin/claude --settings '/tmp/demo settings.json' 'fix Bob'\\''s bug'"
        );
    }

    #[test]
    #[serial_test::serial]
    fn preview_claude_launch_with_does_not_write_temp_settings() {
        let home = TempDir::new().unwrap();
        let _env = crate::test_support::TestEnvGuard::isolated(home.path());
        let temp_dir = TempDir::new().expect("create temp dir");
        let mut config = crate::app_config::MultiAppConfig::default();
        config.ensure_app(&AppType::Claude);
        let state = state_from_config(config);
        let provider = provider("demo", "Claude Demo");

        let prepared = preview_claude_launch_with(&state, &provider, temp_dir.path(), || {
            Ok(std::path::PathBuf::from("/usr/bin/claude"))
        })
        .expect("preview launch");

        assert_eq!(
            prepared.executable,
            std::path::PathBuf::from("/usr/bin/claude")
        );
        assert!(
            !prepared.settings_path.exists(),
            "dry-run preview should not write settings"
        );
        assert!(
            std::fs::read_dir(temp_dir.path())
                .expect("read temp dir")
                .next()
                .is_none(),
            "dry-run preview should leave no temp files"
        );
    }

    #[test]
    fn dry_run_note_succeeds() {
        print_dry_run_note().expect("dry-run note should print without cleanup");
    }

    #[test]
    fn finish_launch_returns_cleanup_error_when_handoff_succeeds() {
        let err = finish_launch(
            Ok(()),
            Err(AppError::Message("cleanup failed".to_string())),
            "Codex",
            "临时配置目录",
            "temporary config directory",
            "codex.temp_launch_cleanup_failed",
        )
        .expect_err("cleanup failure should bubble up");

        assert!(err.to_string().contains("cleanup failed"));
    }

    #[test]
    fn finish_launch_combines_handoff_and_cleanup_errors() {
        let err = finish_launch(
            Err(AppError::Message("handoff failed".to_string())),
            Err(AppError::Message("cleanup failed".to_string())),
            "Codex",
            "临时配置目录",
            "temporary config directory",
            "codex.temp_launch_cleanup_failed",
        )
        .expect_err("dual failure should be combined");

        assert!(err.to_string().contains("handoff failed"));
        assert!(err.to_string().contains("cleanup failed"));
    }

    #[test]
    fn reject_reserved_native_args_blocks_agy_gemini_dir_flags() {
        for flag in [
            "--gemini_dir",
            "--gemini_dir=/tmp/x",
            "--gemini-dir",
            "--gemini-dir=/tmp/x",
        ] {
            let err = reject_reserved_native_args(
                &[OsString::from(flag)],
                "Antigravity",
                AGY_RESERVED_NATIVE_ARGS,
            )
            .expect_err("reserved gemini_dir flag must be rejected");
            assert!(err.to_string().contains("cc-switch start antigravity"));
        }
    }
}
