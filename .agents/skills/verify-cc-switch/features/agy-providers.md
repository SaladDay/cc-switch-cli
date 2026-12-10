# Antigravity Providers, Templates & Live Config

## Sub-features

- **Official vs Gateway classification**: Empty `settingsConfig` (`{}`) classifies `category = "official"`, whereas Gateway mode carries `env` (`GEMINI_API_KEY`, `GOOGLE_GEMINI_BASE_URL`) and `gateway` (`wireProtocol`, `defaultModel`, `models`, `customHeaders`, `caCertPath`, `modelOptions`).
- **Non-interactive `provider add`**: `--app agy` creates Official when no gateway flags are passed, rejects gateway flags (`--base-url`, `--model`, `--api-format`, sponsor templates) without `--api-key`, preserves `88api` preset models, and ensures `gateway.models` includes `--model`.
- **Direct live config projection**: Switching writes `~/.gemini/config/config.json` without clobbering unrelated user keys such as `userSettings`; switching back to Official clears only `gateway` keys.
- **Common Config Snippet guard**: `config common set` rejects `--app agy`, and the TUI Config menu omits `Common Snippet` for `agy`.
- **Deeplink import & Settings**: `ccswitch://v1/import?...&app=agy&config=...` parses inline gateway/env JSON with fallback homepage `https://antigravity.google`; `settings show --json` exposes `agyConfigDir`, editable in TUI under Settings -> Applications -> `Antigravity Config Directory`.

## How to get to it (user POV)

- **CLI**: `cc-switch --app agy provider add|list|current|switch`, `cc-switch deeplink <url>`, `cc-switch --app agy config common set`, `cc-switch settings show --json`.
- **TUI**: Start `cc-switch --app agy`, open Providers tab (`1`), press `a` for Provider Add form, press `c` or open Config tab to inspect menu items, open Settings (`5` / `,`) -> `Antigravity Config Directory`.

## Driving it with verify_cc_switch.py

1. Seed `~/.gemini/config/config.json` with a user key (`"userSettings": {"font": 14}`) in the sandbox.
2. Run `cc-switch --app agy provider add --name ... --base-url ...` without `--api-key` and assert non-zero exit with `--api-key` error.
3. Add Official provider (empty args), Gateway OpenAI provider (`--api-key`, `--base-url`, `--api-format openai`, `--model gpt-5`), and `--template 88api --api-key ...`; assert `provider current` / SQLite `category` and `gateway.models`.
4. Switch between Gateway and Official; assert `userSettings` survives intact in `config.json` after clearing `gateway`.
5. Run `cc-switch deeplink <url>` with base64 inline Agy JSON config; assert homepage defaults to `https://dl.example` (inferred from endpoint) or `https://antigravity.google` fallback when host inference is absent.
6. Run `cc-switch --app agy config common set --snippet "{}"` and assert rejection; inspect `settings show --json` for `"agyConfigDir"`; launch PTY TUI under `--app agy` and confirm `Common Snippet` is absent while Settings lists `Antigravity Config Directory`.

## Gotchas

- `config.json` may legitimately contain user keys even when no custom gateway is active; never assert `config.json` equals `{}` after switching to Official — assert `gateway` is absent while `userSettings` remains.
- On macOS, `TMPDIR` defaults to `/var/folders/...` through `/var -> /private/var`; always keep sandboxes on canonical paths or `/tmp` (non-symlinked) to satisfy `SQLITE_OPEN_NOFOLLOW`.
