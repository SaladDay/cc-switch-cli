use cc_switch_lib::cli::{Cli, Commands};
use cc_switch_lib::AppError;
use clap::Parser;
use std::process;

fn main() {
    // 解析命令行参数
    let cli = Cli::parse();

    init_logger_if_needed(&cli);

    // 执行命令
    if let Err(e) = run(cli) {
        eprintln!("Error: {}", e);
        process::exit(1);
    }
}

fn init_logger_if_needed(cli: &Cli) {
    if command_uses_own_logger(&cli.command) {
        return;
    }

    // 初始化日志（交互模式和命令行模式都避免干扰输出）
    let log_level = if cli.verbose {
        "debug"
    } else {
        "error" // 默认只显示错误日志，避免 INFO 日志干扰命令输出
    };
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or(log_level)).init();
}

fn command_uses_own_logger(command: &Option<Commands>) -> bool {
    match command {
        #[cfg(unix)]
        Some(Commands::Daemon(cc_switch_lib::cli::commands::daemon::DaemonCommand::Start {
            ..
        })) => true,
        _ => false,
    }
}

fn run(cli: Cli) -> Result<(), AppError> {
    if database_access_required(&cli.command) {
        // Reject dangerous config roots before any command can initialize state.
        cc_switch_lib::validate_config_dir()?;
    }
    let startup_state = init_startup_state(&cli.command)?;

    match cli.command {
        // Default to interactive mode if no command is provided
        None | Some(Commands::Interactive) => {
            cc_switch_lib::cli::interactive::run_with_state(cli.app, startup_state)
        }
        Some(Commands::Auth(cmd)) => cc_switch_lib::cli::commands::auth::execute(cmd),
        Some(Commands::Provider(cmd)) => {
            cc_switch_lib::cli::commands::provider::execute_with_state(cmd, cli.app, startup_state)
        }
        Some(Commands::Use { id }) => cc_switch_lib::cli::commands::provider::execute_with_state(
            cc_switch_lib::cli::commands::provider::ProviderCommand::Switch { id },
            cli.app,
            startup_state,
        ),
        Some(Commands::Mcp(cmd)) => {
            cc_switch_lib::cli::commands::mcp::execute_with_state(cmd, cli.app, startup_state)
        }
        Some(Commands::Prompts(cmd)) => {
            cc_switch_lib::cli::commands::prompts::execute_with_state(cmd, cli.app, startup_state)
        }
        Some(Commands::Skills(cmd)) => cc_switch_lib::cli::commands::skills::execute(cmd, cli.app),
        Some(Commands::Config(cmd)) => {
            cc_switch_lib::cli::commands::config::execute_with_state(cmd, cli.app, startup_state)
        }
        Some(Commands::Proxy(cmd)) => {
            cc_switch_lib::cli::commands::proxy::execute_with_state(cmd, cli.app, startup_state)
        }
        Some(Commands::Settings(cmd)) => {
            cc_switch_lib::cli::commands::settings::execute_with_state(cmd, startup_state)
        }
        Some(Commands::Failover(cmd)) => {
            cc_switch_lib::cli::commands::failover::execute_with_state(cmd, cli.app, startup_state)
        }
        Some(Commands::Sessions(cmd)) => {
            cc_switch_lib::cli::commands::sessions::execute(cmd, cli.app)
        }
        Some(Commands::Hermes(cmd)) => cc_switch_lib::cli::commands::hermes::execute(cmd),
        Some(Commands::Start(cmd)) => {
            cc_switch_lib::cli::commands::start::execute_with_state(cmd, startup_state)
        }
        #[cfg(unix)]
        Some(Commands::Daemon(cmd)) => cc_switch_lib::cli::commands::daemon::execute(cmd),
        Some(Commands::Env(cmd)) => cc_switch_lib::cli::commands::env::execute(cmd, cli.app),
        Some(Commands::Deeplink(cmd)) => {
            cc_switch_lib::cli::commands::deeplink::execute_with_state(cmd, cli.app, startup_state)
        }
        Some(Commands::Update(cmd)) => cc_switch_lib::cli::commands::update::execute(cmd),
        Some(Commands::Completions(cmd)) => cc_switch_lib::cli::commands::completions::execute(cmd),
        Some(Commands::Internal(cmd)) => cc_switch_lib::cli::commands::internal::execute(cmd),
    }
}

