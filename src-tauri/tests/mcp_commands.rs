use std::{collections::HashMap, fs};

use serde_json::json;

use cc_switch_lib::{
    get_claude_mcp_path, get_claude_settings_path, AppError, AppType, McpApps, McpServer,
    McpService, MultiAppConfig, ProviderService,
};

#[path = "support.rs"]
mod support;
use support::{ensure_test_home, lock_test_mutex, reset_test_fs, state_from_config};

#[test]
fn claude_mcp_keeps_custom_and_default_profiles_isolated() {
    let _guard = lock_test_mutex();
    reset_test_fs();
    let home = ensure_test_home();
    let manual_dir = home.join(".claude/manual");
    fs::create_dir_all(&manual_dir).unwrap();
    cc_switch_lib::update_settings(cc_switch_lib::AppSettings {
        claude_config_dir: Some(manual_dir.to_string_lossy().into_owned()),
        ..Default::default()
    })
    .unwrap();
    let default_path = home.join(".claude.json");
    let default_config =
        r#"{"hasCompletedOnboarding":true,"mcpServers":{"default-only":{"command":"echo"}}}"#;
    fs::write(&default_path, default_config).unwrap();
    let state = state_from_config(MultiAppConfig::default());

    assert_eq!(McpService::import_from_claude(&state).unwrap(), 0);
    assert!(!manual_dir.join(".claude.json").exists());
    let legacy_path = manual_dir.with_extension("json");
    assert!(!legacy_path.exists());
    fs::write(&legacy_path, default_config).unwrap();

    let profile_dir = home.join(".claude/profile");
    fs::create_dir_all(&profile_dir).unwrap();
    std::env::set_var("CLAUDE_CONFIG_DIR", &profile_dir);
    let profile_path = profile_dir.join(".claude.json");
    fs::write(
        &profile_path,
        r#"{"mcpServers":{"custom-only":{"command":"echo"}}}"#,
    )
    .unwrap();

    assert_eq!(McpService::import_from_claude(&state).unwrap(), 1);
    assert!(McpService::get_all_servers(&state)
        .unwrap()
        .contains_key("custom-only"));
    fs::remove_file(&profile_path).unwrap();
    McpService::sync_enabled_for_app(&state, &AppType::Claude).unwrap();

    let profile: serde_json::Value = cc_switch_lib::read_json_file(&profile_path).unwrap();
    assert_eq!(profile["mcpServers"]["custom-only"]["command"], "echo");
    assert!(profile["mcpServers"]["default-only"].is_null());
    assert!(profile["hasCompletedOnboarding"].is_null());
    assert_eq!(fs::read_to_string(default_path).unwrap(), default_config);
    assert_eq!(fs::read_to_string(legacy_path).unwrap(), default_config);
    std::env::remove_var("CLAUDE_CONFIG_DIR");
}

