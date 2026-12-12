//! 使用统计服务
//!
//! 提供使用量数据的聚合查询功能

use crate::database::{lock_conn, Database};
use crate::error::AppError;
use crate::proxy::usage::calculator::ModelPricing;
use crate::services::sql_helpers::{
    fresh_input_sql, INPUT_TOKEN_SEMANTICS_FRESH, INPUT_TOKEN_SEMANTICS_TOTAL,
};
use chrono::{Datelike, Days, Local, NaiveDate, TimeZone, Timelike};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};

/// 使用量汇总
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageSummary {
    pub total_requests: u64,
    pub total_cost: String,
    pub total_input_tokens: u64,
    pub total_output_tokens: u64,
    pub total_cache_creation_tokens: u64,
    pub total_cache_read_tokens: u64,
    pub success_rate: f32,
    /// input + output + cache_creation + cache_read — the total tokens
    /// actually processed by the model (including cache hits). Used as the
    /// headline "real consumption" number in the usage hero.
    pub real_total_tokens: u64,
    /// cache_read / (input + cache_creation + cache_read). Range 0.0–1.0.
    /// Reported as a fraction; multiply by 100 in UI for percentage display.
    pub cache_hit_rate: f64,
}

/// Per-app-type usage summary used by the dashboard breakdown rail.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageSummaryByApp {
    pub app_type: String,
    pub summary: UsageSummary,
}

/// Helper: compute (real_total, hit_rate) from the four token counters.
/// All inputs must already be cache-normalized (i.e. input excludes cache).
fn derive_real_total_and_hit_rate(
    fresh_input: u64,
    output: u64,
    cache_creation: u64,
    cache_read: u64,
) -> (u64, f64) {
    let real_total = fresh_input + output + cache_creation + cache_read;
    let cacheable_input = fresh_input + cache_creation + cache_read;
    let hit_rate = if cacheable_input > 0 {
        cache_read as f64 / cacheable_input as f64
    } else {
        0.0
    };
    (real_total, hit_rate)
}

/// 每日统计
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DailyStats {
    pub date: String,
    pub request_count: u64,
    pub total_cost: String,
    pub total_tokens: u64,
    pub total_input_tokens: u64,
    pub total_output_tokens: u64,
    pub total_cache_creation_tokens: u64,
    pub total_cache_read_tokens: u64,
}

/// Provider 统计
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderStats {
    pub provider_id: String,
    pub provider_name: String,
    pub request_count: u64,
    pub total_tokens: u64,
    pub total_cost: String,
    pub success_rate: f32,
    pub avg_latency_ms: u64,
}

/// 模型统计
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelStats {
    pub model: String,
    pub request_count: u64,
    pub total_tokens: u64,
    pub total_cost: String,
    pub avg_cost_per_request: String,
}

/// 请求日志过滤器
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LogFilters {
    pub app_type: Option<String>,
    pub provider_name: Option<String>,
    pub model: Option<String>,
    pub status_code: Option<u16>,
    pub start_date: Option<i64>,
    pub end_date: Option<i64>,
}

/// 分页请求日志响应
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PaginatedLogs {
    pub data: Vec<RequestLogDetail>,
    pub total: u32,
    pub page: u32,
    pub page_size: u32,
}

/// 请求日志详情
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestLogDetail {
    pub request_id: String,
    pub provider_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_name: Option<String>,
    pub app_type: String,
    pub model: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_model: Option<String>,
    /// Write-time pricing evidence: NULL is legacy, empty is explicitly
    /// unpriced, and non-empty identifies the model successfully priced.
    #[serde(skip)]
    pub pricing_model: Option<String>,
    pub cost_multiplier: String,
    pub input_tokens: u32,
    pub output_tokens: u32,
    pub cache_read_tokens: u32,
    pub cache_creation_tokens: u32,
    /// Internal storage semantics; omitted from serialized CLI/TUI payloads.
    #[serde(skip)]
    pub input_token_semantics: i64,
    pub fresh_input_tokens: u32,
    pub input_cost_usd: String,
    pub output_cost_usd: String,
    pub cache_read_cost_usd: String,
    pub cache_creation_cost_usd: String,
    pub total_cost_usd: String,
    pub is_streaming: bool,
    pub latency_ms: u64,
    pub first_token_ms: Option<u64>,
    pub duration_ms: Option<u64>,
    pub status_code: u16,
    pub error_message: Option<String>,
    pub created_at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data_source: Option<String>,
}

/// 把 27 列的查询结果映射为 `RequestLogDetail`。
///
/// 调用方的 SELECT **必须**按以下顺序返回 27 列：
/// `request_id, provider_id, provider_name, app_type, model, request_model,
///  pricing_model, cost_multiplier, input_tokens, output_tokens, cache_read_tokens,
///  cache_creation_tokens, input_cost_usd, output_cost_usd, cache_read_cost_usd,
///  cache_creation_cost_usd, total_cost_usd, is_streaming, latency_ms,
///  first_token_ms, duration_ms, status_code, error_message, created_at,
///  data_source, input_token_semantics, fresh_input_sql(..)`
///
/// 不需要 provider_name 时（如 backfill）SELECT `NULL AS provider_name` 占位即可。
fn row_to_request_log_detail(row: &rusqlite::Row<'_>) -> rusqlite::Result<RequestLogDetail> {
    Ok(RequestLogDetail {
        request_id: row.get(0)?,
        provider_id: row.get(1)?,
        provider_name: row.get(2)?,
        app_type: row.get(3)?,
        model: row.get(4)?,
        request_model: row.get(5)?,
        pricing_model: row.get(6)?,
        cost_multiplier: row
            .get::<_, Option<String>>(7)?
            .unwrap_or_else(|| "1".to_string()),
        input_tokens: row.get::<_, i64>(8)? as u32,
        output_tokens: row.get::<_, i64>(9)? as u32,
        cache_read_tokens: row.get::<_, i64>(10)? as u32,
        cache_creation_tokens: row.get::<_, i64>(11)? as u32,
        input_cost_usd: row.get(12)?,
        output_cost_usd: row.get(13)?,
        cache_read_cost_usd: row.get(14)?,
        cache_creation_cost_usd: row.get(15)?,
        total_cost_usd: row.get(16)?,
        is_streaming: row.get::<_, i64>(17)? != 0,
        latency_ms: row.get::<_, i64>(18)? as u64,
        first_token_ms: row.get::<_, Option<i64>>(19)?.map(|v| v as u64),
        duration_ms: row.get::<_, Option<i64>>(20)?.map(|v| v as u64),
        status_code: row.get::<_, i64>(21)? as u16,
        error_message: row.get(22)?,
        created_at: row.get(23)?,
        data_source: row.get(24)?,
        input_token_semantics: row.get::<_, i64>(25)?,
        fresh_input_tokens: row.get::<_, i64>(26)? as u32,
    })
}

/// SQL fragment: resolve provider_name with fallback for session-based entries.
/// Session logs use placeholder provider_ids (e.g., `_session`, `_<app>_session`)
/// that don't exist in the providers table — the CASE expression below is the
/// authoritative mapping from placeholder to readable name.
fn provider_name_coalesce(log_alias: &str, provider_alias: &str) -> String {
    format!(
        "COALESCE({provider_alias}.name, CASE {log_alias}.provider_id \
         WHEN '_session' THEN 'Claude (Session)' \
         WHEN '_codex_session' THEN 'Codex (Session)' \
         WHEN '_gemini_session' THEN 'Gemini (Session)' \
         WHEN '_opencode_session' THEN 'OpenCode (Session)' \
         WHEN '_pi_session' THEN 'Pi (Session)' \
         WHEN '_agy_session' THEN 'Antigravity (Session)' \
         ELSE {log_alias}.provider_id END)"
    )
}

pub(crate) const SESSION_PROXY_DEDUP_WINDOW_SECONDS: i64 = 10 * 60;

/// SQL 片段：把指定别名的 `data_source` 包成 COALESCE，NULL 视作 'proxy'。
///
/// 防御 schema v9 之前可能写入的 NULL data_source 行（见
/// `tests::create_legacy_nullable_logs_table`）。所有用到 data_source 的查询
/// 都应通过此 helper 生成片段，避免遗漏。
fn data_source_expr(log_alias: &str) -> String {
    format!("COALESCE({log_alias}.data_source, 'proxy')")
}

fn strip_model_prefix_sql(expr: &str) -> String {
    format!("REPLACE(TRIM({expr}), RTRIM(TRIM({expr}), REPLACE(TRIM({expr}), '/', '')), '')")
}

/// 跨来源去重的模型匹配条件。
///
/// 常规路径按上游回显模型匹配（支持剥离 `provider/` 等命名空间前缀，如 `antigravity/`）。
/// Claude / Codex 会话允许再匹配代理记录的请求模型：代理 `model` 可能已被改写，
/// 而会话日志保留了客户端或归一化后的请求模型。空白或 `unknown` 请求模型不放宽匹配。
fn session_proxy_model_match_sql(
    proxy_model: &str,
    proxy_request_model: &str,
    proxy_request_id: &str,
    session_model: &str,
    session_app_type: &str,
    session_data_source: Option<&str>,
) -> String {
    let p_model = strip_model_prefix_sql(proxy_model);
    let s_model = strip_model_prefix_sql(session_model);
    let p_req_model = strip_model_prefix_sql(proxy_request_model);
    let fallback_source = match session_data_source {
        Some(ds) => format!(
            "(({session_app_type} = 'claude' AND {ds} = 'session_log' AND {proxy_request_id} NOT LIKE 'session:%') \
             OR ({session_app_type} = 'codex' AND {ds} = 'codex_session'))"
        ),
        None => format!(
            "(({session_app_type} = 'claude' AND {proxy_request_id} NOT LIKE 'session:%') \
             OR {session_app_type} = 'codex')"
        ),
    };
    format!(
        "(
            (
                NULLIF({p_model}, '') IS NOT NULL
                AND NULLIF({s_model}, '') IS NOT NULL
                AND LOWER({p_model}) = LOWER({s_model})
            )
            OR LOWER(TRIM({proxy_model})) = 'unknown'
            OR LOWER(TRIM({session_model})) = 'unknown'
            OR (
                {fallback_source}
                AND NULLIF({p_req_model}, '') IS NOT NULL
                AND LOWER({p_req_model}) <> 'unknown'
                AND NULLIF({s_model}, '') IS NOT NULL
                AND LOWER({p_req_model}) = LOWER({s_model})
            )
        )"
    )
}

pub(crate) fn has_effective_proxy_usage_rows(
    conn: &Connection,
    app_type: Option<&str>,
    range: Option<(i64, i64)>,
) -> bool {
    let result: Result<bool, rusqlite::Error> = (|| {
        // Fast O(1) prefix probe against `idx_request_logs_dedup_lookup_expr`.
        let has_any_proxy = match app_type {
            Some(app) => {
                let mut stmt = conn.prepare_cached(
                    "SELECT EXISTS(
                        SELECT 1 FROM proxy_request_logs
                        WHERE app_type = ?1
                          AND COALESCE(data_source, 'proxy') = 'proxy'
                        LIMIT 1
                    )",
                )?;
                stmt.query_row([app], |row| row.get::<_, i64>(0))? != 0
            }
            None => {
                let mut stmt = conn.prepare_cached(
                    "SELECT EXISTS(
                        SELECT 1 FROM proxy_request_logs
                        WHERE COALESCE(data_source, 'proxy') = 'proxy'
                        LIMIT 1
                    )",
                )?;
                stmt.query_row([], |row| row.get::<_, i64>(0))? != 0
            }
        };
        if !has_any_proxy {
            return Ok(false);
        }

        match (app_type, range) {
            (Some(app), Some((start, end))) => {
                let min_ts = start.saturating_sub(SESSION_PROXY_DEDUP_WINDOW_SECONDS);
                let max_ts = end.saturating_add(SESSION_PROXY_DEDUP_WINDOW_SECONDS);
                let mut stmt = conn.prepare_cached(
                    "SELECT EXISTS(
                        SELECT 1 FROM proxy_request_logs
                        WHERE app_type = ?1
                          AND COALESCE(data_source, 'proxy') = 'proxy'
                          AND status_code >= 200 AND status_code < 300
                          AND created_at >= ?2 AND created_at <= ?3
                        LIMIT 1
                    )",
                )?;
                Ok(stmt.query_row(params![app, min_ts, max_ts], |row| row.get::<_, i64>(0))? != 0)
            }
            (Some(app), None) => {
                let mut stmt = conn.prepare_cached(
                    "SELECT EXISTS(
                        SELECT 1 FROM proxy_request_logs
                        WHERE app_type = ?1
                          AND COALESCE(data_source, 'proxy') = 'proxy'
                          AND status_code >= 200 AND status_code < 300
                        LIMIT 1
                    )",
                )?;
                Ok(stmt.query_row([app], |row| row.get::<_, i64>(0))? != 0)
            }
            (None, Some((start, end))) => {
                let min_ts = start.saturating_sub(SESSION_PROXY_DEDUP_WINDOW_SECONDS);
                let max_ts = end.saturating_add(SESSION_PROXY_DEDUP_WINDOW_SECONDS);
                let mut stmt = conn.prepare_cached(
                    "SELECT EXISTS(
                        SELECT 1 FROM proxy_request_logs
                        WHERE COALESCE(data_source, 'proxy') = 'proxy'
                          AND status_code >= 200 AND status_code < 300
                          AND created_at >= ?1 AND created_at <= ?2
                        LIMIT 1
                    )",
                )?;
                Ok(stmt.query_row(params![min_ts, max_ts], |row| row.get::<_, i64>(0))? != 0)
            }
            (None, None) => {
                let mut stmt = conn.prepare_cached(
                    "SELECT EXISTS(
                        SELECT 1 FROM proxy_request_logs
                        WHERE COALESCE(data_source, 'proxy') = 'proxy'
                          AND status_code >= 200 AND status_code < 300
                        LIMIT 1
                    )",
                )?;
                Ok(stmt.query_row([], |row| row.get::<_, i64>(0))? != 0)
            }
        }
    })();

    result.unwrap_or(true)
}

pub(crate) fn effective_usage_log_filter_for_scope(
    conn: &Connection,
    log_alias: &str,
    app_type: Option<&str>,
    range: Option<(i64, i64)>,
) -> String {
    if has_effective_proxy_usage_rows(conn, app_type, range) {
        effective_usage_log_filter(log_alias)
    } else {
        "1 = 1".to_string()
    }
}

pub(crate) fn effective_usage_log_filter(log_alias: &str) -> String {
    let data_source = data_source_expr(log_alias);
    let proxy_data_source = data_source_expr("proxy_dedup");
    let fresh_proxy = crate::services::sql_helpers::fresh_input_sql("proxy_dedup");
    let fresh_session = crate::services::sql_helpers::fresh_input_sql(log_alias);
    let model_match = session_proxy_model_match_sql(
        "proxy_dedup.model",
        "proxy_dedup.request_model",
        "proxy_dedup.request_id",
        &format!("{log_alias}.model"),
        &format!("{log_alias}.app_type"),
        Some(&data_source),
    );
    format!(
        "NOT (
            {data_source} IN ('session_log', 'codex_session', 'gemini_session', 'opencode_session', 'agy_session')
            AND EXISTS (
                SELECT 1
                FROM proxy_request_logs proxy_dedup
                WHERE {proxy_data_source} = 'proxy'
                  AND proxy_dedup.app_type = {log_alias}.app_type
                  AND proxy_dedup.status_code >= 200
                  AND proxy_dedup.status_code < 300
                  AND (
                      CASE
                          WHEN {data_source} = 'agy_session' THEN {fresh_proxy} = {fresh_session}
                          ELSE proxy_dedup.input_tokens = {log_alias}.input_tokens
                      END
                  )
                  AND proxy_dedup.output_tokens = {log_alias}.output_tokens
                  AND proxy_dedup.cache_read_tokens = {log_alias}.cache_read_tokens
                  AND (
                      proxy_dedup.cache_creation_tokens = {log_alias}.cache_creation_tokens
                      OR (
                          {log_alias}.cache_creation_tokens = 0
                          AND {data_source} IN ('codex_session', 'gemini_session', 'opencode_session')
                      )
                      OR (
                          proxy_dedup.cache_creation_tokens = 0
                          AND {data_source} = 'agy_session'
                      )
                  )
                  AND proxy_dedup.created_at BETWEEN
                      {log_alias}.created_at - {SESSION_PROXY_DEDUP_WINDOW_SECONDS}
                      AND {log_alias}.created_at + {SESSION_PROXY_DEDUP_WINDOW_SECONDS}
                  AND {model_match}
            )
        )"
    )
}

/// 跨源去重指纹键。
///
/// `cache_creation_tokens`：Codex/Gemini session 日志不暴露该字段，调用方传 0
/// 表示"未知"，匹配器会放行 proxy 侧任意 cache_creation_tokens 值。
#[derive(Debug, Clone, Copy)]
pub(crate) struct DedupKey<'a> {
    pub app_type: &'a str,
    pub model: &'a str,
    pub input_tokens: u32,
    pub output_tokens: u32,
    pub cache_read_tokens: u32,
    pub cache_creation_tokens: u32,
    pub created_at: i64,
}

/// session 日志写入前的统一去重判定。
///
/// 命中以下任一条件即跳过插入：① `request_id` 已存在；② 时间窗口内存在
/// 与 `key` 匹配的 proxy 日志（指纹去重）。
pub(crate) fn should_skip_session_insert(
    conn: &Connection,
    request_id: &str,
    key: &DedupKey,
) -> Result<bool, AppError> {
    if proxy_request_id_exists(conn, request_id)? {
        return Ok(true);
    }
    has_matching_proxy_usage_log(conn, key)
}

fn proxy_request_id_exists(conn: &Connection, request_id: &str) -> Result<bool, AppError> {
    // prepare_cached：批量导入时同一 SQL 只编译一次，逐行复用编译后的语句。
    let mut stmt = conn
        .prepare_cached("SELECT EXISTS(SELECT 1 FROM proxy_request_logs WHERE request_id = ?1)")
        .map_err(|e| AppError::Database(format!("查询 request_id 失败: {e}")))?;
    stmt.query_row(params![request_id], |row| row.get::<_, bool>(0))
        .map_err(|e| AppError::Database(format!("查询 request_id 失败: {e}")))
}

pub(crate) fn has_matching_proxy_usage_log(
    conn: &Connection,
    key: &DedupKey,
) -> Result<bool, AppError> {
    let allow_missing_cache_creation =
        matches!(key.app_type, "codex" | "gemini" | "opencode") && key.cache_creation_tokens == 0;

    let l_data_source = data_source_expr("l");
    let model_match = session_proxy_model_match_sql(
        "l.model",
        "l.request_model",
        "l.request_id",
        "?2",
        "?1",
        None,
    );
    let input_predicate = if key.app_type == "agy" {
        let fresh_proxy = crate::services::sql_helpers::fresh_input_sql("l");
        format!("{fresh_proxy} = ?3")
    } else {
        "l.input_tokens = ?3".to_string()
    };
    let sql = format!(
        "SELECT EXISTS (
            SELECT 1
            FROM proxy_request_logs l
            WHERE {l_data_source} = 'proxy'
              AND l.app_type = ?1
              AND l.status_code >= 200
              AND l.status_code < 300
              AND {input_predicate}
              AND l.output_tokens = ?4
              AND l.cache_read_tokens = ?5
              AND (l.cache_creation_tokens = ?6 OR ?9 = 1 OR (l.cache_creation_tokens = 0 AND ?1 = 'agy'))
              AND l.created_at BETWEEN ?7 - ?8 AND ?7 + ?8
              AND {model_match}
        )"
    );

    // SQL 文本对固定别名恒定，prepare_cached 可在批量导入时复用编译结果。
    let mut stmt = conn
        .prepare_cached(&sql)
        .map_err(|e| AppError::Database(format!("查询重复代理用量日志失败: {e}")))?;
    stmt.query_row(
        params![
            key.app_type,
            key.model,
            key.input_tokens as i64,
            key.output_tokens as i64,
            key.cache_read_tokens as i64,
            key.cache_creation_tokens as i64,
            key.created_at,
            SESSION_PROXY_DEDUP_WINDOW_SECONDS,
            allow_missing_cache_creation as i64,
        ],
        |row| row.get::<_, bool>(0),
    )
    .map_err(|e| AppError::Database(format!("查询重复代理用量日志失败: {e}")))
}

/// Observability-only probe for duplicate Codex session imports.
///
/// A match is reported but not suppressed because independent requests can
/// legitimately share a token fingerprint.
pub(crate) fn has_suspected_codex_session_duplicate(
    conn: &Connection,
    request_id: &str,
    key: &DedupKey,
) -> Result<bool, AppError> {
    let data_source = data_source_expr("l");
    let sql = format!(
        "SELECT EXISTS (
            SELECT 1
            FROM proxy_request_logs l
            WHERE l.app_type = 'codex'
              AND {data_source} = 'codex_session'
              AND l.request_id <> ?1
              AND LOWER(l.model) = LOWER(?2)
              AND l.input_tokens = ?3
              AND l.output_tokens = ?4
              AND l.cache_read_tokens = ?5
              AND l.created_at BETWEEN ?6 - ?7 AND ?6 + ?7
        )"
    );
    let mut stmt = conn
        .prepare_cached(&sql)
        .map_err(|e| AppError::Database(format!("查询疑似重复 Codex 会话用量失败: {e}")))?;
    stmt.query_row(
        params![
            request_id,
            key.model,
            key.input_tokens as i64,
            key.output_tokens as i64,
            key.cache_read_tokens as i64,
            key.created_at,
            SESSION_PROXY_DEDUP_WINDOW_SECONDS,
        ],
        |row| row.get::<_, bool>(0),
    )
    .map_err(|e| AppError::Database(format!("查询疑似重复 Codex 会话用量失败: {e}")))
}

#[derive(Debug, Clone, Default)]
struct RollupDateBounds {
    start: Option<String>,
    end: Option<String>,
    is_empty: bool,
}

fn local_datetime_from_timestamp(ts: i64) -> Result<chrono::DateTime<Local>, AppError> {
    Local
        .timestamp_opt(ts, 0)
        .single()
        .ok_or_else(|| AppError::Database(format!("无法解析本地时间戳: {ts}")))
}

