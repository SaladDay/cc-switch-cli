mod support;

use std::fs;
use std::path::{Path, PathBuf};

use cc_switch_lib::live::floor::gemini_floor_env;
use cc_switch_lib::live::patch::LivePatch;
use cc_switch_lib::live::project::claude::{
    project_onto, proxy_projection, ClaudeProjection, ProxyAuth,
};
use cc_switch_lib::live::project::codex::{CodexProjection, Route, RowInput};
use cc_switch_lib::live::project::gemini::GeminiProjection;
use cc_switch_lib::{AppState, Database};
use serde_json::json;

fn crate_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn repo_root() -> PathBuf {
    crate_root()
        .parent()
        .expect("src-tauri parent is repo root")
        .to_path_buf()
}

#[test]
fn claude_md_is_canonical_agents_pointer() {
    let root = repo_root();
    let claude = fs::read_to_string(root.join("CLAUDE.md")).expect("read CLAUDE.md");
    assert_eq!(
        claude, "@AGENTS.md\n",
        "CLAUDE.md must remain a canonical pointer to AGENTS.md"
    );

    let agents_bytes = fs::metadata(root.join("AGENTS.md"))
        .expect("stat AGENTS.md")
        .len();
    assert!(
        agents_bytes <= 1024,
        "AGENTS.md grew to {agents_bytes} bytes; keep root prose <= 1024 bytes and enforce rules in code/tests"
    );

    assert!(
        !root.join("docs/maintenance").exists(),
        "docs/maintenance/ was pruned in favor of executable invariants"
    );
    assert!(!root.join("docs/tui-blocking-performance-risks.md").exists());
    assert!(!root.join("docs/tui-usability-roadmap.md").exists());
    assert!(!crate_root().join("src/presets/README.md").exists());
}

#[test]
fn integration_tests_isolate_home_before_touching_state() {
    let tests_dir = crate_root().join("tests");
    let entries = fs::read_dir(&tests_dir).expect("read tests directory");
    let state_apis = ["AppState::try_new", "Database::init", "ProviderService::"];
    let isolation_markers = [
        "ensure_test_home",
        "reset_test_fs",
        "TempDir",
        "tempdir",
        "CC_SWITCH_CONFIG_DIR",
    ];

    for entry in entries {
        let path = entry.expect("dir entry").path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("rs") {
            continue;
        }
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        if matches!(name, "support.rs" | "repo_invariants.rs") {
            continue;
        }
        let source = fs::read_to_string(&path).expect("read integration test source");
        if state_apis.iter().any(|api| source.contains(api)) {
            assert!(
                isolation_markers
                    .iter()
                    .any(|marker| source.contains(marker)),
                "integration test {name} touches persistent state APIs without isolating HOME/config dirs"
            );
        }
    }
}

#[test]
fn tui_overlays_use_overlay_frame_and_theme_colors() {
    let overlay_dir = crate_root().join("src/cli/tui/ui/overlay");
    let entries = fs::read_dir(&overlay_dir).expect("read overlay directory");

    for entry in entries {
        let path = entry.expect("dir entry").path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("rs") {
            continue;
        }
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        let source = fs::read_to_string(&path).expect("read overlay source");
        let prod_section = source.split("#[cfg(test)]").next().unwrap_or(&source);

        if name != "frame.rs" {
            assert!(
                !prod_section.contains("render_widget(Clear"),
                "overlay module {name} must use frame.rs helpers instead of hand-rolling Clear chrome"
            );
        }
        assert!(
            !prod_section.contains("Color::"),
            "overlay module {name} must use theme::Theme fields rather than hardcoded Color:: literals"
        );
    }
}

#[test]
fn readonly_snapshot_fails_on_missing_db_and_leaves_existing_db_unmodified() {
    let _guard = support::lock_test_mutex();
    support::reset_test_fs();
    let home = support::ensure_test_home();
    let cc_dir = home.join(".cc-switch");
    let db_path = cc_dir.join("cc-switch.db");

    assert!(
        AppState::try_open_snapshot().is_err(),
        "read-only snapshot must fail rather than create a missing database"
    );
    assert!(
        !db_path.exists(),
        "read-only snapshot must not create cc-switch.db on miss"
    );

    drop(Database::init().expect("initialize sandbox database"));
    let db_before = fs::read(&db_path).expect("read db before snapshot");
    let snapshot = AppState::try_open_snapshot().expect("open read-only snapshot");
    drop(snapshot);
    let db_after = fs::read(&db_path).expect("read db after snapshot");
    assert_eq!(
        db_before, db_after,
        "AppState::try_open_snapshot must not mutate database bytes"
    );
}

