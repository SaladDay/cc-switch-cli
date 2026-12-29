//! Antigravity session usage importer (`transcript_full.jsonl` -> `proxy_request_logs`).
//!
//! Uses fresh-input token semantics (`INPUT_TOKEN_SEMANTICS_FRESH`) matching Antigravity's
//! exported transcript counters, and deduplicates request IDs (`agy:<session_id>:<step_index>`)
//! with the Antigravity proxy logger so router-mode traffic is never double-counted.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::SystemTime;

use rusqlite::{params, OptionalExtension};
use rust_decimal::Decimal;
use serde_json::Value;

use crate::database::{lock_conn, Database};
use crate::error::AppError;
use crate::proxy::usage::calculator::CostCalculator;
use crate::proxy::usage::parser::TokenUsage;
use crate::services::session_usage::{
    cached_model_pricing, metadata_modified_nanos, PricingCache, SessionSyncResult,
};
use crate::services::sql_helpers::INPUT_TOKEN_SEMANTICS_FRESH;
use crate::services::usage_stats::{has_matching_proxy_usage_log, DedupKey};
use crate::session_manager::providers::agy::{self, model_from_settings_change};

const APP_TYPE: &str = "agy";
const DATA_SOURCE: &str = "agy_session";
const PROVIDER_PLACEHOLDER: &str = "_agy_session";
const UNKNOWN_MODEL: &str = "unknown";
const CURSOR_PREFIX: &str = "agy:";
const AGY_PARSER_VERSION: i64 = 1;

#[derive(Debug, Clone, Copy)]
struct AgySyncCursor {
    last_modified: i64,
    last_byte_offset: Option<i64>,
    last_tail_fingerprint: Option<i64>,
}

pub(crate) fn sync_agy_usage(db: &Database) -> Result<SessionSyncResult, AppError> {
    let files = agy::transcript_files();
    sync_agy_usage_from_files(db, files)
}

fn sync_agy_usage_from_files(
    db: &Database,
    files: Vec<(String, PathBuf)>,
) -> Result<SessionSyncResult, AppError> {
    let mut result = SessionSyncResult::default();
    if files.is_empty() {
        return Ok(result);
    }

    let cursors = load_agy_sync_cursors(db)?;
    let mut pricing_cache = PricingCache::new();

    for (session_id, path) in files {
        result.files_scanned += 1;
        let cursor_key = format!("{CURSOR_PREFIX}{}", path.to_string_lossy());
        let metadata = match std::fs::metadata(&path) {
            Ok(meta) => meta,
            Err(error) => {
                result
                    .errors
                    .push(format!("Cannot read Antigravity transcript: {error}"));
                continue;
            }
        };
        let modified = metadata_modified_nanos(&metadata);
        let size = i64::try_from(metadata.len()).unwrap_or(i64::MAX);
        if cursors.get(&cursor_key).is_some_and(|cursor| {
            cursor.last_modified == modified
                && cursor.last_byte_offset == Some(size)
                && cursor.last_tail_fingerprint == Some(AGY_PARSER_VERSION)
        }) {
            continue;
        }

        let rows = match agy::records(&path) {
            Ok(rows) => rows,
            Err(error) => {
                result.errors.push(error);
                continue;
            }
        };

        match import_transcript_records(
            db,
            &session_id,
            &rows,
            Some((&cursor_key, modified, size)),
            &mut pricing_cache,
        ) {
            Ok((imported, skipped)) => {
                result.imported += imported;
                result.skipped += skipped;
            }
            Err(error) => result
                .errors
                .push(format!("Antigravity {session_id}: {error}")),
        }
    }

    Ok(result)
}

fn load_agy_sync_cursors(db: &Database) -> Result<HashMap<String, AgySyncCursor>, AppError> {
    let conn = lock_conn!(db.conn);
    let mut stmt = conn
        .prepare(
            "SELECT file_path, last_modified, last_byte_offset, last_tail_fingerprint
             FROM session_log_sync
             WHERE file_path LIKE 'agy:%'",
        )
        .map_err(|error| AppError::Database(format!("预取 Antigravity 同步游标失败: {error}")))?;
    let rows = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                AgySyncCursor {
                    last_modified: row.get(1)?,
                    last_byte_offset: row.get(2)?,
                    last_tail_fingerprint: row.get(3)?,
                },
            ))
        })
        .map_err(|error| AppError::Database(format!("读取 Antigravity 同步游标失败: {error}")))?;
    let mut cursors = HashMap::new();
    for row in rows {
        let (path, cursor) = row.map_err(|error| {
            AppError::Database(format!("解码 Antigravity 同步游标失败: {error}"))
        })?;
        cursors.insert(path, cursor);
    }
    Ok(cursors)
}

