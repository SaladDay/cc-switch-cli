//! Concrete Rust reproductions of every `sat` counterexample found by Z3.
//!
//! These run unconditionally in `cargo test` (even on runners without `z3`) to confirm
//! that the SMT counterexample models faithfully reflect real Rust runtime behavior.

use std::str::FromStr;

use chrono::{Local, TimeZone};
use rusqlite::params;
use rust_decimal::Decimal;
use serde_json::json;

use crate::database::Database;
use crate::proxy::circuit_breaker::{CircuitBreaker, CircuitBreakerConfig, CircuitState};
use crate::proxy::thinking_budget_rectifier::rectify_thinking_budget;
use crate::proxy::usage::calculator::{CostCalculator, ModelPricing};
use crate::proxy::usage::parser::TokenUsage;

fn local_ts(year: i32, month: u32, day: u32, hour: u32, min: u32, sec: u32) -> i64 {
    Local
        .with_ymd_and_hms(year, month, day, hour, min, sec)
        .single()
        .expect("unambiguous local timestamp")
        .timestamp()
}

#[test]
fn repro_02_thinking_budget_adaptive_keeps_budget_ge_max_tokens() {
    // Witness from Z3 model 02: is_adaptive=true, in_max_tokens=1, in_budget=1024.
    let mut body = json!({
        "max_tokens": 1,
        "thinking": {
            "type": "adaptive",
            "budget_tokens": 1024
        }
    });
    let res = rectify_thinking_budget(&mut body);
    assert!(!res.applied);
    assert_eq!(res.after.thinking_type.as_deref(), Some("adaptive"));
    assert_eq!(res.after.thinking_budget_tokens, Some(1024));
    assert_eq!(res.after.max_tokens, Some(1));
    assert!(res.after.thinking_budget_tokens >= res.after.max_tokens);
}

#[test]
fn repro_04_cost_calculator_negative_multiplier_yields_negative_cost() {
    // Witness from Z3 model 04: billable_input=1, price_in=1.0, cost_multiplier=-1.0.
    let usage = TokenUsage {
        input_tokens: 1,
        output_tokens: 0,
        cache_read_tokens: 0,
        cache_creation_tokens: 0,
        model: None,
        message_id: None,
    };
    let pricing = ModelPricing::from_strings("1.0", "0", "0", "0").expect("valid pricing");
    let breakdown =
        CostCalculator::calculate_for_app("claude", &usage, &pricing, Decimal::from(-1));
    assert_eq!(
        breakdown.total_cost,
        Decimal::from_str("-0.000001").expect("decimal literal")
    );
    assert!(breakdown.total_cost < Decimal::ZERO);
}

#[test]
fn repro_07_circuit_breaker_late_failure_in_open_mutates_consecutive_failures() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio current_thread runtime");

    rt.block_on(async {
        let cb = CircuitBreaker::new(CircuitBreakerConfig {
            failure_threshold: 1,
            success_threshold: 1,
            timeout_seconds: 60,
            error_rate_threshold: 1.0,
            min_requests: 100,
        });

        cb.record_failure(false).await;
        let open_stats = cb.get_stats().await;
        assert_eq!(open_stats.state, CircuitState::Open);
        assert_eq!(open_stats.consecutive_failures, 0);

        // Late in-flight failure recorded while already Open (Z3 model 07).
        cb.record_failure(false).await;
        let leaked_stats = cb.get_stats().await;
        assert_eq!(leaked_stats.state, CircuitState::Open);
        assert_eq!(leaked_stats.consecutive_failures, 1);
        assert_eq!(leaked_stats.failed_requests, 2);
    });
}

#[test]
fn repro_08_rollup_end_23_59_00_overincludes_23_59_59_event() {
    // Witness from Z3 model 08: end=(23, 59, 0), event_sec=86341..=86399 (e.g. 23:59:59).
    let start = local_ts(2024, 1, 2, 0, 0, 0);
    let end = local_ts(2024, 1, 2, 23, 59, 0);
    let after_end = local_ts(2024, 1, 2, 23, 59, 59);

    // Unrolled log at 23:59:59 is strictly outside [00:00:00, 23:59:00].
    let raw_db = Database::memory().expect("in-memory db");
    {
        let conn = raw_db.conn.lock().expect("conn lock");
        conn.execute(
            "INSERT INTO proxy_request_logs (
                request_id, provider_id, app_type, model, input_tokens, output_tokens,
                cache_read_tokens, cache_creation_tokens, latency_ms, status_code, created_at, data_source
             ) VALUES ('r-after', 'p1', 'claude', 'claude-3', 100, 50, 0, 0, 10, 200, ?1, 'proxy')",
            params![after_end],
        )
        .expect("insert raw log");
    }
    let raw_summary = raw_db
        .get_usage_summary(Some(start), Some(end), Some("claude"))
        .expect("raw usage summary");
    assert_eq!(raw_summary.total_requests, 0);

    // Rolled-up day bucket for 2024-01-02 (representing that same 23:59:59 request)
    // is included because compute_rollup_date_bounds inspects only hour==23 && minute==59.
    let rollup_db = Database::memory().expect("in-memory db");
    {
        let conn = rollup_db.conn.lock().expect("conn lock");
        conn.execute(
            "INSERT INTO usage_daily_rollups (
                date, app_type, provider_id, model,
                request_count, success_count, input_tokens, output_tokens,
                cache_read_tokens, cache_creation_tokens, total_cost_usd, avg_latency_ms
             ) VALUES ('2024-01-02', 'claude', 'p1', 'claude-3', 1, 1, 100, 50, 0, 0, '0.01', 10)",
            [],
        )
        .expect("insert rollup");
    }
    let rollup_summary = rollup_db
        .get_usage_summary(Some(start), Some(end), Some("claude"))
        .expect("rollup usage summary");
    assert_eq!(rollup_summary.total_requests, 1);
}

#[test]
fn repro_10_dedup_window_suppresses_distinct_codex_session_with_different_cache_creation() {
    // Witness from Z3 model 10: t_proxy=1700000000, t_session=1700000001, cw_p=1, cw_s=0.
    let db = Database::memory().expect("in-memory db");
    {
        let conn = db.conn.lock().expect("conn lock");
        conn.execute(
            "INSERT INTO proxy_request_logs (
                request_id, provider_id, app_type, model, input_tokens, output_tokens,
                cache_read_tokens, cache_creation_tokens, latency_ms, status_code, created_at, data_source
             ) VALUES ('p-z3', 'prov1', 'codex', 'gpt-5', 1, 0, 0, 1, 10, 200, 1700000000, 'proxy')",
            [],
        )
        .expect("insert proxy log");
        conn.execute(
            "INSERT INTO proxy_request_logs (
                request_id, provider_id, app_type, model, input_tokens, output_tokens,
                cache_read_tokens, cache_creation_tokens, latency_ms, status_code, created_at, data_source
             ) VALUES ('s-z3', 'session:codex', 'codex', 'gpt-5', 1, 0, 0, 0, 0, 200, 1700000001, 'codex_session')",
            [],
        )
        .expect("insert codex session log");
    }

    let summary = db
        .get_usage_summary(None, None, Some("codex"))
        .expect("usage summary");
    assert_eq!(summary.total_requests, 1);
}
