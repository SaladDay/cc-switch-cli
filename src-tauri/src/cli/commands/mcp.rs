use clap::Subcommand;

use crate::app_config::{AppType, McpApps, McpServer};
use crate::cli::commands::app_targets::{
    app_target_names, app_targets_or_default, parse_app_targets,
};
use crate::cli::ui::{create_table, error, highlight, info, success};
use crate::error::AppError;
use crate::services::McpService;
use crate::store::AppState;

#[derive(Subcommand)]
pub enum McpCommand {
    /// List all MCP servers
    List,
    /// Add a new MCP server (interactive)
    Add,
    /// Edit an MCP server
    Edit {
        /// Server ID to edit
        id: String,
    },
    /// Delete an MCP server
    Delete {
        /// Server ID to delete
        id: String,
    },
    /// Enable an MCP server for specific app(s)
    Enable {
        /// Server ID to enable
        id: String,
        /// Target apps. Accepts repeated values or comma-separated backend ids.
        #[arg(long, value_name = "APP[,APP]", value_delimiter = ',', num_args = 1)]
        apps: Vec<String>,
    },
    /// Disable an MCP server for specific app(s)
    Disable {
        /// Server ID to disable
        id: String,
        /// Target apps. Accepts repeated values or comma-separated backend ids.
        #[arg(long, value_name = "APP[,APP]", value_delimiter = ',', num_args = 1)]
        apps: Vec<String>,
    },
    /// Replace the app matrix for an MCP server
    SetApps {
        /// Server ID to update
        id: String,
        /// Complete enabled app list for this server
        #[arg(
            long,
            value_name = "APP[,APP]",
            required = true,
            value_delimiter = ',',
            num_args = 1
        )]
        apps: Vec<String>,
    },
    /// Validate a command is in PATH
    Validate {
        /// Command to validate
        command: String,
    },
    /// Sync MCP configuration to live files
    Sync,
    /// Import MCP servers from live configuration
    Import,
}

pub fn execute(cmd: McpCommand, app: Option<AppType>) -> Result<(), AppError> {
    execute_with_state(cmd, app, None)
}

pub fn execute_with_state(
    cmd: McpCommand,
    app: Option<AppType>,
    initial_state: Option<AppState>,
) -> Result<(), AppError> {
    let app_type = app.unwrap_or(AppType::Claude);
    if matches!(app_type, AppType::Pi) {
        return Err(AppError::InvalidInput(
            "Pi does not support MCP management".to_string(),
        ));
    }

    match cmd {
        McpCommand::List => list_servers(app_type, initial_state),
        McpCommand::Add => add_server(app_type, initial_state),
        McpCommand::Edit { id } => edit_server(app_type, &id, initial_state),
        McpCommand::Delete { id } => delete_server(&id, initial_state),
        McpCommand::Enable { id, apps } => {
            set_server_enabled(app_type, &id, &apps, true, initial_state)
        }
        McpCommand::Disable { id, apps } => {
            set_server_enabled(app_type, &id, &apps, false, initial_state)
        }
        McpCommand::SetApps { id, apps } => set_server_apps(&id, &apps, initial_state),
        McpCommand::Validate { command } => validate_command(&command),
        McpCommand::Sync => sync_servers(initial_state),
        McpCommand::Import => import_servers(initial_state),
    }
}

fn resolve_state(initial_state: Option<AppState>) -> Result<AppState, AppError> {
    match initial_state {
        Some(state) => Ok(state),
        None => AppState::try_new(),
    }
}

fn list_servers(app_type: AppType, initial_state: Option<AppState>) -> Result<(), AppError> {
    let state = resolve_state(initial_state)?;
    let servers = McpService::get_all_servers(&state)?;

    if servers.is_empty() {
        println!("{}", info("No MCP servers found."));
        println!("Use 'cc-switch mcp add' or 'cc-switch mcp import' to add servers.");
        return Ok(());
    }

    // 创建表格
    let mut table = create_table();
    table.set_header(vec![
        "ID", "Name", "Claude", "Codex", "Gemini", "OpenCode", "Hermes", "Agy", "Tags",
    ]);

    // 按 ID 排序
    let mut server_list: Vec<_> = servers.into_iter().collect();
    server_list.sort_by(|(a, _), (b, _)| a.cmp(b));

    for (id, server) in server_list {
        let claude_marker = if server.apps.claude { "✓" } else { " " };
        let codex_marker = if server.apps.codex { "✓" } else { " " };
        let gemini_marker = if server.apps.gemini { "✓" } else { " " };
        let opencode_marker = if server.apps.opencode { "✓" } else { " " };
        let hermes_marker = if server.apps.hermes { "✓" } else { " " };
        let agy_marker = if server.apps.agy { "✓" } else { " " };
        let tags = server.tags.join(", ");

        let row = vec![
            id.clone(),
            server.name.clone(),
            claude_marker.to_string(),
            codex_marker.to_string(),
            gemini_marker.to_string(),
            opencode_marker.to_string(),
            hermes_marker.to_string(),
            agy_marker.to_string(),
            tags,
        ];

        table.add_row(row);
    }

    println!("{}", table);
    println!(
        "\n{} Viewing from: {} perspective",
        info("ℹ"),
        app_type.as_str()
    );
    println!("{} ✓ = Enabled for this app", info("→"));

    Ok(())
}