fn is_completed_response(row: &Value) -> bool {
    row["type"] == "PLANNER_RESPONSE" && row["status"] == "DONE"
}

fn row_tokens(row: &Value) -> [i64; 4] {
    [
        "input_tokens",
        "output_tokens",
        "cache_read_tokens",
        "cache_write_tokens",
    ]
    .map(|name| {
        row[name]
            .as_u64()
            .and_then(|v| i64::try_from(v).ok())
            .unwrap_or(0)
    })
}

fn known_model(row: &Value) -> Option<&str> {
    row["model"]
        .as_str()
        .map(str::trim)
        .filter(|model| !model.is_empty() && !model.eq_ignore_ascii_case(UNKNOWN_MODEL))
}

/// Convert display names like `Gemini 3.8 Flash (High)` to catalog ID `gemini-3.8-flash-high`.
fn model_id_of(display: &str) -> String {
    if !display.contains(' ') {
        return display.to_string();
    }
    display
        .to_ascii_lowercase()
        .replace(" (", "-")
        .replace(['(', ')'], "")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join("-")
}

fn resolve_step_models(rows: &[Value]) -> HashMap<u64, String> {
    let mut current_model: Option<String> = None;
    let mut model_by_step = HashMap::new();
    for row in rows {
        let Some(step) = row["step_index"].as_u64() else {
            continue;
        };
        if row["type"] == "USER_INPUT" {
            if let Some(model) = row["content"].as_str().and_then(model_from_settings_change) {
                current_model = Some(model);
            }
        } else if row["type"] == "PLANNER_RESPONSE" {
            if let Some(model) = &current_model {
                model_by_step.entry(step).or_insert_with(|| model.clone());
            }
        }
    }
    model_by_step
}

fn calculate_fresh_costs(
    conn: &rusqlite::Connection,
    pricing_cache: &mut PricingCache,
    model: &str,
    tokens: [i64; 4],
) -> (Option<String>, [String; 5]) {
    let [input, output, cache_read, cache_write] =
        tokens.map(|v| u32::try_from(v).unwrap_or(u32::MAX));
    let usage = TokenUsage {
        input_tokens: input,
        output_tokens: output,
        cache_read_tokens: cache_read,
        cache_creation_tokens: cache_write,
        model: Some(model.to_string()),
        message_id: None,
    };
    let Some(pricing) = cached_model_pricing(conn, pricing_cache, model) else {
        return (None, std::array::from_fn(|_| "0".to_string()));
    };
    // Session logs export fresh input tokens (cache reads are not pre-included in `input_tokens`).
    let cost = CostCalculator::calculate(&usage, &pricing, Decimal::ONE);
    (
        Some(model.to_string()),
        [
            cost.input_cost.to_string(),
            cost.output_cost.to_string(),
            cost.cache_read_cost.to_string(),
            cost.cache_creation_cost.to_string(),
            cost.total_cost.to_string(),
        ],
    )
}

