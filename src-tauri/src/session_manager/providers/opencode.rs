use std::collections::HashMap;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OptionalExtension};
use serde::Deserialize;
use serde_json::Value;

use crate::session_manager::cache::{self, FileScanTarget};
use crate::session_manager::scan_cache_store::ScanCacheStore;
use crate::session_manager::{
    append_utf8_bounded, truncate_string_utf8, SearchSnippet, SessionMessage, SessionMessageBatch,
    SessionMessageBatchBuilder, SessionMeta, SessionSearchHit,
    SESSION_MESSAGE_PREVIEW_MAX_MESSAGES, SESSION_MESSAGE_PREVIEW_MAX_MESSAGE_BYTES,
    SESSION_MESSAGE_PREVIEW_MAX_ROLE_BYTES,
};

use super::utils::{
    build_snippet_cancellable, file_modified_ms, parse_timestamp_to_ms, path_basename,
    read_prefix_cancellable, read_to_string_cancellable, truncate_summary,
    with_sqlite_cancellation, MAX_METADATA_FILE_BYTES, MAX_METADATA_LINE_BYTES,
};

const PROVIDER_ID: &str = "opencode";

/// Return the OpenCode base directory (`$XDG_DATA_HOME/opencode`).
///
/// Respects `XDG_DATA_HOME` on all platforms; falls back to
/// `~/.local/share/opencode/`.
pub(crate) fn get_opencode_base_dir() -> PathBuf {
    if let Ok(xdg) = std::env::var("XDG_DATA_HOME") {
        if !xdg.is_empty() {
            return PathBuf::from(xdg).join("opencode");
        }
    }
    dirs::home_dir()
        .map(|h| h.join(".local/share/opencode"))
        .unwrap_or_else(|| PathBuf::from(".local/share/opencode"))
}

/// Return the OpenCode JSON storage directory (legacy flat-file layout).
pub(crate) fn get_opencode_data_dir() -> PathBuf {
    get_opencode_base_dir().join("storage")
}

fn get_opencode_db_path() -> PathBuf {
    crate::opencode_config::get_opencode_db_path()
}

/// OpenCode SQLite schema layout.
///
/// V1 uses `session` / `message` / `part` tables; V2 (OpenCode 2.x) migrates
/// sessions into `session_v2` / `session_message` and stops writing V1 tables.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OpenCodeSchema {
    V1,
    V2,
}

fn detect_schema(conn: &Connection) -> OpenCodeSchema {
    if sqlite_table_exists(conn, "session_v2") && sqlite_table_exists(conn, "session_message") {
        OpenCodeSchema::V2
    } else {
        OpenCodeSchema::V1
    }
}

fn sqlite_table_exists(conn: &Connection, table: &str) -> bool {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1)",
        [table],
        |row| row.get(0),
    )
    .unwrap_or(false)
}

/// Read the V1→V2 migration cutoff timestamp (`migration.v1-v2`) from the `kv` table.
///
/// If migration completed (`phase == "completed"`), returns the marker timestamp
/// so pre-migration sessions that were subsequently deleted in 2.x remain hidden.
/// If migration was interrupted (phase is not "completed") or absent, returns 0 so
/// unmigrated V1 sessions are not hidden.
fn get_v2_migration_cutoff_ts(conn: &Connection) -> i64 {
    if !sqlite_table_exists(conn, "kv") {
        return 0;
    }
    let row: Option<(String, i64)> = conn
        .query_row(
            "SELECT value, max(coalesce(time_created, 0), coalesce(time_updated, 0)) \
             FROM kv WHERE key = 'migration.v1-v2'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .ok();
    match row {
        Some((value, ts)) => {
            let is_completed = serde_json::from_str::<Value>(&value)
                .ok()
                .and_then(|v| {
                    v.get("phase")
                        .and_then(Value::as_str)
                        .map(|p| p == "completed")
                })
                .unwrap_or(false);
            if is_completed {
                ts
            } else {
                0
            }
        }
        None => 0,
    }
}

// Match upstream's per-session fallback for databases containing both layouts,
// comparing actual message/part timestamps when a session exists in both.
pub(crate) fn sqlite_session_uses_v2(conn: &Connection, session_id: &str) -> bool {
    if detect_schema(conn) != OpenCodeSchema::V2 {
        return false;
    }
    let in_v2 = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM session_v2 WHERE id = ?1)",
            [session_id],
            |row| row.get::<_, bool>(0),
        )
        .unwrap_or(false);
    if !in_v2 {
        return !sqlite_table_exists(conn, "message");
    }
    if !sqlite_table_exists(conn, "message") {
        return true;
    }
    let v1_msg_ts: Option<i64> = if sqlite_table_exists(conn, "part") {
        conn.query_row(
            "SELECT MAX(ts) FROM ( \
                 SELECT MAX(time_created) AS ts FROM message WHERE session_id = ?1 \
                 UNION ALL \
                 SELECT MAX(time_created) AS ts FROM part WHERE session_id = ?1 \
             )",
            [session_id],
            |row| row.get(0),
        )
        .ok()
        .flatten()
    } else {
        conn.query_row(
            "SELECT MAX(time_created) FROM message WHERE session_id = ?1",
            [session_id],
            |row| row.get(0),
        )
        .ok()
        .flatten()
    };
    let v2_msg_ts: Option<i64> = conn
        .query_row(
            "SELECT MAX(ts) FROM ( \
                 SELECT MAX(time_updated) AS ts FROM session_message WHERE session_id = ?1 \
                 UNION ALL \
                 SELECT MAX(time_created) AS ts FROM session_message WHERE session_id = ?1 \
             )",
            [session_id],
            |row| row.get(0),
        )
        .ok()
        .flatten();
    let prefer_v1 = match (v1_msg_ts, v2_msg_ts) {
        (Some(v1), Some(v2)) => v1 > v2,
        (Some(_), None) => true,
        _ => false,
    };
    !prefer_v1
}

pub(crate) fn stream_sessions_cancellable(
    store: Option<&ScanCacheStore>,
    force: bool,
    on_session: &mut dyn FnMut(SessionMeta) -> ControlFlow<()>,
    is_cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<cache::StreamScanStats, cache::StreamScanStop> {
    let storage = get_opencode_data_dir();
    let message_root = storage.join("message");
    let db = open_stream_database()?;
    let mut stats = cache::StreamScanStats::default();
    if let Some(conn) = db.as_ref() {
        // SQLite is authoritative and usually the fastest source. Surface it
        // before walking legacy files so cold first paint is independent of a
        // potentially huge legacy tree or stale-cache cleanup.
        stream_sqlite_sessions(conn, on_session, is_cancelled, &mut stats)?;
    }

    let storage_for_parse = storage.clone();
    let mut duplicates = 0usize;
    let duplicate_lookup_failed = std::cell::Cell::new(false);
    let db_display = get_opencode_db_path().display().to_string();
    let mut json_sink = |meta: SessionMeta| match emit_json_with_sqlite_precedence(
        db.as_ref(),
        &db_display,
        meta,
        on_session,
        &mut duplicates,
    ) {
        Ok(flow) => flow,
        Err(()) => {
            duplicate_lookup_failed.set(true);
            ControlFlow::Break(())
        }
    };
    let file_result = cache::stream_file_provider_cancellable(
        store,
        PROVIDER_ID,
        force,
        move |path| parse_session_cancellable(&storage_for_parse, path, is_cancelled),
        is_cacheable,
        move |path| fingerprint_target(&message_root, path),
        {
            let session_root = storage.join("session");
            move |on_target, cancel| {
                let message_root = storage.join("message");
                let mut decorate = |mut target: FileScanTarget| {
                    if let Some(stem) = target
                        .path
                        .file_stem()
                        .and_then(|value| value.to_str())
                        .map(str::to_owned)
                    {
                        let sibling = message_root.join(stem);
                        cache::mix_sibling_into_fingerprint_strict(&mut target, &sibling).map_err(
                            |error| {
                                log::warn!(
                                    "authoritative OpenCode message fingerprint failed at {}: {error}",
                                    sibling.display()
                                );
                                cache::StreamScanStop::Incomplete
                            },
                        )?;
                    }
                    on_target(target)
                };
                cache::visit_targets_recursive_cancellable(
                    &session_root,
                    "json",
                    &mut decorate,
                    cancel,
                )
            }
        },
        &mut json_sink,
        is_cancelled,
    );
    drop(json_sink);
    if duplicate_lookup_failed.get() {
        return Err(cache::StreamScanStop::Incomplete);
    }
    let mut file_stats = file_result?;
    file_stats.emitted = file_stats.emitted.saturating_sub(duplicates);
    stats.merge(file_stats);
    Ok(stats)
}

fn fingerprint_target(message_root: &Path, path: &Path) -> std::io::Result<Option<FileScanTarget>> {
    let Some(mut target) = cache::stat_target_strict(path)? else {
        return Ok(None);
    };
    if let Some(stem) = path.file_stem().and_then(|value| value.to_str()) {
        cache::mix_sibling_into_fingerprint_strict(&mut target, &message_root.join(stem))?;
    }
    Ok(Some(target))
}

fn open_stream_database() -> Result<Option<Connection>, cache::StreamScanStop> {
    let path = get_opencode_db_path();
    match std::fs::metadata(&path) {
        Ok(metadata) if metadata.is_file() => {}
        Ok(_) => return Err(cache::StreamScanStop::Incomplete),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            log::warn!(
                "authoritative OpenCode database stat failed at {}: {error}",
                path.display()
            );
            return Err(cache::StreamScanStop::Incomplete);
        }
    }
    let conn = Connection::open_with_flags(
        &path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|error| {
        log::warn!(
            "authoritative OpenCode database open failed at {}: {error}",
            path.display()
        );
        cache::StreamScanStop::Incomplete
    })?;
    let has_session = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='session')",
            [],
            |row| row.get::<_, bool>(0),
        )
        .map_err(|error| {
            log::warn!("authoritative OpenCode schema inspection failed: {error}");
            cache::StreamScanStop::Incomplete
        })?;
    if has_session || detect_schema(&conn) == OpenCodeSchema::V2 {
        Ok(Some(conn))
    } else {
        Ok(None)
    }
}

fn sqlite_stream_decodable_contains(
    conn: &Connection,
    db_display: &str,
    session_id: &str,
) -> Result<bool, ()> {
    // Probe only this session's primary key, not the full message aggregation.
    let (table, filter) = if detect_schema(conn) == OpenCodeSchema::V2 {
        let in_v2 = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM session_v2 WHERE id = ?1)",
                [session_id],
                |row| row.get::<_, bool>(0),
            )
            .unwrap_or(false);
        if in_v2 {
            ("session_v2", String::new())
        } else {
            if !sqlite_table_exists(conn, "session") {
                return Ok(false);
            }
            let cutoff = get_v2_migration_cutoff_ts(conn);
            ("session", format!(" AND s.time_updated > {cutoff}"))
        }
    } else {
        ("session", String::new())
    };
    let sql = format!(
        "SELECT {} FROM {table} s WHERE s.id = ?1{filter} LIMIT 1",
        sqlite_metadata_select_list("s", "s.time_updated")
    );
    conn.query_row(&sql, [session_id], |row| {
        decode_sqlite_meta(row, db_display)
    })
    .optional()
    .map(|meta| meta.is_some())
    .map_err(|error| {
        log::warn!("authoritative OpenCode duplicate decode failed for {session_id}: {error}");
    })
}

fn sqlite_metadata_select_list(session_alias: &str, updated_expression: &str) -> String {
    let limit = MAX_METADATA_LINE_BYTES;
    format!(
        "CASE WHEN length(CAST({session_alias}.id AS BLOB)) <= {limit}
              THEN {session_alias}.id
              ELSE printf('oversized-rowid-%lld', {session_alias}.rowid) END AS id,
         CASE WHEN length(CAST({session_alias}.title AS BLOB)) <= {limit}
              THEN {session_alias}.title ELSE '' END AS title,
         CASE WHEN length(CAST({session_alias}.directory AS BLOB)) <= {limit}
              THEN {session_alias}.directory ELSE '' END AS directory,
         {session_alias}.time_created AS time_created,
         {updated_expression} AS last_active"
    )
}

fn sqlite_session_metadata_query(conn: &Connection, ordered: bool) -> rusqlite::Result<String> {
    let mut sql = match detect_schema(conn) {
        OpenCodeSchema::V1 => format!(
            "SELECT {} FROM session s",
            sqlite_metadata_select_list("s", "s.time_updated")
        ),
        OpenCodeSchema::V2 if sqlite_table_exists(conn, "session") => {
            let cutoff_ts = get_v2_migration_cutoff_ts(conn);
            format!(
                "WITH v2_rows AS (
                    SELECT {} FROM session_v2 s
                    LEFT JOIN session_message m ON m.session_id = s.id GROUP BY s.id
                 ),
                 v1_rows AS (
                    SELECT {} FROM session s
                    WHERE s.time_updated > {cutoff_ts}
                 )
                 SELECT v2.id, v2.title, v2.directory, v2.time_created, v2.last_active
                 FROM v2_rows v2
                 LEFT JOIN v1_rows v1 ON v1.id = v2.id
                 WHERE v1.id IS NULL OR v2.last_active >= v1.last_active
                 UNION ALL
                 SELECT v1.id,
                        CASE WHEN TRIM(v1.title) != '' THEN v1.title ELSE COALESCE(v2.title, '') END,
                        v1.directory,
                        v1.time_created,
                        v1.last_active
                 FROM v1_rows v1
                 LEFT JOIN v2_rows v2 ON v2.id = v1.id
                 WHERE v2.id IS NULL OR v1.last_active > v2.last_active",
                sqlite_metadata_select_list(
                    "s",
                    "MAX(s.time_updated, COALESCE(MAX(m.time_updated), s.time_updated))"
                ),
                sqlite_metadata_select_list("s", "s.time_updated"),
            )
        }
        OpenCodeSchema::V2 => format!(
            "SELECT {} FROM session_v2 s
             LEFT JOIN session_message m ON m.session_id = s.id GROUP BY s.id",
            sqlite_metadata_select_list(
                "s",
                "MAX(s.time_updated, COALESCE(MAX(m.time_updated), s.time_updated))"
            )
        ),
    };
    if ordered {
        sql.push_str(" ORDER BY 5 DESC");
    }
    Ok(sql)
}

fn emit_json_with_sqlite_precedence(
    conn: Option<&Connection>,
    db_display: &str,
    meta: SessionMeta,
    on_session: &mut dyn FnMut(SessionMeta) -> ControlFlow<()>,
    duplicates: &mut usize,
) -> Result<ControlFlow<()>, ()> {
    let duplicate = match conn {
        Some(conn) => sqlite_stream_decodable_contains(conn, db_display, &meta.session_id)?,
        None => false,
    };
    if duplicate {
        *duplicates = duplicates.saturating_add(1);
        Ok(ControlFlow::Continue(()))
    } else {
        Ok(on_session(meta))
    }
}

fn decode_sqlite_meta(row: &rusqlite::Row<'_>, db_display: &str) -> rusqlite::Result<SessionMeta> {
    let session_id: String = row.get(0)?;
    let title: String = row.get(1)?;
    let directory: String = row.get(2)?;
    let created: i64 = row.get(3)?;
    let updated: i64 = row.get(4)?;
    let display_title = if title.trim().is_empty() {
        path_basename(&directory)
    } else {
        Some(title)
    };
    Ok(SessionMeta {
        provider_id: PROVIDER_ID.to_string(),
        session_id: session_id.clone(),
        title: display_title.clone(),
        summary: display_title,
        project_dir: (!directory.is_empty()).then_some(directory),
        created_at: Some(created),
        source_mtime_ns: Some(updated),
        last_active_at: Some(updated),
        source_path: Some(format!("sqlite:{db_display}:{session_id}")),
        resume_command: Some(format!("opencode session resume {session_id}")),
        usage: None,
    })
}

