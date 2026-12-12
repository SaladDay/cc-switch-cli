# Antigravity MCP, Prompts & Skills

## Sub-features

- **MCP SSE pre-validation**: Antigravity supports `stdio` and streamable `http`, not `sse`. Validation runs before mutating SQLite or `config.json` state in upsert, `mcp enable --apps agy`, and `mcp set-apps --apps agy`.
- **Live MCP sync**: Enabling a valid `stdio` or `http` MCP server for `agy` writes `~/.gemini/config/mcp_config.json` with `disabled: false` while preserving extra root fields and server metadata (`timeout`).
- **TUI MCP form**: Includes `App: Antigravity` (`AppAgy`) checkbox and `"agy"` in JSON preview.
- **Prompts & Skills**: `--app agy prompts create/activate` writes `~/.gemini/config/AGENTS.md`; `--app agy skills install` syncs into `~/.gemini/config/skills/`.

## How to get to it (user POV)

- **CLI**: `cc-switch mcp enable <id> --apps agy`, `cc-switch mcp set-apps <id> --apps agy`, `cc-switch mcp sync`, `cc-switch --app agy prompts create/activate`, `cc-switch --app agy skills list/install`.
- **TUI**: Open MCP tab (`2`), press `a` to open Add MCP form, arrow down past `App: Hermes` to `App: Antigravity` and toggle with `Enter`.

## Driving it with verify_cc_switch.py

1. Seed an `sse` MCP entry and a `stdio` MCP entry in SQLite / `config` (or import via `cc-switch deeplink <url>` / live `mcp_config.json`).
2. Run `cc-switch mcp enable <sse-id> --apps agy` and `cc-switch mcp set-apps <sse-id> --apps claude,agy`; assert both fail AND SQLite `enabled_agy` stays `0` with `~/.gemini/config/mcp_config.json` unmodified.
3. Enable the `stdio` server for `agy` and verify `~/.gemini/config/mcp_config.json` gains `"<id>": { ..., "disabled": false }` while existing root keys remain intact.
4. Create and activate an Agy prompt via `prompts create` (piped or imported) / SQLite + `prompts activate`, verifying `~/.gemini/config/AGENTS.md` reflects the activated prompt content.
5. Open PTY TUI -> MCP tab -> Add form (`a`) and assert `Antigravity` toggle appears in the fields list and `"agy"` in JSON preview.

## Gotchas

- Legacy `mcp_config.json` entries often use `serverUrl`; importing normalizes to `type = "http"` + `url`, and re-syncing removes `serverUrl`/`enabled`/`type` per Antigravity's native schema.
- `mcp enable/disable/set-apps` accepts `--apps claude,agy`; make sure no partial SQLite row commits when `agy` rejects `sse`.
