---
name: verify-cc-switch
description: Verify cc-switch Antigravity (agy) features end-to-end against a compiled cc-switch binary in an isolated sandbox using real CLI calls, PTY-driven TUI checks, and a local HTTP upstream mock. Trigger on "verify cc-switch", "test agy end-to-end", "smoke test cc-switch", or before merging Antigravity changes.
---

# verify-cc-switch

Repo-local end-to-end verification harness for `cc-switch`, centered on Antigravity (`agy` / `antigravity`). Every run isolates `HOME`, `CC_SWITCH_CONFIG_DIR`, `CLAUDE_CONFIG_DIR`, `CODEX_HOME`, `XDG_*`, and `TMPDIR` inside a temporary sandbox with `CC_SWITCH_ENFORCE_TEST_SANDBOX=1` so the user's real configuration and SQLite database are never modified.

Feature guides live in [features/README.md](features/README.md):
- [features/agy-providers.md](features/agy-providers.md)
- [features/agy-mcp-skills-prompts.md](features/agy-mcp-skills-prompts.md)
- [features/agy-proxy-failover.md](features/agy-proxy-failover.md)
- [features/agy-sessions-usage.md](features/agy-sessions-usage.md)
- [features/agy-isolated-start.md](features/agy-isolated-start.md)

## Launch

Always verify against a freshly compiled binary (never old artifacts):

```bash
cargo build --manifest-path src-tauri/Cargo.toml --release
```

Run the suite against the compiled binary:

```bash
python3 .agents/skills/verify-cc-switch/scripts/verify_cc_switch.py e2e-agy \
  --binary src-tauri/target/release/cc-switch \
  --evidence-dir /tmp/verify-cc-switch-proof
```

If `--binary` is omitted, the script auto-discovers `src-tauri/target/release/cc-switch` or `src-tauri/target/debug/cc-switch` from `--repo-root` (default `.`).

## Doctor

Run `doctor` before testing to verify Python version (`>= 3.10`), PTY support (`pty`/`termios`), `sqlite3` module, `cc-switch --version`, isolated sandbox creation, and absence of stale processes:

```bash
python3 .agents/skills/verify-cc-switch/scripts/verify_cc_switch.py doctor \
  --binary src-tauri/target/release/cc-switch
```

## Drive

`scripts/verify_cc_switch.py` drives the real `cc-switch` binary across 3 layers inside a single self-contained sandbox per run:

1. **CLI subcommands (`subprocess.run`)**: configures `provider`, `mcp`, `prompts`, `skills`, `proxy`, `failover`, `sessions`, `settings`, `deeplink`, and `start agy ... --dry-run`.
2. **Local HTTP mock upstream (`http.server.ThreadingHTTPServer`)**: serves OpenAI `/v1/chat/completions` and Gemini `/v1beta/models/...` endpoints, captures outbound method, path, headers (`Authorization`, `x-goog-api-key`, custom headers), and JSON body, and serves simulated HTTP 500 responses for negative tests.
3. **Interactive PTY TUI (`pty.openpty()` + ANSI screen matcher)**: launches `cc-switch --app agy`, verifies initial UI render, toggles visible app/menu navigation, opens Settings -> `Antigravity Config Directory` (`AgyConfigDir`) and verifies `Common Snippet` is absent from Agy Config menu, then exits cleanly with `q` / `Ctrl-C`.

Look up exact subcommand flows and edge-case assertions in the relevant `features/<feature>.md` before extending or debugging a scenario.

## Evidence

`e2e-agy` persists machine- and human-readable proof inside `--evidence-dir`:

- `summary.json`: structured pass/fail per feature check, binary path, sandbox path, timings, and captured HTTP/CLI/SQLite assertions.
- `proxy_serve.log`: stdout/stderr from the live `cc-switch proxy serve` process.
- `upstream_requests.json`: recorded upstream HTTP requests received by the local mock server.
- `tui_pty_transcript.txt`: stripped/ANSI-normalized PTY TUI screen capture.
- `config_snapshot.json` and `db_snapshot.json`: final sandbox `config.json` (showing preserved user settings), `mcp_config.json`, `AGENTS.md`, and SQLite row counts/dedup verification.

After every verification run, run `cleanup` — `cleanup` stops tracked child processes and ephemeral runtime files WITHOUT deleting `--evidence-dir`, then confirm the evidence files remain on disk.

## Cleanup

Stop any lingering background `cc-switch` processes started by the harness and clean transient sandbox runtime directories (leaving `--evidence-dir` untouched):

```bash
python3 .agents/skills/verify-cc-switch/scripts/verify_cc_switch.py cleanup \
  --state-file /tmp/verify-cc-switch-state.json
```

By default `--state-file` defaults to `/tmp/verify-cc-switch-state.json` (or `TMPDIR/verify-cc-switch-state.json`).

## Helpers

- `scripts/verify_cc_switch.py doctor`: preflight check of host capabilities, binary, and sandbox.
- `scripts/verify_cc_switch.py e2e-agy`: full Antigravity E2E verification suite (CLI + HTTP proxy + PTY TUI + SQLite assertions).
- `scripts/verify_cc_switch.py cleanup`: terminates tracked PIDs and cleans ephemeral sandbox dirs while preserving evidence artifacts.