fn command_requires_startup_state(command: &Option<Commands>) -> bool {
    #[cfg(unix)]
    if std::env::var_os(cc_switch_lib::daemon::supervisor::DAEMON_SOCKET_ENV).is_some() {
        return false;
    }

    match command {
        Some(Commands::Completions(_))
        | Some(Commands::Auth(_))
        | Some(Commands::Update(_))
        | Some(Commands::Internal(_))
        | Some(Commands::Sessions(_))
        | Some(Commands::Hermes(_))
        | Some(Commands::Env(
            cc_switch_lib::cli::commands::env::EnvCommand::List
            | cc_switch_lib::cli::commands::env::EnvCommand::Tools,
        ))
        | Some(Commands::Mcp(cc_switch_lib::cli::commands::mcp::McpCommand::Validate { .. }))
        | Some(Commands::Prompts(
            cc_switch_lib::cli::commands::prompts::PromptsCommand::Live
            | cc_switch_lib::cli::commands::prompts::PromptsCommand::System { .. }
            | cc_switch_lib::cli::commands::prompts::PromptsCommand::Templates { .. },
        ))
        | Some(Commands::Settings(
            cc_switch_lib::cli::commands::settings::SettingsCommand::CodexAuthPreservation(_),
        )) => false,
        Some(Commands::Config(cmd)) if !cmd.requires_startup_state() => false,
        #[cfg(unix)]
        Some(Commands::Daemon(_)) => false,
        _ => true,
    }
}

fn init_startup_state(
    command: &Option<Commands>,
) -> Result<Option<cc_switch_lib::AppState>, AppError> {
    if !command_requires_startup_state(command) {
        return Ok(None);
    }

    let state = if command_uses_deferred_codex_migration(command) {
        // Mirrors upstream's non-blocking GUI startup for the long-lived TUI.
        cc_switch_lib::AppState::try_new_with_startup_recovery_deferred()?
    } else {
        // A one-shot CLI process may exit before a detached migration thread
        // completes, so finish the same upstream migration sequence inline.
        cc_switch_lib::AppState::try_new_with_startup_recovery()?
    };
    Ok(Some(state))
}

#[cfg(test)]
fn initialize_startup_state_if_needed(command: &Option<Commands>) -> Result<(), AppError> {
    init_startup_state(command).map(|_| ())
}

fn command_uses_deferred_codex_migration(command: &Option<Commands>) -> bool {
    matches!(command, None | Some(Commands::Interactive))
}

fn database_access_required(command: &Option<Commands>) -> bool {
    !matches!(
        command,
        Some(Commands::Completions(_)) | Some(Commands::Update(_))
    )
}

#[cfg(test)]
mod tests {
    use super::{
        command_requires_startup_state, command_uses_deferred_codex_migration,
        command_uses_own_logger, database_access_required, initialize_startup_state_if_needed,
    };
    use cc_switch_lib::cli::Cli;
    use clap::Parser;
    use serial_test::serial;
    use std::{env, ffi::OsString, path::Path};

    struct ConfigDirEnvGuard {
        original: Option<OsString>,
    }

    impl ConfigDirEnvGuard {
        fn set(path: &Path) -> Self {
            let original = env::var_os("CC_SWITCH_CONFIG_DIR");
            unsafe {
                env::set_var("CC_SWITCH_CONFIG_DIR", path);
            }
            Self { original }
        }
    }

    impl Drop for ConfigDirEnvGuard {
        fn drop(&mut self) {
            match self.original.as_ref() {
                Some(value) => unsafe { env::set_var("CC_SWITCH_CONFIG_DIR", value) },
                None => unsafe { env::remove_var("CC_SWITCH_CONFIG_DIR") },
            }
        }
    }