fn compute_rollup_date_bounds(
    start_ts: Option<i64>,
    end_ts: Option<i64>,
) -> Result<RollupDateBounds, AppError> {
    let start = match start_ts {
        Some(ts) => {
            let local = local_datetime_from_timestamp(ts)?;
            let day = local.date_naive();
            if local.time().num_seconds_from_midnight() == 0 {
                Some(day.format("%Y-%m-%d").to_string())
            } else {
                day.succ_opt()
                    .map(|next| next.format("%Y-%m-%d").to_string())
            }
        }
        None => None,
    };

    let end = match end_ts {
        Some(ts) => {
            let local = local_datetime_from_timestamp(ts)?;
            let day = local.date_naive();
            if local.time().hour() == 23 && local.time().minute() == 59 {
                Some(day.format("%Y-%m-%d").to_string())
            } else {
                day.pred_opt()
                    .map(|prev| prev.format("%Y-%m-%d").to_string())
            }
        }
        None => None,
    };

    let is_empty = matches!((&start, &end), (Some(start), Some(end)) if start > end);

    Ok(RollupDateBounds {
        start,
        end,
        is_empty,
    })
}

fn push_rollup_date_filters(
    conditions: &mut Vec<String>,
    params: &mut Vec<Box<dyn rusqlite::ToSql>>,
    column: &str,
    bounds: &RollupDateBounds,
) {
    if bounds.is_empty {
        conditions.push("1 = 0".to_string());
        return;
    }

    if let Some(start) = &bounds.start {
        conditions.push(format!("{column} >= ?"));
        params.push(Box::new(start.clone()));
    }

    if let Some(end) = &bounds.end {
        conditions.push(format!("{column} <= ?"));
        params.push(Box::new(end.clone()));
    }
}

fn local_day_start_rfc3339(day: NaiveDate) -> String {
    let local_midnight = day
        .and_hms_opt(0, 0, 0)
        .and_then(|naive| match Local.from_local_datetime(&naive) {
            chrono::LocalResult::Single(dt) => Some(dt),
            chrono::LocalResult::Ambiguous(earliest, _) => Some(earliest),
            chrono::LocalResult::None => None,
        })
        .unwrap_or_else(Local::now);

    local_midnight.to_rfc3339()
}

impl Database {
    /// 获取使用量汇总
    pub fn get_usage_summary(
        &self,
        start_date: Option<i64>,
        end_date: Option<i64>,
        app_type: Option<&str>,
    ) -> Result<UsageSummary, AppError> {
        let conn = lock_conn!(self.conn);

        // Build detail WHERE clause
        let range = start_date.zip(end_date);
        let mut conditions = vec![effective_usage_log_filter_for_scope(
            &conn, "l", app_type, range,
        )];
        let mut params_vec: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();

        if let Some(start) = start_date {
            conditions.push("l.created_at >= ?".to_string());
            params_vec.push(Box::new(start));
        }
        if let Some(end) = end_date {
            conditions.push("l.created_at <= ?".to_string());
            params_vec.push(Box::new(end));
        }
        if let Some(at) = app_type {
            conditions.push("l.app_type = ?".to_string());
            params_vec.push(Box::new(at.to_string()));
        }

        let where_clause = if conditions.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", conditions.join(" AND "))
        };

        // Only include rolled-up rows for full local days that are fully covered by the range.
        let mut rollup_conditions: Vec<String> = Vec::new();
        let mut rollup_params: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();
        let rollup_bounds = compute_rollup_date_bounds(start_date, end_date)?;

        push_rollup_date_filters(
            &mut rollup_conditions,
            &mut rollup_params,
            "date",
            &rollup_bounds,
        );
        if let Some(at) = app_type {
            rollup_conditions.push("app_type = ?".to_string());
            rollup_params.push(Box::new(at.to_string()));
        }