fn delete_server(id: &str, initial_state: Option<AppState>) -> Result<(), AppError> {
    let state = resolve_state(initial_state)?;

    // 检查服务器是否存在
    let servers = McpService::get_all_servers(&state)?;
    let server = servers
        .get(id)
        .ok_or_else(|| AppError::Message(format!("MCP server '{}' not found", id)))?;

    // 显示将要删除的服务器信息
    println!("{}", highlight("Server to be deleted:"));
    println!("ID:   {}", id);
    println!("Name: {}", server.name);

    let enabled_apps: Vec<&str> = vec![
        if server.apps.claude {
            Some("Claude")
        } else {
            None
        },
        if server.apps.codex {
            Some("Codex")
        } else {
            None
        },
        if server.apps.gemini {
            Some("Gemini")
        } else {
            None
        },
        if server.apps.opencode {
            Some("OpenCode")
        } else {
            None
        },
        if server.apps.hermes {
            Some("Hermes")
        } else {
            None
        },
        if server.apps.agy {
            Some("Antigravity")
        } else {
            None
        },
    ]
    .into_iter()
    .flatten()
    .collect();

    if !enabled_apps.is_empty() {
        println!("Enabled for: {}", enabled_apps.join(", "));
    }
    println!();

    // 确认删除
    let confirm = inquire::Confirm::new(&format!(
        "Are you sure you want to delete MCP server '{}'?",
        id
    ))
    .with_default(false)
    .prompt()
    .map_err(|e| AppError::Message(format!("Prompt failed: {}", e)))?;

    if !confirm {
        println!("{}", info("Cancelled."));
        return Ok(());
    }

    // 执行删除
    let deleted = McpService::delete_server(&state, id)?;

    if deleted {
        println!("{}", success(&format!("✓ Deleted MCP server '{}'", id)));
        if !enabled_apps.is_empty() {
            println!(
                "{}",
                info(&format!("  Removed from: {}", enabled_apps.join(", ")))
            );
        }
    } else {
        println!("{}", error(&format!("Failed to delete server '{}'", id)));
    }

    Ok(())
}

fn set_server_enabled(
    app_type: AppType,
    id: &str,
    raw_apps: &[String],
    enabled: bool,
    initial_state: Option<AppState>,
) -> Result<(), AppError> {
    let state = resolve_state(initial_state)?;
    let apps = app_targets_or_default(raw_apps, app_type, "MCP")?;

    // 检查服务器是否存在
    let servers = McpService::get_all_servers(&state)?;
    if !servers.contains_key(id) {
        return Err(AppError::Message(format!("MCP server '{}' not found", id)));
    }

    for app in &apps {
        McpService::toggle_app(&state, id, app.clone(), enabled)?;
    }

    println!(
        "{}",
        success(&format!(
            "✓ {} MCP server '{}' for {}",
            if enabled { "Enabled" } else { "Disabled" },
            id,
            app_target_names(&apps)
        ))
    );
    println!(
        "{}",
        info(if enabled {
            "Note: Configuration has been synced to live file."
        } else {
            "Note: Configuration has been removed from live file."
        })
    );

    Ok(())
}

fn set_server_apps(
    id: &str,
    raw_apps: &[String],
    initial_state: Option<AppState>,
) -> Result<(), AppError> {
    let state = resolve_state(initial_state)?;
    let targets = parse_app_targets(raw_apps, "MCP")?;
    let mut apps = McpApps::default();
    for target in &targets {
        apps.set_enabled_for(target, true);
    }

    if !McpService::set_apps(&state, id, apps)? {
        return Err(AppError::Message(format!("MCP server '{}' not found", id)));
    }

    println!(
        "{}",
        success(&format!(
            "✓ Set MCP server '{}' apps to {}",
            id,
            app_target_names(&targets)
        ))
    );
    println!(
        "{}",
        info("Note: Live configuration files have been updated.")
    );

    Ok(())
}

fn sync_servers(initial_state: Option<AppState>) -> Result<(), AppError> {
    let state = resolve_state(initial_state)?;

    println!("{}", info("Syncing all enabled MCP servers..."));

    McpService::sync_all_enabled(&state)?;

    println!("{}", success("✓ All MCP servers synced successfully"));
    println!(
        "{}",
        info("Note: Live configuration files have been updated.")
    );

    Ok(())
}

