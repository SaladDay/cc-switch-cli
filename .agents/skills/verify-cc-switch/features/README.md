# cc-switch Antigravity Feature Map

Index of verifiable Antigravity (`agy` / `antigravity`) surfaces covered by `verify-cc-switch`. Each feature file documents concrete sub-features, user entry points, exact automated driving paths in `scripts/verify_cc_switch.py`, and known pitfalls.

| Feature | File | Primary Surfaces | Key E2E Assertions |
| --- | --- | --- | --- |
| Providers, Templates, Switching & Configs | [agy-providers.md](agy-providers.md) | `provider`, `deeplink`, `settings`, `config`, TUI | Official `{}` vs Gateway validation, `88api` template, `X-Goog-Api-Key`, `CommonSnippet` rejection/hidden, `userSettings` preserved, `AgyConfigDir` |
| MCP, Prompts & Skills | [agy-mcp-skills-prompts.md](agy-mcp-skills-prompts.md) | `mcp`, `prompts`, `skills`, TUI MCP form | SSE rejected pre-mutation, stdio/http sync to `mcp_config.json`, `AGENTS.md` prompt activation, skill symlink/copy |
| Proxy, Failover & Method Forwarding | [agy-proxy-failover.md](agy-proxy-failover.md) | `proxy`, `failover`, HTTP `:15721/agy` | Takeover live rewrite (`wireProtocol`, `models`), Official hot-switch block, local `/v1beta/models` + stats, `DELETE` forwarding, 5xx non-dedup ID, restore |
| Sessions, Transcripts & Usage Dedup | [agy-sessions-usage.md](agy-sessions-usage.md) | `sessions`, SQLite `proxy_request_logs` | Step deduplication & incomplete filtering, WAL fingerprint invalidation, cross-source dedup (`proxy` vs `agy_session`), `@effort-max` pricing |
| Isolated Start & Dry-Run Launch | [agy-isolated-start.md](agy-isolated-start.md) | `start agy` | Non-mutating launcher, Official rejection, Gateway env injection (`GEMINI_API_KEY`, `GOOGLE_GEMINI_BASE_URL`), clean exit |