fn import_transcript_records(
    db: &Database,
    session_id: &str,
    rows: &[Value],
    cursor_update: Option<(&str, i64, i64)>,
    pricing_cache: &mut PricingCache,
) -> Result<(u32, u32), AppError> {
    let mut ordered: Vec<Value> = rows.to_vec();
    ordered.sort_by_key(|row| row["step_index"].as_u64().unwrap_or(u64::MAX));
    let model_by_step = resolve_step_models(&ordered);

    let mut conn = lock_conn!(db.conn);
    let tx = conn.transaction()?;
    let (mut imported, mut skipped) = (0u32, 0u32);

    for row in &ordered {
        if !is_completed_response(row) {
            continue;
        }
        let Some(step) = row["step_index"].as_u64() else {
            continue;
        };
        let tokens @ [input, output, cache, write] = row_tokens(row);
        if tokens == [0; 4] {
            continue;
        }

        let request_id = format!("agy:{session_id}:{step}");
        let existing_source: Option<String> = tx
            .prepare_cached("SELECT COALESCE(data_source, 'proxy') FROM proxy_request_logs WHERE request_id = ?1")?
            .query_row([&request_id], |r| r.get(0))
            .optional()?;
        if existing_source
            .as_deref()
            .is_some_and(|source| source != DATA_SOURCE)
        {
            skipped += 1;
            continue;
        }

        let raw_display = known_model(row)
            .map(str::to_string)
            .or_else(|| model_by_step.get(&step).cloned())
            .unwrap_or_else(|| UNKNOWN_MODEL.to_string());
        let model_id = model_id_of(&raw_display);
        let model = crate::live::project::agy::split_effort_marker(&model_id)
            .map_or_else(|| model_id.clone(), |(base, _)| base.to_string());
        let created_at = agy::timestamp(row).unwrap_or(0) / 1000;

        let dedup_key = DedupKey {
            app_type: APP_TYPE,
            model: &model,
            input_tokens: u32::try_from(input).unwrap_or(u32::MAX),
            output_tokens: u32::try_from(output).unwrap_or(u32::MAX),
            cache_read_tokens: u32::try_from(cache).unwrap_or(u32::MAX),
            cache_creation_tokens: u32::try_from(write).unwrap_or(u32::MAX),
            created_at,
        };
        if has_matching_proxy_usage_log(&tx, &dedup_key)? {
            skipped += 1;
            continue;
        }

        // Persist tombstone before inserting so pruned history is never resurrected.
        let fresh = tx
            .prepare_cached(
                "INSERT OR IGNORE INTO session_usage_dedup(data_source, request_id, semantic_id, has_entry_id)
                 VALUES (?1, ?2, ?2, 1)",
            )?
            .execute(params![DATA_SOURCE, &request_id])?;

        let (pricing_model_opt, [input_cost, output_cost, cache_cost, write_cost, total_cost]) =
            calculate_fresh_costs(&tx, pricing_cache, &model, tokens);
        let pricing_model = pricing_model_opt.as_deref().unwrap_or("");

        if fresh == 0 {
            let changed = tx
                .prepare_cached(
                    "UPDATE proxy_request_logs
                     SET model = ?2,
                         request_model = ?3,
                         pricing_model = ?4,
                         input_tokens = ?5,
                         output_tokens = ?6,
                         cache_read_tokens = ?7,
                         cache_creation_tokens = ?8,
                         input_cost_usd = ?9,
                         output_cost_usd = ?10,
                         cache_read_cost_usd = ?11,
                         cache_creation_cost_usd = ?12,
                         total_cost_usd = ?13
                     WHERE request_id = ?1
                       AND data_source = ?14
                       AND (model != ?2
                            OR request_model != ?3
                            OR COALESCE(pricing_model, '') != ?4
                            OR input_tokens != ?5
                            OR output_tokens != ?6
                            OR cache_read_tokens != ?7
                            OR cache_creation_tokens != ?8
                            OR total_cost_usd != ?13)",
                )?
                .execute(params![
                    request_id,
                    model,
                    raw_display,
                    pricing_model,
                    input,
                    output,
                    cache,
                    write,
                    input_cost,
                    output_cost,
                    cache_cost,
                    write_cost,
                    total_cost,
                    DATA_SOURCE,
                ])?;
            if changed > 0 {
                imported += 1;
            } else {
                skipped += 1;
            }
            continue;
        }

        let inserted = tx
            .prepare_cached(
                "INSERT OR IGNORE INTO proxy_request_logs (
                    request_id, provider_id, app_type, model, request_model, pricing_model,
                    input_tokens, output_tokens, cache_read_tokens, cache_creation_tokens,
                    input_token_semantics,
                    input_cost_usd, output_cost_usd, cache_read_cost_usd,
                    cache_creation_cost_usd, total_cost_usd,
                    latency_ms, first_token_ms, status_code, error_message, session_id,
                    provider_type, is_streaming, cost_multiplier, created_at, data_source
                ) VALUES (
                    ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13,
                    ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26
                )",
            )?
            .execute(params![
                request_id,
                PROVIDER_PLACEHOLDER,
                APP_TYPE,
                model,
                raw_display,
                pricing_model,
                input,
                output,
                cache,
                write,
                INPUT_TOKEN_SEMANTICS_FRESH,
                input_cost,
                output_cost,
                cache_cost,
                write_cost,
                total_cost,
                0i64,
                Option::<i64>::None,
                200i64,
                Option::<String>::None,
                session_id,
                Some(DATA_SOURCE),
                1i64,
                "1.0",
                created_at,
                DATA_SOURCE,
            ])?;
        if inserted > 0 {
            imported += 1;
        } else {
            skipped += 1;
        }
    }

    if let Some((key, modified, size)) = cursor_update {
        let now = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        tx.prepare_cached(
            "INSERT INTO session_log_sync
                 (file_path, last_modified, last_line_offset, last_synced_at,
                  last_byte_offset, last_tail_fingerprint)
             VALUES (?1, ?2, 0, ?3, ?4, ?5)
             ON CONFLICT(file_path) DO UPDATE SET
                 last_modified = excluded.last_modified,
                 last_line_offset = excluded.last_line_offset,
                 last_synced_at = excluded.last_synced_at,
                 last_byte_offset = excluded.last_byte_offset,
                 last_tail_fingerprint = excluded.last_tail_fingerprint",
        )?
        .execute(params![key, modified, now, size, AGY_PARSER_VERSION])?;
    }

    tx.commit()?;
    Ok((imported, skipped))
}