        let rollup_where = if rollup_conditions.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", rollup_conditions.join(" AND "))
        };

        let fresh_input_detail = fresh_input_sql("l");
        let fresh_input_rollup = fresh_input_sql("");
        let sql = format!(
            "SELECT
                COALESCE(d.total_requests, 0) + COALESCE(r.total_requests, 0),
                COALESCE(d.total_cost, 0) + COALESCE(r.total_cost, 0),
                COALESCE(d.total_input_tokens, 0) + COALESCE(r.total_input_tokens, 0),
                COALESCE(d.total_output_tokens, 0) + COALESCE(r.total_output_tokens, 0),
                COALESCE(d.total_cache_creation_tokens, 0) + COALESCE(r.total_cache_creation_tokens, 0),
                COALESCE(d.total_cache_read_tokens, 0) + COALESCE(r.total_cache_read_tokens, 0),
                COALESCE(d.success_count, 0) + COALESCE(r.success_count, 0)
            FROM
                (SELECT
                    COUNT(*) as total_requests,
                    COALESCE(SUM(CAST(l.total_cost_usd AS REAL)), 0) as total_cost,
                    COALESCE(SUM({fresh_input_detail}), 0) as total_input_tokens,
                    COALESCE(SUM(l.output_tokens), 0) as total_output_tokens,
                    COALESCE(SUM(l.cache_creation_tokens), 0) as total_cache_creation_tokens,
                    COALESCE(SUM(l.cache_read_tokens), 0) as total_cache_read_tokens,
                    COALESCE(SUM(CASE WHEN l.status_code >= 200 AND l.status_code < 300 THEN 1 ELSE 0 END), 0) as success_count
                 FROM proxy_request_logs l {where_clause}) d,
                (SELECT
                    COALESCE(SUM(request_count), 0) as total_requests,
                    COALESCE(SUM(CAST(total_cost_usd AS REAL)), 0) as total_cost,
                    COALESCE(SUM({fresh_input_rollup}), 0) as total_input_tokens,
                    COALESCE(SUM(output_tokens), 0) as total_output_tokens,
                    COALESCE(SUM(cache_creation_tokens), 0) as total_cache_creation_tokens,
                    COALESCE(SUM(cache_read_tokens), 0) as total_cache_read_tokens,
                    COALESCE(SUM(success_count), 0) as success_count
                 FROM usage_daily_rollups {rollup_where}) r"
        );

        // Combine params: detail params first, then rollup params
        let mut all_params: Vec<Box<dyn rusqlite::ToSql>> = params_vec;
        all_params.extend(rollup_params);
        let param_refs: Vec<&dyn rusqlite::ToSql> = all_params.iter().map(|p| p.as_ref()).collect();

        let result = conn.query_row(&sql, param_refs.as_slice(), |row| {
            let total_requests: i64 = row.get(0)?;
            let total_cost: f64 = row.get(1)?;
            let total_input_tokens: i64 = row.get(2)?;
            let total_output_tokens: i64 = row.get(3)?;
            let total_cache_creation_tokens: i64 = row.get(4)?;
            let total_cache_read_tokens: i64 = row.get(5)?;
            let success_count: i64 = row.get(6)?;

            let success_rate = if total_requests > 0 {
                (success_count as f32 / total_requests as f32) * 100.0
            } else {
                0.0
            };

            let (real_total_tokens, cache_hit_rate) = derive_real_total_and_hit_rate(
                total_input_tokens as u64,
                total_output_tokens as u64,
                total_cache_creation_tokens as u64,
                total_cache_read_tokens as u64,
            );

            Ok(UsageSummary {
                total_requests: total_requests as u64,
                total_cost: format!("{total_cost:.6}"),
                total_input_tokens: total_input_tokens as u64,
                total_output_tokens: total_output_tokens as u64,
                total_cache_creation_tokens: total_cache_creation_tokens as u64,
                total_cache_read_tokens: total_cache_read_tokens as u64,
                success_rate,
                real_total_tokens,
                cache_hit_rate,
            })
        })?;

        Ok(result)
    }

    /// 按 app_type 维度拆分的使用量汇总，用于 Dashboard 的分应用展示条。
    /// 返回所有有数据的 app_type，按 real_total_tokens 降序。
    ///
    /// Single SQL with `GROUP BY app_type` — avoids the N+1 round-trip that
    /// would result from invoking `get_usage_summary` once per app_type.
    pub fn get_usage_summary_by_app(
        &self,
        start_date: Option<i64>,
        end_date: Option<i64>,
    ) -> Result<Vec<UsageSummaryByApp>, AppError> {
        let conn = lock_conn!(self.conn);

        let range = start_date.zip(end_date);
        let mut detail_conditions = vec![effective_usage_log_filter_for_scope(
            &conn, "l", None, range,
        )];
        let mut detail_params: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();
        if let Some(start) = start_date {
            detail_conditions.push("l.created_at >= ?".to_string());
            detail_params.push(Box::new(start));
        }
        if let Some(end) = end_date {
            detail_conditions.push("l.created_at <= ?".to_string());
            detail_params.push(Box::new(end));
        }
        let detail_where = format!("WHERE {}", detail_conditions.join(" AND "));

        let rollup_bounds = compute_rollup_date_bounds(start_date, end_date)?;
        let mut rollup_conditions: Vec<String> = Vec::new();
        let mut rollup_params: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();
        push_rollup_date_filters(
            &mut rollup_conditions,
            &mut rollup_params,
            "date",
            &rollup_bounds,
        );
        let rollup_where = if rollup_conditions.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", rollup_conditions.join(" AND "))
        };

        let fresh_input_detail = fresh_input_sql("l");
        let fresh_input_rollup = fresh_input_sql("");

        let sql = format!(
            "SELECT app_type,
                SUM(req_count) as req_count,
                SUM(cost) as cost,
                SUM(input_t) as input_t,
                SUM(output_t) as output_t,
                SUM(cache_create_t) as cache_create_t,
                SUM(cache_read_t) as cache_read_t,
                SUM(success_count) as success_count
            FROM (
                SELECT l.app_type,
                    COUNT(*) as req_count,
                    COALESCE(SUM(CAST(l.total_cost_usd AS REAL)), 0) as cost,
                    COALESCE(SUM({fresh_input_detail}), 0) as input_t,
                    COALESCE(SUM(l.output_tokens), 0) as output_t,
                    COALESCE(SUM(l.cache_creation_tokens), 0) as cache_create_t,
                    COALESCE(SUM(l.cache_read_tokens), 0) as cache_read_t,
                    COALESCE(SUM(CASE WHEN l.status_code >= 200 AND l.status_code < 300 THEN 1 ELSE 0 END), 0) as success_count
                FROM proxy_request_logs l {detail_where}
                GROUP BY l.app_type
                UNION ALL
                SELECT app_type,
                    COALESCE(SUM(request_count), 0),
                    COALESCE(SUM(CAST(total_cost_usd AS REAL)), 0),
                    COALESCE(SUM({fresh_input_rollup}), 0),
                    COALESCE(SUM(output_tokens), 0),
                    COALESCE(SUM(cache_creation_tokens), 0),
                    COALESCE(SUM(cache_read_tokens), 0),
                    COALESCE(SUM(success_count), 0)
                FROM usage_daily_rollups {rollup_where}
                GROUP BY app_type
            )
            GROUP BY app_type"
        );

        let mut combined: Vec<Box<dyn rusqlite::ToSql>> = detail_params;
        combined.extend(rollup_params);
        let refs: Vec<&dyn rusqlite::ToSql> = combined.iter().map(|p| p.as_ref()).collect();

        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(refs.as_slice(), |row| {
            let app_type: String = row.get(0)?;
            let total_requests: i64 = row.get(1)?;
            let total_cost: f64 = row.get(2)?;
            let total_input_tokens: i64 = row.get(3)?;
            let total_output_tokens: i64 = row.get(4)?;
            let total_cache_creation_tokens: i64 = row.get(5)?;
            let total_cache_read_tokens: i64 = row.get(6)?;
            let success_count: i64 = row.get(7)?;

            let success_rate = if total_requests > 0 {
                (success_count as f32 / total_requests as f32) * 100.0
            } else {
                0.0
            };
            let (real_total_tokens, cache_hit_rate) = derive_real_total_and_hit_rate(
                total_input_tokens as u64,
                total_output_tokens as u64,
                total_cache_creation_tokens as u64,
                total_cache_read_tokens as u64,
            );

            Ok(UsageSummaryByApp {
                app_type,
                summary: UsageSummary {
                    total_requests: total_requests as u64,
                    total_cost: format!("{total_cost:.6}"),
                    total_input_tokens: total_input_tokens as u64,
                    total_output_tokens: total_output_tokens as u64,
                    total_cache_creation_tokens: total_cache_creation_tokens as u64,
                    total_cache_read_tokens: total_cache_read_tokens as u64,
                    success_rate,
                    real_total_tokens,
                    cache_hit_rate,
                },
            })
        })?;

        let mut summaries = Vec::new();
        for row in rows {
            let item = row?;
            if item.summary.total_requests == 0 && item.summary.real_total_tokens == 0 {
                continue;
            }
            summaries.push(item);
        }
        summaries.sort_by(|a, b| {
            b.summary
                .real_total_tokens
                .cmp(&a.summary.real_total_tokens)
        });
        Ok(summaries)
    }

    /// 获取每日趋势（滑动窗口，<=24h 按小时，>24h 按天，窗口与汇总一致）
    pub fn get_daily_trends(
        &self,
        start_date: Option<i64>,
        end_date: Option<i64>,
        app_type: Option<&str>,
    ) -> Result<Vec<DailyStats>, AppError> {
        let conn = lock_conn!(self.conn);

        let end_ts = end_date.unwrap_or_else(|| Local::now().timestamp());
        let mut start_ts = start_date.unwrap_or_else(|| end_ts - 24 * 60 * 60);

        if start_ts >= end_ts {
            start_ts = end_ts - 24 * 60 * 60;
        }

        let duration = end_ts - start_ts;
        if duration <= 24 * 60 * 60 {
            let bucket_seconds: i64 = 60 * 60;
            let mut bucket_count: i64 = if duration <= 0 {
                1
            } else {
                (duration + bucket_seconds - 1) / bucket_seconds
            };

            if bucket_count < 1 {
                bucket_count = 1;
            }

            let app_type_filter = if app_type.is_some() {
                "AND l.app_type = ?5"
            } else {
                ""
            };

            let effective_filter = effective_usage_log_filter_for_scope(
                &conn,
                "l",
                app_type,
                Some((start_ts, end_ts)),
            );
            let fresh_input = fresh_input_sql("l");
            // Fold an inclusive end on an hour boundary into the last bucket before summing.
            let sql = format!(
                "SELECT
                    MIN(CAST((l.created_at - ?1) / ?3 AS INTEGER), ?4) as bucket_idx,
                    COUNT(*) as request_count,
                    COALESCE(SUM(CAST(l.total_cost_usd AS REAL)), 0) as total_cost,
                    COALESCE(SUM({fresh_input} + l.output_tokens), 0) as total_tokens,
                    COALESCE(SUM({fresh_input}), 0) as total_input_tokens,
                    COALESCE(SUM(l.output_tokens), 0) as total_output_tokens,
                    COALESCE(SUM(l.cache_creation_tokens), 0) as total_cache_creation_tokens,
                    COALESCE(SUM(l.cache_read_tokens), 0) as total_cache_read_tokens
                FROM proxy_request_logs l
                WHERE l.created_at >= ?1 AND l.created_at <= ?2
                  AND {effective_filter} {app_type_filter}
                GROUP BY bucket_idx
                ORDER BY bucket_idx ASC"
            );

            let mut stmt = conn.prepare(&sql)?;
            let row_mapper = |row: &rusqlite::Row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    DailyStats {
                        date: String::new(),
                        request_count: row.get::<_, i64>(1)? as u64,
                        total_cost: format!("{:.6}", row.get::<_, f64>(2)?),
                        total_tokens: row.get::<_, i64>(3)? as u64,
                        total_input_tokens: row.get::<_, i64>(4)? as u64,
                        total_output_tokens: row.get::<_, i64>(5)? as u64,
                        total_cache_creation_tokens: row.get::<_, i64>(6)? as u64,
                        total_cache_read_tokens: row.get::<_, i64>(7)? as u64,
                    },
                ))
            };

            let mut map: HashMap<i64, DailyStats> = HashMap::new();

            let rows = if let Some(at) = app_type {
                stmt.query_map(
                    params![start_ts, end_ts, bucket_seconds, bucket_count - 1, at],
                    row_mapper,
                )?
            } else {
                stmt.query_map(
                    params![start_ts, end_ts, bucket_seconds, bucket_count - 1],
                    row_mapper,
                )?
            };
            for row in rows {
                let (bucket_idx, stat) = row?;
                map.insert(bucket_idx, stat);
            }

            let mut stats = Vec::with_capacity(bucket_count as usize);
            for i in 0..bucket_count {
                let bucket_start_ts = start_ts + i * bucket_seconds;
                let bucket_start = local_datetime_from_timestamp(bucket_start_ts)?;
                let date = bucket_start.to_rfc3339();

                if let Some(mut stat) = map.remove(&i) {
                    stat.date = date;
                    stats.push(stat);
                } else {
                    stats.push(DailyStats {
                        date,
                        request_count: 0,
                        total_cost: "0.000000".to_string(),
                        total_tokens: 0,
                        total_input_tokens: 0,
                        total_output_tokens: 0,
                        total_cache_creation_tokens: 0,
                        total_cache_read_tokens: 0,
                    });
                }
            }

            return Ok(stats);
        }

        let start_day = local_datetime_from_timestamp(start_ts)?.date_naive();
        let end_day = local_datetime_from_timestamp(end_ts)?.date_naive();
        let bucket_count = (end_day.signed_duration_since(start_day).num_days() + 1) as usize;

        let app_type_filter = if app_type.is_some() {
            "AND l.app_type = ?3"
        } else {
            ""
        };

        let effective_filter =
            effective_usage_log_filter_for_scope(&conn, "l", app_type, Some((start_ts, end_ts)));
        let fresh_input = fresh_input_sql("l");
        let detail_sql = format!(
            "SELECT
                date(l.created_at, 'unixepoch', 'localtime') as bucket_date,
                COUNT(*) as request_count,
                COALESCE(SUM(CAST(l.total_cost_usd AS REAL)), 0) as total_cost,
                COALESCE(SUM({fresh_input} + l.output_tokens), 0) as total_tokens,
                COALESCE(SUM({fresh_input}), 0) as total_input_tokens,
                COALESCE(SUM(l.output_tokens), 0) as total_output_tokens,
                COALESCE(SUM(l.cache_creation_tokens), 0) as total_cache_creation_tokens,
                COALESCE(SUM(l.cache_read_tokens), 0) as total_cache_read_tokens
            FROM proxy_request_logs l
            WHERE l.created_at >= ?1 AND l.created_at <= ?2
              AND {effective_filter} {app_type_filter}
            GROUP BY bucket_date
            ORDER BY bucket_date ASC"
        );

        let mut detail_stmt = conn.prepare(&detail_sql)?;
        let detail_row_mapper = |row: &rusqlite::Row| {
            Ok((
                row.get::<_, String>(0)?,
                DailyStats {
                    date: String::new(),
                    request_count: row.get::<_, i64>(1)? as u64,
                    total_cost: format!("{:.6}", row.get::<_, f64>(2)?),
                    total_tokens: row.get::<_, i64>(3)? as u64,
                    total_input_tokens: row.get::<_, i64>(4)? as u64,
                    total_output_tokens: row.get::<_, i64>(5)? as u64,
                    total_cache_creation_tokens: row.get::<_, i64>(6)? as u64,
                    total_cache_read_tokens: row.get::<_, i64>(7)? as u64,
                },
            ))
        };

        let mut map: HashMap<NaiveDate, DailyStats> = HashMap::new();
        let detail_rows = if let Some(at) = app_type {
            detail_stmt.query_map(params![start_ts, end_ts, at], detail_row_mapper)?
        } else {
            detail_stmt.query_map(params![start_ts, end_ts], detail_row_mapper)?
        };

        for row in detail_rows {
            let (bucket_date, stat) = row?;
            let date = NaiveDate::parse_from_str(&bucket_date, "%Y-%m-%d")
                .map_err(|err| AppError::Database(format!("解析趋势日期失败: {err}")))?;
            map.insert(date, stat);
        }

        let rollup_bounds = compute_rollup_date_bounds(Some(start_ts), Some(end_ts))?;
        let mut rollup_conditions = Vec::new();
        let mut rollup_params: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();
        push_rollup_date_filters(
            &mut rollup_conditions,
            &mut rollup_params,
            "date",
            &rollup_bounds,
        );
        if let Some(at) = app_type {
            rollup_conditions.push("app_type = ?".to_string());
            rollup_params.push(Box::new(at.to_string()));
        }

        let rollup_where = if rollup_conditions.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", rollup_conditions.join(" AND "))
        };

        let fresh_input_rollup = fresh_input_sql("");
        let rollup_sql = format!(
            "SELECT
                date,
                COALESCE(SUM(request_count), 0),
                COALESCE(SUM(CAST(total_cost_usd AS REAL)), 0),
                COALESCE(SUM({fresh_input_rollup} + output_tokens), 0),
                COALESCE(SUM({fresh_input_rollup}), 0),
                COALESCE(SUM(output_tokens), 0),
                COALESCE(SUM(cache_creation_tokens), 0),
                COALESCE(SUM(cache_read_tokens), 0)
            FROM usage_daily_rollups
            {rollup_where}
            GROUP BY date
            ORDER BY date ASC"
        );

        let mut rollup_stmt = conn.prepare(&rollup_sql)?;
        let rollup_row_mapper = |row: &rusqlite::Row| {
            Ok((
                row.get::<_, String>(0)?,
                (
                    row.get::<_, i64>(1)? as u64,
                    row.get::<_, f64>(2)?,
                    row.get::<_, i64>(3)? as u64,
                    row.get::<_, i64>(4)? as u64,
                    row.get::<_, i64>(5)? as u64,
                    row.get::<_, i64>(6)? as u64,
                    row.get::<_, i64>(7)? as u64,
                ),
            ))
        };
        let rollup_param_refs: Vec<&dyn rusqlite::ToSql> =
            rollup_params.iter().map(|param| param.as_ref()).collect();
        let rollup_rows = rollup_stmt.query_map(rollup_param_refs.as_slice(), rollup_row_mapper)?;

        for row in rollup_rows {
            let (bucket_date, (req, cost, tok, inp, out, cc, cr)) = row?;
            let date = NaiveDate::parse_from_str(&bucket_date, "%Y-%m-%d")
                .map_err(|err| AppError::Database(format!("解析 rollup 趋势日期失败: {err}")))?;
            let entry = map.entry(date).or_insert_with(|| DailyStats {
                date: String::new(),
                request_count: 0,
                total_cost: "0.000000".to_string(),
                total_tokens: 0,
                total_input_tokens: 0,
                total_output_tokens: 0,
                total_cache_creation_tokens: 0,
                total_cache_read_tokens: 0,
            });
            entry.request_count += req;
            let existing_cost: f64 = entry.total_cost.parse().unwrap_or(0.0);
            entry.total_cost = format!("{:.6}", existing_cost + cost);
            entry.total_tokens += tok;
            entry.total_input_tokens += inp;
            entry.total_output_tokens += out;
            entry.total_cache_creation_tokens += cc;
            entry.total_cache_read_tokens += cr;
        }

        let mut stats = Vec::with_capacity(bucket_count);
        let mut current_day = start_day;
        for _ in 0..bucket_count {
            let date = local_day_start_rfc3339(current_day);

            if let Some(mut stat) = map.remove(&current_day) {
                stat.date = date;
                stats.push(stat);
            } else {
                stats.push(DailyStats {
                    date,
                    request_count: 0,
                    total_cost: "0.000000".to_string(),
                    total_tokens: 0,
                    total_input_tokens: 0,
                    total_output_tokens: 0,
                    total_cache_creation_tokens: 0,
                    total_cache_read_tokens: 0,
                });
            }

            current_day = current_day.succ_opt().unwrap_or(current_day);
        }

        Ok(stats)
    }

    /// 获取 Provider 统计
    pub fn get_provider_stats(
        &self,
        start_date: Option<i64>,
        end_date: Option<i64>,
        app_type: Option<&str>,
    ) -> Result<Vec<ProviderStats>, AppError> {
        let conn = lock_conn!(self.conn);

        let range = start_date.zip(end_date);
        let mut detail_conditions = vec![effective_usage_log_filter_for_scope(
            &conn, "l", app_type, range,
        )];
        let mut detail_params: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();
        if let Some(start) = start_date {
            detail_conditions.push("l.created_at >= ?".to_string());
            detail_params.push(Box::new(start));
        }
        if let Some(end) = end_date {
            detail_conditions.push("l.created_at <= ?".to_string());
            detail_params.push(Box::new(end));
        }
        if let Some(at) = app_type {
            detail_conditions.push("l.app_type = ?".to_string());
            detail_params.push(Box::new(at.to_string()));
        }
        let detail_where = if detail_conditions.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", detail_conditions.join(" AND "))
        };

        let mut rollup_conditions = Vec::new();
        let mut rollup_params: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();
        let rollup_bounds = compute_rollup_date_bounds(start_date, end_date)?;
        push_rollup_date_filters(
            &mut rollup_conditions,
            &mut rollup_params,
            "r.date",
            &rollup_bounds,
        );
        if let Some(at) = app_type {
            rollup_conditions.push("r.app_type = ?".to_string());
            rollup_params.push(Box::new(at.to_string()));
        }
        let rollup_where = if rollup_conditions.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", rollup_conditions.join(" AND "))
        };

        // UNION detail logs + rollup data, then aggregate
        let detail_pname = provider_name_coalesce("l", "p");
        let rollup_pname = provider_name_coalesce("r", "p2");
        let fresh_input_detail = fresh_input_sql("l");
        let fresh_input_rollup = fresh_input_sql("r");
        let sql = format!(
            "SELECT
                provider_id, app_type, provider_name,
                SUM(request_count) as request_count,
                SUM(total_tokens) as total_tokens,
                SUM(total_cost) as total_cost,
                SUM(success_count) as success_count,
                CASE WHEN SUM(request_count) > 0
                    THEN SUM(latency_sum) / SUM(request_count)
                    ELSE 0 END as avg_latency
            FROM (
                SELECT l.provider_id, l.app_type,
                    {detail_pname} as provider_name,
                    COUNT(*) as request_count,
                    COALESCE(SUM({fresh_input_detail} + l.output_tokens), 0) as total_tokens,
                    COALESCE(SUM(CAST(l.total_cost_usd AS REAL)), 0) as total_cost,
                    COALESCE(SUM(CASE WHEN l.status_code >= 200 AND l.status_code < 300 THEN 1 ELSE 0 END), 0) as success_count,
                    COALESCE(SUM(l.latency_ms), 0) as latency_sum
                FROM proxy_request_logs l
                LEFT JOIN providers p ON l.provider_id = p.id AND l.app_type = p.app_type
                {detail_where}
                GROUP BY l.provider_id, l.app_type
                UNION ALL
                SELECT r.provider_id, r.app_type,
                    {rollup_pname} as provider_name,
                    COALESCE(SUM(r.request_count), 0),
                    COALESCE(SUM({fresh_input_rollup} + r.output_tokens), 0),
                    COALESCE(SUM(CAST(r.total_cost_usd AS REAL)), 0),
                    COALESCE(SUM(r.success_count), 0),
                    COALESCE(SUM(r.avg_latency_ms * r.request_count), 0)
                FROM usage_daily_rollups r
                LEFT JOIN providers p2 ON r.provider_id = p2.id AND r.app_type = p2.app_type
                {rollup_where}
                GROUP BY r.provider_id, r.app_type
            )
            GROUP BY provider_id, app_type
            ORDER BY total_cost DESC"
        );

        let mut stmt = conn.prepare(&sql)?;
        let mut params: Vec<Box<dyn rusqlite::ToSql>> = detail_params;
        params.extend(rollup_params);
        let param_refs: Vec<&dyn rusqlite::ToSql> = params.iter().map(|p| p.as_ref()).collect();
        let row_mapper = |row: &rusqlite::Row| {
            let request_count: i64 = row.get(3)?;
            let success_count: i64 = row.get(6)?;
            let success_rate = if request_count > 0 {
                (success_count as f32 / request_count as f32) * 100.0
            } else {
                0.0
            };

            Ok(ProviderStats {
                provider_id: row.get(0)?,
                provider_name: row.get(2)?,
                request_count: request_count as u64,
                total_tokens: row.get::<_, i64>(4)? as u64,
                total_cost: format!("{:.6}", row.get::<_, f64>(5)?),
                success_rate,
                avg_latency_ms: row.get::<_, f64>(7)? as u64,
            })
        };

        let rows = stmt.query_map(param_refs.as_slice(), row_mapper)?;

        let mut stats = Vec::new();
        for row in rows {
            stats.push(row?);
        }

        Ok(stats)
    }

    /// 获取模型统计
    pub fn get_model_stats(
        &self,
        start_date: Option<i64>,
        end_date: Option<i64>,
        app_type: Option<&str>,
    ) -> Result<Vec<ModelStats>, AppError> {
        let conn = lock_conn!(self.conn);

        let range = start_date.zip(end_date);
        let mut detail_conditions = vec![effective_usage_log_filter_for_scope(
            &conn, "l", app_type, range,
        )];
        let mut detail_params: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();
        if let Some(start) = start_date {
            detail_conditions.push("l.created_at >= ?".to_string());
            detail_params.push(Box::new(start));
        }
        if let Some(end) = end_date {
            detail_conditions.push("l.created_at <= ?".to_string());
            detail_params.push(Box::new(end));
        }
        if let Some(at) = app_type {
            detail_conditions.push("l.app_type = ?".to_string());
            detail_params.push(Box::new(at.to_string()));
        }
        let detail_where = if detail_conditions.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", detail_conditions.join(" AND "))
        };

        let mut rollup_conditions = Vec::new();
        let mut rollup_params: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();
        let rollup_bounds = compute_rollup_date_bounds(start_date, end_date)?;
        push_rollup_date_filters(
            &mut rollup_conditions,
            &mut rollup_params,
            "r.date",
            &rollup_bounds,
        );
        if let Some(at) = app_type {
            rollup_conditions.push("r.app_type = ?".to_string());
            rollup_params.push(Box::new(at.to_string()));
        }
        let rollup_where = if rollup_conditions.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", rollup_conditions.join(" AND "))
        };

        // UNION detail logs + rollup data
        let fresh_input_detail = fresh_input_sql("l");
        let fresh_input_rollup = fresh_input_sql("r");
        let sql = format!(
            "SELECT
                model,
                SUM(request_count) as request_count,
                SUM(total_tokens) as total_tokens,
                SUM(total_cost) as total_cost
            FROM (
                SELECT l.model,
                    COUNT(*) as request_count,
                    COALESCE(SUM({fresh_input_detail} + l.output_tokens), 0) as total_tokens,
                    COALESCE(SUM(CAST(l.total_cost_usd AS REAL)), 0) as total_cost
                FROM proxy_request_logs l
                {detail_where}
                GROUP BY l.model
                UNION ALL
                SELECT r.model,
                    COALESCE(SUM(r.request_count), 0),
                    COALESCE(SUM({fresh_input_rollup} + r.output_tokens), 0),
                    COALESCE(SUM(CAST(r.total_cost_usd AS REAL)), 0)
                FROM usage_daily_rollups r
                {rollup_where}
                GROUP BY r.model
            )
            GROUP BY model
            ORDER BY total_cost DESC"
        );

        let mut stmt = conn.prepare(&sql)?;
        let mut params: Vec<Box<dyn rusqlite::ToSql>> = detail_params;
        params.extend(rollup_params);
        let param_refs: Vec<&dyn rusqlite::ToSql> = params.iter().map(|p| p.as_ref()).collect();
        let row_mapper = |row: &rusqlite::Row| {
            let request_count: i64 = row.get(1)?;
            let total_cost: f64 = row.get(3)?;
            let avg_cost = if request_count > 0 {
                total_cost / request_count as f64
            } else {
                0.0
            };

            Ok(ModelStats {
                model: row.get(0)?,
                request_count: request_count as u64,
                total_tokens: row.get::<_, i64>(2)? as u64,
                total_cost: format!("{total_cost:.6}"),
                avg_cost_per_request: format!("{avg_cost:.6}"),
            })
        };

        let rows = stmt.query_map(param_refs.as_slice(), row_mapper)?;

        let mut stats = Vec::new();
        for row in rows {
            stats.push(row?);
        }

        Ok(stats)
    }

    /// 获取请求日志列表（分页）
    pub fn get_request_logs(
        &self,
        filters: &LogFilters,
        page: u32,
        page_size: u32,
    ) -> Result<PaginatedLogs, AppError> {
        let conn = lock_conn!(self.conn);

        let range = filters.start_date.zip(filters.end_date);
        let mut conditions = vec![effective_usage_log_filter_for_scope(
            &conn,
            "l",
            filters.app_type.as_deref(),
            range,
        )];
        let mut params: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();

        if let Some(ref app_type) = filters.app_type {
            conditions.push("l.app_type = ?".to_string());
            params.push(Box::new(app_type.clone()));
        }
        if let Some(ref provider_name) = filters.provider_name {
            conditions.push("p.name LIKE ?".to_string());
            params.push(Box::new(format!("%{provider_name}%")));
        }
        if let Some(ref model) = filters.model {
            conditions.push("l.model LIKE ?".to_string());
            params.push(Box::new(format!("%{model}%")));
        }
        if let Some(status) = filters.status_code {
            conditions.push("l.status_code = ?".to_string());
            params.push(Box::new(status as i64));
        }
        if let Some(start) = filters.start_date {
            conditions.push("l.created_at >= ?".to_string());
            params.push(Box::new(start));
        }
        if let Some(end) = filters.end_date {
            conditions.push("l.created_at <= ?".to_string());
            params.push(Box::new(end));
        }

        let where_clause = if conditions.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", conditions.join(" AND "))
        };

        // 获取总数（无 provider_name 过滤时省去不必要的 LEFT JOIN providers）
        let count_join = if filters.provider_name.is_some() {
            "LEFT JOIN providers p ON l.provider_id = p.id AND l.app_type = p.app_type"
        } else {
            ""
        };
        let count_sql = format!(
            "SELECT COUNT(*) FROM proxy_request_logs l
             {count_join}
             {where_clause}"
        );
        let count_params: Vec<&dyn rusqlite::ToSql> = params.iter().map(|p| p.as_ref()).collect();
        let total: u32 = conn.query_row(&count_sql, count_params.as_slice(), |row| {
            row.get::<_, i64>(0).map(|v| v as u32)
        })?;

        // 获取数据
        let offset = page * page_size;
        params.push(Box::new(page_size as i64));
        params.push(Box::new(offset as i64));

        let logs_pname = provider_name_coalesce("l", "p");
        let logs_fresh_input = fresh_input_sql("l");
        let sql = format!(
            "SELECT l.request_id, l.provider_id, {logs_pname} as provider_name, l.app_type, l.model,
                    l.request_model, l.pricing_model, l.cost_multiplier,
                    l.input_tokens, l.output_tokens, l.cache_read_tokens, l.cache_creation_tokens,
                    l.input_cost_usd, l.output_cost_usd, l.cache_read_cost_usd, l.cache_creation_cost_usd, l.total_cost_usd,
                    l.is_streaming, l.latency_ms, l.first_token_ms, l.duration_ms,
                    l.status_code, l.error_message, l.created_at, l.data_source,
                    l.input_token_semantics, {logs_fresh_input} AS fresh_input_tokens
             FROM proxy_request_logs l
             LEFT JOIN providers p ON l.provider_id = p.id AND l.app_type = p.app_type
             {where_clause}
             ORDER BY l.created_at DESC
             LIMIT ? OFFSET ?"
        );

        let mut stmt = conn.prepare(&sql)?;
        let params_refs: Vec<&dyn rusqlite::ToSql> = params.iter().map(|p| p.as_ref()).collect();
        let rows = stmt.query_map(params_refs.as_slice(), row_to_request_log_detail)?;

        let mut logs = Vec::new();
        let mut pricing_cache: HashMap<String, Option<PricingInfo>> = HashMap::new();

        for row in rows {
            let mut log = row?;
            Self::maybe_backfill_log_costs(&conn, &mut log, &mut pricing_cache, None)?;
            logs.push(log);
        }

        Ok(PaginatedLogs {
            data: logs,
            total,
            page,
            page_size,
        })
    }

    /// 获取单个请求详情
    pub fn get_request_detail(
        &self,
        request_id: &str,
    ) -> Result<Option<RequestLogDetail>, AppError> {
        let conn = lock_conn!(self.conn);

        let detail_pname = provider_name_coalesce("l", "p");
        let detail_fresh_input = fresh_input_sql("l");
        let detail_sql = format!(
            "SELECT l.request_id, l.provider_id, {detail_pname} as provider_name, l.app_type, l.model,
                    l.request_model, l.pricing_model, l.cost_multiplier,
                    l.input_tokens, l.output_tokens, l.cache_read_tokens, l.cache_creation_tokens,
                    l.input_cost_usd, l.output_cost_usd, l.cache_read_cost_usd, l.cache_creation_cost_usd, l.total_cost_usd,
                    l.is_streaming, l.latency_ms, l.first_token_ms, l.duration_ms,
                    l.status_code, l.error_message, l.created_at, l.data_source,
                    l.input_token_semantics, {detail_fresh_input} AS fresh_input_tokens
             FROM proxy_request_logs l
             LEFT JOIN providers p ON l.provider_id = p.id AND l.app_type = p.app_type
             WHERE l.request_id = ?"
        );
        let result = conn.query_row(&detail_sql, [request_id], row_to_request_log_detail);

        match result {
            Ok(mut detail) => {
                let mut pricing_cache: HashMap<String, Option<PricingInfo>> = HashMap::new();
                Self::maybe_backfill_log_costs(&conn, &mut detail, &mut pricing_cache, None)?;
                Ok(Some(detail))
            }
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(AppError::Database(e.to_string())),
        }
    }

    /// 检查 Provider 使用限额
    pub fn check_provider_limits(
        &self,
        provider_id: &str,
        app_type: &str,
    ) -> Result<ProviderLimitStatus, AppError> {
        let conn = lock_conn!(self.conn);

        // 获取 provider 的限额设置
        let (limit_daily, limit_monthly) = conn
            .query_row(
                "SELECT meta FROM providers WHERE id = ? AND app_type = ?",
                params![provider_id, app_type],
                |row| {
                    let meta_str: String = row.get(0)?;
                    Ok(meta_str)
                },
            )
            .ok()
            .and_then(|meta_str| serde_json::from_str::<serde_json::Value>(&meta_str).ok())
            .map(|meta| {
                let daily = meta
                    .get("limitDailyUsd")
                    .and_then(|v| v.as_str())
                    .and_then(|s| s.parse::<f64>().ok());
                let monthly = meta
                    .get("limitMonthlyUsd")
                    .and_then(|v| v.as_str())
                    .and_then(|s| s.parse::<f64>().ok());
                (daily, monthly)
            })
            .unwrap_or((None, None));

        let today = Local::now().date_naive();
        let tomorrow = today.checked_add_days(Days::new(1)).unwrap_or(today);
        let month_start = NaiveDate::from_ymd_opt(today.year(), today.month(), 1).unwrap_or(today);
        let next_month_start = if today.month() == 12 {
            NaiveDate::from_ymd_opt(today.year().saturating_add(1), 1, 1)
        } else {
            NaiveDate::from_ymd_opt(today.year(), today.month().saturating_add(1), 1)
        }
        .unwrap_or(tomorrow);
        let local_midnight_ts = |date: NaiveDate| -> i64 {
            date.and_hms_opt(0, 0, 0)
                .and_then(|naive| {
                    Local
                        .from_local_datetime(&naive)
                        .earliest()
                        .or_else(|| Local.from_local_datetime(&naive).latest())
                })
                .map(|dt| dt.timestamp())
                .unwrap_or(0)
        };
        let today_start_ts = local_midnight_ts(today);
        let tomorrow_start_ts = local_midnight_ts(tomorrow);
        let month_start_ts = local_midnight_ts(month_start);
        let next_month_start_ts = local_midnight_ts(next_month_start);
        let today_str = today.format("%Y-%m-%d").to_string();
        let month_start_str = month_start.format("%Y-%m-%d").to_string();
        let next_month_start_str = next_month_start.format("%Y-%m-%d").to_string();

        // 计算今日使用量 (detail logs + rollup)，使用裸列区间命中索引
        let daily_usage: f64 = conn
            .query_row(
                "SELECT COALESCE(SUM(cost), 0) FROM (
                    SELECT CAST(total_cost_usd AS REAL) as cost
                    FROM proxy_request_logs
                    WHERE provider_id = ?1 AND app_type = ?2
                      AND created_at >= ?3 AND created_at < ?4
                    UNION ALL
                    SELECT CAST(total_cost_usd AS REAL)
                    FROM usage_daily_rollups
                    WHERE provider_id = ?1 AND app_type = ?2
                      AND date = ?5
                )",
                params![
                    provider_id,
                    app_type,
                    today_start_ts,
                    tomorrow_start_ts,
                    today_str
                ],
                |row| row.get(0),
            )
            .unwrap_or(0.0);

        // 计算本月使用量 (detail logs + rollup)，使用裸列区间命中索引
        let monthly_usage: f64 = conn
            .query_row(
                "SELECT COALESCE(SUM(cost), 0) FROM (
                    SELECT CAST(total_cost_usd AS REAL) as cost
                    FROM proxy_request_logs
                    WHERE provider_id = ?1 AND app_type = ?2
                      AND created_at >= ?3 AND created_at < ?4
                    UNION ALL
                    SELECT CAST(total_cost_usd AS REAL)
                    FROM usage_daily_rollups
                    WHERE provider_id = ?1 AND app_type = ?2
                      AND date >= ?5 AND date < ?6
                )",
                params![
                    provider_id,
                    app_type,
                    month_start_ts,
                    next_month_start_ts,
                    month_start_str,
                    next_month_start_str
                ],
                |row| row.get(0),
            )
            .unwrap_or(0.0);

        let daily_exceeded = limit_daily
            .map(|limit| daily_usage >= limit)
            .unwrap_or(false);
        let monthly_exceeded = limit_monthly
            .map(|limit| monthly_usage >= limit)
            .unwrap_or(false);

        Ok(ProviderLimitStatus {
            provider_id: provider_id.to_string(),
            daily_usage: format!("{daily_usage:.6}"),
            daily_limit: limit_daily.map(|l| format!("{l:.2}")),
            daily_exceeded,
            monthly_usage: format!("{monthly_usage:.6}"),
            monthly_limit: limit_monthly.map(|l| format!("{l:.2}")),
            monthly_exceeded,
        })
    }
}

/// Provider 限额状态
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderLimitStatus {
    pub provider_id: String,
    pub daily_usage: String,
    pub daily_limit: Option<String>,
    pub daily_exceeded: bool,
    pub monthly_usage: String,
    pub monthly_limit: Option<String>,
    pub monthly_exceeded: bool,
}

#[derive(Clone)]
struct PricingInfo {
    input: rust_decimal::Decimal,
    output: rust_decimal::Decimal,
    cache_read: rust_decimal::Decimal,
    cache_creation: rust_decimal::Decimal,
}

impl Database {
    /// Recalculate stored zero-cost usage rows once pricing becomes available.
    pub(crate) fn backfill_missing_usage_costs(&self) -> Result<u64, AppError> {
        let conn = lock_conn!(self.conn);
        Self::backfill_missing_usage_costs_on_conn(&conn, None)
    }

    /// 仅回填指定 model_id 相关的零成本行；用于单条定价更新后的精准回填。
    pub(crate) fn backfill_missing_usage_costs_for_model(
        &self,
        model_id: &str,
    ) -> Result<u64, AppError> {
        let conn = lock_conn!(self.conn);
        Self::backfill_missing_usage_costs_on_conn(&conn, Some(model_id))
    }