#[test]
fn gemini_mcp_import_and_sync_follow_gemini_cli_home() {
    let _guard = lock_test_mutex();
    reset_test_fs();
    let home = ensure_test_home();
    let state = state_from_config(MultiAppConfig::default());
    let gemini_home = home.join(".gemini/profile");
    let config_dir = gemini_home.join(".gemini");
    fs::create_dir_all(&config_dir).unwrap();
    std::env::set_var("GEMINI_CLI_HOME", &gemini_home);
    let path = config_dir.join("settings.json");
    fs::write(&path, r#"{"mcpServers":{"probe":{"command":"echo"}}}"#).unwrap();
    assert_eq!(McpService::import_from_gemini(&state).unwrap(), 1);
    fs::write(&path, r#"{"theme":"test"}"#).unwrap();
    McpService::sync_enabled_for_app(&state, &AppType::Gemini).unwrap();

    let config: serde_json::Value = cc_switch_lib::read_json_file(&path).unwrap();
    assert_eq!(config["mcpServers"]["probe"]["command"], "echo");
    assert_eq!(config["theme"], "test");
    assert!(!home.join(".gemini/settings.json").exists());
    std::env::remove_var("GEMINI_CLI_HOME");
}

#[test]
fn opencode_mcp_import_and_sync_follow_explicit_config_file() {
    let _guard = lock_test_mutex();
    reset_test_fs();
    let home = ensure_test_home();
    let state = state_from_config(MultiAppConfig::default());
    let config_dir = home.join(".config/profile");
    fs::create_dir_all(&config_dir).unwrap();
    let path = config_dir.join("custom.json");
    std::env::set_var("OPENCODE_CONFIG", &path);
    std::env::set_var("OPENCODE_CONFIG_DIR", home.join(".config/absent"));
    fs::write(
        &path,
        r#"{"mcp":{"probe":{"type":"local","command":["echo"]}}}"#,
    )
    .unwrap();
    assert_eq!(McpService::import_from_opencode(&state).unwrap(), 1);
    fs::write(&path, r#"{"model":"test/model"}"#).unwrap();
    McpService::sync_enabled_for_app(&state, &AppType::OpenCode).unwrap();

    let config: serde_json::Value = cc_switch_lib::read_json_file(&path).unwrap();
    assert_eq!(config["mcp"]["probe"]["command"], json!(["echo"]));
    assert_eq!(config["model"], "test/model");
    assert!(!home.join(".config/opencode/opencode.json").exists());
    std::env::remove_var("OPENCODE_CONFIG");
    std::env::remove_var("OPENCODE_CONFIG_DIR");
}

#[test]
fn import_default_config_claude_persists_provider() {
    let _guard = lock_test_mutex();
    reset_test_fs();
    let _home = ensure_test_home();

    let settings_path = get_claude_settings_path();
    if let Some(parent) = settings_path.parent() {
        fs::create_dir_all(parent).expect("create claude settings dir");
    }
    let settings = json!({
        "env": {
            "ANTHROPIC_AUTH_TOKEN": "test-key",
            "ANTHROPIC_BASE_URL": "https://api.test"
        }
    });
    fs::write(
        &settings_path,
        serde_json::to_string_pretty(&settings).expect("serialize settings"),
    )
    .expect("seed claude settings.json");

    let mut config = MultiAppConfig::default();
    config.ensure_app(&AppType::Claude);
    let state = state_from_config(config);

    ProviderService::import_default_config(&state, AppType::Claude)
        .expect("import default config succeeds");

    // 验证内存状态
    let guard = state.config.read().expect("lock config");
    let manager = guard
        .get_manager(&AppType::Claude)
        .expect("claude manager present");
    assert_eq!(manager.current, "default");
    let default_provider = manager.providers.get("default").expect("default provider");
    assert_eq!(
        default_provider.settings_config, settings,
        "default provider should capture live settings"
    );
    drop(guard);

    // 验证配置已持久化到数据库
    let providers = state
        .db
        .get_all_providers("claude")
        .expect("load providers from db");
    assert!(
        providers.contains_key("default"),
        "importing default config should persist provider to db"
    );
}

#[test]
fn import_default_config_without_live_file_returns_error() {
    let _guard = lock_test_mutex();
    reset_test_fs();
    let _home = ensure_test_home();

    let state = state_from_config(MultiAppConfig::default());

    let err = ProviderService::import_default_config(&state, AppType::Claude)
        .expect_err("missing live file should error");
    match err {
        AppError::Localized { zh, .. } => assert!(
            zh.contains("Claude Code 配置文件不存在"),
            "unexpected error message: {zh}"
        ),
        AppError::Message(msg) => assert!(
            msg.contains("Claude Code 配置文件不存在"),
            "unexpected error message: {msg}"
        ),
        other => panic!("unexpected error variant: {other:?}"),
    }

    let providers = state
        .db
        .get_all_providers("claude")
        .expect("load providers from db");
    assert!(
        providers.is_empty(),
        "failed import should not persist providers to db"
    );
}

#[test]
fn import_mcp_from_claude_creates_config_and_enables_servers() {
    let _guard = lock_test_mutex();
    reset_test_fs();
    let _home = ensure_test_home();

    let mcp_path = get_claude_mcp_path();
    let claude_json = json!({
        "mcpServers": {
            "echo": {
                "type": "stdio",
                "command": "echo"
            }
        }
    });
    fs::write(
        &mcp_path,
        serde_json::to_string_pretty(&claude_json).expect("serialize claude mcp"),
    )
    .expect("seed ~/.claude.json");

    let state = state_from_config(MultiAppConfig::default());

    let changed = McpService::import_from_claude(&state).expect("import mcp from claude succeeds");
    assert!(
        changed > 0,
        "import should report inserted or normalized entries"
    );

    let guard = state.config.read().expect("lock config");
    // v3.7.0: 检查统一结构
    let servers = guard
        .mcp
        .servers
        .as_ref()
        .expect("unified servers should exist");
    let entry = servers
        .get("echo")
        .expect("server imported into unified structure");
    assert!(
        entry.apps.claude,
        "imported server should have Claude app enabled"
    );
    drop(guard);

    let servers_db = state
        .db
        .get_all_mcp_servers()
        .expect("load mcp servers from db");
    assert!(
        servers_db.contains_key("echo"),
        "state.save should persist imported server to db"
    );
}

#[test]
fn import_mcp_from_claude_invalid_json_preserves_state() {
    let _guard = lock_test_mutex();
    reset_test_fs();
    let _home = ensure_test_home();

    let mcp_path = get_claude_mcp_path();
    fs::write(&mcp_path, "{\"mcpServers\":") // 不完整 JSON
        .expect("seed invalid ~/.claude.json");

    let state = state_from_config(MultiAppConfig::default());

    let err =
        McpService::import_from_claude(&state).expect_err("invalid json should bubble up error");
    match err {
        AppError::McpValidation(msg) => assert!(
            msg.contains(&format!("解析 {} 失败", mcp_path.display())),
            "unexpected error message: {msg}"
        ),
        other => panic!("unexpected error variant: {other:?}"),
    }

    let servers_db = state
        .db
        .get_all_mcp_servers()
        .expect("load mcp servers from db");
    assert!(
        servers_db.is_empty(),
        "failed import should not persist servers to db"
    );
}

#[test]
fn import_mcp_from_gemini_imports_http_and_sse_servers() {
    let _guard = lock_test_mutex();
    reset_test_fs();
    let home = ensure_test_home();

    let gemini_dir = home.join(".gemini");
    fs::create_dir_all(&gemini_dir).expect("create gemini dir");
    let settings_path = gemini_dir.join("settings.json");
    let settings = json!({
        "mcpServers": {
            "remote_http": {
                "httpUrl": "http://localhost:1234"
            },
            "remote_sse": {
                "url": "http://localhost:5678"
            },
            "local_stdio": {
                "command": "echo"
            }
        }
    });
    fs::write(
        &settings_path,
        serde_json::to_string_pretty(&settings).expect("serialize gemini settings"),
    )
    .expect("seed ~/.gemini/settings.json");

    let state = state_from_config(MultiAppConfig::default());

    McpService::import_from_gemini(&state).expect("import mcp from gemini succeeds");

    let guard = state.config.read().expect("lock config");
    // v3.7.0: 检查统一结构
    let servers = guard
        .mcp
        .servers
        .as_ref()
        .expect("unified servers should exist");

    let remote_http = servers
        .get("remote_http")
        .expect("remote_http server imported into unified structure");
    assert!(
        remote_http.apps.gemini,
        "remote_http should enable Gemini app"
    );
    assert_eq!(
        remote_http.server.get("type").and_then(|v| v.as_str()),
        Some("http"),
        "remote_http should be normalized to type http"
    );
    assert!(
        remote_http
            .server
            .get("url")
            .and_then(|v| v.as_str())
            .is_some_and(|v| v == "http://localhost:1234"),
        "remote_http should have url field"
    );
    assert!(
        remote_http.server.get("httpUrl").is_none(),
        "remote_http should not keep httpUrl field"
    );

    let remote_sse = servers
        .get("remote_sse")
        .expect("remote_sse server imported into unified structure");
    assert!(
        remote_sse.apps.gemini,
        "remote_sse should enable Gemini app"
    );
    assert_eq!(
        remote_sse.server.get("type").and_then(|v| v.as_str()),
        Some("sse"),
        "remote_sse should be normalized to type sse"
    );
    assert!(
        remote_sse
            .server
            .get("url")
            .and_then(|v| v.as_str())
            .is_some_and(|v| v == "http://localhost:5678"),
        "remote_sse should have url field"
    );

    let local_stdio = servers
        .get("local_stdio")
        .expect("local_stdio server imported into unified structure");
    assert!(
        local_stdio.apps.gemini,
        "local_stdio should enable Gemini app"
    );
    assert_eq!(
        local_stdio.server.get("type").and_then(|v| v.as_str()),
        Some("stdio"),
        "local_stdio should be normalized to type stdio"
    );
    assert!(
        local_stdio
            .server
            .get("command")
            .and_then(|v| v.as_str())
            .is_some_and(|v| v == "echo"),
        "local_stdio should have command field"
    );
}

#[test]
fn set_mcp_enabled_for_codex_writes_live_config() {
    let _guard = lock_test_mutex();
    reset_test_fs();
    let home = ensure_test_home();

    // 创建 Codex 配置目录和文件
    let codex_dir = home.join(".codex");
    fs::create_dir_all(&codex_dir).expect("create codex dir");
    fs::write(
        codex_dir.join("auth.json"),
        r#"{"OPENAI_API_KEY":"test-key"}"#,
    )
    .expect("create auth.json");
    fs::write(codex_dir.join("config.toml"), "").expect("create empty config.toml");

    let mut config = MultiAppConfig::default();
    config.ensure_app(&AppType::Codex);

    // v3.7.0: 使用统一结构
    config.mcp.servers = Some(HashMap::new());
    config.mcp.servers.as_mut().unwrap().insert(
        "codex-server".into(),
        McpServer {
            id: "codex-server".to_string(),
            name: "Codex Server".to_string(),
            server: json!({
                "type": "stdio",
                "command": "echo",
                "env": {
                    "API_KEY": "secret",
                    "PROJECT_ROOT": ""
                }
            }),
            apps: McpApps {
                claude: false,
                codex: false, // 初始未启用
                gemini: false,
                opencode: false,
                hermes: false,
                agy: false,
            },
            description: None,
            homepage: None,
            docs: None,
            tags: Vec::new(),
        },
    );

    let state = state_from_config(config);

    // v3.7.0: 使用 toggle_app 替代 set_enabled
    McpService::toggle_app(&state, "codex-server", AppType::Codex, true)
        .expect("toggle_app should succeed");

    let guard = state.config.read().expect("lock config");
    let entry = guard
        .mcp
        .servers
        .as_ref()
        .unwrap()
        .get("codex-server")
        .expect("codex server exists");
    assert!(
        entry.apps.codex,
        "server should have Codex app enabled after toggle"
    );
    drop(guard);

    let toml_path = cc_switch_lib::get_codex_config_path();
    assert!(
        toml_path.exists(),
        "enabling server should trigger sync to ~/.codex/config.toml"
    );
    let toml_text = fs::read_to_string(&toml_path).expect("read codex config");
    assert!(
        toml_text.contains("codex-server"),
        "codex config should include the enabled server definition"
    );
    assert!(
        toml_text.contains("[mcp_servers.codex-server.env]"),
        "codex config should include env table for enabled server"
    );
    assert!(
        toml_text.contains("API_KEY = \"secret\""),
        "codex config should include API_KEY env entry"
    );
    assert!(
        toml_text.contains("PROJECT_ROOT = \"\""),
        "codex config should preserve empty env values"
    );
}

#[test]
fn set_mcp_enabled_for_codex_writes_remote_headers_once_as_http_headers() {
    let _guard = lock_test_mutex();
    reset_test_fs();
    let home = ensure_test_home();

    let codex_dir = home.join(".codex");
    fs::create_dir_all(&codex_dir).expect("create codex dir");
    fs::write(
        codex_dir.join("auth.json"),
        r#"{"OPENAI_API_KEY":"test-key"}"#,
    )
    .expect("create auth.json");
    fs::write(codex_dir.join("config.toml"), "").expect("create empty config.toml");

    let mut config = MultiAppConfig::default();
    config.ensure_app(&AppType::Codex);
    config.mcp.servers = Some(HashMap::new());
    config.mcp.servers.as_mut().unwrap().insert(
        "remote-headers".into(),
        McpServer {
            id: "remote-headers".to_string(),
            name: "Remote Headers".to_string(),
            server: json!({
                "type": "http",
                "url": "https://example.com/mcp",
                "headers": {
                    "Authorization": "Bearer token"
                }
            }),
            apps: McpApps {
                claude: false,
                codex: false,
                gemini: false,
                opencode: false,
                hermes: false,
                agy: false,
            },
            description: None,
            homepage: None,
            docs: None,
            tags: Vec::new(),
        },
    );

    let state = state_from_config(config);

    McpService::toggle_app(&state, "remote-headers", AppType::Codex, true)
        .expect("toggle_app should succeed");

    let toml_path = cc_switch_lib::get_codex_config_path();
    let toml_text = fs::read_to_string(&toml_path).expect("read codex config");
    assert!(
        toml_text.contains("[mcp_servers.remote-headers.http_headers]"),
        "codex remote headers should be written as http_headers, got: {toml_text}"
    );
    assert!(
        toml_text.contains("Authorization = \"Bearer token\""),
        "codex remote headers should preserve Authorization value, got: {toml_text}"
    );
    assert!(
        !toml_text.contains("[mcp_servers.remote-headers.headers]"),
        "codex config should not also write legacy headers table, got: {toml_text}"
    );
}

#[test]
fn codex_single_server_sync_preserves_invalid_live_config() {
    let _guard = lock_test_mutex();
    reset_test_fs();
    let home = ensure_test_home();

    let codex_dir = home.join(".codex");
    fs::create_dir_all(&codex_dir).expect("create codex dir");
    let config_path = codex_dir.join("config.toml");
    let invalid = b"model = \"gpt-5\"\n[broken\n";
    fs::write(&config_path, invalid).expect("seed invalid Codex config");

    let error = cc_switch_lib::sync_single_server_to_codex(
        &MultiAppConfig::default(),
        "remote",
        &json!({
            "type": "http",
            "url": "https://example.com/mcp",
            "headers": {
                "Authorization": "Bearer token"
            }
        }),
    )
    .expect_err("invalid config must abort the write");

    assert!(
        matches!(&error, AppError::McpValidation(message) if message.contains("解析 config.toml 失败")),
        "unexpected error: {error:?}"
    );
    assert_eq!(
        fs::read(&config_path).expect("read Codex config after failed sync"),
        invalid,
        "failed parsing must leave the complete live config unchanged"
    );
}

#[test]
fn import_codex_legacy_headers_canonicalizes_to_headers() {
    let _guard = lock_test_mutex();
    reset_test_fs();
    let home = ensure_test_home();

    let codex_dir = home.join(".codex");
    fs::create_dir_all(&codex_dir).expect("create codex dir");
    fs::write(
        codex_dir.join("config.toml"),
        r#"
[mcp_servers.remote]
type = "http"
url = "https://example.com/mcp"

[mcp_servers.remote.headers]
Authorization = "Bearer legacy-token"
"#,
    )
    .expect("seed Codex config with legacy headers");

    let state = state_from_config(MultiAppConfig::default());
    McpService::import_from_codex(&state).expect("import Codex MCP");

    let guard = state.config.read().expect("lock config");
    let remote = guard
        .mcp
        .servers
        .as_ref()
        .and_then(|servers| servers.get("remote"))
        .expect("remote MCP imported");
    assert_eq!(
        remote.server["headers"]["Authorization"],
        "Bearer legacy-token"
    );
    assert!(
        remote.server.get("http_headers").is_none(),
        "unified config must keep only canonical headers"
    );
}

#[test]
fn upsert_server_skips_live_sync_when_gemini_uninitialized() {
    let _guard = lock_test_mutex();
    reset_test_fs();
    let home = ensure_test_home();

    assert!(
        !home.join(".gemini").exists(),
        "precondition: ~/.gemini should not exist"
    );

    let mut config = MultiAppConfig::default();
    config.mcp.servers = Some(HashMap::new());

    let state = state_from_config(config);

    let server = McpServer {
        id: "gemini-server".to_string(),
        name: "Gemini Server".to_string(),
        server: json!({
            "type": "http",
            "url": "http://localhost:1234"
        }),
        apps: McpApps {
            claude: false,
            codex: false,
            gemini: true,
            opencode: false,
            hermes: false,
            agy: false,
        },
        description: None,
        homepage: None,
        docs: None,
        tags: Vec::new(),
    };

    McpService::upsert_server(&state, server).expect("upsert server should succeed");

    assert!(
        !home.join(".gemini").exists(),
        "should_sync=auto: upsert should not create ~/.gemini when uninitialized"
    );
}

#[test]
fn upsert_server_disables_app_removes_from_gemini_live() {
    let _guard = lock_test_mutex();
    reset_test_fs();
    let home = ensure_test_home();
    let url = "http://localhost:1234";

    // 预先写入 Gemini live 配置，包含待删除的 MCP server
    let gemini_dir = home.join(".gemini");
    fs::create_dir_all(&gemini_dir).expect("create gemini dir");
    let settings_path = gemini_dir.join("settings.json");
    let settings = json!({
        "mcpServers": {
            "remove_me": {
                "httpUrl": url
            }
        }
    });
    fs::write(
        &settings_path,
        serde_json::to_string_pretty(&settings).expect("serialize gemini settings"),
    )
    .expect("seed ~/.gemini/settings.json");

    let seeded_text = fs::read_to_string(&settings_path).expect("read gemini settings after seed");
    let seeded_json: serde_json::Value =
        serde_json::from_str(&seeded_text).expect("parse gemini settings after seed");
    let seeded_present = seeded_json
        .get("mcpServers")
        .and_then(|v| v.as_object())
        .is_some_and(|mcp_servers| mcp_servers.contains_key("remove_me"));
    assert!(
        seeded_present,
        "seeded ~/.gemini/settings.json should include remove_me"
    );

    // 初始化统一结构：旧值 Gemini = true
    let mut config = MultiAppConfig::default();
    config.mcp.servers = Some(HashMap::new());
    config.mcp.servers.as_mut().unwrap().insert(
        "remove_me".into(),
        McpServer {
            id: "remove_me".to_string(),
            name: "Remove Me".to_string(),
            server: json!({
                "type": "http",
                "url": url
            }),
            apps: McpApps {
                claude: false,
                codex: false,
                gemini: true,
                opencode: false,
                hermes: false,
                agy: false,
            },
            description: None,
            homepage: None,
            docs: None,
            tags: Vec::new(),
        },
    );

    let state = state_from_config(config);

    // 模拟“取消勾选 Gemini”
    let server = McpServer {
        id: "remove_me".to_string(),
        name: "Remove Me".to_string(),
        server: json!({
            "type": "http",
            "url": url
        }),
        apps: McpApps {
            claude: false,
            codex: false,
            gemini: false,
            opencode: false,
            hermes: false,
            agy: false,
        },
        description: None,
        homepage: None,
        docs: None,
        tags: Vec::new(),
    };

    McpService::upsert_server(&state, server).expect("upsert server succeeds");

    // 断言：Gemini live 中应移除该 server
    let settings_text = fs::read_to_string(&settings_path).expect("read gemini settings");
    let settings_json: serde_json::Value =
        serde_json::from_str(&settings_text).expect("parse gemini settings");
    let remove_me_present = settings_json
        .get("mcpServers")
        .and_then(|v| v.as_object())
        .is_some_and(|mcp_servers| mcp_servers.contains_key("remove_me"));
    assert!(
        !remove_me_present,
        "upsert with Gemini disabled should remove it from ~/.gemini/settings.json, got: {settings_text}"
    );
}

#[test]
fn sync_all_enabled_removes_disabled_gemini_server_from_live_config() {
    let _guard = lock_test_mutex();
    reset_test_fs();
    let home = ensure_test_home();
    let url = "http://localhost:1234";

    let gemini_dir = home.join(".gemini");
    fs::create_dir_all(&gemini_dir).expect("create gemini dir");
    let settings_path = gemini_dir.join("settings.json");
    let settings = json!({
        "mcpServers": {
            "remove_me": {
                "httpUrl": url
            }
        }
    });
    fs::write(
        &settings_path,
        serde_json::to_string_pretty(&settings).expect("serialize gemini settings"),
    )
    .expect("seed ~/.gemini/settings.json");

    let mut config = MultiAppConfig::default();
    config.mcp.servers = Some(HashMap::new());
    config.mcp.servers.as_mut().unwrap().insert(
        "remove_me".into(),
        McpServer {
            id: "remove_me".to_string(),
            name: "Remove Me".to_string(),
            server: json!({
                "type": "http",
                "url": url
            }),
            apps: McpApps {
                claude: false,
                codex: false,
                gemini: false,
                opencode: false,
                hermes: false,
                agy: false,
            },
            description: None,
            homepage: None,
            docs: None,
            tags: Vec::new(),
        },
    );

    let state = state_from_config(config);
    state.save().expect("persist config to db");

    McpService::sync_all_enabled(&state).expect("sync_all_enabled succeeds");

    let settings_text = fs::read_to_string(&settings_path).expect("read gemini settings");
    let settings_json: serde_json::Value =
        serde_json::from_str(&settings_text).expect("parse gemini settings");
    let remove_me_present = settings_json
        .get("mcpServers")
        .and_then(|v| v.as_object())
        .is_some_and(|mcp_servers| mcp_servers.contains_key("remove_me"));
    assert!(
        !remove_me_present,
        "sync_all_enabled should remove disabled Gemini binding from live config, got: {settings_text}"
    );
}

#[test]
fn sync_all_enabled_continues_after_another_app_fails() {
    let _guard = lock_test_mutex();
    reset_test_fs();
    let home = ensure_test_home();

    fs::create_dir_all(home.join(".claude")).expect("create Claude dir");
    fs::write(get_claude_mcp_path(), "{\"mcpServers\":").expect("seed invalid Claude MCP config");

    let gemini_dir = home.join(".gemini");
    fs::create_dir_all(&gemini_dir).expect("create Gemini dir");
    let gemini_path = gemini_dir.join("settings.json");
    fs::write(
        &gemini_path,
        json!({
            "mcpServers": {
                "remove_me": {
                    "httpUrl": "http://localhost:1234"
                }
            }
        })
        .to_string(),
    )
    .expect("seed Gemini settings");

    let mut config = MultiAppConfig::default();
    config.mcp.servers = Some(HashMap::from([(
        "remove_me".to_string(),
        McpServer {
            id: "remove_me".to_string(),
            name: "Remove Me".to_string(),
            server: json!({
                "type": "http",
                "url": "http://localhost:1234"
            }),
            apps: McpApps::default(),
            description: None,
            homepage: None,
            docs: None,
            tags: Vec::new(),
        },
    )]));
    let state = state_from_config(config);

    let error = McpService::sync_all_enabled(&state)
        .expect_err("the invalid Claude file should be reported");
    assert!(
        error.to_string().contains("claude"),
        "aggregate error should identify the failed app: {error}"
    );

    let gemini: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(&gemini_path).expect("read Gemini settings after sync"),
    )
    .expect("parse Gemini settings after sync");
    assert!(
        gemini
            .get("mcpServers")
            .and_then(serde_json::Value::as_object)
            .is_none_or(|servers| !servers.contains_key("remove_me")),
        "Gemini projection must still run after Claude fails: {gemini}"
    );
}

#[test]
fn set_apps_replaces_matrix_and_syncs_opencode_live_config() {
    let _guard = lock_test_mutex();
    reset_test_fs();
    let home = ensure_test_home();

    let opencode_dir = home.join(".config").join("opencode");
    fs::create_dir_all(&opencode_dir).expect("create opencode dir");
    let opencode_path = opencode_dir.join("opencode.json");
    fs::write(&opencode_path, json!({ "mcp": {} }).to_string()).expect("seed opencode config");

    let mut config = MultiAppConfig::default();
    config.mcp.servers = Some(HashMap::new());
    config.mcp.servers.as_mut().unwrap().insert(
        "matrix-server".into(),
        McpServer {
            id: "matrix-server".to_string(),
            name: "Matrix Server".to_string(),
            server: json!({
                "type": "http",
                "url": "https://example.com/mcp"
            }),
            apps: McpApps::default(),
            description: None,
            homepage: None,
            docs: None,
            tags: Vec::new(),
        },
    );

    let state = state_from_config(config);

    let apps = McpApps {
        opencode: true,
        ..Default::default()
    };
    assert!(
        McpService::set_apps(&state, "matrix-server", apps).expect("set apps succeeds"),
        "existing server should be updated"
    );

    {
        let guard = state.config.read().expect("lock config");
        let server = guard
            .mcp
            .servers
            .as_ref()
            .expect("unified servers")
            .get("matrix-server")
            .expect("matrix server exists");
        assert!(
            server.apps.opencode,
            "OpenCode matrix bit should be enabled"
        );
        assert!(
            !server.apps.claude && !server.apps.codex && !server.apps.gemini && !server.apps.hermes,
            "set_apps should replace the full supported-app matrix"
        );
    }

    let opencode_text = fs::read_to_string(&opencode_path).expect("read opencode config");
    let opencode_json: serde_json::Value =
        serde_json::from_str(&opencode_text).expect("parse opencode config");
    assert!(
        opencode_json
            .get("mcp")
            .and_then(|mcp| mcp.as_object())
            .is_some_and(|mcp| mcp.contains_key("matrix-server")),
        "enabling OpenCode should write the live MCP config, got: {opencode_text}"
    );

    assert!(
        McpService::set_apps(&state, "matrix-server", McpApps::default())
            .expect("clear apps succeeds"),
        "existing server should be updated"
    );

    let opencode_text = fs::read_to_string(&opencode_path).expect("read opencode config");
    let opencode_json: serde_json::Value =
        serde_json::from_str(&opencode_text).expect("parse opencode config");
    assert!(
        opencode_json
            .get("mcp")
            .and_then(|mcp| mcp.as_object())
            .is_none_or(|mcp| !mcp.contains_key("matrix-server")),
        "disabling OpenCode should remove the live MCP config, got: {opencode_text}"
    );
}

#[test]
fn agy_sse_validation_rejects_before_mutating_state_or_db() {
    let _guard = lock_test_mutex();
    reset_test_fs();
    let _home = ensure_test_home();

    let mut config = MultiAppConfig::default();
    config.mcp.servers = Some(Default::default());
    let state = state_from_config(config);

    let sse_server = McpServer {
        id: "sse-for-agy".to_string(),
        name: "SSE For Agy".to_string(),
        server: json!({
            "type": "sse",
            "url": "http://127.0.0.1:4321/sse"
        }),
        apps: McpApps {
            agy: true,
            ..Default::default()
        },
        description: None,
        homepage: None,
        docs: None,
        tags: Vec::new(),
    };
    assert!(
        McpService::upsert_server(&state, sse_server.clone()).is_err(),
        "upsert_server must reject SSE enabled for agy"
    );
    assert!(
        McpService::get_all_servers(&state)
            .unwrap()
            .get("sse-for-agy")
            .is_none(),
        "failed upsert must not leave server in config state"
    );
    assert!(
        state
            .db
            .get_all_mcp_servers()
            .unwrap()
            .get("sse-for-agy")
            .is_none(),
        "failed upsert must not persist server to SQLite"
    );

    let mut claude_only_sse = sse_server;
    claude_only_sse.apps.agy = false;
    claude_only_sse.apps.claude = true;
    McpService::upsert_server(&state, claude_only_sse).expect("claude allows sse");

    assert!(
        McpService::toggle_app(&state, "sse-for-agy", AppType::Agy, true).is_err(),
        "toggle_app must reject enabling agy on SSE server"
    );
    assert!(
        !state
            .db
            .get_all_mcp_servers()
            .unwrap()
            .get("sse-for-agy")
            .unwrap()
            .apps
            .agy,
        "failed toggle_app must not enable agy in SQLite"
    );

    let next_apps = McpApps {
        agy: true,
        claude: true,
        ..Default::default()
    };
    assert!(
        McpService::set_apps(&state, "sse-for-agy", next_apps).is_err(),
        "set_apps must reject enabling agy on SSE server"
    );
    let stored = state
        .db
        .get_all_mcp_servers()
        .unwrap()
        .get("sse-for-agy")
        .unwrap()
        .clone();
    assert!(
        !stored.apps.agy,
        "failed set_apps must not enable agy in SQLite"
    );
}