    fn seed_future_schema_database(config_dir: &Path) {
        std::fs::create_dir_all(config_dir).expect("create config dir");
        let db_path = config_dir.join("cc-switch.db");
        let conn = rusqlite::Connection::open(&db_path).expect("open sqlite db");
        conn.execute("PRAGMA user_version = 999;", [])
            .expect("set future schema version");
    }

    #[cfg(unix)]
    #[test]
    fn daemon_start_uses_daemon_file_logger() {
        let cli = Cli::parse_from(["cc-switch", "daemon", "start"]);

        assert!(command_uses_own_logger(&cli.command));
    }

    #[test]
    fn normal_commands_use_env_logger() {
        let cli = Cli::parse_from(["cc-switch", "provider", "list"]);

        assert!(!command_uses_own_logger(&cli.command));
    }

    #[test]
    fn only_long_lived_interactive_mode_defers_codex_migration() {
        let default_interactive = Cli::parse_from(["cc-switch"]);
        let explicit_interactive = Cli::parse_from(["cc-switch", "interactive"]);
        let provider = Cli::parse_from(["cc-switch", "provider", "list"]);

        assert!(command_uses_deferred_codex_migration(
            &default_interactive.command
        ));
        assert!(command_uses_deferred_codex_migration(
            &explicit_interactive.command
        ));
        assert!(!command_uses_deferred_codex_migration(&provider.command));
    }

    #[test]
    fn update_and_completions_skip_startup_state() {
        let update = Cli::parse_from(["cc-switch", "update"]);
        let completions_generate = Cli::parse_from(["cc-switch", "completions", "bash"]);
        let completions_install = Cli::parse_from(["cc-switch", "completions", "install"]);
        let completions_status = Cli::parse_from(["cc-switch", "completions", "status"]);
        let completions_uninstall =
            Cli::parse_from(["cc-switch", "completions", "uninstall", "--shell", "bash"]);
        let internal_capture = Cli::parse_from([
            "cc-switch",
            "internal",
            "capture-codex-temp",
            "official",
            "/tmp/codex-home",
        ]);
        let sessions = Cli::parse_from(["cc-switch", "sessions", "list"]);
        let auth = Cli::parse_from(["cc-switch", "auth", "status"]);
        let codex_auth_preservation =
            Cli::parse_from(["cc-switch", "settings", "codex-auth-preservation", "show"]);
        let provider = Cli::parse_from(["cc-switch", "provider", "list"]);
        let hermes = Cli::parse_from(["cc-switch", "hermes", "memory", "show"]);
        let env_list = Cli::parse_from(["cc-switch", "env", "list"]);
        let env_tools = Cli::parse_from(["cc-switch", "env", "tools"]);
        let env_check = Cli::parse_from(["cc-switch", "env", "check"]);
        let mcp_validate = Cli::parse_from(["cc-switch", "mcp", "validate", "echo"]);
        let mcp_list = Cli::parse_from(["cc-switch", "mcp", "list"]);
        let prompts_live = Cli::parse_from(["cc-switch", "prompts", "live"]);
        let config_path = Cli::parse_from(["cc-switch", "config", "path"]);
        let openclaw_health = Cli::parse_from(["cc-switch", "config", "openclaw", "health"]);
        let openclaw_dir_set =
            Cli::parse_from(["cc-switch", "config", "openclaw", "dir", "set", "/tmp"]);

        assert!(!command_requires_startup_state(&update.command));
        assert!(!command_requires_startup_state(
            &completions_generate.command
        ));
        assert!(!command_requires_startup_state(
            &completions_install.command
        ));
        assert!(!command_requires_startup_state(&completions_status.command));
        assert!(!command_requires_startup_state(
            &completions_uninstall.command
        ));
        assert!(!command_requires_startup_state(&internal_capture.command));
        assert!(!command_requires_startup_state(&sessions.command));
        assert!(!command_requires_startup_state(&auth.command));
        assert!(!command_requires_startup_state(
            &codex_auth_preservation.command
        ));
        assert!(!command_requires_startup_state(&hermes.command));
        assert!(!command_requires_startup_state(&env_list.command));
        assert!(!command_requires_startup_state(&env_tools.command));
        assert!(!command_requires_startup_state(&mcp_validate.command));
        assert!(!command_requires_startup_state(&prompts_live.command));
        assert!(!command_requires_startup_state(&config_path.command));
        assert!(!command_requires_startup_state(&openclaw_health.command));
        assert!(command_requires_startup_state(&openclaw_dir_set.command));
        assert!(command_requires_startup_state(&mcp_list.command));
        assert!(command_requires_startup_state(&env_check.command));
        assert!(command_requires_startup_state(&provider.command));
    }