    fn backfill_missing_usage_costs_on_conn(
        conn: &Connection,
        only_model_id: Option<&str>,
    ) -> Result<u64, AppError> {
        let fresh_input = fresh_input_sql("");
        let base_sql = format!(
            "SELECT request_id, provider_id, NULL AS provider_name, app_type, model, request_model,
                        pricing_model, cost_multiplier,
                        input_tokens, output_tokens, cache_read_tokens, cache_creation_tokens,
                        input_cost_usd, output_cost_usd, cache_read_cost_usd,
                        cache_creation_cost_usd, total_cost_usd, is_streaming, latency_ms,
                        first_token_ms, duration_ms, status_code, error_message, created_at,
                        data_source, input_token_semantics, {fresh_input} AS fresh_input_tokens
             FROM proxy_request_logs
             WHERE CAST(total_cost_usd AS REAL) <= 0
               AND (input_tokens > 0 OR output_tokens > 0
                    OR cache_read_tokens > 0 OR cache_creation_tokens > 0)
               AND (pricing_model IS NULL OR TRIM(pricing_model) = '')"
        );

        let mut logs = {
            match only_model_id {
                Some(model) => {
                    let sql = format!("{base_sql} AND (model = ?1 OR request_model = ?1)");
                    let mut stmt = conn.prepare(&sql)?;
                    let rows = stmt.query_map([model], row_to_request_log_detail)?;
                    rows.collect::<Result<Vec<_>, _>>()?
                }
                None => {
                    let mut stmt = conn.prepare(&base_sql)?;
                    let rows = stmt.query_map([], row_to_request_log_detail)?;
                    rows.collect::<Result<Vec<_>, _>>()?
                }
            }
        };

        if logs.is_empty() {
            return Ok(0);
        }

        let tx = conn
            .unchecked_transaction()
            .map_err(|e| AppError::Database(format!("启动用量成本回填事务失败: {e}")))?;

        let pricing_snapshot = ModelPricingSnapshot::from_conn(&tx)?;
        let mut updated = 0u64;
        let mut pricing_cache: HashMap<String, Option<PricingInfo>> = HashMap::new();
        for log in &mut logs {
            if Self::maybe_backfill_log_costs(
                &tx,
                log,
                &mut pricing_cache,
                Some(&pricing_snapshot),
            )? {
                updated += 1;
            }
        }
        tx.commit()
            .map_err(|e| AppError::Database(format!("提交用量成本回填事务失败: {e}")))?;

        if updated > 0 {
            log::info!("已回填 {updated} 条缺失的用量成本");
        }

        Ok(updated)
    }

    /// 尝试为单条 log 回填成本字段。返回是否实际写入（true=已 UPDATE，false=跳过）。
    fn maybe_backfill_log_costs(
        conn: &Connection,
        log: &mut RequestLogDetail,
        pricing_cache: &mut HashMap<String, Option<PricingInfo>>,
        snapshot: Option<&ModelPricingSnapshot>,
    ) -> Result<bool, AppError> {
        let existing_cost = rust_decimal::Decimal::from_str(&log.total_cost_usd)
            .unwrap_or(rust_decimal::Decimal::ZERO);
        let has_cost = existing_cost > rust_decimal::Decimal::ZERO;
        let has_usage = log.input_tokens > 0
            || log.output_tokens > 0
            || log.cache_read_tokens > 0
            || log.cache_creation_tokens > 0;
        let has_pricing_evidence = log
            .pricing_model
            .as_deref()
            .is_some_and(|model| !model.trim().is_empty());

        if has_cost || !has_usage || has_pricing_evidence {
            return Ok(false);
        }

        let (pricing_model, pricing) =
            match Self::get_log_model_pricing_cached(conn, pricing_cache, log, snapshot)? {
                Some(resolved) => resolved,
                None => return Ok(false),
            };
        let multiplier =
            rust_decimal::Decimal::from_str(&log.cost_multiplier).unwrap_or_else(|e| {
                log::warn!(
                    "历史用量倍率解析失败 request_id={}: {} - {e}",
                    log.request_id,
                    log.cost_multiplier
                );
                rust_decimal::Decimal::ONE
            });

        let million = rust_decimal::Decimal::from(1_000_000u64);

        // 与 CostCalculator::calculate_for_app 保持一致的计算逻辑：
        // 1. 旧 Codex/Gemini 行只包含 cache read；新 total 行还包含 cache write
        // 2. Claude/Anthropic 的 input_tokens 已经是 fresh input，不能再次扣减
        // 3. 各项成本是基础成本（不含倍率），倍率只作用于最终总价
        let cache_inclusive_app = matches!(log.app_type.as_str(), "codex" | "gemini" | "agy");
        let billable_input_tokens =
            if !cache_inclusive_app || log.input_token_semantics == INPUT_TOKEN_SEMANTICS_FRESH {
                log.input_tokens as u64
            } else if log.input_token_semantics == INPUT_TOKEN_SEMANTICS_TOTAL {
                (log.input_tokens as u64)
                    .saturating_sub(log.cache_read_tokens as u64)
                    .saturating_sub(log.cache_creation_tokens as u64)
            } else {
                // v12 and earlier: input included cache reads but excluded cache writes.
                (log.input_tokens as u64).saturating_sub(log.cache_read_tokens as u64)
            };
        let input_cost =
            rust_decimal::Decimal::from(billable_input_tokens) * pricing.input / million;
        let output_cost =
            rust_decimal::Decimal::from(log.output_tokens as u64) * pricing.output / million;
        let cache_read_cost = rust_decimal::Decimal::from(log.cache_read_tokens as u64)
            * pricing.cache_read
            / million;
        let cache_creation_cost = rust_decimal::Decimal::from(log.cache_creation_tokens as u64)
            * pricing.cache_creation
            / million;
        // 总成本 = 基础成本之和 × 倍率
        let base_total = input_cost + output_cost + cache_read_cost + cache_creation_cost;
        let total_cost = base_total * multiplier;

        // 至少 6 位小数、不截断：只存 6 位会把极小额（几个 token、低倍率）写成 0，
        // 下次读取又被当成缺价重算。界面显示时再舍入。
        fn cost_string(value: rust_decimal::Decimal) -> String {
            let value = value.normalize();
            if value.scale() < 6 {
                format!("{value:.6}")
            } else {
                value.to_string()
            }
        }
        log.input_cost_usd = cost_string(input_cost);
        log.output_cost_usd = cost_string(output_cost);
        log.cache_read_cost_usd = cost_string(cache_read_cost);
        log.cache_creation_cost_usd = cost_string(cache_creation_cost);
        log.total_cost_usd = cost_string(total_cost);
        log.pricing_model = Some(pricing_model.clone());

        let mut stmt = conn
            .prepare_cached(
                "UPDATE proxy_request_logs
                 SET input_cost_usd = ?1,
                     output_cost_usd = ?2,
                     cache_read_cost_usd = ?3,
                     cache_creation_cost_usd = ?4,
                     total_cost_usd = ?5,
                     pricing_model = ?6
                 WHERE request_id = ?7",
            )
            .map_err(|e| AppError::Database(format!("准备更新请求成本语句失败: {e}")))?;
        stmt.execute(params![
            log.input_cost_usd,
            log.output_cost_usd,
            log.cache_read_cost_usd,
            log.cache_creation_cost_usd,
            log.total_cost_usd,
            pricing_model,
            log.request_id
        ])
        .map_err(|e| AppError::Database(format!("更新请求成本失败: {e}")))?;

        Ok(true)
    }

    fn get_model_pricing_cached(
        conn: &Connection,
        cache: &mut HashMap<String, Option<PricingInfo>>,
        model: &str,
        snapshot: Option<&ModelPricingSnapshot>,
    ) -> Result<Option<PricingInfo>, AppError> {
        if let Some(cached) = cache.get(model) {
            return Ok(cached.clone());
        }

        let pricing = if let Some(snapshot) = snapshot {
            match snapshot.resolve(model) {
                Some(entry) => {
                    let parsed = entry
                        .parsed_pricing
                        .as_ref()
                        .map_err(|e| AppError::Database(format!("解析模型定价失败: {e}")))?;
                    Some(PricingInfo {
                        input: parsed.input_cost_per_million,
                        output: parsed.output_cost_per_million,
                        cache_read: parsed.cache_read_cost_per_million,
                        cache_creation: parsed.cache_creation_cost_per_million,
                    })
                }
                None => None,
            }
        } else {
            let row = find_model_pricing_row(conn, model)?;
            match row {
                Some((input, output, cache_read, cache_creation)) => Some(PricingInfo {
                    input: rust_decimal::Decimal::from_str(&input)
                        .map_err(|e| AppError::Database(format!("解析输入价格失败: {e}")))?,
                    output: rust_decimal::Decimal::from_str(&output)
                        .map_err(|e| AppError::Database(format!("解析输出价格失败: {e}")))?,
                    cache_read: rust_decimal::Decimal::from_str(&cache_read)
                        .map_err(|e| AppError::Database(format!("解析缓存读取价格失败: {e}")))?,
                    cache_creation: rust_decimal::Decimal::from_str(&cache_creation)
                        .map_err(|e| AppError::Database(format!("解析缓存写入价格失败: {e}")))?,
                }),
                None => None,
            }
        };

        cache.insert(model.to_string(), pricing.clone());
        Ok(pricing)
    }

    fn get_log_model_pricing_cached(
        conn: &Connection,
        cache: &mut HashMap<String, Option<PricingInfo>>,
        log: &RequestLogDetail,
        snapshot: Option<&ModelPricingSnapshot>,
    ) -> Result<Option<(String, PricingInfo)>, AppError> {
        if let Some(pricing) = Self::get_model_pricing_cached(conn, cache, &log.model, snapshot)? {
            return Ok(Some((log.model.clone(), pricing)));
        }

        let Some(request_model) = log.request_model.as_deref() else {
            return Ok(None);
        };
        if request_model == log.model {
            return Ok(None);
        }

        Ok(
            Self::get_model_pricing_cached(conn, cache, request_model, snapshot)?
                .map(|pricing| (request_model.to_string(), pricing)),
        )
    }
}

pub(crate) fn find_model_pricing(conn: &Connection, model_id: &str) -> Option<ModelPricing> {
    find_model_pricing_match(conn, model_id)
        .ok()
        .flatten()
        .map(|matched| matched.pricing)
}

#[derive(Debug, Clone)]
pub(crate) struct ModelPricingMatch {
    pub model_id: String,
    pub pricing: ModelPricing,
}

pub(crate) fn find_model_pricing_match(
    conn: &Connection,
    model_id: &str,
) -> Result<Option<ModelPricingMatch>, AppError> {
    let Some(entry) = find_model_pricing_entry(conn, model_id)? else {
        return Ok(None);
    };
    let pricing = match entry.parsed_pricing.as_ref() {
        Ok(pricing) => pricing.clone(),
        Err(err) => return Err(AppError::Database(format!("解析模型定价失败: {err}"))),
    };

    Ok(Some(ModelPricingMatch {
        model_id: entry.raw.model_id.clone(),
        pricing,
    }))
}

pub(crate) fn find_model_pricing_row(
    conn: &Connection,
    model_id: &str,
) -> Result<Option<(String, String, String, String)>, AppError> {
    Ok(find_model_pricing_entry(conn, model_id)?.map(|entry| {
        (
            entry.raw.input_cost_per_million.clone(),
            entry.raw.output_cost_per_million.clone(),
            entry.raw.cache_read_cost_per_million.clone(),
            entry.raw.cache_creation_cost_per_million.clone(),
        )
    }))
}

#[derive(Debug, Clone)]
struct RawModelPricingMatch {
    model_id: String,
    input_cost_per_million: String,
    output_cost_per_million: String,
    cache_read_cost_per_million: String,
    cache_creation_cost_per_million: String,
}

#[derive(Debug)]
struct CachedPricingEntry {
    raw: RawModelPricingMatch,
    parsed_pricing: Result<ModelPricing, String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PricingCandidate {
    model_id: String,
    allow_prefix_match: bool,
}

const MAX_RESOLVED_PRICING_CACHE_ENTRIES: usize = 4096;

static GLOBAL_PRICING_EPOCH: AtomicU64 = AtomicU64::new(1);
static NEXT_PRICING_SLOT_ID: AtomicU64 = AtomicU64::new(1);
static PRICING_CACHE: OnceLock<Mutex<HashMap<usize, Arc<PricingCacheSlot>>>> = OnceLock::new();

thread_local! {
    static LAST_PRICING_SLOT: RefCell<Option<(usize, Arc<PricingCacheSlot>)>> = const { RefCell::new(None) };
}

pub(crate) fn current_pricing_epoch() -> u64 {
    GLOBAL_PRICING_EPOCH.load(Ordering::Acquire)
}

pub(crate) fn invalidate_model_pricing_cache() {
    GLOBAL_PRICING_EPOCH.fetch_add(1, Ordering::Release);
}

struct ModelPricingSnapshot {
    exact: HashMap<String, Arc<CachedPricingEntry>>,
    sorted_by_len: Vec<Arc<CachedPricingEntry>>,
    resolved: RwLock<HashMap<String, Option<Arc<CachedPricingEntry>>>>,
}

impl ModelPricingSnapshot {
    fn from_conn(conn: &Connection) -> Result<Self, AppError> {
        let mut stmt = conn
            .prepare_cached(
                "SELECT model_id, input_cost_per_million, output_cost_per_million,
                        cache_read_cost_per_million, cache_creation_cost_per_million
                 FROM model_pricing
                 ORDER BY model_id ASC",
            )
            .map_err(|e| AppError::Database(format!("查询模型定价失败: {e}")))?;
        let rows = stmt
            .query_map([], |row| {
                Ok(RawModelPricingMatch {
                    model_id: row.get(0)?,
                    input_cost_per_million: row.get(1)?,
                    output_cost_per_million: row.get(2)?,
                    cache_read_cost_per_million: row.get(3)?,
                    cache_creation_cost_per_million: row.get(4)?,
                })
            })
            .map_err(|e| AppError::Database(format!("查询模型定价失败: {e}")))?;

        let mut exact = HashMap::new();
        let mut sorted_by_len = Vec::new();
        for row in rows {
            let raw = row.map_err(|e| AppError::Database(format!("读取模型定价失败: {e}")))?;
            let parsed_pricing = ModelPricing::from_strings(
                &raw.input_cost_per_million,
                &raw.output_cost_per_million,
                &raw.cache_read_cost_per_million,
                &raw.cache_creation_cost_per_million,
            )
            .map_err(|e| e.to_string());
            let entry = Arc::new(CachedPricingEntry {
                raw,
                parsed_pricing,
            });
            exact.insert(entry.raw.model_id.clone(), entry.clone());
            sorted_by_len.push(entry);
        }

        sorted_by_len.sort_by(|a, b| {
            a.raw
                .model_id
                .chars()
                .count()
                .cmp(&b.raw.model_id.chars().count())
                .then_with(|| a.raw.model_id.cmp(&b.raw.model_id))
        });

        Ok(Self {
            exact,
            sorted_by_len,
            resolved: RwLock::new(HashMap::with_capacity(64)),
        })
    }

    fn resolve(&self, model_id: &str) -> Option<Arc<CachedPricingEntry>> {
        if let Ok(resolved) = self.resolved.read() {
            if let Some(cached) = resolved.get(model_id) {
                return cached.clone();
            }
        }

        let computed = self.resolve_uncached(model_id);
        if let Ok(mut resolved) = self.resolved.write() {
            if resolved.len() >= MAX_RESOLVED_PRICING_CACHE_ENTRIES {
                resolved.clear();
            }
            resolved.insert(model_id.to_string(), computed.clone());
        }
        computed
    }

    fn resolve_uncached(&self, model_id: &str) -> Option<Arc<CachedPricingEntry>> {
        let candidates = model_pricing_candidates(model_id);
        for candidate in &candidates {
            if let Some(entry) = self.exact.get(&candidate.model_id) {
                return Some(entry.clone());
            }
        }
        for candidate in &candidates {
            if candidate.allow_prefix_match && should_try_pricing_prefix_match(&candidate.model_id)
            {
                if let Some(entry) = self.find_prefix(&candidate.model_id) {
                    return Some(entry);
                }
            }
        }
        None
    }

