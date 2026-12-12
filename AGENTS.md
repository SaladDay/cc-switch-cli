# AGENTS.md

- The Rust crate lives in `src-tauri/`. Run Cargo commands from `src-tauri/`.
- Isolate tests and CLI runs in a temporary sandbox (`HOME`, `CC_SWITCH_CONFIG_DIR`, `CLAUDE_CONFIG_DIR`, `CODEX_HOME`, `XDG_*`, `CC_SWITCH_ENFORCE_TEST_SANDBOX=1`). Never mutate real host config directories.
