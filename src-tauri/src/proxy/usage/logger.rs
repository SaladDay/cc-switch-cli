use std::time::{SystemTime, UNIX_EPOCH};

use crate::{
    app_config::AppType,
    provider::Provider,
    proxy::{error::ProxyError, handler_context::HandlerContext, server::ProxyServerState},
    services::sql_helpers::{INPUT_TOKEN_SEMANTICS_FRESH, INPUT_TOKEN_SEMANTICS_TOTAL},
};

use super::{
    calculator::{
        calculate_cost, format_decimal, lookup_model_pricing, pricing_model, resolve_pricing_config,
    },
    parser::{
        error_message_from_response_bytes, fallback_model_from_response_bytes,
        parse_response_usage, ParsedUsage, StreamLogCollector, TokenUsage,
    },
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsageLogPolicy {
    Passthrough,
    Transformed,
}

fn input_token_semantics_for_app(app_type: &AppType) -> i64 {
    if matches!(app_type.as_str(), "codex" | "gemini" | "agy") {
        INPUT_TOKEN_SEMANTICS_TOTAL
    } else {
        INPUT_TOKEN_SEMANTICS_FRESH
    }
}

impl UsageLogPolicy {
    fn logs_zero_usage_on_parse_failure(self, status_code: u16) -> bool {
        let _ = self;
        let _ = status_code;
        true
    }
}

#[derive(Clone)]
pub struct RequestLogContext {
    pub app_type: AppType,
    pub provider: Provider,
    pub request_model: String,
    pub outbound_model: Option<String>,
    pub usage_request_id: Option<String>,
    pub skip_success_logging: bool,
    pub session_id: String,
    pub started_at: std::time::Instant,
    pub is_streaming: bool,
    pub policy: UsageLogPolicy,
}

impl RequestLogContext {
    pub fn from_handler(
        context: &HandlerContext,
        provider: Provider,
        is_streaming: bool,
        policy: UsageLogPolicy,
    ) -> Self {
        Self {
            app_type: context.app_type.clone(),
            provider,
            request_model: context.request_model.clone(),
            outbound_model: None,
            usage_request_id: None,
            skip_success_logging: false,
            session_id: context.session_id.clone(),
            started_at: context.start_time,
            is_streaming,
            policy,
        }
    }

    pub fn with_agy_usage(
        mut self,
        outbound_model: Option<String>,
        usage_request_id: Option<String>,
        skip_success_logging: bool,
    ) -> Self {
        self.outbound_model = outbound_model;
        self.usage_request_id = usage_request_id;
        self.skip_success_logging = skip_success_logging;
        self
    }

    fn default_logged_model(&self) -> &str {
        self.outbound_model
            .as_deref()
            .filter(|model| !model.is_empty())
            .unwrap_or(&self.request_model)
    }

    fn latency_ms(&self) -> u64 {
        self.started_at.elapsed().as_millis() as u64
    }
}

pub async fn log_buffered_response(
    state: &ProxyServerState,
    context: &RequestLogContext,
    status_code: u16,
    body: &[u8],
) {
    if !logging_enabled(state).await {
        return;
    }

    if let Some(parsed) = parse_response_usage(&context.app_type, body) {
        let model = non_empty_model(&parsed, context.default_logged_model());
        insert_request_log(
            state,
            context,
            &model,
            parsed.usage,
            None,
            status_code,
            response_error_message(status_code, error_message_from_response_bytes(body)),
        )
        .await;
        return;
    }

    if !context.policy.logs_zero_usage_on_parse_failure(status_code) {
        return;
    }

    let model = fallback_model_from_response_bytes(body, context.default_logged_model());
    insert_request_log(
        state,
        context,
        &model,
        TokenUsage::default(),
        None,
        status_code,
        response_error_message(status_code, error_message_from_response_bytes(body)),
    )
    .await;
}

pub async fn log_stream_response(
    state: &ProxyServerState,
    context: &RequestLogContext,
    status_code: u16,
    collector: &StreamLogCollector,
) {
    if !logging_enabled(state).await {
        return;
    }

    if let Some(parsed) = collector.parsed_usage_for_app(&context.app_type) {
        let model = non_empty_model(&parsed, context.default_logged_model());
        insert_request_log(
            state,
            context,
            &model,
            parsed.usage,
            collector.first_event_ms(),
            status_code,
            response_error_message(status_code, collector.error_message()),
        )
        .await;
        return;
    }

    if !context.policy.logs_zero_usage_on_parse_failure(status_code) {
        return;
    }

    let model = collector.fallback_model(context.default_logged_model());
    insert_request_log(
        state,
        context,
        &model,
        TokenUsage::default(),
        collector.first_event_ms(),
        status_code,
        response_error_message(status_code, collector.error_message()),
    )
    .await;
}

pub async fn log_error_request(
    state: &ProxyServerState,
    context: &RequestLogContext,
    error: &ProxyError,
) {
    if !logging_enabled(state).await {
        return;
    }

    insert_request_log(
        state,
        context,
        context.default_logged_model(),
        TokenUsage::default(),
        None,
        error.status_code().as_u16(),
        Some(error.to_string()),
    )
    .await;
}

async fn logging_enabled(state: &ProxyServerState) -> bool {
    state.config.read().await.enable_logging
}

async fn insert_request_log(
    state: &ProxyServerState,
    context: &RequestLogContext,
    model: &str,
    usage: TokenUsage,
    first_token_ms: Option<u64>,
    status_code: u16,
    error_message: Option<String>,
) {
    if context.skip_success_logging && status_code < 400 {
        return;
    }
    let pricing_config =
        resolve_pricing_config(state.db.as_ref(), &context.app_type, &context.provider).await;
    let pricing_model = pricing_model(
        &context.request_model,
        model,
        &pricing_config.pricing_model_source,
    );
    let cost = calculate_cost(
        &context.app_type,
        &usage,
        lookup_model_pricing(state.db.as_ref(), pricing_model).as_ref(),
        pricing_config.cost_multiplier,
    );
    let request_id = if (200..300).contains(&status_code) {
        context
            .usage_request_id
            .clone()
            .unwrap_or_else(|| usage.dedup_request_id())
    } else {
        usage.dedup_request_id()
    };
    let created_at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0);
    let input_token_semantics = input_token_semantics_for_app(&context.app_type);

    let db = std::sync::Arc::clone(&state.db);
    let app_str = context.app_type.as_str().to_string();
    let provider_id = context.provider.id.clone();
    let model = model.to_string();
    let request_model = context.request_model.clone();
    let pricing_model_val = if cost.is_some() {
        pricing_model.to_string()
    } else {
        String::new()
    };
    let input_cost_str = cost
        .as_ref()
        .map(|value| format_decimal(value.input_cost))
        .unwrap_or_else(|| "0".to_string());
    let output_cost_str = cost
        .as_ref()
        .map(|value| format_decimal(value.output_cost))
        .unwrap_or_else(|| "0".to_string());
    let cache_read_cost_str = cost
        .as_ref()
        .map(|value| format_decimal(value.cache_read_cost))
        .unwrap_or_else(|| "0".to_string());
    let cache_creation_cost_str = cost
        .as_ref()
        .map(|value| format_decimal(value.cache_creation_cost))
        .unwrap_or_else(|| "0".to_string());
    let total_cost_str = cost
        .as_ref()
        .map(|value| format_decimal(value.total_cost))
        .unwrap_or_else(|| "0".to_string());
    let latency_ms = context.latency_ms() as i64;
    let first_token_ms = first_token_ms.map(|value| value as i64);
    let session_id = context.session_id.clone();
    let is_streaming = context.is_streaming as i64;
    let cost_multiplier = format_decimal(pricing_config.cost_multiplier);

    if let Err(error) = tokio::task::spawn_blocking(move || {
        let conn = match db.conn.lock() {
            Ok(conn) => conn,
            Err(error) => {
                log::warn!("record proxy request log failed to lock db: {error}");
                return;
            }
        };
        let tx = match conn.unchecked_transaction() {
            Ok(tx) => tx,
            Err(error) => {
                log::warn!("record proxy request log failed to start tx: {error}");
                return;
            }
        };

        let insert_result = {
            let mut stmt = match tx.prepare_cached(
                "INSERT OR REPLACE INTO proxy_request_logs (
                    request_id, provider_id, app_type, model, request_model, pricing_model,
                    input_tokens, output_tokens, cache_read_tokens, cache_creation_tokens,
                    input_token_semantics,
                    input_cost_usd, output_cost_usd, cache_read_cost_usd, cache_creation_cost_usd, total_cost_usd,
                    latency_ms, first_token_ms, status_code, error_message, session_id,
                    provider_type, is_streaming, cost_multiplier, created_at, data_source
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26)",
            ) {
                Ok(stmt) => stmt,
                Err(error) => {
                    log::warn!("prepare proxy request log insert failed: {error}");
                    return;
                }
            };
            stmt.execute(rusqlite::params![
                request_id,
                provider_id,
                app_str,
                model,
                request_model,
                pricing_model_val,
                usage.input_tokens,
                usage.output_tokens,
                usage.cache_read_tokens,
                usage.cache_creation_tokens,
                input_token_semantics,
                input_cost_str,
                output_cost_str,
                cache_read_cost_str,
                cache_creation_cost_str,
                total_cost_str,
                latency_ms,
                first_token_ms,
                status_code as i64,
                error_message,
                session_id,
                Option::<String>::None,
                is_streaming,
                cost_multiplier,
                created_at,
                "proxy",
            ])
        };

        match insert_result {
            Ok(inserted) if inserted > 0 && (200..300).contains(&status_code) => {
                match crate::services::session_usage::delete_session_logs_covered_by_proxy_log(
                    &tx,
                    &app_str,
                    &model,
                    &usage,
                    created_at,
                ) {
                    Ok(deleted) if deleted > 0 => {
                        log::debug!("removed {deleted} session usage log(s) covered by proxy log");
                    }
                    Ok(_) => {}
                    Err(error) => log::warn!("deduplicate proxy/session usage logs failed: {error}"),
                }
            }
            Ok(_) => {}
            Err(error) => {
                log::warn!("record proxy request log failed: {error}");
                return;
            }
        }

        if let Err(error) = tx.commit() {
            log::warn!("commit proxy request log failed: {error}");
        }
    })
    .await
    {
        log::warn!("proxy request log task panicked or cancelled: {error}");
    }
}

fn response_error_message(status_code: u16, error_message: Option<String>) -> Option<String> {
    (status_code >= 400).then_some(error_message).flatten()
}

fn non_empty_model(parsed: &ParsedUsage, request_model: &str) -> String {
    if parsed.model.is_empty() {
        request_model.to_string()
    } else {
        parsed.model.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proxy_logs_mark_cache_inclusive_apps_as_total() {
        assert_eq!(
            input_token_semantics_for_app(&AppType::Codex),
            INPUT_TOKEN_SEMANTICS_TOTAL
        );
        assert_eq!(
            input_token_semantics_for_app(&AppType::Gemini),
            INPUT_TOKEN_SEMANTICS_TOTAL
        );
        assert_eq!(
            input_token_semantics_for_app(&AppType::Agy),
            INPUT_TOKEN_SEMANTICS_TOTAL
        );
        assert_eq!(
            input_token_semantics_for_app(&AppType::Claude),
            INPUT_TOKEN_SEMANTICS_FRESH
        );
    }
}