    fn find_prefix(&self, candidate: &str) -> Option<Arc<CachedPricingEntry>> {
        let has_wildcards = candidate.as_bytes().iter().any(|&b| b == b'%' || b == b'_');
        if !has_wildcards {
            let prefix_len = candidate.len();
            let candidate_bytes = candidate.as_bytes();
            for entry in &self.sorted_by_len {
                let bytes = entry.raw.model_id.as_bytes();
                if bytes.len() > prefix_len
                    && bytes[prefix_len] == b'-'
                    && bytes[..prefix_len].eq_ignore_ascii_case(candidate_bytes)
                {
                    return Some(entry.clone());
                }
            }
            return None;
        }

        let mut pattern = Vec::with_capacity(candidate.len() + 2);
        pattern.extend_from_slice(candidate.as_bytes());
        pattern.extend_from_slice(b"-%");
        for entry in &self.sorted_by_len {
            if sqlite_like_ascii(entry.raw.model_id.as_bytes(), &pattern) {
                return Some(entry.clone());
            }
        }
        None
    }
}

fn sqlite_like_ascii(haystack: &[u8], pattern: &[u8]) -> bool {
    let (mut hi, mut pi) = (0usize, 0usize);
    let (mut star_pi, mut star_hi) = (None::<usize>, 0usize);
    while hi < haystack.len() {
        if pi < pattern.len() && pattern[pi] == b'%' {
            star_pi = Some(pi);
            star_hi = hi;
            pi += 1;
        } else if pi < pattern.len()
            && (pattern[pi] == b'_' || pattern[pi].eq_ignore_ascii_case(&haystack[hi]))
        {
            hi += 1;
            pi += 1;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_hi += 1;
            hi = star_hi;
        } else {
            return false;
        }
    }
    while pi < pattern.len() && pattern[pi] == b'%' {
        pi += 1;
    }
    pi == pattern.len()
}

struct CachedPricingSnapshotState {
    snapshot: Arc<ModelPricingSnapshot>,
    dirty_gen: u64,
    global_epoch: u64,
    data_version: Option<i64>,
}

struct PricingCacheSlot {
    entry_id: u64,
    is_file_backed: bool,
    alive: AtomicBool,
    dirty_gen: AtomicU64,
    saw_pricing_write: AtomicBool,
    saw_other_row_write: AtomicBool,
    state: RwLock<Option<CachedPricingSnapshotState>>,
}

impl PricingCacheSlot {
    fn new(entry_id: u64, is_file_backed: bool) -> Self {
        Self {
            entry_id,
            is_file_backed,
            alive: AtomicBool::new(true),
            dirty_gen: AtomicU64::new(0),
            saw_pricing_write: AtomicBool::new(false),
            saw_other_row_write: AtomicBool::new(false),
            state: RwLock::new(None),
        }
    }
}

struct HookDropGuard {
    conn_key: usize,
    entry_id: u64,
    slot: Arc<PricingCacheSlot>,
}

impl Drop for HookDropGuard {
    fn drop(&mut self) {
        self.slot.alive.store(false, Ordering::Release);
        if let Some(cache) = PRICING_CACHE.get() {
            if let Ok(mut map) = cache.try_lock() {
                if map
                    .get(&self.conn_key)
                    .is_some_and(|existing| existing.entry_id == self.entry_id)
                {
                    map.remove(&self.conn_key);
                }
            }
        }
    }
}

fn install_pricing_hooks(conn: &Connection, conn_key: usize, slot: &Arc<PricingCacheSlot>) {
    let guard = HookDropGuard {
        conn_key,
        entry_id: slot.entry_id,
        slot: slot.clone(),
    };
    conn.update_hook(Some(
        move |_action: rusqlite::hooks::Action, _db: &str, table: &str, _rowid: i64| {
            let slot = &guard.slot;
            if table == "model_pricing" {
                slot.saw_pricing_write.store(true, Ordering::Release);
                slot.dirty_gen.fetch_add(1, Ordering::Release);
            } else {
                slot.saw_other_row_write.store(true, Ordering::Release);
            }
        },
    ));

    let commit_slot = slot.clone();
    conn.commit_hook(Some(move || {
        let saw_pricing = commit_slot.saw_pricing_write.swap(false, Ordering::AcqRel);
        let saw_other = commit_slot
            .saw_other_row_write
            .swap(false, Ordering::AcqRel);
        if !saw_pricing && !saw_other {
            // Catches truncate-style `DELETE FROM model_pricing` (`OP_Clear`) and DDL
            // mutations that commit without triggering `update_hook`.
            commit_slot.dirty_gen.fetch_add(1, Ordering::Release);
        }
        false
    }));

    let rollback_slot = slot.clone();
    conn.rollback_hook(Some(move || {
        rollback_slot
            .saw_pricing_write
            .store(false, Ordering::Release);
        rollback_slot
            .saw_other_row_write
            .store(false, Ordering::Release);
        rollback_slot.dirty_gen.fetch_add(1, Ordering::Release);
    }));
}

fn pricing_cache_map() -> &'static Mutex<HashMap<usize, Arc<PricingCacheSlot>>> {
    PRICING_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn get_or_init_pricing_slot(conn: &Connection) -> Arc<PricingCacheSlot> {
    let conn_key = conn as *const Connection as usize;
    if let Some(slot) = LAST_PRICING_SLOT.with(|cell| {
        let borrowed = cell.borrow();
        borrowed
            .as_ref()
            .filter(|(k, s)| *k == conn_key && s.alive.load(Ordering::Acquire))
            .map(|(_, s)| s.clone())
    }) {
        return slot;
    }

    let is_file_backed = conn
        .path()
        .is_some_and(|p| !p.is_empty() && p != ":memory:");
    let (slot, needs_hooks) = {
        let mut map = pricing_cache_map().lock().expect("pricing cache mutex");
        if let Some(existing) = map.get(&conn_key) {
            if existing.alive.load(Ordering::Acquire) {
                (existing.clone(), false)
            } else {
                let entry_id = NEXT_PRICING_SLOT_ID.fetch_add(1, Ordering::Relaxed);
                let slot = Arc::new(PricingCacheSlot::new(entry_id, is_file_backed));
                map.insert(conn_key, slot.clone());
                (slot, true)
            }
        } else {
            let entry_id = NEXT_PRICING_SLOT_ID.fetch_add(1, Ordering::Relaxed);
            let slot = Arc::new(PricingCacheSlot::new(entry_id, is_file_backed));
            map.insert(conn_key, slot.clone());
            (slot, true)
        }
    };

    if needs_hooks {
        install_pricing_hooks(conn, conn_key, &slot);
    }

    LAST_PRICING_SLOT.with(|cell| {
        *cell.borrow_mut() = Some((conn_key, slot.clone()));
    });
    slot
}

fn file_backed_data_version(
    conn: &Connection,
    is_file_backed: bool,
) -> Result<Option<i64>, AppError> {
    if !is_file_backed {
        return Ok(None);
    }
    let mut stmt = conn
        .prepare_cached("PRAGMA data_version")
        .map_err(|e| AppError::Database(format!("查询 data_version 失败: {e}")))?;
    let ver: i64 = stmt
        .query_row([], |row| row.get(0))
        .map_err(|e| AppError::Database(format!("读取 data_version 失败: {e}")))?;
    Ok(Some(ver))
}

fn find_model_pricing_entry(
    conn: &Connection,
    model_id: &str,
) -> Result<Option<Arc<CachedPricingEntry>>, AppError> {
    if !conn.is_autocommit() {
        return find_model_pricing_raw_sql(conn, model_id).map(|opt| {
            opt.map(|raw| {
                let parsed_pricing = ModelPricing::from_strings(
                    &raw.input_cost_per_million,
                    &raw.output_cost_per_million,
                    &raw.cache_read_cost_per_million,
                    &raw.cache_creation_cost_per_million,
                )
                .map_err(|e| e.to_string());
                Arc::new(CachedPricingEntry {
                    raw,
                    parsed_pricing,
                })
            })
        });
    }

    let slot = get_or_init_pricing_slot(conn);
    let dirty_gen = slot.dirty_gen.load(Ordering::Acquire);
    let global_epoch = GLOBAL_PRICING_EPOCH.load(Ordering::Acquire);
    let data_version = file_backed_data_version(conn, slot.is_file_backed)?;

    {
        let guard = slot.state.read().expect("pricing slot state rwlock");
        if let Some(state) = guard.as_ref() {
            if state.dirty_gen == dirty_gen
                && state.global_epoch == global_epoch
                && state.data_version == data_version
            {
                return Ok(state.snapshot.resolve(model_id));
            }
        }
    }

    let fresh_snapshot = Arc::new(ModelPricingSnapshot::from_conn(conn)?);
    let resolved = fresh_snapshot.resolve(model_id);
    if slot.dirty_gen.load(Ordering::Acquire) == dirty_gen
        && GLOBAL_PRICING_EPOCH.load(Ordering::Acquire) == global_epoch
    {
        let mut guard = slot.state.write().expect("pricing slot state rwlock");
        *guard = Some(CachedPricingSnapshotState {
            snapshot: fresh_snapshot,
            dirty_gen,
            global_epoch,
            data_version,
        });
    }
    Ok(resolved)
}

#[cfg(test)]
pub(crate) fn find_model_pricing_row_uncached(
    conn: &Connection,
    model_id: &str,
) -> Result<Option<(String, String, String, String)>, AppError> {
    Ok(find_model_pricing_raw_sql(conn, model_id)?.map(|raw| {
        (
            raw.input_cost_per_million,
            raw.output_cost_per_million,
            raw.cache_read_cost_per_million,
            raw.cache_creation_cost_per_million,
        )
    }))
}

fn find_model_pricing_raw_sql(
    conn: &Connection,
    model_id: &str,
) -> Result<Option<RawModelPricingMatch>, AppError> {
    let candidates = model_pricing_candidates(model_id);
    if candidates.is_empty() {
        return Ok(None);
    }

    for candidate in &candidates {
        if let Some(row) = query_model_pricing_exact(conn, &candidate.model_id)? {
            return Ok(Some(row));
        }
    }

    for candidate in &candidates {
        if candidate.allow_prefix_match && should_try_pricing_prefix_match(&candidate.model_id) {
            if let Some(row) = query_model_pricing_prefix(conn, &candidate.model_id)? {
                return Ok(Some(row));
            }
        }
    }

    Ok(None)
}

pub(crate) fn is_placeholder_pricing_model(model_id: &str) -> bool {
    let normalized = model_id.trim().to_ascii_lowercase();
    normalized.is_empty() || matches!(normalized.as_str(), "unknown" | "null" | "none")
}

fn query_model_pricing_exact(
    conn: &Connection,
    model_id: &str,
) -> Result<Option<RawModelPricingMatch>, AppError> {
    conn.query_row(
        "SELECT model_id, input_cost_per_million, output_cost_per_million,
                cache_read_cost_per_million, cache_creation_cost_per_million
         FROM model_pricing
         WHERE model_id = ?1",
        [model_id],
        |row| {
            Ok(RawModelPricingMatch {
                model_id: row.get(0)?,
                input_cost_per_million: row.get(1)?,
                output_cost_per_million: row.get(2)?,
                cache_read_cost_per_million: row.get(3)?,
                cache_creation_cost_per_million: row.get(4)?,
            })
        },
    )
    .optional()
    .map_err(|e| AppError::Database(format!("查询模型定价失败: {e}")))
}

fn query_model_pricing_prefix(
    conn: &Connection,
    model_id: &str,
) -> Result<Option<RawModelPricingMatch>, AppError> {
    let pattern = format!("{model_id}-%");
    conn.query_row(
        "SELECT model_id, input_cost_per_million, output_cost_per_million,
                cache_read_cost_per_million, cache_creation_cost_per_million
         FROM model_pricing
         WHERE model_id LIKE ?1
         ORDER BY LENGTH(model_id) ASC
         LIMIT 1",
        [pattern],
        |row| {
            Ok(RawModelPricingMatch {
                model_id: row.get(0)?,
                input_cost_per_million: row.get(1)?,
                output_cost_per_million: row.get(2)?,
                cache_read_cost_per_million: row.get(3)?,
                cache_creation_cost_per_million: row.get(4)?,
            })
        },
    )
    .optional()
    .map_err(|e| AppError::Database(format!("查询模型前缀定价失败: {e}")))
}

fn model_pricing_candidates(model_id: &str) -> Vec<PricingCandidate> {
    let cleaned = clean_model_id_for_pricing(model_id);
    if is_placeholder_pricing_model(&cleaned) {
        return Vec::new();
    }

    let mut candidates = Vec::new();
    let mut queue = VecDeque::from([PricingCandidate {
        model_id: cleaned,
        allow_prefix_match: true,
    }]);

    while let Some(candidate) = queue.pop_front() {
        let allow_prefix_match = candidate.allow_prefix_match;
        if !push_unique_candidate(&mut candidates, candidate.clone()) {
            continue;
        }
        let candidate = candidate.model_id;
        let push_derived = |queue: &mut VecDeque<PricingCandidate>, model_id: String| {
            queue.push_back(PricingCandidate {
                model_id,
                allow_prefix_match,
            });
        };

        if let Some(stripped) = strip_known_model_namespace(&candidate) {
            push_derived(&mut queue, stripped);
        }
        if let Some(stripped) = strip_claude_desktop_non_anthropic_prefix(&candidate) {
            push_derived(&mut queue, stripped);
        }
        if let Some(stripped) = strip_bedrock_model_version_suffix(&candidate) {
            push_derived(&mut queue, stripped);
        }
        if let Some(stripped) = strip_model_date_suffix(&candidate) {
            push_derived(&mut queue, stripped);
        }
        if let Some(stripped) = strip_reasoning_effort_suffix(&candidate) {
            push_derived(&mut queue, stripped);
        }
        if candidate.starts_with("claude-")
            && candidate.contains('.')
            && strip_claude_desktop_non_anthropic_prefix(&candidate).is_none()
        {
            push_derived(&mut queue, candidate.replace('.', "-"));
        }
        if let Some(stripped) = strip_gemini_flash_tiered_suffix(&candidate) {
            queue.push_back(PricingCandidate {
                model_id: stripped,
                allow_prefix_match: false,
            });
        }
        if candidate == "gemini-4-hydrogen-tiered" {
            queue.push_back(PricingCandidate {
                model_id: "gemini-4-hydrogen".to_string(),
                allow_prefix_match: false,
            });
        }
        if matches!(
            candidate.as_str(),
            "gemini-4-hydrogen-orchestrator" | "gemini-flash-worker-agy"
        ) {
            queue.push_back(PricingCandidate {
                model_id: "gemini-4-hydrogen".to_string(),
                allow_prefix_match: false,
            });
        }
        if let Some(stripped) = strip_claude_thinking_suffix(&candidate) {
            push_derived(&mut queue, stripped);
        }
    }

    candidates
}

pub(crate) fn clean_model_id_for_pricing(model_id: &str) -> String {
    let base = model_id
        .rsplit_once('/')
        .map_or(model_id, |(_, r)| r)
        .split(':')
        .next()
        .unwrap_or(model_id)
        .trim();
    let without_effort =
        crate::live::project::agy::split_effort_marker(base).map_or(base, |(stem, _)| stem);
    let normalized = without_effort.replace('@', "-").to_ascii_lowercase();

    const ONE_M_CONTEXT_MARKER: &str = "[1m]";

    let mut cleaned = normalized.as_str();
    loop {
        let next = cleaned.trim().trim_end_matches(ONE_M_CONTEXT_MARKER).trim();
        if next.len() == cleaned.len() {
            return next.to_string();
        }
        cleaned = next;
    }
}

fn push_unique_candidate(
    candidates: &mut Vec<PricingCandidate>,
    candidate: PricingCandidate,
) -> bool {
    if candidate.model_id.is_empty() {
        return false;
    }
    if let Some(existing) = candidates
        .iter_mut()
        .find(|existing| existing.model_id == candidate.model_id)
    {
        if !existing.allow_prefix_match && candidate.allow_prefix_match {
            existing.allow_prefix_match = true;
            return true;
        }
        return false;
    }
    candidates.push(candidate);
    true
}

fn strip_known_model_namespace(model_id: &str) -> Option<String> {
    if let Some(pos) = model_id.rfind("claude-") {
        if pos > 0 {
            return Some(model_id[pos..].to_string());
        }
    }

    for marker in [
        "openai.",
        "anthropic.",
        "google.",
        "moonshot.",
        "moonshotai.",
        "bedrock.",
        "global.",
    ] {
        if let Some(stripped) = model_id.strip_prefix(marker) {
            return Some(stripped.to_string());
        }
    }

    None
}

fn strip_claude_desktop_non_anthropic_prefix(model_id: &str) -> Option<String> {
    const NON_ANTHROPIC_MARKERS: &[&str] = &[
        "abab",
        "ark-code",
        "arctic",
        "astron",
        "codex",
        "command-r",
        "deepseek",
        "doubao",
        "ernie",
        "gemini",
        "gemma",
        "glm",
        "gpt",
        "grok",
        "hermes",
        "hy3",
        "hunyuan",
        "jamba",
        "kimi",
        "lfm",
        "llama",
        "longcat",
        "mercury",
        "mimo",
        "minimax",
        "mistral",
        "mixtral",
        "moonshot",
        "nemotron",
        "nova-",
        "openai",
        "qianfan",
        "qwen",
        "seed-",
        "solar",
        "stepfun",
    ];

    let rest = model_id.strip_prefix("claude-")?;
    NON_ANTHROPIC_MARKERS
        .iter()
        .any(|marker| rest.starts_with(marker))
        .then(|| rest.to_string())
}

fn strip_bedrock_model_version_suffix(model_id: &str) -> Option<String> {
    let (base, suffix) = model_id.rsplit_once("-v")?;
    (!base.is_empty() && !suffix.is_empty() && suffix.chars().all(|c| c.is_ascii_digit()))
        .then(|| base.to_string())
}

fn strip_model_date_suffix(model_id: &str) -> Option<String> {
    let bytes = model_id.as_bytes();
    if bytes.len() > 11 {
        let start = bytes.len() - 11;
        let suffix = &bytes[start..];
        let is_iso_date = suffix[0] == b'-'
            && suffix[1..5].iter().all(|b| b.is_ascii_digit())
            && suffix[5] == b'-'
            && suffix[6..8].iter().all(|b| b.is_ascii_digit())
            && suffix[8] == b'-'
            && suffix[9..11].iter().all(|b| b.is_ascii_digit());
        if is_iso_date {
            return Some(model_id[..start].to_string());
        }
    }

    let (base, suffix) = model_id.rsplit_once('-')?;
    (!base.is_empty() && suffix.len() == 8 && suffix.chars().all(|c| c.is_ascii_digit()))
        .then(|| base.to_string())
}

fn strip_reasoning_effort_suffix(model_id: &str) -> Option<String> {
    for suffix in ["-minimal", "-low", "-medium", "-high", "-xhigh", "-max"] {
        if let Some(stripped) = model_id.strip_suffix(suffix) {
            if !stripped.is_empty() {
                return Some(stripped.to_string());
            }
        }
    }
    None
}

fn strip_gemini_flash_tiered_suffix(model_id: &str) -> Option<String> {
    let version = model_id
        .strip_prefix("gemini-")?
        .strip_suffix("-flash-tiered")?;
    (!version.is_empty()
        && version
            .split('.')
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit())))
    .then(|| format!("gemini-{version}-flash"))
}

fn strip_claude_thinking_suffix(model_id: &str) -> Option<String> {
    if !model_id.starts_with("claude-")
        || strip_claude_desktop_non_anthropic_prefix(model_id).is_some()
    {
        return None;
    }
    let base = model_id.strip_suffix("-thinking")?;
    (base.len() > "claude-".len()).then(|| base.to_string())
}

fn should_try_pricing_prefix_match(model_id: &str) -> bool {
    if matches!(
        model_id,
        "gemini-4-hydrogen-tiered" | "gemini-4-hydrogen-orchestrator" | "gemini-flash-worker-agy"
    ) || strip_gemini_flash_tiered_suffix(model_id).is_some()
    {
        return false;
    }

    let dash_count = model_id.matches('-').count();

    if model_id.starts_with("claude-") {
        return dash_count >= 3;
    }

    if ["o1", "o3", "o4", "o5"]
        .iter()
        .any(|prefix| model_id.starts_with(prefix))
    {
        return dash_count >= 1;
    }

    const PREFIX_MATCH_FAMILIES: &[&str] = &[
        "gpt-",
        "gemini-",
        "deepseek-",
        "qwen-",
        "glm-",
        "kimi-",
        "minimax-",
    ];

    PREFIX_MATCH_FAMILIES
        .iter()
        .any(|prefix| model_id.starts_with(prefix))
        && dash_count >= 2
}

#[cfg(test)]
mod tests {
    use super::*;

    fn local_ts(year: i32, month: u32, day: u32, hour: u32, minute: u32, second: u32) -> i64 {
        match Local.with_ymd_and_hms(year, month, day, hour, minute, second) {
            chrono::LocalResult::Single(dt) => dt.timestamp(),
            chrono::LocalResult::Ambiguous(earliest, _) => earliest.timestamp(),
            chrono::LocalResult::None => panic!("valid local datetime"),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn insert_usage_log(
        conn: &Connection,
        request_id: &str,
        app_type: &str,
        provider_id: &str,
        model: &str,
        data_source: &str,
        created_at: i64,
        input_tokens: i64,
        output_tokens: i64,
        cache_read_tokens: i64,
        cache_creation_tokens: i64,
        status_code: i64,
        total_cost_usd: &str,
    ) -> Result<(), AppError> {
        conn.execute(
            "INSERT INTO proxy_request_logs (
                request_id, provider_id, app_type, model, request_model,
                input_tokens, output_tokens, cache_read_tokens, cache_creation_tokens,
                input_cost_usd, output_cost_usd, cache_read_cost_usd, cache_creation_cost_usd,
                total_cost_usd, latency_ms, status_code, created_at, data_source
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, '0', '0', '0', '0', ?, 100, ?, ?, ?)",
            params![
                request_id,
                provider_id,
                app_type,
                model,
                model,
                input_tokens,
                output_tokens,
                cache_read_tokens,
                cache_creation_tokens,
                total_cost_usd,
                status_code,
                created_at,
                data_source
            ],
        )?;
        Ok(())
    }

    fn create_legacy_nullable_logs_table(conn: &Connection) -> Result<(), AppError> {
        conn.execute(
            "CREATE TABLE proxy_request_logs (
                request_id TEXT PRIMARY KEY,
                app_type TEXT NOT NULL,
                model TEXT NOT NULL,
                request_model TEXT,
                input_tokens INTEGER NOT NULL,
                output_tokens INTEGER NOT NULL,
                cache_read_tokens INTEGER NOT NULL,
                cache_creation_tokens INTEGER NOT NULL,
                input_token_semantics INTEGER NOT NULL DEFAULT 0,
                status_code INTEGER NOT NULL,
                created_at INTEGER NOT NULL,
                data_source TEXT
            )",
            [],
        )?;
        Ok(())
    }

    #[test]
    fn test_effective_filter_keeps_legacy_null_data_source_proxy_rows() -> Result<(), AppError> {
        let conn = Connection::open_in_memory()?;
        create_legacy_nullable_logs_table(&conn)?;
        conn.execute(
            "INSERT INTO proxy_request_logs (
                request_id, app_type, model, input_tokens, output_tokens,
                cache_read_tokens, cache_creation_tokens, status_code, created_at, data_source
            ) VALUES ('legacy-proxy', 'codex', 'gpt-5.5', 10, 2, 1, 0, 200, 1000, NULL)",
            [],
        )?;

        let filter = effective_usage_log_filter("l");
        let sql = format!("SELECT COUNT(*) FROM proxy_request_logs l WHERE {filter}");
        let count: i64 = conn.query_row(&sql, [], |row| row.get(0))?;
        assert_eq!(count, 1);