fn stream_sqlite_sessions(
    conn: &Connection,
    on_session: &mut dyn FnMut(SessionMeta) -> ControlFlow<()>,
    is_cancelled: &(dyn Fn() -> bool + Sync),
    stats: &mut cache::StreamScanStats,
) -> Result<(), cache::StreamScanStop> {
    if is_cancelled() {
        return Err(cache::StreamScanStop::Cancelled);
    }
    let result = with_sqlite_cancellation(conn, is_cancelled, || {
        // The page-manifest builder supplies the final total ordering, so omit an
        // additional outer ORDER BY.
        let sql = sqlite_session_metadata_query(conn, false).map_err(|error| {
            log::warn!("authoritative OpenCode schema inspection failed: {error}");
            cache::StreamScanStop::Incomplete
        })?;
        let mut stmt = conn.prepare(&sql).map_err(|error| {
            log::warn!("authoritative OpenCode session query prepare failed: {error}");
            cache::StreamScanStop::Incomplete
        })?;
        let db_display = get_opencode_db_path().display().to_string();
        let rows = stmt
            .query_map([], |row| decode_sqlite_meta(row, &db_display))
            .map_err(|error| {
                log::warn!("authoritative OpenCode session query failed: {error}");
                cache::StreamScanStop::Incomplete
            })?;
        for row in rows {
            if is_cancelled() {
                return Err(cache::StreamScanStop::Cancelled);
            }
            let meta = row.map_err(|error| {
                log::warn!("authoritative OpenCode session row decode failed: {error}");
                cache::StreamScanStop::Incomplete
            })?;
            stats.discovered = stats.discovered.saturating_add(1);
            if on_session(meta).is_break() {
                return Err(cache::StreamScanStop::SinkStopped);
            }
            stats.emitted = stats.emitted.saturating_add(1);
        }
        Ok(())
    });
    if is_cancelled() {
        Err(cache::StreamScanStop::Cancelled)
    } else {
        result
    }
}

/// OpenCode 的 sidecar 扫描缓存 cacheable 谓词：仅缓存"summary 不依赖旁路
/// part/ 文件"的会话。
///
/// 不能只用 `title.is_some()`：`parse_session` 会把无显式 title 的会话用
/// directory basename 回填 `display_title`（见其内注释），于是 `meta.title`
/// 几乎总是 `Some`，无法区分"summary 派生自 part/ 正文文件"的会话——它们的
/// summary 晚到/变化不改变 session JSON 与 message 目录 stat，缓存会长期返回
/// 旧 summary。
///
/// 改用 `parse_session` 的构造不变量：**有显式 title 时 `summary == title`
/// （同一字符串 clone）；无显式 title 时 title 来自目录名、summary 来自 part
/// 文本，且 `parse_session` 会把恰好等于 title 的派生 summary 丢弃为 None**。
/// 因此 `summary == Some(title)` **当且仅当**显式 title——不再依赖"两者不同源
/// 必不相等"的概率论证，而是由构造严格保证（巧合窗口已在 `parse_session` 消除）。
/// 故本谓词恰好识别"无 part 文件依赖"的会话——多数会话（有显式 title）可缓存，
/// 其余每轮重新解析，代价小且保证正确。此谓词与 `parse_session` 的 summary 构造
/// 强绑定：改动那里必须同步审视这里（不变量已由本文件单元测试固化）。
fn is_cacheable(meta: &SessionMeta) -> bool {
    meta.title.is_some() && meta.summary == meta.title
}

/// Parse a SQLite source reference in the format `sqlite:<db_path>:<session_id>`.
///
/// Uses `rfind(":ses_")` to split the path from the session ID because the
/// db path itself may contain colons (e.g. `C:\Users\...` on Windows).
/// This relies on the OpenCode convention that session IDs start with `ses_`.
pub(crate) fn parse_sqlite_source(source: &str) -> Option<(PathBuf, String)> {
    let rest = source.strip_prefix("sqlite:")?;
    let sep = rest.rfind(":ses_")?;
    let db_path = PathBuf::from(&rest[..sep]);
    let session_id = rest[sep + 1..].to_string();
    Some((db_path, session_id))
}

#[derive(Debug)]
struct OpenCodeMessageHeader {
    created_ts: i64,
    message_id: String,
    role: String,
}

