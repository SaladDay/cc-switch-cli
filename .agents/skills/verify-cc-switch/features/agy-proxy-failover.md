# Antigravity Proxy, Failover & Method Forwarding

## Sub-features

- **Takeover activation & header auth**: Supports either `env.GEMINI_API_KEY` (`gateway.apiKey`) OR case-insensitive `gateway.customHeaders["x-goog-api-key"]`, preserves `wireProtocol`, `customHeaders`, `models`, and user keys across takeover and restore.
- **Official safety & hot-switch guard**: Switching onto Official while proxy takeover is active fails before mutating DB `current` or deleting `proxy_live_backup`; when current is Official and auto-failover is enabled, takeover substitutes the first eligible failover-queue provider.
- **Local models endpoint & stats**: `GET /agy/v1beta/models` responds locally without hitting upstream AND increments proxy success/total request counters.
- **Effort rewrite & method passthrough**: Strips `@effort-<level>`, sets `thinkingLevel` / `reasoning_effort`, preserves non-GET methods (`DELETE`, `HEAD`) instead of forcing `POST`.
- **Failure logging safety**: Non-2xx upstream responses use UUID `request_id` rather than `agy:<cascade_id>:<step>` so `session_usage_agy` ingestion is not blocked later.

## How to get to it (user POV)

- **CLI**: `cc-switch proxy serve --listen-address 127.0.0.1 --listen-port <port> --takeover agy`, `cc-switch --app agy failover enable|add|list`.
- **HTTP**: Client sends requests to `http://127.0.0.1:<port>/agy/v1beta/...` or `/agy/v1/...`.

## Driving it with verify_cc_switch.py

1. Start local mock HTTP upstream capturing method, path, headers, and body.
2. Add two Gateway providers (`wireProtocol: genai` and `wireProtocol: openai` with `models`, `customHeaders`) plus one Official provider; add `openai` provider to `--app agy failover` queue and enable failover while Official is current.
3. Launch `cc-switch proxy serve --listen-port <port> --takeover agy` in background, wait for TCP readiness, and verify `config.json` rewrote `gateway.url` to `http://127.0.0.1:<port>/agy` while preserving `models`, `customHeaders`, and `userSettings`.
4. Attempt `cc-switch --app agy provider switch <official-id>` during takeover and assert non-zero rejection + unchanged current provider.
5. Issue HTTP requests through the live proxy:
   - `GET /agy/v1beta/models` (served locally, upstream hit count unchanged).
   - `POST /agy/v1beta/models/gemini-4-argon%40effort-high:generateContent` with `labels.cascade_id` & `labels.last_step_index` (captured upstream body has `thinkingLevel: "HIGH"`).
   - `DELETE /agy/v1beta/files/demo-item` (upstream observes `DELETE` method, not `POST`).
   - `POST` hitting upstream `500` with `labels.cascade_id="fail-sess"` (assert SQLite `proxy_request_logs` does NOT contain `request_id = 'agy:fail-sess:...'`).
6. Terminate `proxy serve` cleanly (`SIGINT`), wait for restore/cleanup, and verify `config.json` restores user settings without leaving `PROXY_MANAGED`.

## Gotchas

- OpenAI-wire Agy requests intentionally skip `proxy_request_logs` on HTTP 2xx because token accounting comes from `session_usage_agy` transcripts; GenAI-wire requests log synchronously on 2xx.
- Never force-kill (`SIGKILL`) or `SIGTERM` `proxy serve` before testing clean shutdown; `SIGINT` (Ctrl-C) exercises graceful live config restoration.