        Ok(())
    }

    #[test]
    fn test_matching_proxy_log_treats_legacy_null_data_source_as_proxy() -> Result<(), AppError> {
        let conn = Connection::open_in_memory()?;
        create_legacy_nullable_logs_table(&conn)?;
        conn.execute(
            "INSERT INTO proxy_request_logs (
                request_id, app_type, model, input_tokens, output_tokens,
                cache_read_tokens, cache_creation_tokens, status_code, created_at, data_source
            ) VALUES ('legacy-proxy', 'codex', 'gpt-5.5', 10, 2, 1, 0, 200, 1000, NULL)",
            [],
        )?;

        let key = DedupKey {
            app_type: "codex",
            model: "gpt-5.5",
            input_tokens: 10,
            output_tokens: 2,
            cache_read_tokens: 1,
            cache_creation_tokens: 0,
            created_at: 1000,
        };
        assert!(has_matching_proxy_usage_log(&conn, &key)?);

        Ok(())
    }

    #[test]
    fn zero_priced_backfill_records_evidence_and_becomes_idempotent() -> Result<(), AppError> {
        let db = Database::memory()?;
        {
            let conn = lock_conn!(db.conn);
            conn.execute(
                "INSERT OR REPLACE INTO model_pricing (
                     model_id, display_name, input_cost_per_million,
                     output_cost_per_million, cache_read_cost_per_million,
                     cache_creation_cost_per_million
                 ) VALUES ('backfill-free-model', 'Backfill Free', '0', '0', '0', '0')",
                [],
            )?;
            insert_usage_log(
                &conn,
                "backfill-free-row",
                "claude",
                "_session",
                "backfill-free-model",
                "session_log",
                1_000,
                10,
                1,
                0,
                0,
                200,
                "0",
            )?;
        }

        assert_eq!(db.backfill_missing_usage_costs()?, 1);
        assert_eq!(
            db.backfill_missing_usage_costs()?,
            0,
            "write-time pricing evidence must stop a true-zero row from being backfilled forever"
        );

        let conn = lock_conn!(db.conn);
        let pricing_model: Option<String> = conn.query_row(
            "SELECT pricing_model FROM proxy_request_logs
             WHERE request_id = 'backfill-free-row'",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(pricing_model.as_deref(), Some("backfill-free-model"));

        Ok(())
    }

    #[test]
    fn test_backfill_missing_usage_costs_uses_new_gpt_5_5_pricing() -> Result<(), AppError> {
        let db = Database::memory()?;

        {
            let conn = lock_conn!(db.conn);
            insert_usage_log(
                &conn,
                "codex-gpt-5-5-zero-cost",
                "codex",
                "_codex_session",
                "gpt-5.5",
                "codex_session",
                1000,
                1_000_000,
                1_000_000,
                0,
                0,
                200,
                "0",
            )?;
        }

        assert_eq!(db.backfill_missing_usage_costs()?, 1);

        let conn = lock_conn!(db.conn);
        let (input_cost, output_cost, total_cost): (String, String, String) = conn.query_row(
            "SELECT input_cost_usd, output_cost_usd, total_cost_usd
             FROM proxy_request_logs WHERE request_id = 'codex-gpt-5-5-zero-cost'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        assert_eq!(input_cost, "5.000000");
        assert_eq!(output_cost, "30.000000");
        assert_eq!(total_cost, "35.000000");

        Ok(())
    }

    #[test]
    fn test_backfill_missing_usage_costs_uses_gpt_5_6_sol_pricing() -> Result<(), AppError> {
        let db = Database::memory()?;

        {
            let conn = lock_conn!(db.conn);
            insert_usage_log(
                &conn,
                "codex-gpt-5-6-sol-zero-cost",
                "codex",
                "_codex_session",
                "gpt-5.6-sol",
                "codex_session",
                1000,
                1_000_000,
                1_000_000,
                0,
                0,
                200,
                "0",
            )?;
        }

        assert_eq!(db.backfill_missing_usage_costs()?, 1);

        let conn = lock_conn!(db.conn);
        let (input_cost, output_cost, total_cost): (String, String, String) = conn.query_row(
            "SELECT input_cost_usd, output_cost_usd, total_cost_usd
             FROM proxy_request_logs WHERE request_id = 'codex-gpt-5-6-sol-zero-cost'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        assert_eq!(input_cost, "5.000000");
        assert_eq!(output_cost, "30.000000");
        assert_eq!(total_cost, "35.000000");

        Ok(())
    }

    #[test]
    fn test_backfill_distinguishes_legacy_and_total_cache_semantics() -> Result<(), AppError> {
        let db = Database::memory()?;

        {
            let conn = lock_conn!(db.conn);
            // v12 row: input = fresh + read; cache creation was separate.
            insert_usage_log(
                &conn,
                "legacy-cache-semantics",
                "codex",
                "p1",
                "gpt-5.5",
                "proxy",
                1000,
                800_000,
                0,
                600_000,
                200_000,
                200,
                "0",
            )?;
            // v13 row: input = fresh + read + creation.
            insert_usage_log(
                &conn,
                "total-cache-semantics",
                "codex",
                "p1",
                "gpt-5.5",
                "proxy",
                1001,
                1_000_000,
                0,
                600_000,
                200_000,
                200,
                "0",
            )?;
            conn.execute(
                "UPDATE proxy_request_logs
                 SET input_token_semantics = ?1
                 WHERE request_id = 'total-cache-semantics'",
                [INPUT_TOKEN_SEMANTICS_TOTAL],
            )?;
        }

        assert_eq!(db.backfill_missing_usage_costs()?, 2);

        let conn = lock_conn!(db.conn);
        let mut stmt = conn.prepare(
            "SELECT request_id, input_cost_usd
             FROM proxy_request_logs
             WHERE request_id IN ('legacy-cache-semantics', 'total-cache-semantics')
             ORDER BY request_id",
        )?;
        let rows = stmt
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        assert_eq!(
            rows,
            vec![
                ("legacy-cache-semantics".to_string(), "1.000000".to_string()),
                ("total-cache-semantics".to_string(), "1.000000".to_string()),
            ]
        );

        Ok(())
    }

    #[test]
    fn test_backfill_missing_usage_costs_uses_stored_multiplier() -> Result<(), AppError> {
        let db = Database::memory()?;

        {
            let conn = lock_conn!(db.conn);
            insert_usage_log(
                &conn,
                "codex-gpt-5-5-multiplier",
                "codex",
                "_codex_session",
                "gpt-5.5",
                "codex_session",
                1000,
                1_000_000,
                0,
                0,
                0,
                200,
                "0",
            )?;
            conn.execute(
                "UPDATE proxy_request_logs
                 SET cost_multiplier = '1.5'
                 WHERE request_id = 'codex-gpt-5-5-multiplier'",
                [],
            )?;
        }

        assert_eq!(db.backfill_missing_usage_costs()?, 1);

        let conn = lock_conn!(db.conn);
        let (input_cost, total_cost): (String, String) = conn.query_row(
            "SELECT input_cost_usd, total_cost_usd
             FROM proxy_request_logs WHERE request_id = 'codex-gpt-5-5-multiplier'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        assert_eq!(input_cost, "5.000000");
        assert_eq!(total_cost, "7.500000");

        Ok(())
    }

    #[test]
    fn test_backfill_missing_usage_costs_falls_back_to_request_model() -> Result<(), AppError> {
        let db = Database::memory()?;

        {
            let conn = lock_conn!(db.conn);
            conn.execute(
                "INSERT INTO proxy_request_logs (
                    request_id, provider_id, app_type, model, request_model,
                    input_tokens, output_tokens, cache_read_tokens, cache_creation_tokens,
                    input_cost_usd, output_cost_usd, cache_read_cost_usd, cache_creation_cost_usd,
                    total_cost_usd, latency_ms, status_code, created_at, data_source
                ) VALUES (
                    'codex-request-model-fallback', '_codex_session', 'codex', 'unknown', 'gpt-5.5',
                    1000000, 0, 0, 0,
                    '0', '0', '0', '0',
                    '0', 100, 200, 1000, 'codex_session'
                )",
                [],
            )?;
        }

        assert_eq!(db.backfill_missing_usage_costs()?, 1);

        let conn = lock_conn!(db.conn);
        let (total_cost, pricing_model): (String, Option<String>) = conn.query_row(
            "SELECT total_cost_usd, pricing_model
             FROM proxy_request_logs WHERE request_id = 'codex-request-model-fallback'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        assert_eq!(total_cost, "5.000000");
        assert_eq!(
            pricing_model.as_deref(),
            Some("gpt-5.5"),
            "backfill must persist the model that supplied the pricing evidence"
        );

        Ok(())
    }

    #[test]
    fn test_backfill_missing_usage_costs_keeps_claude_fresh_input() -> Result<(), AppError> {
        let db = Database::memory()?;

        {
            let conn = lock_conn!(db.conn);
            insert_usage_log(
                &conn,
                "claude-cache-fresh-input",
                "claude",
                "_session",
                "claude-haiku-4-5",
                "session_log",
                1000,
                100,
                0,
                200,
                0,
                200,
                "0",
            )?;
        }

        assert_eq!(db.backfill_missing_usage_costs()?, 1);

        let conn = lock_conn!(db.conn);
        let (input_cost, cache_read_cost, total_cost): (String, String, String) = conn.query_row(
            "SELECT input_cost_usd, cache_read_cost_usd, total_cost_usd
             FROM proxy_request_logs WHERE request_id = 'claude-cache-fresh-input'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        assert_eq!(input_cost, "0.000100");
        assert_eq!(cache_read_cost, "0.000020");
        assert_eq!(total_cost, "0.000120");

        Ok(())
    }

    #[test]
    fn test_get_usage_summary() -> Result<(), AppError> {
        let db = Database::memory()?;

        // 插入测试数据
        {
            let conn = lock_conn!(db.conn);
            conn.execute(
                "INSERT INTO proxy_request_logs (
                    request_id, provider_id, app_type, model,
                    input_tokens, output_tokens, total_cost_usd,
                    latency_ms, status_code, created_at
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                params!["req1", "p1", "claude", "claude-3", 100, 50, "0.01", 100, 200, 1000],
            )?;
            conn.execute(
                "INSERT INTO proxy_request_logs (
                    request_id, provider_id, app_type, model,
                    input_tokens, output_tokens, total_cost_usd,
                    latency_ms, status_code, created_at
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                params!["req2", "p1", "claude", "claude-3", 200, 100, "0.02", 150, 200, 2000],
            )?;
        }

        let summary = db.get_usage_summary(None, None, None)?;
        assert_eq!(summary.total_requests, 2);
        assert_eq!(summary.success_rate, 100.0);

        Ok(())
    }

    #[test]
    fn test_get_usage_summary_excludes_partial_rollup_boundary_days() -> Result<(), AppError> {
        let db = Database::memory()?;
        let start = local_ts(2024, 1, 1, 12, 0, 0);
        let end = local_ts(2024, 1, 3, 12, 0, 0);

        {
            let conn = lock_conn!(db.conn);
            conn.execute(
                "INSERT INTO usage_daily_rollups (
                    date, app_type, provider_id, model,
                    request_count, success_count, input_tokens, output_tokens,
                    cache_read_tokens, cache_creation_tokens, total_cost_usd, avg_latency_ms
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                params![
                    "2024-01-01",
                    "claude",
                    "p1",
                    "claude-3",
                    10,
                    10,
                    1000,
                    500,
                    0,
                    0,
                    "1.00",
                    100
                ],
            )?;
            conn.execute(
                "INSERT INTO usage_daily_rollups (
                    date, app_type, provider_id, model,
                    request_count, success_count, input_tokens, output_tokens,
                    cache_read_tokens, cache_creation_tokens, total_cost_usd, avg_latency_ms
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                params![
                    "2024-01-02",
                    "claude",
                    "p1",
                    "claude-3",
                    20,
                    19,
                    2000,
                    1000,
                    0,
                    0,
                    "2.00",
                    120
                ],
            )?;
            conn.execute(
                "INSERT INTO usage_daily_rollups (
                    date, app_type, provider_id, model,
                    request_count, success_count, input_tokens, output_tokens,
                    cache_read_tokens, cache_creation_tokens, total_cost_usd, avg_latency_ms
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                params![
                    "2024-01-03",
                    "claude",
                    "p1",
                    "claude-3",
                    30,
                    29,
                    3000,
                    1500,
                    0,
                    0,
                    "3.00",
                    140
                ],
            )?;
        }

        let summary = db.get_usage_summary(Some(start), Some(end), Some("claude"))?;
        assert_eq!(summary.total_requests, 20);
        assert_eq!(summary.total_input_tokens, 2000);
        assert_eq!(summary.total_output_tokens, 1000);

        Ok(())
    }

    #[test]
    fn test_get_usage_summary_includes_end_day_rollup_for_minute_precision_end_time(
    ) -> Result<(), AppError> {
        let db = Database::memory()?;
        let start = local_ts(2024, 1, 1, 0, 0, 0);
        let end = local_ts(2024, 1, 2, 23, 59, 0);

        {
            let conn = lock_conn!(db.conn);
            conn.execute(
                "INSERT INTO usage_daily_rollups (
                    date, app_type, provider_id, model,
                    request_count, success_count, input_tokens, output_tokens,
                    cache_read_tokens, cache_creation_tokens, total_cost_usd, avg_latency_ms
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                params![
                    "2024-01-01",
                    "claude",
                    "p1",
                    "claude-3",
                    10,
                    10,
                    1000,
                    500,
                    0,
                    0,
                    "1.00",
                    100
                ],
            )?;
            conn.execute(
                "INSERT INTO usage_daily_rollups (
                    date, app_type, provider_id, model,
                    request_count, success_count, input_tokens, output_tokens,
                    cache_read_tokens, cache_creation_tokens, total_cost_usd, avg_latency_ms
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                params![
                    "2024-01-02",
                    "claude",
                    "p1",
                    "claude-3",
                    20,
                    19,
                    2000,
                    1000,
                    0,
                    0,
                    "2.00",
                    120
                ],
            )?;
        }

        let summary = db.get_usage_summary(Some(start), Some(end), Some("claude"))?;
        assert_eq!(summary.total_requests, 30);
        assert_eq!(summary.total_input_tokens, 3000);
        assert_eq!(summary.total_output_tokens, 1500);

        Ok(())
    }

    #[test]
    fn test_effective_usage_dedup_prefers_proxy_for_session_sources() -> Result<(), AppError> {
        let db = Database::memory()?;

        {
            let conn = lock_conn!(db.conn);
            insert_usage_log(
                &conn,
                "codex-proxy",
                "codex",
                "openai",
                "GPT-5.4",
                "proxy",
                10_000,
                100,
                20,
                10,
                7,
                200,
                "0.10",
            )?;
            insert_usage_log(
                &conn,
                "codex-session-dup",
                "codex",
                "_codex_session",
                "gpt-5.4",
                "codex_session",
                10_060,
                100,
                20,
                10,
                0,
                200,
                "0.10",
            )?;
            insert_usage_log(
                &conn,
                "claude-proxy",
                "claude",
                "openai-compatible",
                "claude-sonnet-4-5",
                "proxy",
                25_000,
                300,
                60,
                20,
                5,
                200,
                "0.30",
            )?;
            insert_usage_log(
                &conn,
                "claude-session-dup",
                "claude",
                "_session",
                "claude-sonnet-4-5",
                "session_log",
                25_060,
                300,
                60,
                20,
                5,
                200,
                "0.30",
            )?;
            insert_usage_log(
                &conn,
                "gemini-proxy",
                "gemini",
                "google",
                "gemini-2.5-pro",
                "proxy",
                20_000,
                200,
                40,
                30,
                0,
                200,
                "0.20",
            )?;
            insert_usage_log(
                &conn,
                "gemini-session-dup",
                "gemini",
                "_gemini_session",
                "gemini-2.5-pro",
                "gemini_session",
                20_060,
                200,
                40,
                30,
                0,
                200,
                "0.20",
            )?;
            insert_usage_log(
                &conn,
                "codex-session-only",
                "codex",
                "_codex_session",
                "gpt-5.4",
                "codex_session",
                30_000,
                50,
                5,
                0,
                0,
                200,
                "0.02",
            )?;
        }

        let summary = db.get_usage_summary(None, None, None)?;
        assert_eq!(summary.total_requests, 4);
        // codex-proxy contributes 100-10=90; gemini-proxy contributes 200-30=170
        // (both cache-inclusive providers). claude-proxy=300, codex-session-only=50.
        // 90 + 170 + 300 + 50 = 610.
        assert_eq!(summary.total_input_tokens, 610);
        assert_eq!(summary.total_output_tokens, 125);
        assert_eq!(summary.total_cache_read_tokens, 60);
        assert_eq!(summary.total_cache_creation_tokens, 12);
        // real_total = fresh_input(610) + output(125) + cache_create(12) + cache_read(60) = 807
        assert_eq!(summary.real_total_tokens, 807);
        // hit_rate = 60 / (610 + 12 + 60) = 60 / 682
        let expected_hit_rate = 60.0_f64 / 682.0_f64;
        assert!((summary.cache_hit_rate - expected_hit_rate).abs() < 1e-9);

        let trends = db.get_daily_trends(Some(0), Some(40_000), None)?;
        assert_eq!(trends.iter().map(|stat| stat.request_count).sum::<u64>(), 4);

        let provider_stats = db.get_provider_stats(None, None, None)?;
        assert_eq!(
            provider_stats
                .iter()
                .map(|stat| stat.request_count)
                .sum::<u64>(),
            4
        );
        assert!(provider_stats
            .iter()
            .any(|stat| stat.provider_id == "_codex_session" && stat.request_count == 1));
        assert!(!provider_stats
            .iter()
            .any(|stat| stat.provider_id == "_gemini_session"));
        assert!(!provider_stats
            .iter()
            .any(|stat| stat.provider_id == "_session"));

        let model_stats = db.get_model_stats(None, None, None)?;
        assert_eq!(
            model_stats
                .iter()
                .map(|stat| stat.request_count)
                .sum::<u64>(),
            4
        );

        let logs = db.get_request_logs(&LogFilters::default(), 0, 10)?;
        let request_ids: Vec<&str> = logs
            .data
            .iter()
            .map(|log| log.request_id.as_str())
            .collect();
        assert_eq!(logs.total, 4);
        assert!(request_ids.contains(&"codex-proxy"));
        assert!(request_ids.contains(&"claude-proxy"));
        assert!(request_ids.contains(&"gemini-proxy"));
        assert!(request_ids.contains(&"codex-session-only"));
        assert!(!request_ids.contains(&"codex-session-dup"));
        assert!(!request_ids.contains(&"claude-session-dup"));
        assert!(!request_ids.contains(&"gemini-session-dup"));

        let breakdown = crate::services::session_usage::get_data_source_breakdown(&db)?;
        let proxy_count = breakdown
            .iter()
            .find(|item| item.data_source == "proxy")
            .map(|item| item.request_count);
        let codex_session_count = breakdown
            .iter()
            .find(|item| item.data_source == "codex_session")
            .map(|item| item.request_count);
        let gemini_session_count = breakdown
            .iter()
            .find(|item| item.data_source == "gemini_session")
            .map(|item| item.request_count);
        let session_log_count = breakdown
            .iter()
            .find(|item| item.data_source == "session_log")
            .map(|item| item.request_count);
        assert_eq!(proxy_count, Some(3));
        assert_eq!(codex_session_count, Some(1));
        assert_eq!(gemini_session_count, None);
        assert_eq!(session_log_count, None);

        Ok(())
    }

    #[test]
    fn test_effective_usage_dedup_keeps_non_matching_session_rows() -> Result<(), AppError> {
        let db = Database::memory()?;

        {
            let conn = lock_conn!(db.conn);
            insert_usage_log(
                &conn,
                "proxy-base",
                "codex",
                "openai",
                "gpt-5.4",
                "proxy",
                10_000,
                100,
                20,
                10,
                0,
                200,
                "0.10",
            )?;
            insert_usage_log(
                &conn,
                "session-outside-window",
                "codex",
                "_codex_session",
                "gpt-5.4",
                "codex_session",
                10_601,
                100,
                20,
                10,
                0,
                200,
                "0.10",
            )?;
            insert_usage_log(
                &conn,
                "session-token-mismatch",
                "codex",
                "_codex_session",
                "gpt-5.4",
                "codex_session",
                10_060,
                101,
                20,
                10,
                0,
                200,
                "0.10",
            )?;
            insert_usage_log(
                &conn,
                "session-app-mismatch",
                "gemini",
                "_gemini_session",
                "gpt-5.4",
                "gemini_session",
                10_060,
                100,
                20,
                10,
                0,
                200,
                "0.10",
            )?;
            insert_usage_log(
                &conn,
                "session-model-mismatch",
                "codex",
                "_codex_session",
                "different-model",
                "codex_session",
                10_060,
                100,
                20,
                10,
                0,
                200,
                "0.10",
            )?;
            insert_usage_log(
                &conn,
                "proxy-error",
                "codex",
                "openai",
                "gpt-5.4",
                "proxy",
                20_000,
                300,
                60,
                0,
                0,
                500,
                "0.00",
            )?;
            insert_usage_log(
                &conn,
                "session-matches-error-proxy",
                "codex",
                "_codex_session",
                "gpt-5.4",
                "codex_session",
                20_060,
                300,
                60,
                0,
                0,
                200,
                "0.30",
            )?;
            insert_usage_log(
                &conn,
                "claude-proxy-cache-creation",
                "claude",
                "anthropic",
                "claude-sonnet-4-5",
                "proxy",
                30_000,
                100,
                20,
                10,
                5,
                200,
                "0.10",
            )?;
            insert_usage_log(
                &conn,
                "claude-session-cache-creation-mismatch",
                "claude",
                "_session",
                "claude-sonnet-4-5",
                "session_log",
                30_060,
                100,
                20,
                10,
                0,
                200,
                "0.10",
            )?;
        }

        let summary = db.get_usage_summary(None, None, None)?;
        assert_eq!(summary.total_requests, 9);

        let logs = db.get_request_logs(&LogFilters::default(), 0, 10)?;
        let request_ids: Vec<&str> = logs
            .data
            .iter()
            .map(|log| log.request_id.as_str())
            .collect();
        assert_eq!(logs.total, 9);
        assert!(request_ids.contains(&"session-outside-window"));
        assert!(request_ids.contains(&"session-token-mismatch"));
        assert!(request_ids.contains(&"session-app-mismatch"));
        assert!(request_ids.contains(&"session-model-mismatch"));
        assert!(request_ids.contains(&"session-matches-error-proxy"));
        assert!(request_ids.contains(&"claude-session-cache-creation-mismatch"));

        Ok(())
    }

    #[test]
    fn test_get_model_stats() -> Result<(), AppError> {
        let db = Database::memory()?;

        // 插入测试数据
        {
            let conn = lock_conn!(db.conn);
            conn.execute(
                "INSERT INTO proxy_request_logs (
                    request_id, provider_id, app_type, model,
                    input_tokens, output_tokens, total_cost_usd,
                    latency_ms, status_code, created_at
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                params![
                    "req1",
                    "p1",
                    "claude",
                    "claude-3-sonnet",
                    100,
                    50,
                    "0.01",
                    100,
                    200,
                    1000
                ],
            )?;
        }

        let stats = db.get_model_stats(None, None, None)?;
        assert_eq!(stats.len(), 1);
        assert_eq!(stats[0].model, "claude-3-sonnet");
        assert_eq!(stats[0].request_count, 1);

        Ok(())
    }

    #[test]
    fn test_get_provider_stats_with_time_filter() -> Result<(), AppError> {
        let db = Database::memory()?;

        {
            let conn = lock_conn!(db.conn);
            conn.execute(
                "INSERT INTO proxy_request_logs (
                    request_id, provider_id, app_type, model,
                    input_tokens, output_tokens, total_cost_usd,
                    latency_ms, status_code, created_at
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                params!["old", "p1", "claude", "claude-3", 100, 50, "0.01", 100, 200, 1000],
            )?;
            conn.execute(
                "INSERT INTO proxy_request_logs (
                    request_id, provider_id, app_type, model,
                    input_tokens, output_tokens, total_cost_usd,
                    latency_ms, status_code, created_at
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                params!["new", "p1", "claude", "claude-3", 200, 75, "0.02", 120, 200, 2000],
            )?;
        }

        let stats = db.get_provider_stats(Some(1500), Some(2500), Some("claude"))?;
        assert_eq!(stats.len(), 1);
        assert_eq!(stats[0].provider_id, "p1");
        assert_eq!(stats[0].request_count, 1);
        assert_eq!(stats[0].total_tokens, 275);

        Ok(())
    }

    #[test]
    fn test_get_provider_stats_labels_opencode_session_provider() -> Result<(), AppError> {
        let db = Database::memory()?;

        {
            let conn = lock_conn!(db.conn);
            insert_usage_log(
                &conn,
                "opencode-session",
                "opencode",
                "_opencode_session",
                "opencode-model",
                "opencode_session",
                1000,
                100,
                50,
                0,
                0,
                200,
                "0.01",
            )?;
        }

        let stats = db.get_provider_stats(None, None, Some("opencode"))?;
        assert_eq!(stats.len(), 1);
        assert_eq!(stats[0].provider_id, "_opencode_session");
        assert_eq!(stats[0].provider_name, "OpenCode (Session)");

        Ok(())
    }

    #[test]
    fn test_get_provider_stats_excludes_partial_rollup_boundary_days() -> Result<(), AppError> {
        let db = Database::memory()?;
        let start = local_ts(2024, 2, 1, 12, 0, 0);
        let end = local_ts(2024, 2, 3, 12, 0, 0);

        {
            let conn = lock_conn!(db.conn);
            conn.execute(
                "INSERT INTO usage_daily_rollups (
                    date, app_type, provider_id, model,
                    request_count, success_count, input_tokens, output_tokens,
                    cache_read_tokens, cache_creation_tokens, total_cost_usd, avg_latency_ms
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                params![
                    "2024-02-01",
                    "claude",
                    "p-rollup",
                    "claude-3",
                    5,
                    5,
                    500,
                    250,
                    0,
                    0,
                    "0.50",
                    100
                ],
            )?;
            conn.execute(
                "INSERT INTO usage_daily_rollups (
                    date, app_type, provider_id, model,
                    request_count, success_count, input_tokens, output_tokens,
                    cache_read_tokens, cache_creation_tokens, total_cost_usd, avg_latency_ms
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                params![
                    "2024-02-02",
                    "claude",
                    "p-rollup",
                    "claude-3",
                    8,
                    7,
                    800,
                    400,
                    0,
                    0,
                    "0.80",
                    120
                ],
            )?;
            conn.execute(
                "INSERT INTO usage_daily_rollups (
                    date, app_type, provider_id, model,
                    request_count, success_count, input_tokens, output_tokens,
                    cache_read_tokens, cache_creation_tokens, total_cost_usd, avg_latency_ms
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                params![
                    "2024-02-03",
                    "claude",
                    "p-rollup",
                    "claude-3",
                    12,
                    11,
                    1200,
                    600,
                    0,
                    0,
                    "1.20",
                    140
                ],
            )?;
        }

        let stats = db.get_provider_stats(Some(start), Some(end), Some("claude"))?;
        assert_eq!(stats.len(), 1);
        assert_eq!(stats[0].provider_id, "p-rollup");
        assert_eq!(stats[0].request_count, 8);
        assert_eq!(stats[0].total_tokens, 1200);

        Ok(())
    }

    #[test]
    fn test_get_daily_trends_respects_shorter_than_24_hours() -> Result<(), AppError> {
        let db = Database::memory()?;

        {
            let conn = lock_conn!(db.conn);
            conn.execute(
                "INSERT INTO proxy_request_logs (
                    request_id, provider_id, app_type, model,
                    input_tokens, output_tokens, total_cost_usd,
                    latency_ms, status_code, created_at
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                params![
                    "req-short",
                    "p1",
                    "claude",
                    "claude-3",
                    100,
                    50,
                    "0.01",
                    100,
                    200,
                    10_800
                ],
            )?;
        }

        let stats = db.get_daily_trends(Some(0), Some(15 * 60 * 60), Some("claude"))?;
        assert_eq!(stats.len(), 15);
        assert_eq!(stats[3].request_count, 1);

        Ok(())
    }

    #[test]
    fn test_get_daily_trends_groups_ranges_longer_than_24_hours_by_local_day(
    ) -> Result<(), AppError> {
        let db = Database::memory()?;
        let start = local_ts(2024, 3, 1, 12, 0, 0);
        let end = local_ts(2024, 3, 3, 12, 0, 0);

        {
            let conn = lock_conn!(db.conn);
            conn.execute(
                "INSERT INTO proxy_request_logs (
                    request_id, provider_id, app_type, model,
                    input_tokens, output_tokens, total_cost_usd,
                    latency_ms, status_code, created_at
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                params![
                    "day-1-detail",
                    "p1",
                    "claude",
                    "claude-3",
                    100,
                    50,
                    "0.01",
                    100,
                    200,
                    local_ts(2024, 3, 1, 13, 0, 0)
                ],
            )?;
            conn.execute(
                "INSERT INTO proxy_request_logs (
                    request_id, provider_id, app_type, model,
                    input_tokens, output_tokens, total_cost_usd,
                    latency_ms, status_code, created_at
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                params![
                    "day-3-detail",
                    "p1",
                    "claude",
                    "claude-3",
                    200,
                    75,
                    "0.02",
                    110,
                    200,
                    local_ts(2024, 3, 3, 10, 0, 0)
                ],
            )?;
            conn.execute(
                "INSERT INTO usage_daily_rollups (
                    date, app_type, provider_id, model,
                    request_count, success_count, input_tokens, output_tokens,
                    cache_read_tokens, cache_creation_tokens, total_cost_usd, avg_latency_ms
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                params![
                    "2024-03-02",
                    "claude",
                    "p1",
                    "claude-3",
                    4,
                    4,
                    400,
                    200,
                    0,
                    0,
                    "0.40",
                    120
                ],
            )?;
        }

        let stats = db.get_daily_trends(Some(start), Some(end), Some("claude"))?;
        assert_eq!(stats.len(), 3);
        assert_eq!(stats[0].request_count, 1);
        assert_eq!(stats[0].total_tokens, 150);
        assert_eq!(stats[1].request_count, 4);
        assert_eq!(stats[1].total_tokens, 600);
        assert_eq!(stats[2].request_count, 1);
        assert_eq!(stats[2].total_tokens, 275);

        Ok(())
    }

    #[test]
    fn test_get_model_stats_excludes_partial_rollup_boundary_days() -> Result<(), AppError> {
        let db = Database::memory()?;
        let start = local_ts(2024, 4, 1, 12, 0, 0);
        let end = local_ts(2024, 4, 3, 12, 0, 0);

        {
            let conn = lock_conn!(db.conn);
            conn.execute(
                "INSERT INTO usage_daily_rollups (
                    date, app_type, provider_id, model,
                    request_count, success_count, input_tokens, output_tokens,
                    cache_read_tokens, cache_creation_tokens, total_cost_usd, avg_latency_ms
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                params![
                    "2024-04-01",
                    "claude",
                    "p1",
                    "claude-3-haiku",
                    6,
                    6,
                    600,
                    300,
                    0,
                    0,
                    "0.60",
                    100
                ],
            )?;
            conn.execute(
                "INSERT INTO usage_daily_rollups (
                    date, app_type, provider_id, model,
                    request_count, success_count, input_tokens, output_tokens,
                    cache_read_tokens, cache_creation_tokens, total_cost_usd, avg_latency_ms
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                params![
                    "2024-04-02",
                    "claude",
                    "p1",
                    "claude-3-haiku",
                    9,
                    8,
                    900,
                    450,
                    0,
                    0,
                    "0.90",
                    110
                ],
            )?;
            conn.execute(
                "INSERT INTO usage_daily_rollups (
                    date, app_type, provider_id, model,
                    request_count, success_count, input_tokens, output_tokens,
                    cache_read_tokens, cache_creation_tokens, total_cost_usd, avg_latency_ms
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                params![
                    "2024-04-03",
                    "claude",
                    "p1",
                    "claude-3-haiku",
                    12,
                    11,
                    1200,
                    600,
                    0,
                    0,
                    "1.20",
                    130
                ],
            )?;
        }

        let stats = db.get_model_stats(Some(start), Some(end), Some("claude"))?;
        assert_eq!(stats.len(), 1);
        assert_eq!(stats[0].model, "claude-3-haiku");
        assert_eq!(stats[0].request_count, 9);
        assert_eq!(stats[0].total_tokens, 1350);

        Ok(())
    }

    #[test]
    fn test_strip_model_date_suffix_is_utf8_safe() {
        assert_eq!(
            strip_model_date_suffix("模型-2026-05-14").as_deref(),
            Some("模型")
        );
        assert_eq!(strip_model_date_suffix("abc🚀12345678"), None);
    }

    #[test]
    fn test_prefix_pricing_does_not_match_short_base_model_to_variant() -> Result<(), AppError> {
        let db = Database::memory()?;
        let conn = lock_conn!(db.conn);

        conn.execute("DELETE FROM model_pricing WHERE model_id LIKE 'gpt-5%'", [])?;
        for (model_id, display_name) in [("gpt-5-mini", "GPT-5 Mini"), ("gpt-5-pro", "GPT-5 Pro")] {
            conn.execute(
                "INSERT INTO model_pricing (
                    model_id, display_name, input_cost_per_million, output_cost_per_million,
                    cache_read_cost_per_million, cache_creation_cost_per_million
                ) VALUES (?1, ?2, '1', '2', '0', '0')",
                params![model_id, display_name],
            )?;
        }

        let result = find_model_pricing_row(&conn, "gpt-5")?;
        assert!(
            result.is_none(),
            "缺少 gpt-5 基础定价时，不应前缀误匹配到 gpt-5-mini/gpt-5-pro"
        );

        Ok(())
    }

    #[test]
    fn test_model_pricing_matching() -> Result<(), AppError> {
        let db = Database::memory()?;
        let conn = lock_conn!(db.conn);

        // 准备额外定价数据，覆盖前缀/后缀清洗场景
        conn.execute(
            "INSERT OR REPLACE INTO model_pricing (
                model_id, display_name, input_cost_per_million, output_cost_per_million,
                cache_read_cost_per_million, cache_creation_cost_per_million
            ) VALUES (?, ?, ?, ?, ?, ?)",
            params![
                "claude-haiku-4.5",
                "Claude Haiku 4.5",
                "1.0",
                "2.0",
                "0.0",
                "0.0"
            ],
        )?;

        // 测试精确匹配（seed_model_pricing 已预置 claude-sonnet-4-5-20250929）
        let result = find_model_pricing_row(&conn, "claude-sonnet-4-5-20250929")?;
        assert!(
            result.is_some(),
            "应该能精确匹配 claude-sonnet-4-5-20250929"
        );

        // 清洗：去除前缀和冒号后缀
        let result = find_model_pricing_row(&conn, "anthropic/claude-haiku-4.5")?;
        assert!(
            result.is_some(),
            "带前缀的模型 anthropic/claude-haiku-4.5 应能匹配到 claude-haiku-4.5"
        );
        let result = find_model_pricing_row(&conn, "moonshotai/kimi-k2-0905:exa")?;
        assert!(
            result.is_some(),
            "带前缀+冒号后缀的模型应清洗后匹配到 kimi-k2-0905"
        );

        // 清洗：@ 替换为 -（seed_model_pricing 已预置 gpt-5.2-codex-low）
        let result = find_model_pricing_row(&conn, "gpt-5.2-codex@low")?;
        assert!(
            result.is_some(),
            "带 @ 分隔符的模型 gpt-5.2-codex@low 应能匹配到 gpt-5.2-codex-low"
        );
        let result = find_model_pricing_row(&conn, "OpenAI/GPT-5.5@HIGH")?;
        assert!(
            result.is_some(),
            "大小写混合的 GPT-5.5 模型应能归一化匹配到 gpt-5.5-high"
        );
        let result = find_model_pricing_row(&conn, "OpenAI/GPT-5.5-2026-05-14")?;
        assert!(
            result.is_some(),
            "OpenAI 日期后缀模型应能回退到 gpt-5.5 基础定价"
        );
        let result = find_model_pricing_row(&conn, "google/gemini-3-pro-preview-20260514")?;
        assert!(
            result.is_some(),
            "Gemini 日期后缀模型应能回退到 gemini-3-pro-preview 基础定价"
        );

        // Claude Desktop route 短 ID：应通过前缀匹配到带日期的定价
        let result = find_model_pricing_row(&conn, "claude-haiku-4-5")?;
        assert!(
            result.is_some(),
            "Claude Desktop 短路由 claude-haiku-4-5 应能匹配到 claude-haiku-4-5-20251001"
        );
        let result = find_model_pricing_row(&conn, "anthropic/claude-opus-4.8")?;
        assert!(
            result.is_some(),
            "聚合商点号格式 anthropic/claude-opus-4.8 应能匹配到 claude-opus-4-8"
        );

        // Claude Desktop 旧版/异常包装的非 Anthropic route：claude-gpt-5.5 → gpt-5.5
        let result = find_model_pricing_row(&conn, "claude-gpt-5.5")?;
        assert!(
            result.is_some(),
            "带 claude- 包装的非 Anthropic 模型应能剥离后匹配到真实模型定价"
        );

        // Bedrock/Vertex 常见形态：provider 前缀 + -vN 后缀 + :0 修饰
        let result =
            find_model_pricing_row(&conn, "global.anthropic.claude-haiku-4-5-20251001-v1:0")?;
        assert!(
            result.is_some(),
            "Bedrock/Vertex 风格 Claude 模型 ID 应能归一化到基础 Claude 模型定价"
        );
        let result = find_model_pricing_row(&conn, "global.anthropic.claude-opus-4-8-v1:0")?;
        assert!(
            result.is_some(),
            "Bedrock 风格 Claude Opus 4.8 模型 ID 应能归一化到基础 Claude 模型定价"
        );
        let result = find_model_pricing_row(&conn, "claude-opus-4-8@20260527")?;
        assert!(
            result.is_some(),
            "Vertex 风格 Claude Opus 4.8 模型 ID 应能归一化到基础 Claude 模型定价"
        );

        // Reasoning effort 后缀：没有专门价格时回退到基础模型
        let result = find_model_pricing_row(&conn, "gpt-5.4@low")?;
        assert!(
            result.is_some(),
            "缺少专门 effort 价格时应回退到 gpt-5.4 基础模型定价"
        );

        // Kimi Code 是订阅/额度模型，不应伪装成公开按 token 计费模型
        let result = find_model_pricing_row(&conn, "kimi-for-coding")?;
        assert!(result.is_none(), "kimi-for-coding 没有固定 token 单价");

        // 测试不存在的模型
        let result = find_model_pricing_row(&conn, "unknown-model-123")?;
        assert!(result.is_none(), "不应该匹配不存在的模型");

        Ok(())
    }

    #[test]
    fn test_backfill_keeps_sub_micro_dollar_costs() -> Result<(), AppError> {
        let db = Database::memory()?;

        {
            let conn = lock_conn!(db.conn);
            conn.execute(
                "INSERT OR REPLACE INTO model_pricing
                 (model_id, display_name, input_cost_per_million, output_cost_per_million)
                 VALUES ('tiny-model', 'Tiny', '2', '0')",
                [],
            )?;
            insert_usage_log(
                &conn,
                "tiny-request",
                "claude",
                "relay",
                "tiny-model",
                "proxy",
                1000,
                3,
                0,
                0,
                0,
                200,
                "0",
            )?;
            conn.execute(
                "UPDATE proxy_request_logs SET cost_multiplier = '0.07'
                 WHERE request_id = 'tiny-request'",
                [],
            )?;
        }

        // 3 token × $2/M × 0.07 = $0.00000042：按 6 位小数存会变成 0，下次读取又被当成缺价重算。
        assert_eq!(db.backfill_missing_usage_costs()?, 1);
        let conn = lock_conn!(db.conn);
        let (input_cost, total_cost): (String, String) = conn.query_row(
            "SELECT input_cost_usd, total_cost_usd
             FROM proxy_request_logs WHERE request_id = 'tiny-request'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        assert_eq!(input_cost, "0.000006");
        assert_eq!(total_cost, "0.00000042");
        drop(conn);
        assert_eq!(db.backfill_missing_usage_costs()?, 0);

        Ok(())
    }

    #[test]
    fn test_tiered_and_thinking_pricing_preserves_exact_overrides() -> Result<(), AppError> {
        let db = Database::memory()?;
        let conn = lock_conn!(db.conn);

        let flash = find_model_pricing_row(&conn, "gemini-3.8-flash")?;
        assert!(flash.is_some());
        assert_eq!(
            find_model_pricing_row(&conn, "gemini-3.8-flash-tiered")?,
            flash
        );
        assert_eq!(
            find_model_pricing_row(&conn, "google.gemini-3.8-flash-tiered-high")?,
            flash
        );

        let hydrogen = find_model_pricing_row(&conn, "gemini-4-hydrogen")?;
        assert!(hydrogen.is_some());
        for model in [
            "gemini-4-hydrogen-tiered",
            "gemini-4-hydrogen-tiered-high",
            "gemini-4-hydrogen-orchestrator",
            "gemini-4-hydrogen-orchestrator-high",
            "gemini-flash-worker-agy",
        ] {
            assert_eq!(find_model_pricing_row(&conn, model)?, hydrogen, "{model}");
        }
        assert!(find_model_pricing_row(&conn, "gemini-4-hydrogen-tiered-preview")?.is_none());
        assert!(find_model_pricing_row(&conn, "gemini-4-carbon-orchestrator")?.is_none());

        let opus = find_model_pricing_row(&conn, "claude-opus-4-6")?;
        assert!(opus.is_some());
        assert_eq!(
            find_model_pricing_row(&conn, "claude-opus-4.6-thinking")?,
            opus
        );

        Ok(())
    }

    #[test]
    fn test_matching_proxy_log_matches_claude_request_model_after_response_rewrite(
    ) -> Result<(), AppError> {
        let db = Database::memory()?;
        let conn = lock_conn!(db.conn);
        insert_usage_log(
            &conn,
            "claude-proxy-rewritten",
            "claude",
            "provider-cpa",
            "grok-4.5-build-free",
            "proxy",
            1_000,
            100,
            20,
            10,
            5,
            200,
            "0.02",
        )?;
        conn.execute(
            "UPDATE proxy_request_logs SET request_model = ?1 WHERE request_id = ?2",
            params!["claude-fable-5", "claude-proxy-rewritten"],
        )?;

        let key = DedupKey {
            app_type: "claude",
            model: "claude-fable-5",
            input_tokens: 100,
            output_tokens: 20,
            cache_read_tokens: 10,
            cache_creation_tokens: 5,
            created_at: 1_005,
        };
        assert!(has_matching_proxy_usage_log(&conn, &key)?);
        assert!(should_skip_session_insert(
            &conn,
            "session:msg_rewritten",
            &key
        )?);

        for invalid_request_model in [
            None,
            Some(""),
            Some("  "),
            Some("unknown"),
            Some(" UNKNOWN "),
        ] {
            conn.execute(
                "UPDATE proxy_request_logs SET request_model = ?1 WHERE request_id = ?2",
                params![invalid_request_model, "claude-proxy-rewritten"],
            )?;
            assert!(!has_matching_proxy_usage_log(&conn, &key)?);
        }

        conn.execute(
            "UPDATE proxy_request_logs SET request_model = ?1 WHERE request_id = ?2",
            params!["claude-fable-5", "claude-proxy-rewritten"],
        )?;
        insert_usage_log(
            &conn,
            "session:msg_rewritten",
            "claude",
            "session_log",
            "claude-fable-5",
            "session_log",
            1_005,
            100,
            20,
            10,
            5,
            200,
            "0.05",
        )?;
        let filter = effective_usage_log_filter("l");
        let visible_count: i64 = conn.query_row(
            &format!("SELECT COUNT(*) FROM proxy_request_logs l WHERE {filter}"),
            [],
            |row| row.get(0),
        )?;
        assert_eq!(visible_count, 1);

        conn.execute("DELETE FROM proxy_request_logs", [])?;
        insert_usage_log(
            &conn,
            "session:msg_proxied",
            "claude",
            "provider-cpa",
            "grok-4.5-build-free",
            "proxy",
            2_000,
            100,
            20,
            10,
            5,
            200,
            "0.02",
        )?;
        conn.execute(
            "UPDATE proxy_request_logs SET request_model = ?1 WHERE request_id = ?2",
            params!["claude-fable-5", "session:msg_proxied"],
        )?;
        let distinct_native = DedupKey {
            created_at: 2_005,
            ..key
        };
        assert!(!has_matching_proxy_usage_log(&conn, &distinct_native)?);
        assert!(should_skip_session_insert(
            &conn,
            "session:msg_proxied",
            &distinct_native
        )?);
        assert!(!should_skip_session_insert(
            &conn,
            "session:msg_native",
            &distinct_native
        )?);

        insert_usage_log(
            &conn,
            "session:msg_native",
            "claude",
            "session_log",
            "claude-fable-5",
            "session_log",
            2_005,
            100,
            20,
            10,
            5,
            200,
            "0.05",
        )?;
        let distinct_visible: i64 = conn.query_row(
            &format!("SELECT COUNT(*) FROM proxy_request_logs l WHERE {filter}"),
            [],
            |row| row.get(0),
        )?;
        assert_eq!(distinct_visible, 2);

        Ok(())
    }

    #[test]
    fn hourly_trends_keep_last_hour_usage_when_a_request_lands_at_the_inclusive_end(
    ) -> Result<(), AppError> {
        let db = Database::memory()?;
        let start = local_ts(2026, 6, 15, 10, 0, 0);
        let end = start + 7200;
        {
            let conn = lock_conn!(db.conn);
            for (offset, tokens, cost) in [
                (0, 10, "0.10"),
                (3600, 20, "0.20"),
                (7199, 30, "0.30"),
                (7200, 40, "0.40"),
                (7201, 80, "0.80"),
            ] {
                insert_usage_log(
                    &conn,
                    &format!("boundary-{offset}"),
                    "claude",
                    "p1",
                    "example",
                    "proxy",
                    start + offset,
                    tokens,
                    tokens,
                    0,
                    0,
                    200,
                    cost,
                )?;
            }
        }
        let summary = db.get_usage_summary(Some(start), Some(end), Some("claude"))?;
        let trend = db.get_daily_trends(Some(start), Some(end), Some("claude"))?;
        assert_eq!(summary.total_requests, 4);
        assert_eq!(
            trend
                .iter()
                .map(|point| point.request_count)
                .collect::<Vec<_>>(),
            [1, 3]
        );
        assert_eq!(trend[1].total_input_tokens, 90);
        assert_eq!(trend[1].total_output_tokens, 90);
        assert_eq!(trend[1].total_cost, "0.900000");
        assert_eq!(summary.total_cost, "1.000000");
        Ok(())
    }

    #[test]
    fn test_matching_proxy_log_matches_codex_prefix_model() -> Result<(), AppError> {
        let db = Database::memory()?;
        let conn = lock_conn!(db.conn);
        insert_usage_log(
            &conn,
            "codex-proxy-prefix",
            "codex",
            "provider-cpa",
            "antigravity/gemini-3.8-flash-high",
            "proxy",
            1_000,
            2_341,
            228,
            116_000,
            0,
            200,
            "0.08",
        )?;
        conn.execute(
            "UPDATE proxy_request_logs SET request_model = ?1 WHERE request_id = ?2",
            params!["antigravity/gemini-3.8-flash-high", "codex-proxy-prefix"],
        )?;

        let key = DedupKey {
            app_type: "codex",
            model: "gemini-3.8-flash-high",
            input_tokens: 2_341,
            output_tokens: 228,
            cache_read_tokens: 116_000,
            cache_creation_tokens: 0,
            created_at: 1_001,
        };

        assert!(has_matching_proxy_usage_log(&conn, &key)?);
        assert!(should_skip_session_insert(
            &conn,
            "codex-session-prefix",
            &key
        )?);

        conn.execute(
            "UPDATE proxy_request_logs SET model = ?1, request_model = ?2 WHERE request_id = ?3",
            params![
                "upstream-routed-model",
                "antigravity/gemini-3.8-flash-high",
                "codex-proxy-prefix"
            ],
        )?;
        assert!(has_matching_proxy_usage_log(&conn, &key)?);

        conn.execute(
            "UPDATE proxy_request_logs SET model = ?1, request_model = ?2 WHERE request_id = ?3",
            params![
                "upstream-routed-model",
                "cpa/antigravity/gemini-3.8-flash-high",
                "codex-proxy-prefix"
            ],
        )?;
        assert!(has_matching_proxy_usage_log(&conn, &key)?);

        conn.execute(
            "UPDATE proxy_request_logs SET model = ?1, request_model = ?2 WHERE request_id = ?3",
            params!["upstream-routed-model", "cpa/unknown", "codex-proxy-prefix"],
        )?;
        assert!(!has_matching_proxy_usage_log(&conn, &key)?);

        conn.execute(
            "UPDATE proxy_request_logs SET model = ?1, request_model = ?1 WHERE request_id = ?2",
            params![
                "cpa/antigravity/gemini-3.8-flash-high",
                "codex-proxy-prefix"
            ],
        )?;
        assert!(has_matching_proxy_usage_log(&conn, &key)?);
        assert!(should_skip_session_insert(
            &conn,
            "codex-session-prefix",
            &key
        )?);

        let mut different_model = key;
        different_model.model = "gemini-2.5-pro";
        assert!(!has_matching_proxy_usage_log(&conn, &different_model)?);

        Ok(())
    }

    #[test]
    fn test_effective_filter_dedups_codex_prefix_model() -> Result<(), AppError> {
        let db = Database::memory()?;
        let conn = lock_conn!(db.conn);
        insert_usage_log(
            &conn,
            "codex-proxy-prefix",
            "codex",
            "provider-cpa",
            "antigravity/gemini-3.8-flash-high",
            "proxy",
            1_000,
            2_341,
            228,
            116_000,
            0,
            200,
            "0.08",
        )?;
        conn.execute(
            "UPDATE proxy_request_logs SET request_model = ?1 WHERE request_id = ?2",
            params!["antigravity/gemini-3.8-flash-high", "codex-proxy-prefix"],
        )?;
        insert_usage_log(
            &conn,
            "codex-session-prefix",
            "codex",
            "_codex_session",
            "gemini-3.8-flash-high",
            "codex_session",
            1_001,
            2_341,
            228,
            116_000,
            0,
            200,
            "0.08",
        )?;

        let filter = effective_usage_log_filter("l");
        let sql = format!(
            "SELECT request_id FROM proxy_request_logs l WHERE {filter} ORDER BY request_id"
        );
        let request_ids = conn
            .prepare(&sql)?
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        assert_eq!(request_ids, vec!["codex-proxy-prefix".to_string()]);

        conn.execute(
            "UPDATE proxy_request_logs SET model = ?1, request_model = ?1 WHERE request_id = ?2",
            params![
                "cpa/antigravity/gemini-3.8-flash-high",
                "codex-proxy-prefix"
            ],
        )?;
        let request_ids = conn
            .prepare(&sql)?
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        assert_eq!(request_ids, vec!["codex-proxy-prefix".to_string()]);

        conn.execute(
            "UPDATE proxy_request_logs SET model = ?1, request_model = ?2 WHERE request_id = ?3",
            params![
                "upstream-routed-model",
                "cpa/antigravity/gemini-3.8-flash-high",
                "codex-proxy-prefix"
            ],
        )?;
        let request_ids = conn
            .prepare(&sql)?
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        assert_eq!(request_ids, vec!["codex-proxy-prefix".to_string()]);

        Ok(())
    }

    #[test]
    fn test_codex_request_log_fresh_input_subtracts_cache_writes() -> Result<(), AppError> {
        let db = Database::memory()?;
        {
            let conn = lock_conn!(db.conn);
            insert_usage_log(
                &conn,
                "codex-cache-write-log",
                "codex",
                "p1",
                "gpt-5.4",
                "proxy",
                1_000,
                1_000,
                120,
                600,
                150,
                200,
                "0.05",
            )?;
            conn.execute(
                "UPDATE proxy_request_logs SET input_token_semantics = ?1 WHERE request_id = ?2",
                params![INPUT_TOKEN_SEMANTICS_TOTAL, "codex-cache-write-log"],
            )?;
        }

        let detail = db
            .get_request_detail("codex-cache-write-log")?
            .expect("detail row");
        assert_eq!(detail.fresh_input_tokens, 250);

        let page = db.get_request_logs(&LogFilters::default(), 0, 10)?;
        assert_eq!(page.data.len(), 1);
        assert_eq!(page.data[0].fresh_input_tokens, 250);

        Ok(())
    }

    #[test]
    #[ignore = "phase3 baseline benchmark; run explicitly in --release"]
    fn perf_bench_model_pricing_lookup() -> Result<(), AppError> {
        let db = Database::memory()?;
        let conn = lock_conn!(db.conn);
        let models = [
            "claude-sonnet-4-6-20250929",
            "anthropic/claude-opus-4-6",
            "gpt-5.4",
            "gpt-5.3-codex-high",
            "cpa/antigravity/gemini-2.5-flash",
            "us.anthropic.claude-3-7-sonnet-20250219-v1:0",
            "deepseek-chat",
            "unknown-custom-model-v1",
        ];

        let mut warmup_hits = 0usize;
        for m in models {
            if find_model_pricing_row(&conn, m)?.is_some() {
                warmup_hits += 1;
            }
        }

        let iterations = 20_000usize;
        let started = std::time::Instant::now();
        let mut hits = 0usize;
        for i in 0..iterations {
            let m = models[i % models.len()];
            if find_model_pricing_row(&conn, m)?.is_some() {
                hits += 1;
            }
        }
        let elapsed = started.elapsed();
        eprintln!(
            "BENCH_PRICING iterations={iterations} warmup_hits={warmup_hits} hits={hits} elapsed_ms={:.3} per_lookup_ns={:.1}",
            elapsed.as_secs_f64() * 1_000.0,
            elapsed.as_secs_f64() * 1e9 / iterations as f64
        );
        assert!(hits > 0);
        Ok(())
    }

    #[test]
    fn model_pricing_cache_coherence_tracks_mutations_truncate_rollback_and_cross_conn(
    ) -> Result<(), AppError> {
        // 1. Sequential in-memory connections at potentially identical stack/heap addresses
        for version_price in ["11.00", "22.00", "33.00"] {
            let db = Database::memory()?;
            let conn = lock_conn!(db.conn);
            let _ = find_model_pricing_row(&conn, "gpt-5.4")?;
            conn.execute(
                "INSERT OR REPLACE INTO model_pricing (
                    model_id, display_name, input_cost_per_million, output_cost_per_million,
                    cache_read_cost_per_million, cache_creation_cost_per_million
                 ) VALUES ('custom-coherence-model', 'Custom', ?1, '2', '0', '0')",
                [version_price],
            )?;
            let row = find_model_pricing_row(&conn, "custom-coherence-model")?
                .expect("inserted pricing visible immediately");
            assert_eq!(row.0, version_price);

            // Unqualified truncate DELETE FROM model_pricing must invalidate via commit_hook
            conn.execute("DELETE FROM model_pricing", [])?;
            assert!(
                find_model_pricing_row(&conn, "custom-coherence-model")?.is_none(),
                "truncate DELETE must invalidate pricing cache"
            );
        }

        // 2. Transaction rollback must not pollute cache
        let db = Database::memory()?;
        {
            let mut conn = lock_conn!(db.conn);
            let before = find_model_pricing_row(&conn, "gpt-5.4")?
                .expect("seeded gpt-5.4")
                .0;
            {
                let tx = conn
                    .transaction()
                    .map_err(|e| AppError::Database(e.to_string()))?;
                tx.execute(
                    "UPDATE model_pricing SET input_cost_per_million = '999.99' WHERE model_id = 'gpt-5.4'",
                    [],
                )?;
                let in_tx = find_model_pricing_row(&tx, "gpt-5.4")?
                    .expect("updated inside tx")
                    .0;
                assert_eq!(in_tx, "999.99");
                tx.rollback()
                    .map_err(|e| AppError::Database(e.to_string()))?;
            }
            let after = find_model_pricing_row(&conn, "gpt-5.4")?
                .expect("restored after rollback")
                .0;
            assert_eq!(after, before);
        }

        // 3. Cross-connection writes on file-backed DB are detected via PRAGMA data_version
        let temp = tempfile::NamedTempFile::new().map_err(|e| AppError::Database(e.to_string()))?;
        let conn1 = Connection::open(temp.path())?;
        Database::create_tables_on_conn(&conn1)?;
        conn1.execute(
            "INSERT INTO model_pricing (
                model_id, display_name, input_cost_per_million, output_cost_per_million,
                cache_read_cost_per_million, cache_creation_cost_per_million
             ) VALUES ('gpt-5.4', 'GPT-5.4', '2.50', '10.00', '0.25', '0')",
            [],
        )?;
        let initial = find_model_pricing_row(&conn1, "gpt-5.4")?
            .expect("file seeded pricing")
            .0;
        assert_eq!(initial, "2.50");

        let conn2 = Connection::open(temp.path())?;
        conn2.execute(
            "UPDATE model_pricing SET input_cost_per_million = '77.77' WHERE model_id = 'gpt-5.4'",
            [],
        )?;
        let refreshed = find_model_pricing_row(&conn1, "gpt-5.4")?
            .expect("cross-conn update visible via data_version")
            .0;
        assert_ne!(initial, refreshed);
        assert_eq!(refreshed, "77.77");

        Ok(())
    }

    #[test]
    #[ignore = "phase3 baseline benchmark; run explicitly in --release"]
    fn perf_bench_usage_stats_queries() -> Result<(), AppError> {
        let db = Database::memory()?;
        {
            let mut conn = lock_conn!(db.conn);
            let tx = conn
                .transaction()
                .map_err(|e| AppError::Database(e.to_string()))?;
            let base_ts = 1_750_000_000i64;
            for i in 0..10_000i64 {
                let ts = base_ts + i * 10;
                tx.execute(
                    "INSERT INTO proxy_request_logs (
                        request_id, provider_id, app_type, model, request_model,
                        input_tokens, output_tokens, cache_read_tokens, cache_creation_tokens,
                        input_cost_usd, output_cost_usd, cache_read_cost_usd, cache_creation_cost_usd,
                        total_cost_usd, latency_ms, status_code, created_at, data_source
                    ) VALUES (?1, 'p1', 'codex', 'gpt-5.4', 'gpt-5.4', ?2, ?3, 100, 0, '0.01', '0.01', '0', '0', '0.02', 120, 200, ?4, 'proxy')",
                    params![format!("proxy-{i}"), 1000 + (i % 500), 200 + (i % 100), ts],
                )
                .map_err(|e| AppError::Database(e.to_string()))?;

                let overlap = i % 2 == 0;
                tx.execute(
                    "INSERT INTO proxy_request_logs (
                        request_id, provider_id, app_type, model, request_model,
                        input_tokens, output_tokens, cache_read_tokens, cache_creation_tokens,
                        input_cost_usd, output_cost_usd, cache_read_cost_usd, cache_creation_cost_usd,
                        total_cost_usd, latency_ms, status_code, created_at, data_source
                    ) VALUES (?1, '_codex_session', 'codex', 'gpt-5.4', 'gpt-5.4', ?2, ?3, 100, 0, '0.01', '0.01', '0', '0', '0.02', 0, 200, ?4, 'codex_session')",
                    params![
                        format!("sess-{i}"),
                        1000 + (i % 500) + if overlap { 0 } else { 1000 },
                        200 + (i % 100),
                        ts + 5
                    ],
                )
                .map_err(|e| AppError::Database(e.to_string()))?;
            }
            tx.commit().map_err(|e| AppError::Database(e.to_string()))?;
        }

        let started = std::time::Instant::now();
        let summary = db.get_usage_summary(None, None, None)?;
        let summary_ms = started.elapsed().as_secs_f64() * 1_000.0;

        let started = std::time::Instant::now();
        let logs = db.get_request_logs(&LogFilters::default(), 0, 50)?;
        let logs_ms = started.elapsed().as_secs_f64() * 1_000.0;

        eprintln!(
            "BENCH_USAGE_STATS total_requests={} page_len={} summary_ms={summary_ms:.3} logs_ms={logs_ms:.3}",
            summary.total_requests,
            logs.data.len()
        );
        assert_eq!(summary.total_requests, 15_000);
        assert_eq!(logs.data.len(), 50);
        Ok(())
    }

    #[test]
    fn effective_usage_log_filter_for_scope_short_circuits_without_proxy_rows(
    ) -> Result<(), AppError> {
        let db = Database::memory()?;
        let conn = lock_conn!(db.conn);
        conn.execute(
            "INSERT INTO proxy_request_logs (
                request_id, provider_id, app_type, model, request_model,
                input_tokens, output_tokens, cache_read_tokens, cache_creation_tokens,
                input_cost_usd, output_cost_usd, cache_read_cost_usd, cache_creation_cost_usd,
                total_cost_usd, latency_ms, status_code, created_at, data_source
            ) VALUES ('sess-1', '_claude_session', 'claude', 'claude-sonnet-4-5', 'claude-sonnet-4-5',
                      100, 50, 0, 0, '0.001', '0.001', '0', '0', '0.002', 0, 200, 1750000000, 'session_log')",
            [],
        )?;
        assert_eq!(
            effective_usage_log_filter_for_scope(
                &conn,
                "l",
                Some("claude"),
                Some((1_749_999_000, 1_750_001_000))
            ),
            "1 = 1"
        );

        // Failed proxy rows outside 2xx still do not require dedup filtering.
        conn.execute(
            "INSERT INTO proxy_request_logs (
                request_id, provider_id, app_type, model, request_model,
                input_tokens, output_tokens, cache_read_tokens, cache_creation_tokens,
                input_cost_usd, output_cost_usd, cache_read_cost_usd, cache_creation_cost_usd,
                total_cost_usd, latency_ms, status_code, created_at, data_source
            ) VALUES ('proxy-500', 'p1', 'claude', 'claude-sonnet-4-5', 'claude-sonnet-4-5',
                      100, 50, 0, 0, '0', '0', '0', '0', '0', 10, 500, 1750000005, 'proxy')",
            [],
        )?;
        assert_eq!(
            effective_usage_log_filter_for_scope(
                &conn,
                "l",
                Some("claude"),
                Some((1_749_999_000, 1_750_001_000))
            ),
            "1 = 1"
        );

        // Adding a 2xx proxy row inside the ±600s window enables the dedup filter,
        // while an earlier range still bypasses it.
        conn.execute(
            "INSERT INTO proxy_request_logs (
                request_id, provider_id, app_type, model, request_model,
                input_tokens, output_tokens, cache_read_tokens, cache_creation_tokens,
                input_cost_usd, output_cost_usd, cache_read_cost_usd, cache_creation_cost_usd,
                total_cost_usd, latency_ms, status_code, created_at, data_source
            ) VALUES ('proxy-200', 'p1', 'claude', 'claude-sonnet-4-5', 'claude-sonnet-4-5',
                      100, 50, 0, 0, '0.001', '0.001', '0', '0', '0.002', 10, 200, 1750000005, 'proxy')",
            [],
        )?;
        assert_eq!(
            effective_usage_log_filter_for_scope(
                &conn,
                "l",
                Some("claude"),
                Some((1_740_000_000, 1_740_001_000))
            ),
            "1 = 1"
        );
        assert_ne!(
            effective_usage_log_filter_for_scope(
                &conn,
                "l",
                Some("claude"),
                Some((1_749_999_000, 1_750_001_000))
            ),
            "1 = 1"
        );
        Ok(())
    }

    #[test]
    fn backfill_uses_snapshot_pricing_and_caches_unpriced_models() -> Result<(), AppError> {
        let db = Database::memory()?;
        {
            let mut conn = lock_conn!(db.conn);
            let tx = conn.transaction()?;
            for i in 0..50 {
                tx.execute(
                    "INSERT INTO proxy_request_logs (
                        request_id, provider_id, app_type, model, request_model,
                        input_tokens, output_tokens, cache_read_tokens, cache_creation_tokens,
                        input_cost_usd, output_cost_usd, cache_read_cost_usd, cache_creation_cost_usd,
                        total_cost_usd, latency_ms, status_code, created_at, data_source
                    ) VALUES (?1, 'p1', 'codex', 'custom-unpriced-model', 'custom-unpriced-model',
                              100, 50, 0, 0, '0', '0', '0', '0', '0', 10, 200, 1750000000, 'proxy')",
                    [format!("unpriced-{i}")],
                )?;
            }
            tx.execute(
                "INSERT INTO proxy_request_logs (
                    request_id, provider_id, app_type, model, request_model,
                    input_tokens, output_tokens, cache_read_tokens, cache_creation_tokens,
                    input_cost_usd, output_cost_usd, cache_read_cost_usd, cache_creation_cost_usd,
                    total_cost_usd, latency_ms, status_code, created_at, data_source
                ) VALUES ('priced-1', 'p1', 'codex', 'gpt-5.4-20260101', 'gpt-5.4',
                          1000, 500, 0, 0, '0', '0', '0', '0', '0', 10, 200, 1750000000, 'proxy')",
                [],
            )?;
            tx.commit()?;
        }

        let updated = db.backfill_missing_usage_costs()?;
        assert_eq!(updated, 1);
        let stored_cost: String = lock_conn!(db.conn).query_row(
            "SELECT total_cost_usd FROM proxy_request_logs WHERE request_id = 'priced-1'",
            [],
            |row| row.get(0),
        )?;
        assert_ne!(stored_cost, "0");
        Ok(())
    }

    #[test]
    fn check_provider_limits_matches_today_and_month_rollups() -> Result<(), AppError> {
        let db = Database::memory()?;
        let now = Local::now().timestamp();
        let today = Local::now().date_naive();
        let today_str = today.format("%Y-%m-%d").to_string();
        let month_first_str = NaiveDate::from_ymd_opt(today.year(), today.month(), 1)
            .expect("month start")
            .format("%Y-%m-%d")
            .to_string();
        {
            let conn = lock_conn!(db.conn);
            conn.execute(
                "INSERT INTO providers (id, app_type, name, settings_config, meta)
                 VALUES ('p1', 'claude', 'Provider 1', '{}', '{\"limitDailyUsd\":\"5.0\",\"limitMonthlyUsd\":\"10.0\"}')",
                [],
            )?;
            conn.execute(
                "INSERT INTO proxy_request_logs (
                    request_id, provider_id, app_type, model, request_model,
                    input_tokens, output_tokens, cache_read_tokens, cache_creation_tokens,
                    input_cost_usd, output_cost_usd, cache_read_cost_usd, cache_creation_cost_usd,
                    total_cost_usd, latency_ms, status_code, created_at, data_source
                ) VALUES ('r-today', 'p1', 'claude', 'claude-sonnet-4-5', 'claude-sonnet-4-5',
                          100, 50, 0, 0, '1.0', '2.0', '0', '0', '3.0', 10, 200, ?1, 'proxy')",
                [now],
            )?;
            conn.execute(
                "INSERT INTO usage_daily_rollups (
                    date, app_type, provider_id, model, request_model, pricing_model,
                    request_count, success_count, input_tokens, output_tokens,
                    cache_read_tokens, cache_creation_tokens, input_token_semantics,
                    total_cost_usd, avg_latency_ms
                ) VALUES (?1, 'claude', 'p1', 'claude-sonnet-4-5', 'claude-sonnet-4-5', 'claude-sonnet-4-5',
                          1, 1, 100, 50, 0, 0, 1, '8.0', 10.0)",
                [&month_first_str],
            )?;
            conn.execute(
                "INSERT INTO usage_daily_rollups (
                    date, app_type, provider_id, model, request_model, pricing_model,
                    request_count, success_count, input_tokens, output_tokens,
                    cache_read_tokens, cache_creation_tokens, input_token_semantics,
                    total_cost_usd, avg_latency_ms
                ) VALUES ('2020-01-01', 'claude', 'p1', 'claude-sonnet-4-5', 'claude-sonnet-4-5', 'claude-sonnet-4-5',
                          1, 1, 100, 50, 0, 0, 1, '50.0', 10.0)",
                [],
            )?;
        }

        let status = db.check_provider_limits("p1", "claude")?;
        if today_str == month_first_str {
            assert!((status.daily_usage.parse::<f64>().unwrap() - 11.0).abs() < 1e-6);
            assert!(status.daily_exceeded);
        } else {
            assert!((status.daily_usage.parse::<f64>().unwrap() - 3.0).abs() < 1e-6);
            assert!(!status.daily_exceeded);
        }
        assert!((status.monthly_usage.parse::<f64>().unwrap() - 11.0).abs() < 1e-6);
        assert!(status.monthly_exceeded);
        Ok(())
    }

    #[test]
    fn agy_pricing_normalization_cost_backfill_and_cross_source_dedup_filter(
    ) -> Result<(), AppError> {
        assert_eq!(
            clean_model_id_for_pricing("claude-opus-4-6@effort-max"),
            "claude-opus-4-6"
        );
        assert!(model_pricing_candidates("claude-opus-4-6-max")
            .iter()
            .any(|c| c.model_id == "claude-opus-4-6"));

        let db = Database::memory()?;
        {
            let conn = lock_conn!(db.conn);
            conn.execute(
                "INSERT INTO proxy_request_logs (
                    request_id, provider_id, app_type, model, request_model,
                    input_tokens, output_tokens, cache_read_tokens, cache_creation_tokens,
                    input_token_semantics, input_cost_usd, output_cost_usd,
                    cache_read_cost_usd, cache_creation_cost_usd, total_cost_usd,
                    latency_ms, status_code, created_at, data_source
                ) VALUES ('agy-proxy-1', 'p-agy', 'agy', 'claude-sonnet-4-5', 'claude-sonnet-4-5',
                          120, 50, 20, 0, 1, '0', '0', '0', '0', '0', 10, 200, 1750000010, 'proxy')",
                [],
            )?;
            conn.execute(
                "INSERT INTO proxy_request_logs (
                    request_id, provider_id, app_type, model, request_model,
                    input_tokens, output_tokens, cache_read_tokens, cache_creation_tokens,
                    input_token_semantics, input_cost_usd, output_cost_usd,
                    cache_read_cost_usd, cache_creation_cost_usd, total_cost_usd,
                    latency_ms, status_code, created_at, data_source
                ) VALUES ('agy-sess-1', 'local', 'agy', 'claude-sonnet-4-5', 'claude-sonnet-4-5',
                          100, 50, 20, 5, 2, '0', '0', '0', '0', '0', 10, 200, 1750000010, 'agy_session')",
                [],
            )?;
        }

        let updated = db.backfill_missing_usage_costs()?;
        assert!(
            updated >= 1,
            "agy request logs should participate in cost backfill"
        );
        let conn = lock_conn!(db.conn);
        let filter = effective_usage_log_filter("l");
        let visible_count: i64 = conn.query_row(
            &format!("SELECT COUNT(*) FROM proxy_request_logs l WHERE {filter}"),
            [],
            |row| row.get(0),
        )?;
        assert_eq!(
            visible_count, 1,
            "agy_session duplicate must be hidden by SQL filter"
        );
        Ok(())
    }
}