    #[test]
    fn completions_update_skip_database_access() {
        let update = Cli::parse_from(["cc-switch", "update"]);
        let completions = Cli::parse_from(["cc-switch", "completions", "bash"]);

        assert!(!database_access_required(&update.command));
        assert!(!database_access_required(&completions.command));
    }

    #[test]
    fn normal_commands_require_database_access() {
        let provider = Cli::parse_from(["cc-switch", "provider", "list"]);
        let mcp = Cli::parse_from(["cc-switch", "mcp", "list"]);
        let config = Cli::parse_from(["cc-switch", "config", "validate"]);
        let proxy = Cli::parse_from(["cc-switch", "proxy", "show"]);
        let interactive = Cli::parse_from(["cc-switch"]);
        let internal = Cli::parse_from([
            "cc-switch",
            "internal",
            "capture-codex-temp",
            "official",
            "/tmp/codex-home",
        ]);

        assert!(database_access_required(&provider.command));
        assert!(database_access_required(&mcp.command));
        assert!(database_access_required(&config.command));
        assert!(database_access_required(&proxy.command));
        assert!(database_access_required(&interactive.command));
        assert!(database_access_required(&internal.command));
    }

    #[test]
    #[serial]
    fn update_bypasses_future_schema_database_gate() {
        let temp = tempfile::tempdir().expect("create temp dir");
        seed_future_schema_database(temp.path());
        let _guard = ConfigDirEnvGuard::set(temp.path());

        let cli = Cli::parse_from(["cc-switch", "update"]);
        initialize_startup_state_if_needed(&cli.command)
            .expect("update should not touch startup state");
    }

    #[test]
    #[serial]
    fn internal_commands_bypass_future_schema_database_gate() {
        let temp = tempfile::tempdir().expect("create temp dir");
        seed_future_schema_database(temp.path());
        let _guard = ConfigDirEnvGuard::set(temp.path());

        let cli = Cli::parse_from([
            "cc-switch",
            "internal",
            "capture-codex-temp",
            "official",
            "/tmp/codex-home",
        ]);
        initialize_startup_state_if_needed(&cli.command)
            .expect("internal commands should not touch startup state");
    }

    #[test]
    #[serial]
    fn codex_auth_preservation_bypasses_future_schema_database_gate() {
        let temp = tempfile::tempdir().expect("create temp dir");
        seed_future_schema_database(temp.path());
        let _guard = ConfigDirEnvGuard::set(temp.path());

        let cli = Cli::parse_from(["cc-switch", "settings", "codex-auth-preservation", "show"]);
        initialize_startup_state_if_needed(&cli.command)
            .expect("Codex auth preservation should not touch startup state");
    }

    #[test]
    #[serial]
    fn provider_commands_still_fail_on_future_schema_database() {
        let temp = tempfile::tempdir().expect("create temp dir");
        seed_future_schema_database(temp.path());
        let _guard = ConfigDirEnvGuard::set(temp.path());

        let cli = Cli::parse_from(["cc-switch", "provider", "list"]);
        let err = initialize_startup_state_if_needed(&cli.command)
            .expect_err("provider command should still require startup state");
        assert!(
            err.to_string().contains("由较新版本的 CC Switch 创建"),
            "unexpected error: {err}"
        );
    }
}
