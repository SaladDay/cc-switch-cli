---
name: cc-switch
description: Use the cc-switch CLI/TUI to manage providers, MCP, prompts, skills, proxy routes, sync, sessions, and environment checks for Claude Code, Codex, Gemini, OpenCode, Hermes, OpenClaw, and Pi. Use when the user asks to switch providers, configure AI coding CLIs, fix env conflicts, or mentions cc-switch / CC-Switch.
---

# CC-Switch CLI

`cc-switch` is a Rust CLI and interactive TUI that manages provider configs and related state for Claude Code, Codex, Gemini, OpenCode, Hermes, OpenClaw, and Pi. It is a CLI fork of CC-Switch; WebDAV sync stays compatible with upstream desktop.

Prefer the installed binary's own help over memorized flags:

```bash
cc-switch --help
cc-switch <command> --help
```

If `cc-switch` is missing, install from the project README (quick install script, Homebrew `cc-switch-cli`, or `cargo build --release` in `src-tauri/`). Do not invent alternate package names.

## When to use it

- Switch or add API providers for a supported coding CLI
- Launch Claude/Codex with a provider for one terminal without changing the global current provider (`cc-switch start …`)
- Manage MCP servers, prompts, or skills across apps
- Inspect/enable the local proxy, failover queues, backups, WebDAV/S3 sync
- Diagnose env var conflicts that override live config (`cc-switch env check`)

## Apps

Global `--app` selects the target. Default is `claude`.

Supported labels: `claude`, `codex`, `gemini`, `opencode`, `hermes`, `openclaw`, `pi`.

Claude / Codex / Gemini primarily switch a current provider. OpenCode / Hermes / OpenClaw / Pi use additive live-config membership.

## Quick orientation

```bash
cc-switch                         # interactive TUI
cc-switch provider list
cc-switch provider current
cc-switch use <id>                # shortcut for provider switch
cc-switch --app codex provider list
cc-switch env tools               # are the target CLIs installed?
cc-switch env check               # env conflicts for --app (default claude)
cc-switch config path
cc-switch update                  # self-update from GitHub releases
```

State lives under `~/.cc-switch/` by default (`cc-switch.db`, `settings.json`, `skills/`, `backups/`), or under `$CC_SWITCH_CONFIG_DIR` when set. Live app files (for example `~/.claude/settings.json`, `~/.codex/config.toml`) are separate and sync only for initialized apps.

## How to proceed

1. Confirm `cc-switch` is on PATH (`cc-switch --version` or `cc-switch env tools`).
2. For the user's goal, pick the matching skill or command group:
   - providers / accounts / one-off launches → `cc-switch-providers`
   - local proxy / daemon / failover → `cc-switch-proxy`
   - otherwise use this skill plus README Features and `cc-switch <cmd> --help`
3. Never write host configs under real `$HOME` app dirs from tests or scripts without an isolated sandbox (`CC_SWITCH_CONFIG_DIR`, `HOME`, `CLAUDE_CONFIG_DIR`, `CODEX_HOME`, etc.).
4. When unsure about a flag, run the binary's `--help` rather than guessing from memory.

## Other common surfaces

```bash
cc-switch mcp list
cc-switch mcp sync
cc-switch prompts list
cc-switch skills list
cc-switch skills market <query>
cc-switch sessions list --all
cc-switch sessions sync-usage --all
cc-switch config backup
cc-switch config webdav show
cc-switch config s3 show
cc-switch completions install --activate
```

Platform notes that matter in practice:

- Daemon-managed proxy enable/disable is Unix-only; on Windows use `cc-switch proxy serve --takeover <app>` for foreground relay.
- `cc-switch start codex … --shared-sessions` is Unix-only.
- Safe live sync skips writing live files until the target app has been initialized at least once.