fn import_servers(initial_state: Option<AppState>) -> Result<(), AppError> {
    let state = resolve_state(initial_state)?;

    println!(
        "{}",
        info("Importing MCP servers from supported app live configs...")
    );

    let count = McpService::import_from_supported_apps(&state)?;

    if count > 0 {
        println!(
            "{}",
            success(&format!(
                "✓ Imported {} MCP server(s) from supported apps",
                count
            ))
        );
        println!(
            "{}",
            info("Note: Servers have been added to unified configuration.")
        );
    } else {
        println!(
            "{}",
            info("No new MCP servers found in supported app configs.")
        );
    }

    Ok(())
}

fn add_server(_app_type: AppType, initial_state: Option<AppState>) -> Result<(), AppError> {
    let mut apps = McpApps::default();
    apps.set_enabled_for(&_app_type, true);

    let template = McpServer {
        id: String::new(),
        name: String::new(),
        server: serde_json::json!({
            "command": "",
            "args": [],
        }),
        apps,
        description: None,
        homepage: None,
        docs: None,
        tags: vec![],
    };
    let initial = serde_json::to_string_pretty(&template)
        .map_err(|e| AppError::Message(format!("failed to serialize template: {e}")))?;

    println!("{}", highlight("Add New MCP Server"));
    println!("{}", info("Opening external editor..."));
    let edited = crate::cli::editor::open_external_editor(&initial)?;

    let server: McpServer = serde_json::from_str(&edited)
        .map_err(|e| AppError::Message(format!("invalid JSON: {e}")))?;
    if server.id.trim().is_empty() || server.name.trim().is_empty() {
        return Err(AppError::InvalidInput(
            "missing required fields: id, name".to_string(),
        ));
    }

    // The external editor may stay open for a while, so load the latest state
    // only when the user is ready to submit.
    let state = resolve_state(initial_state)?;
    if McpService::get_all_servers(&state)?.contains_key(server.id.trim()) {
        return Err(AppError::InvalidInput(format!(
            "MCP server ID already exists: {}",
            server.id.trim()
        )));
    }

    McpService::upsert_server(&state, server)?;

    println!("{}", success("✓ MCP server saved"));
    println!(
        "{}",
        info("Tip: Use 'cc-switch mcp list' to view all servers.")
    );
    Ok(())
}

fn edit_server(
    _app_type: AppType,
    id: &str,
    initial_state: Option<AppState>,
) -> Result<(), AppError> {
    let state = resolve_state(initial_state)?;
    let servers = McpService::get_all_servers(&state)?;
    let Some(existing) = servers.get(id).cloned() else {
        return Err(AppError::InvalidInput(format!(
            "MCP server '{id}' not found"
        )));
    };

    let initial = serde_json::to_string_pretty(&existing)
        .map_err(|e| AppError::Message(format!("failed to serialize server: {e}")))?;

    println!("{}", info(&format!("Editing MCP server '{}'...", id)));
    println!("{}", info("Opening external editor..."));
    let edited = crate::cli::editor::open_external_editor(&initial)?;

    if edited.trim_end() == initial.trim_end() {
        println!("{}", info("No changes detected."));
        return Ok(());
    }

    let mut server: McpServer = serde_json::from_str(&edited)
        .map_err(|e| AppError::Message(format!("invalid JSON: {e}")))?;
    server.id = id.to_string();
    if server.name.trim().is_empty() {
        return Err(AppError::InvalidInput(
            "missing required field: name".to_string(),
        ));
    }

    McpService::upsert_server(&state, server)?;

    println!("{}", success("✓ MCP server updated"));
    Ok(())
}

fn validate_command(command: &str) -> Result<(), AppError> {
    println!("{}", info(&format!("Validating command '{}'...", command)));

    // 检查命令是否在 PATH 中
    if which::which(command).is_ok() {
        println!(
            "{}",
            success(&format!("✓ Command '{}' is available in PATH", command))
        );
    } else {
        println!(
            "{}",
            error(&format!("✗ Command '{}' not found in PATH", command))
        );
        println!(
            "{}",
            info("Make sure the command is installed and accessible.")
        );
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn global_pi_app_rejects_mcp_before_dispatch() {
        let commands = [
            McpCommand::List,
            McpCommand::Add,
            McpCommand::Sync,
            McpCommand::Import,
            McpCommand::Validate {
                command: "unused".to_string(),
            },
        ];

        for command in commands {
            let error = execute(command, Some(AppType::Pi)).expect_err("Pi MCP must be rejected");
            assert!(matches!(
                error,
                AppError::InvalidInput(message) if message == "Pi does not support MCP management"
            ));
        }
    }
}