#[cfg(test)]
pub(crate) fn import_records_for_test(
    db: &Database,
    session_id: &str,
    rows: &[Value],
) -> Result<(u32, u32), AppError> {
    let mut pricing_cache = PricingCache::new();
    import_transcript_records(db, session_id, rows, None, &mut pricing_cache)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn seed_pricing(db: &Database, model_id: &str) -> Result<(), AppError> {
        let conn = lock_conn!(db.conn);
        conn.execute(
            "INSERT OR REPLACE INTO model_pricing
             (model_id, display_name, input_cost_per_million, output_cost_per_million,
              cache_read_cost_per_million, cache_creation_cost_per_million)
             VALUES (?1, ?1, '1.0', '2.0', '0.1', '0.5')",
            [model_id],
        )?;
        Ok(())
    }

    #[test]
    fn imports_usage_with_model_selection_inheritance_effort_stripping_and_fresh_semantics(
    ) -> Result<(), AppError> {
        let db = Database::memory()?;
        seed_pricing(&db, "gemini-3.8-flash-high")?;
        seed_pricing(&db, "gemini-3.5-flash")?;

        let rows = vec![
            json!({"step_index": 0, "type": "USER_INPUT", "content": "<USER_SETTINGS_CHANGE>\nThe user changed setting `Model Selection` from None to Gemini 3.8 Flash (High).\n</USER_SETTINGS_CHANGE>"}),
            json!({"step_index": 1, "type": "PLANNER_RESPONSE", "status": "DONE", "input_tokens": 1000, "output_tokens": 500, "cache_read_tokens": 200, "cache_write_tokens": 100, "created_at": "2026-04-01T10:00:00Z"}),
            json!({"step_index": 2, "type": "PLANNER_RESPONSE", "status": "RUNNING", "input_tokens": 999, "output_tokens": 999}),
            json!({"step_index": 3, "type": "PLANNER_RESPONSE", "status": "DONE", "model": "gemini-3.5-flash@effort-high", "input_tokens": 2000, "output_tokens": 100, "cache_read_tokens": 0, "cache_write_tokens": 0, "created_at": "2026-04-01T10:01:00Z"}),
        ];

        let (imported, skipped) = import_records_for_test(&db, "sess-1", &rows)?;
        assert_eq!((imported, skipped), (2, 0));

        let conn = lock_conn!(db.conn);
        let row1: (String, String, i64, i64, String, i64) = conn.query_row(
            "SELECT model, request_model, input_tokens, input_token_semantics, total_cost_usd, created_at
             FROM proxy_request_logs WHERE request_id = 'agy:sess-1:1'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
        )?;
        assert_eq!(row1.0, "gemini-3.8-flash-high");
        assert_eq!(row1.1, "Gemini 3.8 Flash (High)");
        assert_eq!(row1.2, 1000);
        assert_eq!(row1.3, INPUT_TOKEN_SEMANTICS_FRESH);
        // Fresh cost: (1000*1 + 500*2 + 200*0.1 + 100*0.5) / 1M = 2070 / 1M = 0.00207
        assert_eq!(row1.4, "0.00207");
        assert!(row1.5 > 0);

        let row3: (String, String) = conn.query_row(
            "SELECT model, request_model FROM proxy_request_logs WHERE request_id = 'agy:sess-1:3'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        assert_eq!(row3.0, "gemini-3.5-flash");
        assert_eq!(row3.1, "gemini-3.5-flash@effort-high");
        Ok(())
    }

    #[test]
    fn cursor_skips_unchanged_file_and_tombstone_prevents_resurrection() -> Result<(), AppError> {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("transcript_full.jsonl");
        let row = json!({"step_index": 1, "type": "PLANNER_RESPONSE", "status": "DONE", "model": "gemini-3.8-flash", "input_tokens": 100, "output_tokens": 50});
        std::fs::write(&path, format!("{row}\n")).unwrap();

        let db = Database::memory()?;
        let files = vec![("sess-2".to_string(), path.clone())];

        let first = sync_agy_usage_from_files(&db, files.clone())?;
        assert_eq!(
            (first.files_scanned, first.imported, first.skipped),
            (1, 1, 0)
        );

        // Unchanged mtime+size is skipped by cursor without re-parsing.
        let second = sync_agy_usage_from_files(&db, files.clone())?;
        assert_eq!(
            (second.files_scanned, second.imported, second.skipped),
            (1, 0, 0)
        );

        // Simulate retention deleting proxy_request_logs + cursor cleared, keeping tombstone.
        {
            let conn = lock_conn!(db.conn);
            conn.execute_batch("DELETE FROM proxy_request_logs; DELETE FROM session_log_sync;")?;
        }
        let third = sync_agy_usage_from_files(&db, files)?;
        assert_eq!(
            (third.files_scanned, third.imported, third.skipped),
            (1, 0, 1)
        );
        let count: i64 =
            lock_conn!(db.conn)
                .query_row("SELECT COUNT(*) FROM proxy_request_logs", [], |r| r.get(0))?;
        assert_eq!(count, 0);
        Ok(())
    }

    #[test]
    fn skips_existing_proxy_row_with_same_request_id() -> Result<(), AppError> {
        let db = Database::memory()?;
        {
            let conn = lock_conn!(db.conn);
            conn.execute(
                "INSERT INTO proxy_request_logs
                 (request_id, provider_id, app_type, model, request_model,
                  input_tokens, output_tokens, cache_read_tokens, cache_creation_tokens,
                  input_token_semantics, input_cost_usd, output_cost_usd,
                  cache_read_cost_usd, cache_creation_cost_usd, total_cost_usd,
                  latency_ms, status_code, created_at, data_source)
                 VALUES ('agy:sess-3:1', 'relay-1', 'agy', 'gemini-3.8-flash', 'gemini-3.8-flash',
                         999, 88, 0, 0, 1, '0', '0', '0', '0', '0', 120, 200, 1700000000, 'proxy')",
                [],
            )?;
        }

        let rows = vec![json!({
            "step_index": 1,
            "type": "PLANNER_RESPONSE",
            "status": "DONE",
            "model": "gemini-3.8-flash",
            "input_tokens": 100,
            "output_tokens": 10
        })];
        let (imported, skipped) = import_records_for_test(&db, "sess-3", &rows)?;
        assert_eq!((imported, skipped), (0, 1));

        let (provider_id, data_source, input_tokens): (String, String, i64) =
            lock_conn!(db.conn).query_row(
                "SELECT provider_id, data_source, input_tokens FROM proxy_request_logs WHERE request_id = 'agy:sess-3:1'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?;
        assert_eq!(
            (provider_id.as_str(), data_source.as_str(), input_tokens),
            ("relay-1", "proxy", 999)
        );
        Ok(())
    }

    #[test]
    fn skips_existing_proxy_row_matched_by_cross_source_dedup() -> Result<(), AppError> {
        let db = Database::memory()?;
        let created_at_str = "2026-04-01T10:00:00Z";
        let created_at_ts = chrono::DateTime::parse_from_rfc3339(created_at_str)
            .expect("valid timestamp")
            .timestamp();
        {
            let conn = lock_conn!(db.conn);
            conn.execute(
                "INSERT INTO proxy_request_logs
                 (request_id, provider_id, app_type, model, request_model,
                  input_tokens, output_tokens, cache_read_tokens, cache_creation_tokens,
                  input_token_semantics, input_cost_usd, output_cost_usd,
                  cache_read_cost_usd, cache_creation_cost_usd, total_cost_usd,
                  latency_ms, status_code, created_at, data_source)
                 VALUES ('uuid-proxy-1', 'local', 'agy', 'gemini-3.8-flash', 'gemini-3.8-flash',
                         120, 10, 20, 0, 1, '0', '0', '0', '0', '0', 120, 200, ?1, 'proxy')",
                [created_at_ts],
            )?;
        }

        let rows = vec![json!({
            "step_index": 2,
            "type": "PLANNER_RESPONSE",
            "status": "DONE",
            "model": "gemini-3.8-flash",
            "input_tokens": 100,
            "output_tokens": 10,
            "cache_read_tokens": 20,
            "created_at": created_at_str
        })];
        let (imported, skipped) = import_records_for_test(&db, "sess-cross", &rows)?;
        assert_eq!((imported, skipped), (0, 1));
        Ok(())
    }
}