#[test]
fn gemini_floor_excludes_legacy_gemini_base_url() {
    assert!(!gemini_floor_env("GEMINI_BASE_URL"));
    assert!(gemini_floor_env("GOOGLE_GEMINI_BASE_URL"));

    let target = GeminiProjection::of(
        &json!({
            "env": {
                "GOOGLE_GEMINI_BASE_URL": "https://provider.example",
                "GEMINI_API_KEY": "sk-new"
            }
        }),
        false,
    );
    let pre = "GEMINI_BASE_URL=https://user-owned.example\nGOOGLE_GEMINI_BASE_URL=https://old.example\nGEMINI_API_KEY=sk-old\n";
    let patched = String::from_utf8(
        target
            .env_patch()
            .apply(Path::new(".env"), Some(pre.as_bytes()))
            .expect("apply gemini env patch"),
    )
    .expect("utf-8 dotenv");

    assert!(
        patched.contains("GEMINI_BASE_URL=https://user-owned.example"),
        "GEMINI_BASE_URL is user-owned and must survive Gemini switches: {patched}"
    );
    assert!(patched.contains("GOOGLE_GEMINI_BASE_URL=https://provider.example"));
    assert!(!patched.contains("https://old.example"));
}

#[test]
fn claude_proxy_projection_preserves_third_party_api_keys() {
    let route = ClaudeProjection::of(&json!({
        "env": {
            "ANTHROPIC_BASE_URL": "https://upstream.example",
            "ANTHROPIC_AUTH_TOKEN": "sk-upstream",
            "ANTHROPIC_MODEL": "claude-sonnet-4-6"
        }
    }));
    let contract = proxy_projection(&route, "http://127.0.0.1:15721", ProxyAuth::AuthToken, None);
    let live = json!({
        "env": {
            "OPENROUTER_API_KEY": "sk-or-user-owned",
            "OPENAI_API_KEY": "sk-oa-user-owned",
            "ANTHROPIC_AUTH_TOKEN": "sk-old"
        }
    });
    let updated = project_onto(Path::new("settings.json"), &live, None, &contract)
        .expect("project Claude proxy contract");

    assert_eq!(updated["env"]["OPENROUTER_API_KEY"], "sk-or-user-owned");
    assert_eq!(updated["env"]["OPENAI_API_KEY"], "sk-oa-user-owned");
    assert_eq!(
        updated["env"]["ANTHROPIC_BASE_URL"],
        "http://127.0.0.1:15721"
    );
    assert_eq!(updated["env"]["ANTHROPIC_AUTH_TOKEN"], "PROXY_MANAGED");
}

#[test]
fn codex_third_party_key_projects_to_experimental_bearer_token() {
    let settings = json!({
        "auth": { "OPENAI_API_KEY": "sk-codex-third-party" },
        "config": "base_url = \"https://third.example/v1\"\nwire_api = \"responses\"\n"
    });
    let projection = CodexProjection::of(&RowInput {
        settings: &settings,
        official: false,
        proxy_injected_oauth: false,
    })
    .expect("project third-party codex row");

    match projection.route {
        Route::Custom { table, .. } => {
            assert_eq!(
                table
                    .get("experimental_bearer_token")
                    .and_then(|item| item.as_str()),
                Some("sk-codex-third-party")
            );
        }
        other => panic!("expected Route::Custom for third-party provider, got {other:?}"),
    }
}

#[test]
fn verify_cc_switch_project_skill_matches_contract() {
    let skill_root = repo_root().join(".agents/skills/verify-cc-switch");
    let skill_md = fs::read_to_string(skill_root.join("SKILL.md")).expect("read SKILL.md");
    assert!(skill_md.starts_with("---\nname: verify-cc-switch\n"));
    for heading in [
        "## Launch",
        "## Doctor",
        "## Drive",
        "## Evidence",
        "## Cleanup",
        "## Helpers",
    ] {
        assert!(
            skill_md.contains(heading),
            "SKILL.md missing required heading: {heading}"
        );
    }

    let features_dir = skill_root.join("features");
    assert!(features_dir.join("README.md").is_file());
    for file_name in [
        "agy-providers.md",
        "agy-mcp-skills-prompts.md",
        "agy-proxy-failover.md",
        "agy-sessions-usage.md",
        "agy-isolated-start.md",
    ] {
        let body = fs::read_to_string(features_dir.join(file_name))
            .unwrap_or_else(|e| panic!("read {file_name}: {e}"));
        for heading in [
            "## Sub-features",
            "## How to get to it (user POV)",
            "## Driving it with verify_cc_switch.py",
            "## Gotchas",
        ] {
            assert!(
                body.contains(heading),
                "{file_name} missing required heading: {heading}"
            );
        }
    }

    let runner = fs::read_to_string(skill_root.join("scripts/verify_cc_switch.py"))
        .expect("read verify_cc_switch.py");
    for subcommand in ["\"doctor\"", "\"cleanup\"", "\"e2e-agy\""] {
        assert!(
            runner.contains(subcommand),
            "verify_cc_switch.py missing subcommand {subcommand}"
        );
    }
}
