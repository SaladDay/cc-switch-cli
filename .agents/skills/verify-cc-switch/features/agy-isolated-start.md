# Antigravity Isolated Start & Dry-Run Launch

## Sub-features

- **Isolated provider launch**: `cc-switch start agy <selector>` launches `agy --gemini_dir=<temp_dir> ...` with a temporary projected `config/config.json` without mutating global `current` provider in SQLite or rewriting shared `~/.gemini/config/config.json`.
- **Official selector check**: Passing an Official Antigravity provider launches with `--gemini_dir=<temp_dir>` without injecting third-party gateway keys.
- **Gateway projection**: Selecting a Gateway provider writes the gateway credentials/URL into `<temp_dir>/config/config.json` cleanly for the child process only.

## How to get to it (user POV)

- **CLI**: `cc-switch start agy <id-or-name> --dry-run` or `cc-switch start antigravity <id-or-name> -- <native-args>`.

## Driving it with verify_cc_switch.py

1. Place an executable stub `agy` in the sandbox `PATH` that prints its `--gemini_dir=<dir>` argument and reads `<dir>/config/config.json`.
2. Record pre-launch `provider current` (`--app agy`) and `~/.gemini/config/config.json` bytes.
3. Run `cc-switch start agy <gateway-id> --dry-run` and `start antigravity <gateway-id> --dry-run`; assert exit status `0` and output includes `Provider ID:` + `--gemini_dir preview:`.
4. Run `cc-switch start agy <gateway-id> -- --version` against the stub and assert `<dir>/config/config.json` received the gateway `apiKey` while global `~/.gemini/config/config.json` remained byte-identical.

## Gotchas

- Passing native CLI arguments to the underlying binary requires `--` before native flags (for example `-- --model gemini-3.8-flash`).
- Always place a stub `agy` executable in the sandbox `PATH` when testing in headless CI environments where the desktop/CLI `agy` binary itself is absent, since `start agy --dry-run` resolves `agy` on `PATH`.