pub(crate) fn load_messages_cancellable(
    path: &Path,
    is_cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<SessionMessageBatch, String> {
    // `path` is the message directory: storage/message/{sessionID}/
    if !path.is_dir() {
        return Err(format!("Message directory not found: {}", path.display()));
    }

    let storage = path
        .parent()
        .and_then(|p| p.parent())
        .ok_or_else(|| "Cannot determine storage root from message path".to_string())?;
    let retained_limit = SESSION_MESSAGE_PREVIEW_MAX_MESSAGES + 1;
    let mut headers = Vec::with_capacity(retained_limit);
    let mut valid_headers = 0usize;
    let mut truncated = false;
    let visited = visit_json_files_streaming(path, is_cancelled, &mut |msg_path| {
        let data = match read_to_string_cancellable(msg_path, is_cancelled) {
            Ok(Some(data)) => data,
            Ok(None) => return ControlFlow::Break(()),
            Err(_) => {
                truncated = true;
                return ControlFlow::Continue(());
            }
        };
        let value: Value = match serde_json::from_str(&data) {
            Ok(value) => value,
            Err(_) => return ControlFlow::Continue(()),
        };
        let Some(message_id) = value.get("id").and_then(Value::as_str) else {
            return ControlFlow::Continue(());
        };
        if message_id.len() > SESSION_MESSAGE_PREVIEW_MAX_MESSAGE_BYTES {
            truncated = true;
            return ControlFlow::Continue(());
        }
        let mut role = value
            .get("role")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_string();
        if truncate_string_utf8(&mut role, SESSION_MESSAGE_PREVIEW_MAX_ROLE_BYTES) {
            truncated = true;
        }
        let candidate = OpenCodeMessageHeader {
            created_ts: value
                .get("time")
                .and_then(|time| time.get("created"))
                .and_then(parse_timestamp_to_ms)
                .unwrap_or(0),
            message_id: message_id.to_string(),
            role,
        };
        valid_headers = valid_headers.saturating_add(1);
        retain_recent_opencode_header(&mut headers, candidate, retained_limit);
        ControlFlow::Continue(())
    });
    if visited.is_none() || is_cancelled() {
        return Err("Session message preview was cancelled".to_string());
    }

    headers.sort_by(|left, right| {
        (left.created_ts, left.message_id.as_str())
            .cmp(&(right.created_ts, right.message_id.as_str()))
    });
    if valid_headers > SESSION_MESSAGE_PREVIEW_MAX_MESSAGES {
        truncated = true;
    }
    if headers.len() > SESSION_MESSAGE_PREVIEW_MAX_MESSAGES {
        let remove = headers.len() - SESSION_MESSAGE_PREVIEW_MAX_MESSAGES;
        headers.drain(..remove);
    }

    let mut batch = SessionMessageBatchBuilder::new();
    if truncated {
        batch.mark_truncated();
    }
    // Apply the aggregate byte cap from newest to oldest, then restore the
    // retained window to chronological display order.
    for header in headers.into_iter().rev() {
        if is_cancelled() {
            return Err("Session message preview was cancelled".to_string());
        }
        let (content, content_truncated) = load_opencode_part_preview(
            &storage.join("part").join(&header.message_id),
            is_cancelled,
        )?;
        if content_truncated {
            batch.mark_truncated();
        }
        if content.trim().is_empty() {
            continue;
        }
        if batch
            .push(SessionMessage {
                role: header.role,
                content,
                ts: (header.created_ts > 0).then_some(header.created_ts),
            })
            .is_break()
        {
            break;
        }
    }
    let mut batch = batch.finish();
    batch.messages.reverse();
    Ok(batch)
}

/// Load messages from the OpenCode SQLite database for a given source reference.
/// Selects the latest bounded window and reconstructs each message lazily.
pub(crate) fn load_messages_sqlite_cancellable(
    source: &str,
    is_cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<SessionMessageBatch, String> {
    let (db_path, session_id) = parse_sqlite_source(source)
        .ok_or_else(|| format!("Invalid SQLite source reference: {source}"))?;

    if is_cancelled() {
        return Err("Session message preview was cancelled".to_string());
    }

    let conn = Connection::open_with_flags(
        &db_path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| format!("Failed to open OpenCode database: {e}"))?;

    with_sqlite_cancellation(&conn, is_cancelled, || {
        load_messages_sqlite_from_connection(&conn, &session_id, is_cancelled)
    })
}

fn load_messages_sqlite_from_connection(
    conn: &Connection,
    session_id: &str,
    is_cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<SessionMessageBatch, String> {
    if sqlite_session_uses_v2(conn, session_id) {
        return load_messages_sqlite_v2(conn, session_id, is_cancelled);
    }
    let mut msg_stmt = conn
        .prepare(&format!(
            "SELECT
                CASE WHEN length(CAST(id AS BLOB)) <= {SESSION_MESSAGE_PREVIEW_MAX_MESSAGE_BYTES}
                     THEN CAST(substr(CAST(id AS BLOB), 1, {SESSION_MESSAGE_PREVIEW_MAX_MESSAGE_BYTES}) AS TEXT)
                     ELSE NULL END,
                length(CAST(id AS BLOB)),
                time_created,
                CASE WHEN length(CAST(data AS BLOB)) <= {MAX_METADATA_FILE_BYTES}
                     THEN CAST(substr(CAST(data AS BLOB), 1, {MAX_METADATA_FILE_BYTES}) AS TEXT)
                     ELSE NULL END,
                length(CAST(data AS BLOB))
             FROM message
             WHERE session_id = ?1
             ORDER BY time_created DESC
             LIMIT {}",
            SESSION_MESSAGE_PREVIEW_MAX_MESSAGES + 1
        ))
        .map_err(|e| format!("Failed to prepare message query: {e}"))?;

    let msg_rows = msg_stmt
        .query_map([session_id], |row| {
            let id: Option<String> = row.get(0)?;
            let id_bytes: Option<i64> = row.get(1)?;
            let ts: i64 = row.get(2)?;
            let data: Option<String> = row.get(3)?;
            let data_bytes: Option<i64> = row.get(4)?;
            Ok((id, id_bytes, ts, data, data_bytes))
        })
        .map_err(|e| format!("Failed to query messages: {e}"))?;

    let mut part_stmt = conn
        .prepare(&format!(
            "SELECT
                CASE WHEN length(CAST(data AS BLOB)) <= {MAX_METADATA_FILE_BYTES}
                     THEN CAST(substr(CAST(data AS BLOB), 1, {MAX_METADATA_FILE_BYTES}) AS TEXT)
                     ELSE NULL END,
                length(CAST(data AS BLOB))
             FROM part
             WHERE session_id = ?1 AND message_id = ?2
             ORDER BY time_created ASC
             LIMIT {}",
            SESSION_MESSAGE_PREVIEW_MAX_MESSAGES + 1
        ))
        .map_err(|e| format!("Failed to prepare part query: {e}"))?;

    let mut newest = Vec::with_capacity(SESSION_MESSAGE_PREVIEW_MAX_MESSAGES + 1);
    let mut truncated = false;
    for row in msg_rows {
        if is_cancelled() {
            return Err("Session message preview was cancelled".to_string());
        }
        let (id, id_bytes, ts, data, data_bytes) =
            row.map_err(|error| format!("Failed to decode message row: {error}"))?;
        let Some(message_id) = id else {
            truncated = true;
            continue;
        };
        truncated |= id_bytes
            .is_some_and(|bytes| bytes > SESSION_MESSAGE_PREVIEW_MAX_MESSAGE_BYTES as i64)
            || data_bytes.is_some_and(|bytes| bytes > MAX_METADATA_FILE_BYTES as i64);
        let mut role = data
            .as_deref()
            .and_then(|value| serde_json::from_str::<Value>(value).ok())
            .and_then(|value| value.get("role").and_then(Value::as_str).map(str::to_owned))
            .unwrap_or_else(|| "unknown".to_string());
        if truncate_string_utf8(&mut role, SESSION_MESSAGE_PREVIEW_MAX_ROLE_BYTES) {
            truncated = true;
        }
        newest.push(OpenCodeMessageHeader {
            created_ts: ts,
            message_id,
            role,
        });
    }
    if newest.len() > SESSION_MESSAGE_PREVIEW_MAX_MESSAGES {
        newest.truncate(SESSION_MESSAGE_PREVIEW_MAX_MESSAGES);
        truncated = true;
    }
    let mut batch = SessionMessageBatchBuilder::new();
    if truncated {
        batch.mark_truncated();
    }
    // `newest` is DESC. Apply the aggregate byte cap at the newest end before
    // restoring chronological display order.
    for header in newest {
        if is_cancelled() {
            return Err("Session message preview was cancelled".to_string());
        }
        let (content, content_truncated) = load_opencode_sqlite_parts_preview(
            &mut part_stmt,
            session_id,
            &header.message_id,
            is_cancelled,
        )?;
        if content_truncated {
            batch.mark_truncated();
        }
        if content.trim().is_empty() {
            continue;
        }
        if batch
            .push(SessionMessage {
                role: header.role,
                content,
                ts: Some(header.created_ts),
            })
            .is_break()
        {
            break;
        }
    }

    let mut batch = batch.finish();
    batch.messages.reverse();
    Ok(batch)
}

// SQL and payload semantics follow upstream #7755 and its seq-ordering / session_part fixes.
// Bounds and cancellation adapt those reads to the CLI preview/page interfaces.
fn v2_message_select() -> String {
    format!(
        "SELECT id, type, time_created,
                CASE WHEN length(CAST(data AS BLOB)) <= {MAX_METADATA_FILE_BYTES}
                     THEN CAST(data AS TEXT) ELSE NULL END,
                length(CAST(data AS BLOB))
         FROM session_message WHERE session_id = ?1"
    )
}

/// OpenCode 2.4+ (`20261029002625_session_part`) stores each assistant part as a
/// row in `session_part` keyed by `(message_id, ordinal)` and leaves an empty
/// `content: []` envelope in `session_message`. Returns `(parts_by_msg, truncated)`.
fn load_session_parts(conn: &Connection, session_id: &str) -> (HashMap<String, Vec<String>>, bool) {
    let mut map: HashMap<String, Vec<String>> = HashMap::new();
    let mut truncated = false;
    if !sqlite_table_exists(conn, "session_part") {
        return (map, truncated);
    }
    let Ok(mut stmt) = conn.prepare(&format!(
        "SELECT message_id, type,
                CASE WHEN length(CAST(data AS BLOB)) <= {MAX_METADATA_FILE_BYTES}
                     THEN CAST(data AS TEXT) ELSE NULL END,
                length(CAST(data AS BLOB))
         FROM session_part
         WHERE session_id = ?1
         ORDER BY message_id ASC, ordinal ASC"
    )) else {
        return (map, truncated);
    };
    let Ok(rows) = stmt.query_map([session_id], |row| {
        let message_id: String = row.get(0)?;
        let part_type: String = row.get(1)?;
        let data: Option<String> = row.get(2)?;
        let bytes: Option<i64> = row.get(3)?;
        Ok((message_id, part_type, data, bytes))
    }) else {
        return (map, truncated);
    };
    for (message_id, part_type, data, bytes) in rows.flatten() {
        if bytes.is_some_and(|n| n > MAX_METADATA_FILE_BYTES as i64) {
            truncated = true;
            continue;
        }
        let Some(mut part) = data.and_then(|d| serde_json::from_str::<Value>(&d).ok()) else {
            continue;
        };
        if let Value::Object(obj) = &mut part {
            obj.insert("type".to_string(), Value::String(part_type));
        }
        if let Some(text) = extract_part_text(&part) {
            map.entry(message_id).or_default().push(text);
        }
    }
    (map, truncated)
}

fn decode_v2_message(
    row: &rusqlite::Row<'_>,
    split_parts: &HashMap<String, Vec<String>>,
) -> rusqlite::Result<(Option<SessionMessage>, bool)> {
    decode_v2_message_with_limit(row, split_parts, SESSION_MESSAGE_PREVIEW_MAX_MESSAGE_BYTES)
}

fn decode_v2_message_with_limit(
    row: &rusqlite::Row<'_>,
    split_parts: &HashMap<String, Vec<String>>,
    content_limit: usize,
) -> rusqlite::Result<(Option<SessionMessage>, bool)> {
    let message_id: String = row.get(0)?;
    let role: String = row.get(1)?;
    let ts: i64 = row.get(2)?;
    let data: Option<String> = row.get(3)?;
    let bytes: Option<i64> = row.get(4)?;
    let truncated = bytes.is_some_and(|n| n > MAX_METADATA_FILE_BYTES as i64);
    let Some(value) = data.and_then(|data| serde_json::from_str::<Value>(&data).ok()) else {
        return Ok((None, truncated));
    };
    // Same text/content precedence and supported roles as upstream OpenCode V2.
    let text = value.get("text").and_then(Value::as_str);
    let mut parts: Vec<String> = match (role.as_str(), text, value.get("content")) {
        ("user" | "system", Some(text), _) => vec![text.to_string()],
        ("user" | "assistant", _, Some(Value::Array(items))) => {
            items.iter().filter_map(extract_part_text).collect()
        }
        ("user", _, Some(Value::String(text))) => vec![text.clone()],
        ("assistant", Some(text), _) => vec![text.to_string()],
        _ => Vec::new(),
    };
    if role == "assistant" {
        if let Some(split) = split_parts.get(&message_id) {
            let mut combined = split.clone();
            if matches!(value.get("content"), Some(Value::Array(_))) {
                combined.append(&mut parts);
            }
            parts = combined;
        }
    }
    let mut content = String::new();
    let mut truncated = truncated;
    for part in parts {
        if !content.is_empty() && append_utf8_bounded(&mut content, "\n", content_limit) {
            truncated = true;
            break;
        }
        if append_utf8_bounded(&mut content, &part, content_limit) {
            truncated = true;
            break;
        }
    }
    Ok((
        (!content.trim().is_empty()).then_some(SessionMessage {
            role,
            content,
            ts: Some(ts),
        }),
        truncated,
    ))
}

fn load_messages_sqlite_v2(
    conn: &Connection,
    session_id: &str,
    is_cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<SessionMessageBatch, String> {
    let (split_parts, split_truncated) = load_session_parts(conn, session_id);
    let mut stmt = conn
        .prepare(&format!(
            "{} AND type IN ('user', 'assistant', 'system') ORDER BY seq DESC, rowid DESC LIMIT {}",
            v2_message_select(),
            SESSION_MESSAGE_PREVIEW_MAX_MESSAGES + 1
        ))
        .map_err(|e| format!("Failed to prepare V2 message query: {e}"))?;
    let rows = stmt
        .query_map([session_id], |row| decode_v2_message(row, &split_parts))
        .map_err(|e| format!("Failed to query V2 messages: {e}"))?;
    let mut batch = SessionMessageBatchBuilder::new();
    if split_truncated {
        batch.mark_truncated();
    }
    for (index, row) in rows.enumerate() {
        if index >= SESSION_MESSAGE_PREVIEW_MAX_MESSAGES {
            batch.mark_truncated();
            break;
        }
        if is_cancelled() {
            return Err("Session message preview was cancelled".to_string());
        }
        let (message, truncated) = row.map_err(|e| format!("Failed to decode V2 message: {e}"))?;
        if truncated {
            batch.mark_truncated();
        }
        if let Some(message) = message {
            if batch.push(message).is_break() {
                break;
            }
        }
    }
    let mut batch = batch.finish();
    batch.messages.reverse();
    Ok(batch)
}

fn load_transcript_sqlite_v2(
    conn: &Connection,
    session_id: &str,
    rowids: &[i64],
    is_cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<(Vec<Option<SessionMessage>>, bool), String> {
    let (split_parts, split_truncated) = load_session_parts(conn, session_id);
    let mut stmt = conn
        .prepare(&format!("{} AND rowid = ?2", v2_message_select()))
        .map_err(|e| format!("Failed to prepare V2 message query: {e}"))?;
    let mut messages = Vec::with_capacity(rowids.len());
    let mut truncated = split_truncated;
    for rowid in rowids {
        if is_cancelled() {
            return Err("Session message page was cancelled".to_string());
        }
        let (message, row_truncated) = stmt
            .query_row(rusqlite::params![session_id, rowid], |row| {
                decode_v2_message(row, &split_parts)
            })
            .optional()
            .map_err(|e| format!("Failed to query V2 message: {e}"))?
            .unwrap_or((None, true));
        truncated |= row_truncated;
        messages.push(message);
    }
    Ok((messages, truncated))
}

fn search_session_sqlite_v2(
    conn: &Connection,
    session_id: &str,
    needle: &str,
    is_cancelled: &(dyn Fn() -> bool + Sync),
) -> Option<Vec<SearchSnippet>> {
    let (split_parts, _) = load_session_parts(conn, session_id);
    let mut stmt = conn
        .prepare(&format!(
            "{} ORDER BY seq ASC, rowid ASC",
            v2_message_select()
        ))
        .ok()?;
    let rows = stmt
        .query_map([session_id], |row| {
            decode_v2_message_with_limit(row, &split_parts, MAX_METADATA_FILE_BYTES)
        })
        .ok()?;
    let mut snippets = Vec::new();
    for row in rows {
        if is_cancelled() {
            return None;
        }
        let (message, _) = row.ok()?;
        if let Some(message) = message {
            if let Some(snippet) =
                build_snippet_cancellable(&message.content, needle, is_cancelled).ok()?
            {
                snippets.push(SearchSnippet {
                    role: message.role,
                    snippet,
                });
                if snippets.len() >= MAX_SEARCH_SNIPPETS {
                    break;
                }
            }
        }
    }
    Some(snippets)
}

fn retain_recent_opencode_header(
    headers: &mut Vec<OpenCodeMessageHeader>,
    candidate: OpenCodeMessageHeader,
    limit: usize,
) {
    if headers.len() < limit {
        headers.push(candidate);
        return;
    }
    let Some((oldest, _)) = headers.iter().enumerate().min_by(|(_, left), (_, right)| {
        (left.created_ts, left.message_id.as_str())
            .cmp(&(right.created_ts, right.message_id.as_str()))
    }) else {
        return;
    };
    if (candidate.created_ts, candidate.message_id.as_str())
        > (
            headers[oldest].created_ts,
            headers[oldest].message_id.as_str(),
        )
    {
        headers[oldest] = candidate;
    }
}

fn load_opencode_part_preview(
    part_dir: &Path,
    is_cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<(String, bool), String> {
    let mut content = String::new();
    let mut truncated = false;
    let mut visited_parts = 0usize;
    let visited = visit_json_files_streaming(part_dir, is_cancelled, &mut |part_path| {
        if visited_parts >= SESSION_MESSAGE_PREVIEW_MAX_MESSAGES {
            truncated = true;
            return ControlFlow::Break(());
        }
        visited_parts += 1;
        let data = match read_to_string_cancellable(part_path, is_cancelled) {
            Ok(Some(data)) => data,
            Ok(None) => return ControlFlow::Break(()),
            Err(_) => {
                truncated = true;
                return ControlFlow::Continue(());
            }
        };
        let Ok(value) = serde_json::from_str::<Value>(&data) else {
            return ControlFlow::Continue(());
        };
        let Some(part) = extract_part_text(&value) else {
            return ControlFlow::Continue(());
        };
        if !content.is_empty()
            && append_utf8_bounded(
                &mut content,
                "\n",
                SESSION_MESSAGE_PREVIEW_MAX_MESSAGE_BYTES,
            )
        {
            truncated = true;
            return ControlFlow::Break(());
        }
        if append_utf8_bounded(
            &mut content,
            &part,
            SESSION_MESSAGE_PREVIEW_MAX_MESSAGE_BYTES,
        ) || content.len() >= SESSION_MESSAGE_PREVIEW_MAX_MESSAGE_BYTES
        {
            truncated = true;
            return ControlFlow::Break(());
        }
        ControlFlow::Continue(())
    });
    if visited.is_none() || is_cancelled() {
        Err("Session message preview was cancelled".to_string())
    } else {
        Ok((content, truncated))
    }
}

/// Materialize one file-backed OpenCode message selected by the transcript
/// index. The returned flag reports content/metadata truncation, independently
/// from whether additional messages exist.
pub(crate) fn load_transcript_file_message(
    message_path: &Path,
    is_cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<(Option<SessionMessage>, bool), String> {
    let data = match read_to_string_cancellable(message_path, is_cancelled) {
        Ok(Some(data)) => data,
        Ok(None) => return Err("Session message page was cancelled".to_string()),
        Err(error) if error.kind() == std::io::ErrorKind::FileTooLarge => {
            return Ok((None, true));
        }
        Err(error) => {
            return Err(format!(
                "Failed to read OpenCode message {}: {error}",
                message_path.display()
            ))
        }
    };
    let value: Value = serde_json::from_str(&data)
        .map_err(|error| format!("Failed to parse OpenCode message: {error}"))?;
    let Some(message_id) = value.get("id").and_then(Value::as_str) else {
        return Ok((None, false));
    };
    if message_id.len() > SESSION_MESSAGE_PREVIEW_MAX_MESSAGE_BYTES {
        return Ok((None, true));
    }
    let mut role = value
        .get("role")
        .and_then(Value::as_str)
        .unwrap_or("unknown")
        .to_string();
    let mut truncated = truncate_string_utf8(&mut role, SESSION_MESSAGE_PREVIEW_MAX_ROLE_BYTES);
    let created_ts = value
        .get("time")
        .and_then(|time| time.get("created"))
        .and_then(parse_timestamp_to_ms)
        .unwrap_or(0);
    let storage = message_path
        .parent()
        .and_then(Path::parent)
        .and_then(Path::parent)
        .ok_or_else(|| {
            format!(
                "Cannot determine OpenCode storage root from {}",
                message_path.display()
            )
        })?;
    let (content, content_truncated) =
        load_opencode_part_preview(&storage.join("part").join(message_id), is_cancelled)?;
    truncated |= content_truncated;
    if content.trim().is_empty() {
        return Ok((None, truncated));
    }
    Ok((
        Some(SessionMessage {
            role,
            content,
            ts: (created_ts > 0).then_some(created_ts),
        }),
        truncated,
    ))
}

/// Materialize an ordered page of OpenCode SQLite rowids with one
/// read-only connection and prepared statements.
pub(crate) fn load_transcript_sqlite_messages(
    source: &str,
    rowids: &[i64],
    is_cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<(Vec<Option<SessionMessage>>, bool), String> {
    let (db_path, session_id) = parse_sqlite_source(source)
        .ok_or_else(|| format!("Invalid SQLite source reference: {source}"))?;
    let conn = Connection::open_with_flags(
        &db_path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|error| format!("Failed to open OpenCode database: {error}"))?;
    with_sqlite_cancellation(&conn, is_cancelled, || {
        if sqlite_session_uses_v2(&conn, &session_id) {
            return load_transcript_sqlite_v2(&conn, &session_id, rowids, is_cancelled);
        }
        let mut header_stmt = conn
            .prepare(&format!(
                "SELECT
                    time_created,
                    CASE WHEN length(CAST(id AS BLOB)) <= {SESSION_MESSAGE_PREVIEW_MAX_MESSAGE_BYTES}
                         THEN CAST(id AS TEXT) ELSE NULL END,
                    CASE WHEN length(CAST(data AS BLOB)) <= {MAX_METADATA_FILE_BYTES}
                         THEN CAST(data AS TEXT) ELSE NULL END,
                    length(CAST(data AS BLOB))
                 FROM message
                 WHERE session_id = ?1 AND rowid = ?2
                 LIMIT 1"
            ))
            .map_err(|error| format!("Failed to prepare OpenCode message query: {error}"))?;
        let mut part_stmt = conn
            .prepare(&format!(
                "SELECT
                    CASE WHEN length(CAST(data AS BLOB)) <= {MAX_METADATA_FILE_BYTES}
                         THEN CAST(data AS TEXT) ELSE NULL END,
                    length(CAST(data AS BLOB))
                 FROM part
                 WHERE session_id = ?1 AND message_id = ?2
                 ORDER BY time_created ASC
                 LIMIT {}",
                SESSION_MESSAGE_PREVIEW_MAX_MESSAGES + 1
            ))
            .map_err(|error| format!("Failed to prepare OpenCode part query: {error}"))?;
        let mut messages = Vec::with_capacity(rowids.len());
        let mut truncated = false;
        for rowid in rowids {
            if is_cancelled() {
                return Err("Session message page was cancelled".to_string());
            }
            let header = header_stmt
                .query_row(rusqlite::params![session_id, rowid], |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, Option<String>>(1)?,
                        row.get::<_, Option<String>>(2)?,
                        row.get::<_, Option<i64>>(3)?,
                    ))
                })
                .optional()
                .map_err(|error| format!("Failed to query OpenCode message: {error}"))?;
            let Some((created_ts, message_id, data, data_bytes)) = header else {
                truncated = true;
                messages.push(None);
                continue;
            };
            let Some(message_id) = message_id else {
                truncated = true;
                messages.push(None);
                continue;
            };
            truncated |= data_bytes.is_some_and(|bytes| bytes > MAX_METADATA_FILE_BYTES as i64);
            let mut role = data
                .as_deref()
                .and_then(|data| serde_json::from_str::<Value>(data).ok())
                .and_then(|value| value.get("role").and_then(Value::as_str).map(str::to_owned))
                .unwrap_or_else(|| "unknown".to_string());
            truncated |= truncate_string_utf8(&mut role, SESSION_MESSAGE_PREVIEW_MAX_ROLE_BYTES);
            let (content, content_truncated) = load_opencode_sqlite_parts_preview(
                &mut part_stmt,
                &session_id,
                &message_id,
                is_cancelled,
            )?;
            truncated |= content_truncated;
            messages.push((!content.trim().is_empty()).then_some(SessionMessage {
                role,
                content,
                ts: Some(created_ts),
            }));
        }
        Ok((messages, truncated))
    })
}

fn load_opencode_sqlite_parts_preview(
    stmt: &mut rusqlite::Statement<'_>,
    session_id: &str,
    message_id: &str,
    is_cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<(String, bool), String> {
    let rows = stmt
        .query_map(rusqlite::params![session_id, message_id], |row| {
            Ok((
                row.get::<_, Option<String>>(0)?,
                row.get::<_, Option<i64>>(1)?,
            ))
        })
        .map_err(|error| format!("Failed to query message parts: {error}"))?;
    let mut content = String::new();
    let mut truncated = false;
    for (index, row) in rows.enumerate() {
        if is_cancelled() {
            return Err("Session message preview was cancelled".to_string());
        }
        if index >= SESSION_MESSAGE_PREVIEW_MAX_MESSAGES {
            truncated = true;
            break;
        }
        let (data, data_bytes) =
            row.map_err(|error| format!("Failed to decode message part: {error}"))?;
        let Some(data) = data else {
            truncated = true;
            continue;
        };
        truncated |= data_bytes.is_some_and(|bytes| bytes > MAX_METADATA_FILE_BYTES as i64);
        let Ok(value) = serde_json::from_str::<Value>(&data) else {
            continue;
        };
        let Some(part) = extract_part_text(&value) else {
            continue;
        };
        if !content.is_empty()
            && append_utf8_bounded(
                &mut content,
                "\n",
                SESSION_MESSAGE_PREVIEW_MAX_MESSAGE_BYTES,
            )
        {
            truncated = true;
            break;
        }
        if append_utf8_bounded(
            &mut content,
            &part,
            SESSION_MESSAGE_PREVIEW_MAX_MESSAGE_BYTES,
        ) || content.len() >= SESSION_MESSAGE_PREVIEW_MAX_MESSAGE_BYTES
        {
            truncated = true;
            break;
        }
    }
    Ok((content, truncated))
}

/// Search OpenCode sessions (file-based or SQLite) for `needle` (case-insensitive).
#[allow(dead_code)]
pub fn search_sessions(metas: &[&SessionMeta], needle: &str) -> Vec<SessionSearchHit> {
    search_sessions_cancellable(metas, needle, &|| false).unwrap_or_default()
}

pub(crate) fn search_sessions_cancellable(
    metas: &[&SessionMeta],
    needle: &str,
    is_cancelled: &(dyn Fn() -> bool + Sync),
) -> Option<Vec<SessionSearchHit>> {
    let mut hits = Vec::new();
    for meta in metas {
        if is_cancelled() {
            return None;
        }
        let Some(source) = meta.source_path.as_deref() else {
            continue;
        };
        let hit = if source.starts_with("sqlite:") {
            search_session_sqlite(meta, needle, is_cancelled)
        } else {
            search_session_files(meta, needle, is_cancelled)
        };
        if is_cancelled() {
            return None;
        }
        if let Some(hit) = hit {
            hits.push(hit);
        }
    }
    Some(hits)
}

const MAX_SEARCH_SNIPPETS: usize = 5;

fn search_session_files(
    meta: &SessionMeta,
    needle: &str,
    is_cancelled: &(dyn Fn() -> bool + Sync),
) -> Option<SessionSearchHit> {
    if is_cancelled() {
        return None;
    }
    let source_path = meta.source_path.as_deref()?;
    let msg_dir = Path::new(source_path);
    if !msg_dir.is_dir() {
        return None;
    }
    let storage = msg_dir.parent().and_then(|p| p.parent())?;
    let mut entries: Vec<(i64, SearchSnippet)> = Vec::new();

    let _ = visit_json_files_streaming(msg_dir, is_cancelled, &mut |msg_path| {
        let data = match read_to_string_cancellable(msg_path, is_cancelled) {
            Ok(Some(data)) => data,
            Ok(None) => return ControlFlow::Break(()),
            Err(_) => return ControlFlow::Continue(()),
        };
        let value: Value = match serde_json::from_str(&data) {
            Ok(v) => v,
            Err(_) => return ControlFlow::Continue(()),
        };
        let msg_id = match value.get("id").and_then(Value::as_str) {
            Some(id) => id.to_string(),
            None => return ControlFlow::Continue(()),
        };
        let role = value
            .get("role")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_string();
        let created_ts = value
            .get("time")
            .and_then(|t| t.get("created"))
            .and_then(parse_timestamp_to_ms)
            .unwrap_or(0);
        let part_dir = storage.join("part").join(&msg_id);
        let Some(text) = collect_parts_text_cancellable(&part_dir, is_cancelled) else {
            return ControlFlow::Break(());
        };
        if text.trim().is_empty() {
            return ControlFlow::Continue(());
        }
        match build_snippet_cancellable(&text, needle, is_cancelled) {
            Ok(Some(snippet)) => {
                entries.push((created_ts, SearchSnippet { role, snippet }));
                entries.sort_by_key(|(timestamp, _)| *timestamp);
                entries.truncate(MAX_SEARCH_SNIPPETS);
            }
            Ok(None) => {}
            Err(_) => return ControlFlow::Break(()),
        }
        ControlFlow::Continue(())
    })?;
    if is_cancelled() {
        return None;
    }
    let snippets: Vec<SearchSnippet> = entries.into_iter().map(|(_, snippet)| snippet).collect();
    if snippets.is_empty() {
        return None;
    }
    Some(SessionSearchHit {
        provider_id: PROVIDER_ID.to_string(),
        session_id: meta.session_id.clone(),
        source_path: source_path.to_string(),
        snippets,
    })
}

fn search_session_sqlite(
    meta: &SessionMeta,
    needle: &str,
    is_cancelled: &(dyn Fn() -> bool + Sync),
) -> Option<SessionSearchHit> {
    if is_cancelled() {
        return None;
    }
    let source_path = meta.source_path.as_deref()?;
    let (db_path, session_id) = parse_sqlite_source(source_path)?;
    let conn = Connection::open_with_flags(
        &db_path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .ok()?;
    let snippets = with_sqlite_cancellation(&conn, is_cancelled, || {
        if sqlite_session_uses_v2(&conn, &session_id) {
            return search_session_sqlite_v2(&conn, &session_id, needle, is_cancelled);
        }
        let mut msg_stmt = conn
            .prepare(
                "SELECT id, time_created, data FROM message
                 WHERE session_id = ?1 AND length(CAST(data AS BLOB)) <= ?2
                 ORDER BY time_created ASC",
            )
            .ok()?;
        let msg_rows = msg_stmt
            .query_map(
                rusqlite::params![session_id.as_str(), MAX_METADATA_FILE_BYTES as i64],
                |row| {
                    let id: String = row.get(0)?;
                    let ts: i64 = row.get(1)?;
                    let data: String = row.get(2)?;
                    Ok((id, ts, data))
                },
            )
            .ok()?;
        let mut part_stmt = conn
            .prepare(
                "SELECT data FROM part
                 WHERE session_id = ?1 AND message_id = ?2
                   AND length(CAST(data AS BLOB)) <= ?3
                 ORDER BY time_created ASC",
            )
            .ok()?;
        let mut snippets: Vec<SearchSnippet> = Vec::new();
        for row in msg_rows.flatten() {
            if is_cancelled() {
                return None;
            }
            let (msg_id, _ts, data) = row;
            let msg_value: Value = match serde_json::from_str(&data) {
                Ok(v) => v,
                Err(_) => continue,
            };
            let role = msg_value
                .get("role")
                .and_then(Value::as_str)
                .unwrap_or("unknown")
                .to_string();
            let mut text = String::new();
            let part_rows = part_stmt
                .query_map(
                    rusqlite::params![
                        session_id.as_str(),
                        msg_id.as_str(),
                        MAX_METADATA_FILE_BYTES as i64
                    ],
                    |row| row.get::<_, String>(0),
                )
                .ok()?;
            for part_data in part_rows.flatten() {
                if is_cancelled() {
                    return None;
                }
                let part_value: Value = match serde_json::from_str(&part_data) {
                    Ok(v) => v,
                    Err(_) => continue,
                };
                if let Some(part) = extract_part_text(&part_value) {
                    if !text.is_empty() && text.len() < MAX_METADATA_FILE_BYTES {
                        text.push('\n');
                    }
                    for ch in part.chars() {
                        if text.len().saturating_add(ch.len_utf8()) > MAX_METADATA_FILE_BYTES {
                            break;
                        }
                        text.push(ch);
                    }
                    if text.len() >= MAX_METADATA_FILE_BYTES {
                        break;
                    }
                }
            }
            if text.trim().is_empty() {
                continue;
            }
            if let Some(snippet) = build_snippet_cancellable(&text, needle, is_cancelled).ok()? {
                snippets.push(SearchSnippet { role, snippet });
                if snippets.len() >= MAX_SEARCH_SNIPPETS {
                    break;
                }
            }
        }
        Some(snippets)
    })?;
    if is_cancelled() {
        return None;
    }
    if snippets.is_empty() {
        return None;
    }
    Some(SessionSearchHit {
        provider_id: PROVIDER_ID.to_string(),
        session_id: meta.session_id.clone(),
        source_path: source_path.to_string(),
        snippets,
    })
}

pub fn delete_session(storage: &Path, path: &Path, session_id: &str) -> Result<bool, String> {
    if path.file_name().and_then(|name| name.to_str()) != Some(session_id) {
        return Err(format!(
            "OpenCode session path does not match session ID: expected {session_id}, found {}",
            path.display()
        ));
    }

    let mut message_files = Vec::new();
    collect_json_files(path, &mut message_files);

    let mut message_ids = Vec::new();
    for message_path in &message_files {
        let data = match std::fs::read_to_string(message_path) {
            Ok(data) => data,
            Err(_) => continue,
        };
        let value: Value = match serde_json::from_str(&data) {
            Ok(value) => value,
            Err(_) => continue,
        };
        if let Some(message_id) = value.get("id").and_then(Value::as_str) {
            message_ids.push(message_id.to_string());
        }
    }

    for message_id in &message_ids {
        let part_dir = storage.join("part").join(message_id);
        remove_dir_all_if_exists(&part_dir).map_err(|e| {
            format!(
                "Failed to delete OpenCode part directory {}: {e}",
                part_dir.display()
            )
        })?;
    }

    let session_diff_path = storage
        .join("session_diff")
        .join(format!("{session_id}.json"));
    remove_file_if_exists(&session_diff_path).map_err(|e| {
        format!(
            "Failed to delete OpenCode session diff {}: {e}",
            session_diff_path.display()
        )
    })?;

    remove_dir_all_if_exists(path).map_err(|e| {
        format!(
            "Failed to delete OpenCode message directory {}: {e}",
            path.display()
        )
    })?;

    if let Some(session_file) = find_session_file(storage, session_id) {
        remove_file_if_exists(&session_file).map_err(|e| {
            format!(
                "Failed to delete OpenCode session file {}: {e}",
                session_file.display()
            )
        })?;
    }

    Ok(true)
}

/// Delete a session from the OpenCode SQLite database.
pub fn delete_session_sqlite(session_id: &str, source: &str) -> Result<bool, String> {
    let (db_path, ref_session_id) = parse_sqlite_source(source)
        .ok_or_else(|| format!("Invalid SQLite source reference: {source}"))?;
    let db_path = db_path
        .canonicalize()
        .map_err(|e| format!("Failed to canonicalize SQLite database path: {e}"))?;
    let expected_db_path = get_opencode_db_path()
        .canonicalize()
        .map_err(|e| format!("Failed to canonicalize expected OpenCode database path: {e}"))?;

    if ref_session_id != session_id {
        return Err(format!(
            "OpenCode SQLite session ID mismatch: expected {session_id}, found {ref_session_id}"
        ));
    }
    if db_path != expected_db_path {
        return Err("SQLite path does not match expected OpenCode database".to_string());
    }

    let conn =
        Connection::open(&db_path).map_err(|e| format!("Failed to open OpenCode database: {e}"))?;

    let schema = detect_schema(&conn);

    let tx = conn
        .unchecked_transaction()
        .map_err(|e| format!("Failed to begin transaction: {e}"))?;

    let deleted = match schema {
        OpenCodeSchema::V2 => {
            tx.execute(
                "DELETE FROM session_message WHERE session_id = ?1",
                [session_id],
            )
            .map_err(|e| format!("Failed to delete OpenCode V2 messages: {e}"))?;

            // Best-effort cleanup of auxiliary V2 tables whose schema may evolve
            for child in [
                "session_part",
                "session_pending",
                "session_inbox",
                "instruction_entry",
                "instruction_state",
            ] {
                if sqlite_table_exists(&tx, child) {
                    let _ = tx.execute(
                        &format!("DELETE FROM {child} WHERE session_id = ?1"),
                        [session_id],
                    );
                }
            }
            if sqlite_table_exists(&tx, "event_sequence") {
                let _ = tx.execute(
                    "DELETE FROM event_sequence WHERE aggregate_id = ?1",
                    [session_id],
                );
            }
            let mut deleted_count = tx
                .execute("DELETE FROM session_v2 WHERE id = ?1", [session_id])
                .map_err(|e| format!("Failed to delete OpenCode V2 session: {e}"))?;

            // Also clean up legacy V1 tables if present (for mixed databases or migrated sessions)
            if sqlite_table_exists(&tx, "session") {
                if sqlite_table_exists(&tx, "part") {
                    tx.execute("DELETE FROM part WHERE session_id = ?1", [session_id])
                        .map_err(|e| format!("Failed to delete OpenCode parts: {e}"))?;
                }
                if sqlite_table_exists(&tx, "message") {
                    tx.execute("DELETE FROM message WHERE session_id = ?1", [session_id])
                        .map_err(|e| format!("Failed to delete OpenCode messages: {e}"))?;
                }
                let v1_deleted = tx
                    .execute("DELETE FROM session WHERE id = ?1", [session_id])
                    .map_err(|e| format!("Failed to delete OpenCode legacy session: {e}"))?;
                deleted_count += v1_deleted;
            }

            deleted_count
        }
        OpenCodeSchema::V1 => {
            if sqlite_table_exists(&tx, "part") {
                tx.execute("DELETE FROM part WHERE session_id = ?1", [session_id])
                    .map_err(|e| format!("Failed to delete OpenCode parts: {e}"))?;
            }
            if sqlite_table_exists(&tx, "message") {
                tx.execute("DELETE FROM message WHERE session_id = ?1", [session_id])
                    .map_err(|e| format!("Failed to delete OpenCode messages: {e}"))?;
            }
            tx.execute("DELETE FROM session WHERE id = ?1", [session_id])
                .map_err(|e| format!("Failed to delete OpenCode session: {e}"))?
        }
    };

    tx.commit()
        .map_err(|e| format!("Failed to commit session deletion: {e}"))?;

    Ok(deleted > 0)
}

fn parse_session_cancellable(
    storage: &Path,
    path: &Path,
    is_cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<Option<SessionMeta>, cache::StreamScanStop> {
    let data = match read_to_string_cancellable(path, is_cancelled) {
        Ok(Some(data)) => data,
        Ok(None) => return Err(cache::StreamScanStop::Cancelled),
        Err(error) if error.kind() == std::io::ErrorKind::FileTooLarge => {
            let prefix = read_prefix_cancellable(path, MAX_METADATA_LINE_BYTES, is_cancelled)
                .map_err(|error| {
                    log::warn!(
                        "authoritative oversized OpenCode metadata fallback failed at {}: {error}",
                        path.display()
                    );
                    cache::StreamScanStop::Incomplete
                })?
                .ok_or(cache::StreamScanStop::Cancelled)?;
            return Ok(Some(parse_session_lightweight(
                storage,
                path,
                &prefix,
                is_cancelled,
            )));
        }
        Err(error) => {
            log::warn!(
                "authoritative OpenCode metadata read failed at {}: {error}",
                path.display()
            );
            return Err(cache::StreamScanStop::Incomplete);
        }
    };
    if is_cancelled() {
        return Err(cache::StreamScanStop::Cancelled);
    }
    let value: Value = match serde_json::from_str(&data) {
        Ok(value) => value,
        Err(_) => return Ok(None),
    };
    let Some(session_id) = value.get("id").and_then(Value::as_str).map(str::to_string) else {
        return Ok(None);
    };
    let title = value
        .get("title")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    let directory = value
        .get("directory")
        .and_then(Value::as_str)
        .map(str::to_string);
    let created_at = value
        .get("time")
        .and_then(|time| time.get("created"))
        .and_then(parse_timestamp_to_ms);
    let updated_at = value
        .get("time")
        .and_then(|time| time.get("updated"))
        .and_then(parse_timestamp_to_ms);
    let has_title = title.is_some();
    let display_title = title.or_else(|| directory.as_deref().and_then(path_basename));
    let summary = if has_title {
        display_title.clone()
    } else {
        match get_first_user_summary_streaming(storage, &session_id, is_cancelled) {
            Some(summary) if Some(&summary) == display_title.as_ref() => None,
            other => other,
        }
    };
    if is_cancelled() {
        return Err(cache::StreamScanStop::Cancelled);
    }
    Ok(Some(SessionMeta {
        provider_id: PROVIDER_ID.to_string(),
        session_id: session_id.clone(),
        title: display_title,
        summary,
        project_dir: directory,
        created_at,
        source_mtime_ns: None,
        last_active_at: updated_at.or(created_at),
        source_path: Some(
            storage
                .join("message")
                .join(&session_id)
                .to_string_lossy()
                .into_owned(),
        ),
        resume_command: Some(format!("opencode session resume {session_id}")),
        usage: None,
    }))
}

fn parse_session_lightweight(
    storage: &Path,
    path: &Path,
    prefix: &str,
    is_cancelled: &(dyn Fn() -> bool + Sync),
) -> SessionMeta {
    let session_id = extract_json_value(prefix, "id")
        .and_then(|value| value.as_str().map(str::to_owned))
        .or_else(|| {
            path.file_stem()
                .and_then(|value| value.to_str())
                .map(str::to_owned)
        })
        .unwrap_or_else(|| path.to_string_lossy().into_owned());
    let explicit_title = extract_json_value(prefix, "title")
        .and_then(|value| value.as_str().map(str::to_owned))
        .filter(|value| !value.is_empty());
    let directory =
        extract_json_value(prefix, "directory").and_then(|value| value.as_str().map(str::to_owned));
    let provider_created_at =
        extract_json_value(prefix, "created").and_then(|value| parse_timestamp_to_ms(&value));
    let provider_updated_at =
        extract_json_value(prefix, "updated").and_then(|value| parse_timestamp_to_ms(&value));
    let fallback_time = file_modified_ms(path);
    let updated_at = provider_updated_at.or(fallback_time);
    let created_at = provider_created_at
        .or(provider_updated_at)
        .or(fallback_time);
    let display_title = explicit_title
        .clone()
        .or_else(|| directory.as_deref().and_then(path_basename))
        .or_else(|| {
            path.file_stem()
                .and_then(|value| value.to_str())
                .map(str::to_owned)
        });
    let summary = if explicit_title.is_some() {
        display_title.clone()
    } else {
        get_first_user_summary_streaming(storage, &session_id, is_cancelled)
            .filter(|summary| Some(summary) != display_title.as_ref())
    };
    SessionMeta {
        provider_id: PROVIDER_ID.to_string(),
        session_id: session_id.clone(),
        title: display_title,
        summary,
        project_dir: directory,
        created_at,
        source_mtime_ns: None,
        last_active_at: updated_at.or(created_at),
        source_path: Some(
            storage
                .join("message")
                .join(&session_id)
                .to_string_lossy()
                .into_owned(),
        ),
        resume_command: Some(format!("opencode session resume {session_id}")),
        usage: None,
    }
}

fn extract_json_value(input: &str, key: &str) -> Option<Value> {
    let needle = format!("\"{key}\"");
    for (offset, _) in input.match_indices(&needle) {
        let tail = input.get(offset + needle.len()..)?;
        let value_start = tail.find(':')? + 1;
        let mut deserializer = serde_json::Deserializer::from_str(tail[value_start..].trim_start());
        if let Ok(value) = Value::deserialize(&mut deserializer) {
            return Some(value);
        }
    }
    None
}

fn get_first_user_summary_streaming(
    storage: &Path,
    session_id: &str,
    is_cancelled: &(dyn Fn() -> bool + Sync),
) -> Option<String> {
    let mut first: Option<(i64, String)> = None;
    let message_dir = storage.join("message").join(session_id);
    let outcome = visit_json_files_streaming(&message_dir, is_cancelled, &mut |path| {
        let Some(data) = read_to_string_cancellable(path, is_cancelled)
            .ok()
            .flatten()
        else {
            return ControlFlow::Continue(());
        };
        let Ok(value) = serde_json::from_str::<Value>(&data) else {
            return ControlFlow::Continue(());
        };
        if value.get("role").and_then(Value::as_str) != Some("user") {
            return ControlFlow::Continue(());
        }
        let Some(message_id) = value.get("id").and_then(Value::as_str) else {
            return ControlFlow::Continue(());
        };
        let timestamp = value
            .get("time")
            .and_then(|time| time.get("created"))
            .and_then(parse_timestamp_to_ms)
            .unwrap_or(0);
        let candidate = (timestamp, message_id.to_string());
        if first.as_ref().is_none_or(|current| candidate < *current) {
            first = Some(candidate);
        }
        ControlFlow::Continue(())
    });
    if outcome.is_none() || is_cancelled() {
        return None;
    }
    let (_, message_id) = first?;
    let mut text = String::new();
    let part_dir = storage.join("part").join(message_id);
    let outcome = visit_json_files_streaming(&part_dir, is_cancelled, &mut |path| {
        let Some(data) = read_to_string_cancellable(path, is_cancelled)
            .ok()
            .flatten()
        else {
            return ControlFlow::Continue(());
        };
        let Ok(value) = serde_json::from_str::<Value>(&data) else {
            return ControlFlow::Continue(());
        };
        if let Some(part) = extract_part_text(&value) {
            if !text.is_empty() {
                text.push('\n');
            }
            text.extend(
                part.chars()
                    .take(161usize.saturating_sub(text.chars().count())),
            );
        }
        if text.chars().count() >= 161 {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    });
    if outcome.is_none() || is_cancelled() || text.trim().is_empty() {
        None
    } else {
        Some(truncate_summary(&text, 160))
    }
}

/// `None` means cancellation; `Break` propagates a successful bounded early
/// stop through every recursion level.
fn visit_json_files_streaming(
    root: &Path,
    is_cancelled: &(dyn Fn() -> bool + Sync),
    on_file: &mut dyn FnMut(&Path) -> ControlFlow<()>,
) -> Option<ControlFlow<()>> {
    if is_cancelled() {
        return None;
    }
    let entries = match std::fs::read_dir(root) {
        Ok(entries) => entries,
        Err(_) => return Some(ControlFlow::Continue(())),
    };
    for entry in entries.flatten() {
        if is_cancelled() {
            return None;
        }
        let path = entry.path();
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            if visit_json_files_streaming(&path, is_cancelled, on_file)?.is_break() {
                return Some(ControlFlow::Break(()));
            }
        } else if path.extension().and_then(|value| value.to_str()) == Some("json")
            && on_file(&path).is_break()
        {
            return Some(ControlFlow::Break(()));
        }
    }
    Some(ControlFlow::Continue(()))
}

/// Collect text content from all parts in a part directory.
fn extract_part_text(part_value: &Value) -> Option<String> {
    match part_value.get("type").and_then(Value::as_str) {
        Some("text") => part_value
            .get("text")
            .and_then(Value::as_str)
            .filter(|t| !t.trim().is_empty())
            .map(|t| t.to_string()),
        Some("tool") => {
            let tool = part_value
                .get("name")
                .or_else(|| part_value.get("tool"))
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            Some(format!("[Tool: {tool}]"))
        }
        _ => None,
    }
}

fn collect_parts_text_cancellable(
    part_dir: &Path,
    is_cancelled: &(dyn Fn() -> bool + Sync),
) -> Option<String> {
    if !part_dir.is_dir() {
        return Some(String::new());
    }
    let mut text = String::new();
    let _ = visit_json_files_streaming(part_dir, is_cancelled, &mut |part_path| {
        let data = match read_to_string_cancellable(part_path, is_cancelled) {
            Ok(Some(data)) => data,
            Ok(None) => return ControlFlow::Break(()),
            Err(_) => return ControlFlow::Continue(()),
        };
        let value: Value = match serde_json::from_str(&data) {
            Ok(value) => value,
            Err(_) => return ControlFlow::Continue(()),
        };
        if let Some(part) = extract_part_text(&value) {
            if !text.is_empty() && text.len() < MAX_METADATA_FILE_BYTES {
                text.push('\n');
            }
            for ch in part.chars() {
                if text.len().saturating_add(ch.len_utf8()) > MAX_METADATA_FILE_BYTES {
                    return ControlFlow::Break(());
                }
                text.push(ch);
            }
        }
        ControlFlow::Continue(())
    })?;
    if is_cancelled() {
        None
    } else {
        Some(text)
    }
}

fn collect_json_files(root: &Path, files: &mut Vec<PathBuf>) {
    if !root.exists() {
        return;
    }

    let entries = match std::fs::read_dir(root) {
        Ok(entries) => entries,
        Err(_) => return,
    };

    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_json_files(&path, files);
        } else if path.extension().and_then(|ext| ext.to_str()) == Some("json") {
            files.push(path);
        }
    }
}

fn find_session_file(storage: &Path, session_id: &str) -> Option<PathBuf> {
    let session_root = storage.join("session");
    let mut files = Vec::new();
    collect_json_files(&session_root, &mut files);
    let expected = format!("{session_id}.json");

    files
        .into_iter()
        .find(|path| path.file_name().and_then(|name| name.to_str()) == Some(expected.as_str()))
}

fn remove_file_if_exists(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}

fn remove_dir_all_if_exists(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_dir_all(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;
    use std::sync::{Mutex, OnceLock};
    use tempfile::tempdir;

    fn opencode_env_lock() -> &'static Mutex<()> {
        static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        LOCK.get_or_init(|| Mutex::new(()))
    }

    fn create_sqlite_schema(conn: &Connection) {
        conn.execute_batch(
            "
            PRAGMA foreign_keys = ON;
            CREATE TABLE session (
                id TEXT PRIMARY KEY,
                title TEXT NOT NULL,
                directory TEXT NOT NULL,
                time_created INTEGER NOT NULL,
                time_updated INTEGER NOT NULL
            );
            CREATE TABLE message (
                id TEXT PRIMARY KEY,
                session_id TEXT NOT NULL,
                time_created INTEGER NOT NULL,
                time_updated INTEGER NOT NULL DEFAULT 0,
                data TEXT NOT NULL,
                FOREIGN KEY(session_id) REFERENCES session(id) ON DELETE CASCADE
            );
            CREATE TABLE part (
                id TEXT PRIMARY KEY,
                session_id TEXT NOT NULL,
                message_id TEXT NOT NULL,
                time_created INTEGER NOT NULL,
                data TEXT NOT NULL,
                FOREIGN KEY(session_id) REFERENCES session(id) ON DELETE CASCADE,
                FOREIGN KEY(message_id) REFERENCES message(id) ON DELETE CASCADE
            );
            ",
        )
        .expect("create sqlite schema");
    }

    #[test]
    fn oversized_sqlite_message_metadata_does_not_hide_valid_parts() {
        let temp = tempdir().expect("tempdir");
        let db_path = temp.path().join("opencode.db");
        let conn = Connection::open(&db_path).expect("database");
        create_sqlite_schema(&conn);
        conn.execute(
            "INSERT INTO session (id, title, directory, time_created, time_updated)
             VALUES ('ses_1', 'Session', '/tmp/project', 1, 1)",
            [],
        )
        .expect("session");
        let oversized_data = serde_json::json!({
            "role": "user",
            "padding": "x".repeat(MAX_METADATA_FILE_BYTES + 1),
        })
        .to_string();
        conn.execute(
            "INSERT INTO message (id, session_id, time_created, data)
             VALUES ('msg_1', 'ses_1', 1, ?1)",
            [&oversized_data],
        )
        .expect("message");
        let rowid: i64 = conn
            .query_row("SELECT rowid FROM message WHERE id = 'msg_1'", [], |row| {
                row.get(0)
            })
            .expect("message rowid");
        conn.execute(
            "INSERT INTO part (id, session_id, message_id, time_created, data)
             VALUES ('part_1', 'ses_1', 'msg_1', 1,
                     '{\"type\":\"text\",\"text\":\"still visible\"}')",
            [],
        )
        .expect("part");
        drop(conn);
        let source = format!("sqlite:{}:ses_1", db_path.display());

        let (messages, truncated) = load_transcript_sqlite_messages(&source, &[rowid], &|| false)
            .expect("load transcript page");

        assert!(truncated);
        assert_eq!(messages.len(), 1);
        let message = messages[0].as_ref().expect("valid part-backed message");
        assert_eq!(message.role, "unknown");
        assert_eq!(message.content, "still visible");
    }

    #[test]
    fn sqlite_stream_emits_owned_rows_and_observes_cancellation() {
        let conn = Connection::open_in_memory().expect("database");
        create_sqlite_schema(&conn);
        for index in 0..3 {
            conn.execute(
                "INSERT INTO session (id, title, directory, time_created, time_updated)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                rusqlite::params![
                    format!("ses_{index}"),
                    format!("title-{index}"),
                    "/tmp/project",
                    index,
                    index + 10
                ],
            )
            .expect("insert");
        }
        assert!(sqlite_stream_decodable_contains(&conn, ":memory:", "ses_1").expect("decode"));
        assert!(!sqlite_stream_decodable_contains(&conn, ":memory:", "missing").expect("decode"));

        let mut json_ids = Vec::new();
        let mut duplicates = 0;
        assert!(emit_json_with_sqlite_precedence(
            Some(&conn),
            ":memory:",
            SessionMeta {
                provider_id: PROVIDER_ID.to_string(),
                session_id: "ses_1".to_string(),
                ..SessionMeta::default()
            },
            &mut |meta| {
                json_ids.push(meta.session_id);
                ControlFlow::Continue(())
            },
            &mut duplicates,
        )
        .expect("duplicate lookup")
        .is_continue());
        let _ = emit_json_with_sqlite_precedence(
            Some(&conn),
            ":memory:",
            SessionMeta {
                provider_id: PROVIDER_ID.to_string(),
                session_id: "json-only".to_string(),
                ..SessionMeta::default()
            },
            &mut |meta| {
                json_ids.push(meta.session_id);
                ControlFlow::Continue(())
            },
            &mut duplicates,
        );
        assert_eq!(duplicates, 1);
        assert_eq!(json_ids, vec!["json-only"]);

        let cancelled = std::sync::atomic::AtomicBool::new(false);
        let mut ids = Vec::new();
        let mut stats = cache::StreamScanStats::default();
        let result = stream_sqlite_sessions(
            &conn,
            &mut |meta| {
                ids.push(meta.session_id);
                cancelled.store(true, std::sync::atomic::Ordering::Release);
                ControlFlow::Continue(())
            },
            &|| cancelled.load(std::sync::atomic::Ordering::Acquire),
            &mut stats,
        );
        assert_eq!(result, Err(cache::StreamScanStop::Cancelled));
        assert_eq!(ids.len(), 1);
        assert_eq!(stats.emitted, 1);
    }

    #[test]
    fn sqlite_manifest_metadata_stays_bounded_to_the_session_table() {
        let conn = Connection::open_in_memory().expect("database");
        create_sqlite_schema(&conn);
        conn.execute(
            "INSERT INTO session (id, title, directory, time_created, time_updated)
             VALUES ('ses_watermark', 'Session', '/tmp/project', 1, 100)",
            [],
        )
        .expect("session");
        conn.execute(
            "INSERT INTO message (
                 id, session_id, time_created, time_updated, data
             ) VALUES (
                 'msg_watermark', 'ses_watermark', 60, 200, '{}'
             )",
            [],
        )
        .expect("message");

        let mut rows = Vec::new();
        let mut stats = cache::StreamScanStats::default();
        stream_sqlite_sessions(
            &conn,
            &mut |meta| {
                rows.push(meta);
                ControlFlow::Continue(())
            },
            &|| false,
            &mut stats,
        )
        .expect("stream");

        assert_eq!(rows.len(), 1);
        assert_eq!(
            rows[0].source_mtime_ns,
            Some(100),
            "Phase A must reuse the session row instead of aggregating the full message table"
        );

        let sql = sqlite_session_metadata_query(&conn, false).expect("metadata query");
        let plan = conn
            .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
            .expect("plan statement")
            .query_map([], |row| row.get::<_, String>(3))
            .expect("plan rows")
            .collect::<Result<Vec<_>, _>>()
            .expect("decode plan");
        assert!(
            plan.iter().all(|step| !step.contains("message")),
            "Phase A query plan must not scan or materialize message: {plan:?}"
        );
    }

    #[test]
    fn sqlite_stream_bounds_text_before_row_decode_and_rejects_bad_schema() {
        let conn = Connection::open_in_memory().expect("database");
        create_sqlite_schema(&conn);
        let oversized = "x".repeat(MAX_METADATA_LINE_BYTES + 1);
        conn.execute(
            "INSERT INTO session (id, title, directory, time_created, time_updated)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            rusqlite::params![
                "ses_bounded",
                oversized.as_str(),
                oversized.as_str(),
                1_i64,
                2_i64
            ],
        )
        .expect("insert");
        let mut rows = Vec::new();
        let mut stats = cache::StreamScanStats::default();
        stream_sqlite_sessions(
            &conn,
            &mut |meta| {
                rows.push(meta);
                ControlFlow::Continue(())
            },
            &|| false,
            &mut stats,
        )
        .expect("stream");
        assert_eq!(rows.len(), 1);
        assert!(rows[0].title.is_none());
        assert!(rows[0].project_dir.is_none());

        let malformed = Connection::open_in_memory().expect("database");
        malformed
            .execute_batch("CREATE TABLE session (id TEXT);")
            .expect("schema");
        let mut stats = cache::StreamScanStats::default();
        assert_eq!(
            stream_sqlite_sessions(
                &malformed,
                &mut |_| ControlFlow::Continue(()),
                &|| false,
                &mut stats,
            ),
            Err(cache::StreamScanStop::Incomplete)
        );
    }

    #[test]
    fn delete_session_removes_session_diff_messages_and_parts() {
        let temp = tempdir().expect("tempdir");
        let storage = temp.path();
        let project_id = "project-123";
        let session_id = "ses_123";
        let session_dir = storage.join("session").join(project_id);
        let message_dir = storage.join("message").join(session_id);
        let session_diff = storage
            .join("session_diff")
            .join(format!("{session_id}.json"));
        let part_dir = storage.join("part").join("msg_1");
        let session_file = session_dir.join(format!("{session_id}.json"));

        std::fs::create_dir_all(&session_dir).expect("create session dir");
        std::fs::create_dir_all(&message_dir).expect("create message dir");
        std::fs::create_dir_all(&part_dir).expect("create part dir");
        std::fs::create_dir_all(storage.join("project")).expect("create project dir");
        std::fs::create_dir_all(storage.join("session_diff")).expect("create session diff dir");

        std::fs::write(
            &session_file,
            format!(
                r#"{{
                  "id": "{session_id}",
                  "projectID": "{project_id}",
                  "directory": "/tmp/project",
                  "time": {{ "created": 1, "updated": 2 }}
                }}"#
            ),
        )
        .expect("write session file");
        std::fs::write(
            message_dir.join("msg_1.json"),
            format!(r#"{{"id":"msg_1","sessionID":"{session_id}","role":"user"}}"#),
        )
        .expect("write message file");
        std::fs::write(
            part_dir.join("prt_1.json"),
            r#"{"id":"prt_1","messageID":"msg_1"}"#,
        )
        .expect("write part file");
        std::fs::write(&session_diff, "[]").expect("write session diff");
        std::fs::write(
            storage.join("project").join(format!("{project_id}.json")),
            r#"{"id":"project-123"}"#,
        )
        .expect("write project file");

        delete_session(storage, &message_dir, session_id).expect("delete session");

        assert!(!session_file.exists());
        assert!(!message_dir.exists());
        assert!(!session_diff.exists());
        assert!(!part_dir.exists());
        assert!(storage
            .join("project")
            .join(format!("{project_id}.json"))
            .exists());
    }

    #[test]
    fn load_messages_includes_tool_parts() {
        let temp = tempdir().expect("tempdir");
        let storage = temp.path();
        let session_id = "ses_test";
        let msg_id = "msg_1";

        let msg_dir = storage.join("message").join(session_id);
        let part_dir = storage.join("part").join(msg_id);
        std::fs::create_dir_all(&msg_dir).expect("create msg dir");
        std::fs::create_dir_all(&part_dir).expect("create part dir");

        std::fs::write(
            msg_dir.join(format!("{msg_id}.json")),
            r#"{"id":"msg_1","role":"assistant","time":{"created":"2026-03-06T10:00:00Z"}}"#,
        )
        .expect("write msg");

        std::fs::write(
            part_dir.join("prt_1.json"),
            r#"{"id":"prt_1","type":"tool","tool":"bash","state":{"status":"completed","input":{"command":"ls"},"output":"file.txt"}}"#,
        )
        .expect("write tool part");

        std::fs::write(
            part_dir.join("prt_2.json"),
            r#"{"id":"prt_2","type":"text","text":"Here are the files."}"#,
        )
        .expect("write text part");

        let msgs = load_messages_cancellable(&msg_dir, &|| false).expect("load");
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0].role, "assistant");
        assert!(msgs[0].content.contains("[Tool: bash]"));
        assert!(msgs[0].content.contains("Here are the files."));
    }

    #[test]
    fn parse_sqlite_source_accepts_valid_references() {
        let parsed = parse_sqlite_source("sqlite:/tmp/opencode.db:ses_123").expect("valid source");

        assert_eq!(parsed.0, PathBuf::from("/tmp/opencode.db"));
        assert_eq!(parsed.1, "ses_123");
    }

    #[test]
    fn parse_sqlite_source_rejects_invalid_references() {
        assert!(parse_sqlite_source("/tmp/opencode.db:ses_123").is_none());
        assert!(parse_sqlite_source("sqlite:/tmp/opencode.db:msg_123").is_none());
        assert!(parse_sqlite_source("sqlite:/tmp/opencode.db").is_none());
    }
    #[test]
    fn load_messages_sqlite_reads_messages_and_parts() {
        let temp = tempdir().expect("tempdir");
        let db_path = temp.path().join("opencode.db");
        let conn = Connection::open(&db_path).expect("open sqlite db");
        create_sqlite_schema(&conn);

        conn.execute(
            "INSERT INTO session (id, title, directory, time_created, time_updated) VALUES (?1, ?2, ?3, ?4, ?5)",
            ("ses_1", "Session", "/tmp/project-a", 1000_i64, 3000_i64),
        )
        .expect("insert session");
        conn.execute(
            "INSERT INTO message (id, session_id, time_created, data) VALUES (?1, ?2, ?3, ?4)",
            ("msg_1", "ses_1", 1000_i64, r#"{"role":"user"}"#),
        )
        .expect("insert message 1");
        conn.execute(
            "INSERT INTO message (id, session_id, time_created, data) VALUES (?1, ?2, ?3, ?4)",
            ("msg_2", "ses_1", 2000_i64, r#"{"role":"assistant"}"#),
        )
        .expect("insert message 2");
        conn.execute(
            "INSERT INTO part (id, session_id, message_id, time_created, data) VALUES (?1, ?2, ?3, ?4, ?5)",
            ("prt_1", "ses_1", "msg_1", 1000_i64, r#"{"type":"text","text":"Hello"}"#),
        )
        .expect("insert part 1");
        conn.execute(
            "INSERT INTO part (id, session_id, message_id, time_created, data) VALUES (?1, ?2, ?3, ?4, ?5)",
            (
                "prt_2",
                "ses_1",
                "msg_2",
                2000_i64,
                r#"{"type":"tool","tool":"bash"}"#,
            ),
        )
        .expect("insert part 2");
        conn.execute(
            "INSERT INTO part (id, session_id, message_id, time_created, data) VALUES (?1, ?2, ?3, ?4, ?5)",
            (
                "prt_3",
                "ses_1",
                "msg_2",
                2001_i64,
                r#"{"type":"text","text":"Done"}"#,
            ),
        )
        .expect("insert part 3");
        drop(conn);

        let source = format!("sqlite:{}:ses_1", db_path.display());
        let messages =
            load_messages_sqlite_cancellable(&source, &|| false).expect("load sqlite messages");

        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0].role, "user");
        assert_eq!(messages[0].content, "Hello");
        assert_eq!(messages[0].ts, Some(1000));
        assert_eq!(messages[1].role, "assistant");
        assert_eq!(messages[1].content, "[Tool: bash]\nDone");
        assert_eq!(messages[1].ts, Some(2000));
    }

    #[test]
    fn delete_session_sqlite_removes_session() {
        let _guard = opencode_env_lock().lock().expect("lock");
        let temp = tempdir().expect("tempdir");
        let original_xdg = std::env::var_os("XDG_DATA_HOME");
        #[allow(deprecated)]
        std::env::set_var("XDG_DATA_HOME", temp.path());

        let base_dir = temp.path().join("opencode");
        std::fs::create_dir_all(&base_dir).expect("create base dir");
        let db_path = base_dir.join("opencode.db");
        let conn = Connection::open(&db_path).expect("open sqlite db");
        create_sqlite_schema(&conn);

        conn.execute(
            "INSERT INTO session (id, title, directory, time_created, time_updated) VALUES (?1, ?2, ?3, ?4, ?5)",
            ("ses_1", "Session", "/tmp/project-a", 1000_i64, 3000_i64),
        )
        .expect("insert session");
        conn.execute(
            "INSERT INTO message (id, session_id, time_created, data) VALUES (?1, ?2, ?3, ?4)",
            ("msg_1", "ses_1", 1000_i64, r#"{"role":"user"}"#),
        )
        .expect("insert message");
        conn.execute(
            "INSERT INTO part (id, session_id, message_id, time_created, data) VALUES (?1, ?2, ?3, ?4, ?5)",
            ("prt_1", "ses_1", "msg_1", 1000_i64, r#"{"type":"text","text":"Hello"}"#),
        )
        .expect("insert part");
        drop(conn);

        let source = format!("sqlite:{}:ses_1", db_path.display());
        let deleted = delete_session_sqlite("ses_1", &source).expect("delete sqlite session");
        assert!(deleted);

        let conn = Connection::open(&db_path).expect("re-open sqlite db");
        let remaining_sessions: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM session WHERE id = 'ses_1'",
                [],
                |row| row.get(0),
            )
            .expect("count sessions");
        let remaining_messages: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM message WHERE session_id = 'ses_1'",
                [],
                |row| row.get(0),
            )
            .expect("count messages");
        let remaining_parts: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM part WHERE session_id = 'ses_1'",
                [],
                |row| row.get(0),
            )
            .expect("count parts");

        assert_eq!(remaining_sessions, 0);
        assert_eq!(remaining_messages, 0);
        assert_eq!(remaining_parts, 0);

        #[allow(deprecated)]
        if let Some(value) = original_xdg {
            std::env::set_var("XDG_DATA_HOME", value);
        } else {
            std::env::remove_var("XDG_DATA_HOME");
        }
    }

    #[test]
    fn delete_session_sqlite_rejects_foreign_db_path() {
        let _guard = opencode_env_lock().lock().expect("lock");
        let temp = tempdir().expect("tempdir");
        let original_xdg = std::env::var_os("XDG_DATA_HOME");
        #[allow(deprecated)]
        std::env::set_var("XDG_DATA_HOME", temp.path());

        let expected_base_dir = temp.path().join("opencode");
        std::fs::create_dir_all(&expected_base_dir).expect("create expected base dir");
        let expected_db_path = expected_base_dir.join("opencode.db");
        Connection::open(&expected_db_path).expect("create expected sqlite db");

        let db_path = temp.path().join("foreign.db");
        let conn = Connection::open(&db_path).expect("open sqlite db");
        create_sqlite_schema(&conn);
        conn.execute(
            "INSERT INTO session (id, title, directory, time_created, time_updated) VALUES (?1, ?2, ?3, ?4, ?5)",
            ("ses_1", "Session", "/tmp/project", 1000_i64, 3000_i64),
        )
        .expect("insert session");
        drop(conn);

        let source = format!("sqlite:{}:ses_1", db_path.display());
        let err = delete_session_sqlite("ses_1", &source).expect_err("should reject foreign db");
        assert!(err.contains("expected OpenCode database"));

        #[allow(deprecated)]
        if let Some(value) = original_xdg {
            std::env::set_var("XDG_DATA_HOME", value);
        } else {
            std::env::remove_var("XDG_DATA_HOME");
        }
    }

    /// 契约固化：有显式 title 的会话，parse_session 让 summary == title
    /// （同一字符串 clone），is_cacheable 判定为可缓存。
    #[test]
    fn parse_session_with_explicit_title_has_summary_equal_title_and_is_cacheable() {
        let temp = tempdir().expect("tempdir");
        let storage = temp.path();
        let session_id = "ses_titled";
        let session_dir = storage.join("session").join("proj");
        std::fs::create_dir_all(&session_dir).expect("create session dir");

        let session_file = session_dir.join(format!("{session_id}.json"));
        std::fs::write(
            &session_file,
            format!(
                r#"{{"id":"{session_id}","title":"My Named Session","directory":"/tmp/some-project","time":{{"created":1,"updated":2}}}}"#
            ),
        )
        .expect("write session");

        let meta = parse_session_cancellable(storage, &session_file, &|| false)
            .expect("scan")
            .expect("parse session");
        assert_eq!(meta.title.as_deref(), Some("My Named Session"));
        // 不变量：summary 与 title 同源同值。
        assert_eq!(meta.summary, meta.title);
        assert!(is_cacheable(&meta), "显式 title 的会话应可缓存");
    }

    /// 契约固化：无显式 title 但有 directory、且首条 user 消息的 part 文本非空
    /// 且不等于目录 basename 时，title 来自目录名、summary 来自 part 文本，二者
    /// 不同源不相等，is_cacheable 判定为不可缓存（否则 part 晚到/变化会长期显示
    /// 旧 summary）。
    #[test]
    fn parse_session_without_title_derives_summary_from_parts_and_is_uncacheable() {
        let temp = tempdir().expect("tempdir");
        let storage = temp.path();
        let session_id = "ses_untitled";
        let msg_id = "msg_1";

        let session_dir = storage.join("session").join("proj");
        let message_dir = storage.join("message").join(session_id);
        let part_dir = storage.join("part").join(msg_id);
        std::fs::create_dir_all(&session_dir).expect("create session dir");
        std::fs::create_dir_all(&message_dir).expect("create message dir");
        std::fs::create_dir_all(&part_dir).expect("create part dir");

        // 无 title、有 directory（basename 为 "my-project"）。
        let session_file = session_dir.join(format!("{session_id}.json"));
        std::fs::write(
            &session_file,
            format!(
                r#"{{"id":"{session_id}","directory":"/tmp/my-project","time":{{"created":1,"updated":2}}}}"#
            ),
        )
        .expect("write session");

        // 首条 user 消息 + 一条 part 文本（非空且不等于目录 basename）。
        std::fs::write(
            message_dir.join(format!("{msg_id}.json")),
            format!(
                r#"{{"id":"{msg_id}","sessionID":"{session_id}","role":"user","time":{{"created":10}}}}"#
            ),
        )
        .expect("write message");
        std::fs::write(
            part_dir.join("prt_1.json"),
            r#"{"id":"prt_1","messageID":"msg_1","type":"text","text":"help me fix the parser bug"}"#,
        )
        .expect("write part");

        let meta = parse_session_cancellable(storage, &session_file, &|| false)
            .expect("scan")
            .expect("parse session");
        // title 来自目录名，summary 来自 part 文本 —— 不同源、必不相等。
        assert_eq!(meta.title.as_deref(), Some("my-project"));
        assert_eq!(meta.summary.as_deref(), Some("help me fix the parser bug"));
        assert_ne!(meta.summary, meta.title);
        assert!(
            !is_cacheable(&meta),
            "summary 派生自 part 文件的会话不可缓存"
        );
    }

    /// 构造上消除巧合窗口：无显式 title、目录 basename 与首条 user part 文本恰好
    /// 相同。parse_session 应把冗余的 summary 丢弃为 None（无损），is_cacheable
    /// 判定为不可缓存——避免"summary 派生自 part 却因巧合等于 title"被误缓存。
    #[test]
    fn parse_session_without_title_drops_summary_equal_to_title_and_is_uncacheable() {
        let temp = tempdir().expect("tempdir");
        let storage = temp.path();
        let session_id = "ses_coincide";
        let msg_id = "msg_1";

        let session_dir = storage.join("session").join("proj");
        let message_dir = storage.join("message").join(session_id);
        let part_dir = storage.join("part").join(msg_id);
        std::fs::create_dir_all(&session_dir).expect("create session dir");
        std::fs::create_dir_all(&message_dir).expect("create message dir");
        std::fs::create_dir_all(&part_dir).expect("create part dir");

        // 无 title，directory basename 为 "my-project"。
        let session_file = session_dir.join(format!("{session_id}.json"));
        std::fs::write(
            &session_file,
            format!(
                r#"{{"id":"{session_id}","directory":"/tmp/my-project","time":{{"created":1,"updated":2}}}}"#
            ),
        )
        .expect("write session");

        // 首条 user 消息的 part 文本恰好等于目录 basename "my-project"（巧合）。
        std::fs::write(
            message_dir.join(format!("{msg_id}.json")),
            format!(
                r#"{{"id":"{msg_id}","sessionID":"{session_id}","role":"user","time":{{"created":10}}}}"#
            ),
        )
        .expect("write message");
        std::fs::write(
            part_dir.join("prt_1.json"),
            r#"{"id":"prt_1","messageID":"msg_1","type":"text","text":"my-project"}"#,
        )
        .expect("write part");

        let meta = parse_session_cancellable(storage, &session_file, &|| false)
            .expect("scan")
            .expect("parse session");
        assert_eq!(meta.title.as_deref(), Some("my-project"));
        // 巧合命中：派生 summary 等于 title → 丢弃为 None。
        assert_eq!(meta.summary, None);
        assert!(
            !is_cacheable(&meta),
            "无显式 title 的会话不可缓存（即便 summary 恰好等于 title）"
        );
    }
    fn scan_sqlite_for_test() -> Vec<SessionMeta> {
        let conn = open_stream_database().unwrap().expect("OpenCode database");
        let mut sessions = Vec::new();
        stream_sqlite_sessions(
            &conn,
            &mut |meta| {
                sessions.push(meta);
                ControlFlow::Continue(())
            },
            &|| false,
            &mut cache::StreamScanStats::default(),
        )
        .unwrap();
        sessions.sort_by_key(|s| std::cmp::Reverse(s.last_active_at));
        sessions
    }

    fn create_sqlite_schema_v2(conn: &Connection) {
        conn.execute_batch(
            "
            PRAGMA foreign_keys = ON;
            CREATE TABLE session_v2 (
                id TEXT PRIMARY KEY,
                title TEXT,
                directory TEXT NOT NULL,
                time_created INTEGER NOT NULL,
                time_updated INTEGER NOT NULL
            );
            CREATE TABLE session_message (
                id TEXT PRIMARY KEY,
                session_id TEXT NOT NULL,
                type TEXT NOT NULL,
                seq INTEGER NOT NULL,
                data TEXT NOT NULL,
                time_created INTEGER NOT NULL,
                time_updated INTEGER NOT NULL,
                FOREIGN KEY(session_id) REFERENCES session_v2(id) ON DELETE CASCADE
            );
            ",
        )
        .expect("create v2 sqlite schema");
    }

    #[test]
    #[allow(deprecated)]
    fn scan_sessions_sqlite_v2_reads_temp_database() {
        let _guard = opencode_env_lock().lock().expect("lock");
        let temp = tempdir().expect("tempdir");
        let original_xdg = std::env::var_os("XDG_DATA_HOME");
        std::env::set_var("XDG_DATA_HOME", temp.path());

        let base_dir = temp.path().join("opencode");
        std::fs::create_dir_all(&base_dir).expect("create base dir");
        let db_path = base_dir.join("opencode.db");
        let conn = Connection::open(&db_path).expect("open sqlite db");
        // V1 tables also exist (empty) after migration
        create_sqlite_schema(&conn);
        create_sqlite_schema_v2(&conn);

        conn.execute(
            "INSERT INTO session_v2 (id, title, directory, time_created, time_updated) VALUES (?1, ?2, ?3, ?4, ?5)",
            ("ses_v2_1", Option::<&str>::None, "/tmp/project-v2-a", 1_000_i64, 2_000_i64),
        )
        .expect("insert v2 session 1");
        conn.execute(
            "INSERT INTO session_v2 (id, title, directory, time_created, time_updated) VALUES (?1, ?2, ?3, ?4, ?5)",
            ("ses_v2_2", "V2 Named Session", "/tmp/project-v2-b", 1_500_i64, 2_500_i64),
        )
        .expect("insert v2 session 2");
        // Message in ses_v2_1 has a newer time_updated (3_000) so ses_v2_1 should sort first
        conn.execute(
            "INSERT INTO session_message (id, session_id, type, seq, data, time_created, time_updated) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            ("msg_v2_1", "ses_v2_1", "user", 1_i64, r#"{"text":"hi"}"#, 1_100_i64, 3_000_i64),
        )
        .expect("insert v2 message");
        drop(conn);

        let sessions = scan_sqlite_for_test();

        if let Some(value) = original_xdg {
            std::env::set_var("XDG_DATA_HOME", value);
        } else {
            std::env::remove_var("XDG_DATA_HOME");
        }

        assert_eq!(sessions.len(), 2);
        assert_eq!(sessions[0].session_id, "ses_v2_1");
        assert_eq!(sessions[0].title.as_deref(), Some("project-v2-a"));
        assert_eq!(sessions[0].last_active_at, Some(3_000));
        assert_eq!(sessions[1].session_id, "ses_v2_2");
        assert_eq!(sessions[1].title.as_deref(), Some("V2 Named Session"));
        assert_eq!(sessions[1].last_active_at, Some(2_500));
    }

    #[test]
    fn load_messages_sqlite_v2_reads_messages() {
        let temp = tempdir().expect("tempdir");
        let db_path = temp.path().join("opencode.db");
        let conn = Connection::open(&db_path).expect("open sqlite db");
        create_sqlite_schema_v2(&conn);

        conn.execute(
            "INSERT INTO session_v2 (id, title, directory, time_created, time_updated) VALUES (?1, ?2, ?3, ?4, ?5)",
            ("ses_v2_1", "Session V2", "/tmp/project-a", 1000_i64, 3000_i64),
        )
        .expect("insert session_v2");
        conn.execute(
            "INSERT INTO session_message (id, session_id, type, seq, data, time_created, time_updated) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            ("msg_1", "ses_v2_1", "user", 1_i64, r#"{"text":"Hello V2"}"#, 1000_i64, 1000_i64),
        )
        .expect("insert user message");
        conn.execute(
            "INSERT INTO session_message (id, session_id, type, seq, data, time_created, time_updated) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            (
                "msg_2",
                "ses_v2_1",
                "assistant",
                2_i64,
                r#"{"content":[{"type":"reasoning","text":"thinking"},{"type":"tool","name":"shell","id":"call_1"},{"type":"text","text":"All done in V2"}]}"#,
                2000_i64,
                2500_i64,
            ),
        )
        .expect("insert assistant message");
        conn.execute(
            "INSERT INTO session_message (id, session_id, type, seq, data, time_created, time_updated) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            ("msg_3", "ses_v2_1", "compaction", 3_i64, r#"{"status":"completed"}"#, 2600_i64, 2600_i64),
        )
        .expect("insert compaction message");
        drop(conn);

        let source = format!("sqlite:{}:ses_v2_1", db_path.display());
        let messages = load_messages_sqlite_cancellable(&source, &|| false)
            .map(|batch| batch.messages)
            .expect("load v2 sqlite messages");

        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0].role, "user");
        assert_eq!(messages[0].content, "Hello V2");
        assert_eq!(messages[0].ts, Some(1000));
        assert_eq!(messages[1].role, "assistant");
        assert_eq!(messages[1].content, "[Tool: shell]\nAll done in V2");
        assert_eq!(messages[1].ts, Some(2000));
    }

    #[test]
    #[allow(deprecated)]
    fn delete_session_sqlite_v2_removes_session() {
        let _guard = opencode_env_lock().lock().expect("lock");
        let temp = tempdir().expect("tempdir");
        let original_xdg = std::env::var_os("XDG_DATA_HOME");
        std::env::set_var("XDG_DATA_HOME", temp.path());

        let base_dir = temp.path().join("opencode");
        std::fs::create_dir_all(&base_dir).expect("create base dir");
        let db_path = base_dir.join("opencode.db");
        let conn = Connection::open(&db_path).expect("open sqlite db");
        create_sqlite_schema_v2(&conn);
        create_sqlite_schema_session_part(&conn);

        conn.execute(
            "INSERT INTO session_v2 (id, title, directory, time_created, time_updated) VALUES (?1, ?2, ?3, ?4, ?5)",
            ("ses_v2_1", "Session V2", "/tmp/project-a", 1000_i64, 3000_i64),
        )
        .expect("insert session_v2");
        conn.execute(
            "INSERT INTO session_message (id, session_id, type, seq, data, time_created, time_updated) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            ("msg_1", "ses_v2_1", "user", 1_i64, r#"{"text":"Hello"}"#, 1000_i64, 1000_i64),
        )
        .expect("insert message");
        conn.execute(
            "INSERT INTO session_part (message_id, session_id, ordinal, type, call_id, time_created, time_updated, data) VALUES ('msg_1', 'ses_v2_1', 0, 'text', NULL, 1, 1, '{}')",
            [],
        )
        .expect("insert part");
        drop(conn);

        let source = format!("sqlite:{}:ses_v2_1", db_path.display());
        let deleted = delete_session_sqlite("ses_v2_1", &source).expect("delete v2 sqlite session");
        assert!(deleted);

        let conn = Connection::open(&db_path).expect("re-open sqlite db");
        let remaining_sessions: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM session_v2 WHERE id = 'ses_v2_1'",
                [],
                |row| row.get(0),
            )
            .expect("count v2 sessions");
        let remaining_messages: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM session_message WHERE session_id = 'ses_v2_1'",
                [],
                |row| row.get(0),
            )
            .expect("count v2 messages");
        let remaining_parts: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM session_part WHERE session_id = 'ses_v2_1'",
                [],
                |row| row.get(0),
            )
            .expect("count v2 parts");

        assert_eq!(remaining_sessions, 0);
        assert_eq!(remaining_messages, 0);
        assert_eq!(remaining_parts, 0);

        if let Some(value) = original_xdg {
            std::env::set_var("XDG_DATA_HOME", value);
        } else {
            std::env::remove_var("XDG_DATA_HOME");
        }
    }

    fn create_sqlite_schema_session_part(conn: &Connection) {
        conn.execute_batch(
            "
            CREATE TABLE session_part (
                message_id TEXT NOT NULL,
                session_id TEXT NOT NULL,
                ordinal INTEGER NOT NULL,
                type TEXT NOT NULL,
                call_id TEXT,
                time_created INTEGER NOT NULL,
                time_updated INTEGER NOT NULL,
                data TEXT NOT NULL,
                CONSTRAINT session_part_pk PRIMARY KEY(message_id, ordinal),
                FOREIGN KEY(message_id) REFERENCES session_message(id) ON DELETE CASCADE,
                FOREIGN KEY(session_id) REFERENCES session_v2(id) ON DELETE CASCADE
            );
            ",
        )
        .expect("create session_part table");
    }

    #[test]
    fn load_messages_sqlite_v2_reads_assistant_parts_from_session_part() {
        let temp = tempdir().expect("tempdir");
        let db_path = temp.path().join("opencode.db");
        let conn = Connection::open(&db_path).expect("open sqlite db");
        create_sqlite_schema_v2(&conn);
        create_sqlite_schema_session_part(&conn);

        conn.execute(
            "INSERT INTO session_v2 (id, title, directory, time_created, time_updated) VALUES (?1, ?2, ?3, ?4, ?5)",
            ("ses_p", "Split parts", "/tmp/project-p", 1000_i64, 5000_i64),
        )
        .expect("insert session_v2");
        let insert_message = |id: &str, msg_type: &str, seq: i64, data: &str| {
            conn.execute(
                "INSERT INTO session_message (id, session_id, type, seq, data, time_created, time_updated) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)",
                (id, "ses_p", msg_type, seq, data, 1000 + seq),
            )
            .expect("insert session_message");
        };
        let insert_part = |message_id: &str, ordinal: i64, part_type: &str, data: &str| {
            conn.execute(
                "INSERT INTO session_part (message_id, session_id, ordinal, type, call_id, time_created, time_updated, data) VALUES (?1, ?2, ?3, ?4, NULL, ?5, ?5, ?6)",
                (message_id, "ses_p", ordinal, part_type, 2000 + ordinal, data),
            )
            .expect("insert session_part");
        };
        insert_message("msg_1", "user", 1, r#"{"text":"Hello parts"}"#);
        insert_message("msg_2", "assistant", 2, r#"{"content":[]}"#);
        insert_part(
            "msg_2",
            1,
            "text",
            r#"{"type":"text","text":"Answer from parts"}"#,
        );
        insert_part("msg_2", 0, "reasoning", r#"{"text":"thinking first"}"#);
        insert_message(
            "msg_3",
            "assistant",
            3,
            r#"{"content":[{"type":"text","text":"inline tail"}]}"#,
        );
        insert_part("msg_3", 0, "text", r#"{"type":"text","text":"split head"}"#);
        insert_message(
            "msg_4",
            "assistant",
            4,
            r#"{"content":[{"type":"text","text":"legacy inline"}]}"#,
        );
        drop(conn);

        let source = format!("sqlite:{}:ses_p", db_path.display());
        let messages = load_messages_sqlite_cancellable(&source, &|| false)
            .map(|batch| batch.messages)
            .expect("load split-part messages");

        assert_eq!(messages.len(), 4);
        assert_eq!(messages[0].content, "Hello parts");
        assert_eq!(messages[1].role, "assistant");
        assert_eq!(messages[1].content, "Answer from parts");
        assert_eq!(messages[2].content, "split head\ninline tail");
        assert_eq!(messages[3].content, "legacy inline");
    }

    #[test]
    #[allow(deprecated)]
    fn session_in_both_tables_continued_in_v1_reads_newer_v1_messages_and_meta() {
        let _guard = opencode_env_lock().lock().expect("lock");
        let temp = tempdir().expect("tempdir");
        let original_xdg = std::env::var_os("XDG_DATA_HOME");
        std::env::set_var("XDG_DATA_HOME", temp.path());

        let base_dir = temp.path().join("opencode");
        std::fs::create_dir_all(&base_dir).expect("create base dir");
        let db_path = base_dir.join("opencode.db");
        let conn = Connection::open(&db_path).expect("open sqlite db");
        create_sqlite_schema(&conn);
        create_sqlite_schema_v2(&conn);

        conn.execute_batch(
            "CREATE TABLE kv (
                key TEXT PRIMARY KEY NOT NULL,
                value TEXT NOT NULL,
                time_created INTEGER NOT NULL,
                time_updated INTEGER NOT NULL
            );",
        )
        .expect("create kv table");
        conn.execute(
            "INSERT INTO kv (key, value, time_created, time_updated) VALUES (?1, ?2, ?3, ?4)",
            (
                "migration.v1-v2",
                r#"{"phase":"completed"}"#,
                1900_i64,
                2000_i64,
            ),
        )
        .expect("insert migration marker");
        conn.execute(
            "INSERT INTO session_v2 (id, title, directory, time_created, time_updated) VALUES (?1, ?2, ?3, ?4, ?5)",
            ("ses_both", "Session Title", "/tmp/project", 1000_i64, 2000_i64),
        )
        .expect("insert v2 session");
        conn.execute(
            "INSERT INTO session_message (id, session_id, type, seq, data, time_created, time_updated) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            ("msg_v2", "ses_both", "user", 1_i64, r#"{"text":"Old V2 message"}"#, 1000_i64, 2000_i64),
        )
        .expect("insert v2 message");
        conn.execute(
            "INSERT INTO session (id, title, directory, time_created, time_updated) VALUES (?1, ?2, ?3, ?4, ?5)",
            ("ses_both", "Session Title Updated in 1.x", "/tmp/project", 1000_i64, 3000_i64),
        )
        .expect("insert v1 session");
        conn.execute(
            "INSERT INTO message (id, session_id, time_created, data) VALUES (?1, ?2, ?3, ?4)",
            ("msg_v1", "ses_both", 3000_i64, r#"{"role":"user"}"#),
        )
        .expect("insert v1 message");
        conn.execute(
            "INSERT INTO part (id, session_id, message_id, time_created, data) VALUES (?1, ?2, ?3, ?4, ?5)",
            ("prt_v1", "ses_both", "msg_v1", 3000_i64, r#"{"type":"text","text":"Continued in V1"}"#),
        )
        .expect("insert v1 part");
        drop(conn);

        let sessions = scan_sqlite_for_test();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].session_id, "ses_both");
        assert_eq!(sessions[0].last_active_at, Some(3000));
        assert_eq!(
            sessions[0].title.as_deref(),
            Some("Session Title Updated in 1.x")
        );

        let source = format!("sqlite:{}:ses_both", db_path.display());
        let messages = load_messages_sqlite_cancellable(&source, &|| false)
            .map(|batch| batch.messages)
            .expect("load messages");
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].content, "Continued in V1");

        if let Some(value) = original_xdg {
            std::env::set_var("XDG_DATA_HOME", value);
        } else {
            std::env::remove_var("XDG_DATA_HOME");
        }
    }

    #[test]
    #[allow(deprecated)]
    fn session_in_both_tables_v1_metadata_update_only_preserves_newer_v2_messages() {
        let _guard = opencode_env_lock().lock().expect("lock");
        let temp = tempdir().expect("tempdir");
        let original_xdg = std::env::var_os("XDG_DATA_HOME");
        std::env::set_var("XDG_DATA_HOME", temp.path());

        let base_dir = temp.path().join("opencode");
        std::fs::create_dir_all(&base_dir).expect("create base dir");
        let db_path = base_dir.join("opencode.db");
        let conn = Connection::open(&db_path).expect("open sqlite db");
        create_sqlite_schema(&conn);
        create_sqlite_schema_v2(&conn);

        conn.execute_batch(
            "CREATE TABLE kv (
                key TEXT PRIMARY KEY NOT NULL,
                value TEXT NOT NULL,
                time_created INTEGER NOT NULL,
                time_updated INTEGER NOT NULL
            );",
        )
        .expect("create kv table");
        conn.execute(
            "INSERT INTO kv (key, value, time_created, time_updated) VALUES (?1, ?2, ?3, ?4)",
            (
                "migration.v1-v2",
                r#"{"phase":"completed"}"#,
                1900_i64,
                2000_i64,
            ),
        )
        .expect("insert migration marker");
        conn.execute(
            "INSERT INTO session (id, title, directory, time_created, time_updated) VALUES (?1, ?2, ?3, ?4, ?5)",
            ("ses_perm_update", "Original Session Title", "/tmp/project", 1000_i64, 1000_i64),
        )
        .expect("insert v1 session");
        conn.execute(
            "INSERT INTO message (id, session_id, time_created, data) VALUES (?1, ?2, ?3, ?4)",
            ("msg_v1", "ses_perm_update", 1000_i64, r#"{"role":"user"}"#),
        )
        .expect("insert v1 message");
        conn.execute(
            "INSERT INTO part (id, session_id, message_id, time_created, data) VALUES (?1, ?2, ?3, ?4, ?5)",
            ("prt_v1", "ses_perm_update", "msg_v1", 1000_i64, r#"{"type":"text","text":"Old V1 message"}"#),
        )
        .expect("insert v1 part");
        conn.execute(
            "INSERT INTO session_v2 (id, title, directory, time_created, time_updated) VALUES (?1, ?2, ?3, ?4, ?5)",
            ("ses_perm_update", "V2 Active Session", "/tmp/project", 1000_i64, 2000_i64),
        )
        .expect("insert v2 session");
        conn.execute(
            "INSERT INTO session_message (id, session_id, type, seq, data, time_created, time_updated) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            ("msg_v2", "ses_perm_update", "user", 1_i64, r#"{"text":"Newer V2 message"}"#, 2000_i64, 2000_i64),
        )
        .expect("insert v2 message");
        conn.execute(
            "UPDATE session SET time_updated = 3000 WHERE id = 'ses_perm_update'",
            [],
        )
        .expect("update v1 session time_updated");
        drop(conn);

        let sessions = scan_sqlite_for_test();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].session_id, "ses_perm_update");
        assert_eq!(sessions[0].last_active_at, Some(3000));

        let source = format!("sqlite:{}:ses_perm_update", db_path.display());
        let messages = load_messages_sqlite_cancellable(&source, &|| false)
            .map(|batch| batch.messages)
            .expect("load messages");
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].content, "Newer V2 message");

        if let Some(value) = original_xdg {
            std::env::set_var("XDG_DATA_HOME", value);
        } else {
            std::env::remove_var("XDG_DATA_HOME");
        }
    }

    #[test]
    #[allow(deprecated)]
    fn interrupted_migration_incomplete_phase_does_not_hide_unmigrated_v1_sessions() {
        let _guard = opencode_env_lock().lock().expect("lock");
        let temp = tempdir().expect("tempdir");
        let original_xdg = std::env::var_os("XDG_DATA_HOME");
        std::env::set_var("XDG_DATA_HOME", temp.path());

        let base_dir = temp.path().join("opencode");
        std::fs::create_dir_all(&base_dir).expect("create base dir");
        let db_path = base_dir.join("opencode.db");
        let conn = Connection::open(&db_path).expect("open sqlite db");
        create_sqlite_schema(&conn);
        create_sqlite_schema_v2(&conn);

        conn.execute_batch(
            "CREATE TABLE kv (
                key TEXT PRIMARY KEY NOT NULL,
                value TEXT NOT NULL,
                time_created INTEGER NOT NULL,
                time_updated INTEGER NOT NULL
            );",
        )
        .expect("create kv table");
        conn.execute(
            "INSERT INTO kv (key, value, time_created, time_updated) VALUES (?1, ?2, ?3, ?4)",
            (
                "migration.v1-v2",
                r#"{"phase":"running"}"#,
                1900_i64,
                2000_i64,
            ),
        )
        .expect("insert interrupted migration marker");
        conn.execute(
            "INSERT INTO session (id, title, directory, time_created, time_updated) VALUES (?1, ?2, ?3, ?4, ?5)",
            ("ses_migrated", "Migrated", "/tmp/p1", 1000_i64, 1500_i64),
        )
        .expect("insert migrated v1");
        conn.execute(
            "INSERT INTO session_v2 (id, title, directory, time_created, time_updated) VALUES (?1, ?2, ?3, ?4, ?5)",
            ("ses_migrated", "Migrated", "/tmp/p1", 1000_i64, 1500_i64),
        )
        .expect("insert migrated v2");
        conn.execute(
            "INSERT INTO session_message (id, session_id, type, seq, data, time_created, time_updated) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            ("msg_mig", "ses_migrated", "user", 1_i64, r#"{"text":"V2 Msg"}"#, 1000_i64, 1500_i64),
        )
        .expect("insert migrated message");
        conn.execute(
            "INSERT INTO session (id, title, directory, time_created, time_updated) VALUES (?1, ?2, ?3, ?4, ?5)",
            ("ses_unmigrated", "Unmigrated Session", "/tmp/p2", 800_i64, 1200_i64),
        )
        .expect("insert unmigrated v1 session");
        conn.execute(
            "INSERT INTO message (id, session_id, time_created, data) VALUES (?1, ?2, ?3, ?4)",
            ("msg_unmig", "ses_unmigrated", 800_i64, r#"{"role":"user"}"#),
        )
        .expect("insert unmigrated message");
        conn.execute(
            "INSERT INTO part (id, session_id, message_id, time_created, data) VALUES (?1, ?2, ?3, ?4, ?5)",
            ("prt_unmig", "ses_unmigrated", "msg_unmig", 800_i64, r#"{"type":"text","text":"V1 Unmigrated"}"#),
        )
        .expect("insert unmigrated part");
        drop(conn);

        let mut sessions = scan_sqlite_for_test();
        sessions.sort_by_key(|s| std::cmp::Reverse(s.last_active_at));
        assert_eq!(sessions.len(), 2);
        assert_eq!(sessions[0].session_id, "ses_migrated");
        assert_eq!(sessions[0].last_active_at, Some(1500));
        assert_eq!(sessions[1].session_id, "ses_unmigrated");
        assert_eq!(sessions[1].last_active_at, Some(1200));

        let unmig_source = format!("sqlite:{}:ses_unmigrated", db_path.display());
        let unmig_msgs = load_messages_sqlite_cancellable(&unmig_source, &|| false)
            .map(|batch| batch.messages)
            .expect("load unmigrated messages");
        assert_eq!(unmig_msgs.len(), 1);
        assert_eq!(unmig_msgs[0].content, "V1 Unmigrated");

        let mig_source = format!("sqlite:{}:ses_migrated", db_path.display());
        let mig_msgs = load_messages_sqlite_cancellable(&mig_source, &|| false)
            .map(|batch| batch.messages)
            .expect("load migrated messages");
        assert_eq!(mig_msgs.len(), 1);
        assert_eq!(mig_msgs[0].content, "V2 Msg");

        if let Some(value) = original_xdg {
            std::env::set_var("XDG_DATA_HOME", value);
        } else {
            std::env::remove_var("XDG_DATA_HOME");
        }
    }

    #[test]
    fn load_messages_sqlite_v2_orders_by_seq_instead_of_time_created() {
        let temp = tempdir().expect("tempdir");
        let db_path = temp.path().join("opencode.db");
        let conn = Connection::open(&db_path).expect("open sqlite db");
        create_sqlite_schema_v2(&conn);

        conn.execute(
            "INSERT INTO session_v2 (id, title, directory, time_created, time_updated) VALUES (?1, ?2, ?3, ?4, ?5)",
            ("ses_v2_seq", "Seq Order Test", "/tmp/project-a", 1000_i64, 5000_i64),
        )
        .expect("insert session_v2");

        // seq 1: initial user prompt at t=1000
        conn.execute(
            "INSERT INTO session_message (id, session_id, type, seq, data, time_created, time_updated) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            ("msg_1", "ses_v2_seq", "user", 1_i64, r#"{"text":"First question"}"#, 1000_i64, 1000_i64),
        )
        .expect("insert msg_1");

        // seq 2: assistant reply that was retried later, so time_created was rewritten to 5000
        conn.execute(
            "INSERT INTO session_message (id, session_id, type, seq, data, time_created, time_updated) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            ("msg_2", "ses_v2_seq", "assistant", 2_i64, r#"{"content":[{"type":"text","text":"Retried first answer"}]}"#, 5000_i64, 5000_i64),
        )
        .expect("insert msg_2");

        // seq 3: second user prompt at t=3000 (earlier than msg_2's rewritten time_created)
        conn.execute(
            "INSERT INTO session_message (id, session_id, type, seq, data, time_created, time_updated) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            ("msg_3", "ses_v2_seq", "user", 3_i64, r#"{"text":"Follow-up question"}"#, 3000_i64, 3000_i64),
        )
        .expect("insert msg_3");
        drop(conn);

        let source = format!("sqlite:{}:ses_v2_seq", db_path.display());
        let messages = load_messages_sqlite_cancellable(&source, &|| false)
            .map(|batch| batch.messages)
            .expect("load v2 sqlite messages");

        assert_eq!(messages.len(), 3);
        assert_eq!(messages[0].role, "user");
        assert_eq!(messages[0].content, "First question");
        assert_eq!(messages[1].role, "assistant");
        assert_eq!(messages[1].content, "Retried first answer");
        assert_eq!(messages[2].role, "user");
        assert_eq!(messages[2].content, "Follow-up question");
    }

    #[test]
    #[allow(deprecated)]
    fn mixed_v1_v2_database_scans_loads_and_deletes_post_migration_v1_sessions() {
        let _guard = opencode_env_lock().lock().expect("lock");
        let temp = tempdir().expect("tempdir");
        let original_xdg = std::env::var_os("XDG_DATA_HOME");
        std::env::set_var("XDG_DATA_HOME", temp.path());

        let base_dir = temp.path().join("opencode");
        std::fs::create_dir_all(&base_dir).expect("create base dir");
        let db_path = base_dir.join("opencode.db");
        let conn = Connection::open(&db_path).expect("open sqlite db");
        create_sqlite_schema(&conn);
        create_sqlite_schema_v2(&conn);

        conn.execute_batch(
            "CREATE TABLE kv (
                key TEXT PRIMARY KEY NOT NULL,
                value TEXT NOT NULL,
                time_created INTEGER NOT NULL,
                time_updated INTEGER NOT NULL
            );",
        )
        .expect("create kv table");

        // Migration marker at t = 2000
        conn.execute(
            "INSERT INTO kv (key, value, time_created, time_updated) VALUES (?1, ?2, ?3, ?4)",
            (
                "migration.v1-v2",
                r#"{"phase":"completed"}"#,
                1900_i64,
                2000_i64,
            ),
        )
        .expect("insert migration marker");

        // 1. Pre-migration V1 session not in session_v2 (e.g. deleted in 2.x) -> should NOT be listed
        conn.execute(
            "INSERT INTO session (id, title, directory, time_created, time_updated) VALUES (?1, ?2, ?3, ?4, ?5)",
            ("ses_v1_deleted_in_v2", "Old Deleted", "/tmp/old", 1000_i64, 1500_i64),
        )
        .expect("insert old v1 session");

        // 2. Migrated session present in both V1 and V2 -> should appear once (from V2)
        conn.execute(
            "INSERT INTO session (id, title, directory, time_created, time_updated) VALUES (?1, ?2, ?3, ?4, ?5)",
            ("ses_migrated", "Migrated Session", "/tmp/migrated", 1200_i64, 1800_i64),
        )
        .expect("insert migrated v1 row");
        conn.execute(
            "INSERT INTO session_v2 (id, title, directory, time_created, time_updated) VALUES (?1, ?2, ?3, ?4, ?5)",
            ("ses_migrated", "Migrated Session", "/tmp/migrated", 1200_i64, 2500_i64),
        )
        .expect("insert migrated v2 row");
        conn.execute(
            "INSERT INTO session_message (id, session_id, type, seq, data, time_created, time_updated) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            ("msg_v2_mig", "ses_migrated", "user", 1_i64, r#"{"text":"From V2 table"}"#, 1200_i64, 2500_i64),
        )
        .expect("insert v2 message");

        // 3. Post-migration V1 session (created when user switched back to 1.x after trying 2.x) -> SHOULD be listed
        conn.execute(
            "INSERT INTO session (id, title, directory, time_created, time_updated) VALUES (?1, ?2, ?3, ?4, ?5)",
            ("ses_v1_post", "Post Migration 1.x", "/tmp/v1-post", 2800_i64, 3000_i64),
        )
        .expect("insert post-migration v1 session");
        conn.execute(
            "INSERT INTO message (id, session_id, time_created, data) VALUES (?1, ?2, ?3, ?4)",
            ("msg_v1_post", "ses_v1_post", 2800_i64, r#"{"role":"user"}"#),
        )
        .expect("insert v1 message");
        conn.execute(
            "INSERT INTO part (id, session_id, message_id, time_created, data) VALUES (?1, ?2, ?3, ?4, ?5)",
            ("prt_v1_post", "ses_v1_post", "msg_v1_post", 2800_i64, r#"{"type":"text","text":"Hello from 1.x after migration"}"#),
        )
        .expect("insert v1 part");
        drop(conn);

        let sessions = scan_sqlite_for_test();
        assert_eq!(sessions.len(), 2);
        assert_eq!(sessions[0].session_id, "ses_v1_post");
        assert_eq!(sessions[0].title.as_deref(), Some("Post Migration 1.x"));
        assert_eq!(sessions[0].last_active_at, Some(3000));
        assert_eq!(sessions[1].session_id, "ses_migrated");
        assert_eq!(sessions[1].last_active_at, Some(2500));

        // Load messages for the post-migration V1 session (should read from V1 message/part tables)
        let v1_source = format!("sqlite:{}:ses_v1_post", db_path.display());
        let v1_msgs = load_messages_sqlite_cancellable(&v1_source, &|| false)
            .map(|batch| batch.messages)
            .expect("load post-migration v1 messages");
        assert_eq!(v1_msgs.len(), 1);
        assert_eq!(v1_msgs[0].role, "user");
        assert_eq!(v1_msgs[0].content, "Hello from 1.x after migration");

        // Load messages for the V2 session (should read from V2 session_message table)
        let v2_source = format!("sqlite:{}:ses_migrated", db_path.display());
        let v2_msgs = load_messages_sqlite_cancellable(&v2_source, &|| false)
            .map(|batch| batch.messages)
            .expect("load v2 messages");
        assert_eq!(v2_msgs.len(), 1);
        assert_eq!(v2_msgs[0].content, "From V2 table");

        // Delete the post-migration V1 session
        assert!(delete_session_sqlite("ses_v1_post", &v1_source).expect("delete v1_post"));
        // Delete the migrated session (should clean up both session_v2 and legacy session)
        assert!(delete_session_sqlite("ses_migrated", &v2_source).expect("delete migrated"));

        let conn = Connection::open(&db_path).expect("re-open sqlite db");
        let remaining_v2: i64 = conn
            .query_row("SELECT COUNT(*) FROM session_v2", [], |row| row.get(0))
            .expect("count v2");
        let remaining_v1_active: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM session WHERE id IN ('ses_v1_post', 'ses_migrated')",
                [],
                |row| row.get(0),
            )
            .expect("count v1");
        assert_eq!(remaining_v2, 0);
        assert_eq!(remaining_v1_active, 0);

        if let Some(value) = original_xdg {
            std::env::set_var("XDG_DATA_HOME", value);
        } else {
            std::env::remove_var("XDG_DATA_HOME");
        }
    }
    #[test]
    fn v2_search_preview_bounds_and_cancellation() {
        let temp = tempdir().unwrap();
        let db_path = temp.path().join("opencode.db");
        let conn = Connection::open(&db_path).unwrap();
        create_sqlite_schema_v2(&conn);
        conn.execute_batch("INSERT INTO session_v2 VALUES ('ses_v2','Title','/project',1,2)")
            .unwrap();
        for (id, seq, data) in [
            (
                "a",
                1,
                serde_json::json!({"text":format!("{} find this needle", "x".repeat(SESSION_MESSAGE_PREVIEW_MAX_MESSAGE_BYTES + 4096))}),
            ),
            (
                "b",
                2,
                serde_json::json!({"text":"界".repeat(SESSION_MESSAGE_PREVIEW_MAX_MESSAGE_BYTES)}),
            ),
            (
                "c",
                3,
                serde_json::json!({"text":"x".repeat(MAX_METADATA_FILE_BYTES+1)}),
            ),
        ] {
            conn.execute(
                "INSERT INTO session_message VALUES (?1,'ses_v2','user',?2,?3,1,2)",
                rusqlite::params![id, seq, data.to_string()],
            )
            .unwrap();
        }
        let source = format!("sqlite:{}:ses_v2", db_path.display());
        let batch = load_messages_sqlite_cancellable(&source, &|| false).unwrap();
        assert!(batch.truncated);
        assert!(batch
            .messages
            .iter()
            .all(|m| m.content.len() <= SESSION_MESSAGE_PREVIEW_MAX_MESSAGE_BYTES));
        assert!(load_messages_sqlite_cancellable(&source, &|| true).is_err());
        let snippets = search_session_sqlite_v2(&conn, "ses_v2", "needle", &|| false).unwrap();
        assert_eq!(snippets.len(), 1);
        assert!(snippets[0].snippet.contains("needle"));
        assert!(search_session_sqlite_v2(&conn, "ses_v2", "needle", &|| true).is_none());
    }
    #[test]
    fn v2_metadata_aggregation_can_cancel_before_first_row() {
        use std::sync::{
            atomic::{AtomicUsize, Ordering},
            Arc,
        };
        let conn = Connection::open_in_memory().unwrap();
        create_sqlite_schema_v2(&conn);
        conn.execute_batch(
            "INSERT INTO session_v2 VALUES ('ses_v2','Title','/project',1,2);
             WITH RECURSIVE n(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM n WHERE x<100000)
             INSERT INTO session_message SELECT 'm'||x,'ses_v2','user',x,'{}',x,x FROM n;",
        )
        .unwrap();
        let steps = Arc::new(AtomicUsize::new(0));
        let progress = steps.clone();
        conn.progress_handler(
            1000,
            Some(move || {
                progress.fetch_add(1, Ordering::SeqCst);
                false
            }),
        );
        stream_sqlite_sessions(
            &conn,
            &mut |_| ControlFlow::Continue(()),
            &|| false,
            &mut cache::StreamScanStats::default(),
        )
        .unwrap();
        let full_scan_steps = steps.swap(0, Ordering::SeqCst);
        let mut stats = cache::StreamScanStats::default();
        let result = stream_sqlite_sessions(
            &conn,
            &mut |_| ControlFlow::Continue(()),
            &|| steps.load(Ordering::SeqCst) >= 10,
            &mut stats,
        );
        assert!(matches!(result, Err(cache::StreamScanStop::Cancelled)));
        assert_eq!(stats.emitted, 0);
        assert!(
            steps.load(Ordering::SeqCst) < full_scan_steps,
            "cancelled query must stop before completing the aggregation"
        );
        conn.progress_handler(0, None::<fn() -> bool>);
    }
    #[test]
    fn v2_preview_marks_source_window_truncated_even_when_rows_have_no_text() {
        let conn = Connection::open_in_memory().unwrap();
        create_sqlite_schema_v2(&conn);
        conn.execute_batch("INSERT INTO session_v2 VALUES ('ses_v2','Title','/project',1,2)")
            .unwrap();
        for seq in 0..SESSION_MESSAGE_PREVIEW_MAX_MESSAGES + 2 {
            let data = if seq >= SESSION_MESSAGE_PREVIEW_MAX_MESSAGES - 1 {
                serde_json::json!({"content":[]})
            } else {
                serde_json::json!({"text":format!("message {seq}")})
            };
            conn.execute(
                "INSERT INTO session_message VALUES (?1,'ses_v2','assistant',?2,?3,1,2)",
                rusqlite::params![format!("m{seq}"), seq as i64, data.to_string()],
            )
            .unwrap();
        }
        let batch = load_messages_sqlite_v2(&conn, "ses_v2", &|| false).unwrap();
        assert!(batch.messages.len() < SESSION_MESSAGE_PREVIEW_MAX_MESSAGES);
        assert!(
            batch.truncated,
            "source rows outside the window were omitted"
        );
        assert!(batch.messages.iter().all(|m| m.content != "message 0"));
    }
}
