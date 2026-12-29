# Antigravity Sessions, Transcripts & Usage Dedup

## Sub-features

- **Step-ordered transcript indexing**: `TranscriptIndexStore` indexes Agy `transcript_full.jsonl` files, deduplicates multiple revisions of the same `step_index` in ascending order, classifies `USER_INPUT`, finished `PLANNER_RESPONSE`, `GENERIC`, and `ERROR_MESSAGE` (including oversized records), and ignores `RUNNING`/`PENDING`/`WAITING` drafts.
- **Summary DB WAL fingerprint**: Session cache invalidates whenever `conversation_summaries.db` or `conversation_summaries.db-wal` changes.
- **Cross-source usage dedup & cost backfill**: Avoids double-counting when the same turn is recorded by `proxy_request_logs` (`data_source = 'proxy'`, fresh input tokens) and `session_usage_agy` (`data_source = 'agy_session'`), normalizes `@effort-max` / `-max` model suffixes for pricing, and includes `app_type = 'agy'` in cost backfill.

## How to get to it (user POV)

- **CLI**: `cc-switch --app agy sessions list --json`, `cc-switch --app agy sessions show <id> --json`, `cc-switch --app agy sessions messages <id> --json`.
- **TUI**: Open Sessions tab (`s` / Sessions view) and Usage stats view (`u`).

## Driving it with verify_cc_switch.py

1. Seed a sandbox Antigravity session under `~/.gemini/antigravity-cli/brain/<conv-id>/.system_generated/logs/transcript_full.jsonl` (plus `conversation_summaries.db-wal`) containing duplicate step revisions (`RUNNING` draft followed by `DONE` final text for `step_index: 1`) and a still-running `step_index: 2`.
2. Run `cc-switch sessions list --provider agy --json` and `cc-switch sessions messages <conv-id> --provider agy --json`; assert deduplicated step order, final `DONE` content present, and `RUNNING`-only step omitted.
3. Touch/update `conversation_summaries.db-wal` and confirm re-listing picks up updated session state cleanly.
4. Query SQLite `proxy_request_logs` after failed proxy call + session usage seed to confirm failed proxy calls never claim `agy:<cascade>:<step>`.

## Gotchas

- `transcript_full.jsonl` is paired with compact `transcript.jsonl`; real Antigravity sessions also write `conversation_summaries.db-wal` before checkpointing into the main `.db`.
- Pass `--provider agy` (or global `--app agy`) to `sessions list/show/messages`.
